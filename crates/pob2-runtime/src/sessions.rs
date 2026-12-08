//! Edit sessions (CAP-11 §5.3, CAP-09 §3): CAP-09 [`Edit`]s applied to a cloned BuildDoc, a
//! linear revision history per session (undo / redo move a pointer; applying after an undo
//! discards the redo tail; the oldest revisions are evicted past the history limit) and the
//! deterministic pieces of `session_diff` (edit order, changed BuildDoc paths, stat deltas).
//!
//! The same edit application backs the v0 build mutations (`set_fulldps`, `allocate`,
//! `deallocate`), so a mutation and the equivalent session edit always change the BuildDoc the
//! same way. Nothing here evaluates; [`crate::engine`] computes the summaries behind the deltas.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::OverlayEdit;

use pob2_data::{Diagnostic, Pack};
use pob2_model::{AllocNode, Attribute, BuildDoc, ConfigSet, CustomModBlock, GemInstance, ItemSlot, ModLine, ModSection, Res, RuneRef, SocketGroup};
use pob2_sdk::*;
use pob2_tree::EffectiveTree;
use serde_json::json;

/// Revisions kept per session before the oldest are evicted.
pub const DEFAULT_HISTORY_LIMIT: usize = 256;

/// Default stats of `session_apply.summary_delta` and `session_diff.output_deltas`.
pub const DELTA_STATS: [&str; 5] = ["Life", "EnergyShield", "CombinedDPS", "FullDPS", "TotalEHP"];

/// One immutable revision of a session.
pub struct SessionRev {
    pub revision: u64,
    pub snapshot_id: String,
    pub doc: Arc<BuildDoc>,
    /// The edits that produced this revision from its predecessor (empty for revision 0).
    pub edits: Vec<Edit>,
    /// The revision's EffectiveTree (built on first tree query).
    pub tree: Arc<OnceLock<Arc<EffectiveTree>>>,
    /// [`DELTA_STATS`] of this revision under the build's saved config (computed once).
    pub stats: Arc<OnceLock<BTreeMap<String, Option<f64>>>>,
    /// Lazily built CAP-09 [`BaseSnapshot`]s of this revision (`whatif` / `hover_delta`).
    pub snaps: Arc<SnapCache>,
}

/// Revisions' per-key snapshots kept per revision / build.
pub const REV_SNAP_CAP: usize = 2;

/// What a cached [`BaseSnapshot`] was built from: the revision / build Snapshot and the query's
/// main group, Full DPS selection, config (preset + overrides) and weapon set.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SnapKey {
    pub snapshot_id: String,
    pub main: u32,
    pub fulldps: String,
    pub config: String,
    pub weapon_set: Option<u8>,
    pub rules: String,
}

/// A small most-recently-used cache of immutable snapshots (never mutated once inserted).
pub struct SnapCache {
    cap: usize,
    entries: Mutex<Vec<(SnapKey, Arc<BaseSnapshot>)>>,
}

impl Default for SnapCache {
    // @spec CAP-09#6.2
    fn default() -> SnapCache {
        SnapCache::with_capacity(REV_SNAP_CAP)
    }
}

impl SnapCache {
    /// An empty cache holding at most `cap` snapshots.
    // @spec CAP-09#6.2
    pub fn with_capacity(cap: usize) -> SnapCache {
        SnapCache { cap: cap.max(1), entries: Mutex::new(Vec::new()) }
    }

    /// The snapshot of `key`, marked most recently used.
    // @spec CAP-09#6.2, CAP-11#7.3
    pub fn get(&self, key: &SnapKey) -> Option<Arc<BaseSnapshot>> {
        let mut e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let i = e.iter().position(|(k, _)| k == key)?;
        let hit = e.remove(i);
        let snap = Arc::clone(&hit.1);
        e.push(hit);
        Some(snap)
    }

    /// Insert `snap` under `key` (the least recently used entry is evicted past the capacity);
    /// returns the cached snapshot (an existing one wins, so concurrent builders converge).
    // @spec CAP-09#6.2, CAP-11#7.3
    pub fn insert(&self, key: SnapKey, snap: Arc<BaseSnapshot>) -> Arc<BaseSnapshot> {
        let mut e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, s)) = e.iter().find(|(k, _)| *k == key) {
            return Arc::clone(s);
        }
        e.push((key, Arc::clone(&snap)));
        while e.len() > self.cap {
            e.remove(0);
        }
        snap
    }

    /// A copy whose entries are re-keyed to `snapshot_id` (a committed session revision becomes
    /// the build's new Snapshot without rebuilding its base snapshots).
    // @spec CAP-09#6.2, CAP-11#7.3
    pub fn rekeyed(&self, snapshot_id: &str) -> SnapCache {
        let e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entries = e.iter().map(|(k, s)| (SnapKey { snapshot_id: snapshot_id.to_owned(), ..k.clone() }, Arc::clone(s))).collect();
        SnapCache { cap: self.cap, entries: Mutex::new(entries) }
    }

    /// Number of cached snapshots.
    // @spec CAP-09#6.2
    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// `true` when nothing is cached.
    // @spec CAP-09#6.2
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl std::fmt::Debug for SessionRev {
    // @spec CAP-11#5.3
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRev").field("revision", &self.revision).field("snapshot_id", &self.snapshot_id).field("edits", &self.edits).finish_non_exhaustive()
    }
}

impl SessionRev {
    /// A fresh revision of `doc`.
    // @spec CAP-11#5.3
    pub fn new(revision: u64, snapshot_id: String, doc: Arc<BuildDoc>, edits: Vec<Edit>, tree: Arc<OnceLock<Arc<EffectiveTree>>>) -> SessionRev {
        SessionRev { revision, snapshot_id, doc, edits, tree, stats: Arc::new(OnceLock::new()), snaps: Arc::default() }
    }

    /// A cheap copy sharing the document, tree and stats.
    // @spec CAP-11#5.3, CAP-11#7.3
    pub fn share(&self) -> SessionRev {
        SessionRev {
            revision: self.revision,
            snapshot_id: self.snapshot_id.clone(),
            doc: Arc::clone(&self.doc),
            edits: self.edits.clone(),
            tree: Arc::clone(&self.tree),
            stats: Arc::clone(&self.stats),
            snaps: Arc::clone(&self.snaps),
        }
    }
}

/// One edit session over a build: revisions in increasing order, the current pointer and the
/// eviction floor.
pub struct Session {
    pub id: String,
    pub build_id: String,
    pub revs: VecDeque<SessionRev>,
    /// Current revision.
    pub ptr: u64,
    /// Highest revision number ever issued (revision numbers are never reused).
    pub last: u64,
    /// Revisions below this were evicted.
    pub floor: u64,
    pub limit: usize,
}

/// `session.history_evicted` diagnostic for `revision` of `session`.
// @spec CAP-11#5.3, CAP-11#9
pub fn evicted_diag(session: &str, revision: u64) -> Diagnostic {
    Diagnostic::warning("session.history_evicted", "CAP-11", format!("{session}@{revision}"), format!("revision {revision} of session {session} was evicted from the history"))
}

impl Session {
    /// A session whose revision 0 is the build's committed snapshot.
    // @spec CAP-11#5.3
    pub fn open(id: String, build_id: String, base: SessionRev, limit: usize) -> Session {
        let mut revs = VecDeque::new();
        revs.push_back(base);
        Session { id, build_id, revs, ptr: 0, last: 0, floor: 0, limit: limit.max(1) }
    }

    // @spec CAP-11#5.3
    fn index(&self, revision: u64) -> Option<usize> {
        self.revs.iter().position(|r| r.revision == revision)
    }

    /// The current revision.
    // @spec CAP-11#5.3
    pub fn current(&self) -> &SessionRev {
        let i = self.index(self.ptr).unwrap_or(self.revs.len() - 1);
        &self.revs[i]
    }

    /// Revision `revision` (`None` = current); `not_found` (with `session.history_evicted` when
    /// it was evicted) otherwise.
    // @spec CAP-11#5.3, CAP-11#9
    pub fn rev(&self, revision: Option<u64>) -> Result<&SessionRev, ErrorObject> {
        let want = revision.unwrap_or(self.ptr);
        match self.index(want) {
            Some(i) => Ok(&self.revs[i]),
            None if want < self.floor => Err(ErrorObject::not_found(format!("revision {want} of session {} was evicted", self.id))
                .with_data(json!({ "session": self.id, "revision": want, "diagnostic": evicted_diag(&self.id, want) }))),
            None => Err(ErrorObject::not_found(format!("session {} has no revision {want}", self.id)).with_data(json!({ "session": self.id, "revision": want }))),
        }
    }

    /// Append `doc` as the next revision after the current one: the redo tail is discarded and
    /// the oldest revisions beyond the limit are evicted (`session.history_evicted`).
    // @spec CAP-11#5.3
    pub fn push(&mut self, doc: Arc<BuildDoc>, edits: Vec<Edit>) -> (&SessionRev, Vec<Diagnostic>) {
        if let Some(i) = self.index(self.ptr) {
            self.revs.truncate(i + 1);
        }
        self.last += 1;
        let revision = self.last;
        self.revs.push_back(SessionRev::new(revision, format!("{}r{revision}", self.id), doc, edits, Arc::new(OnceLock::new())));
        self.ptr = revision;
        let mut diags = Vec::new();
        while self.revs.len() > self.limit {
            if let Some(old) = self.revs.pop_front() {
                diags.push(evicted_diag(&self.id, old.revision));
                self.floor = old.revision + 1;
            }
        }
        (self.revs.back().expect("just pushed"), diags)
    }

    /// Move the pointer one revision back (`-1`) or forward (`+1`); `not_found` at either end
    /// (with `session.history_evicted` when undo reaches the eviction floor).
    // @spec CAP-11#5.3, CAP-11#9
    pub fn step(&mut self, back: bool) -> Result<&SessionRev, ErrorObject> {
        let i = self.index(self.ptr).unwrap_or(self.revs.len() - 1);
        let to = if back { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < self.revs.len()) };
        match to {
            Some(j) => {
                self.ptr = self.revs[j].revision;
                Ok(&self.revs[j])
            }
            None if back && self.floor > 0 => Err(ErrorObject::not_found(format!("nothing to undo in session {}: older revisions were evicted", self.id))
                .with_data(json!({ "session": self.id, "revision": self.ptr, "diagnostic": evicted_diag(&self.id, self.floor - 1) }))),
            None => Err(ErrorObject::not_found(format!("nothing to {} in session {}", if back { "undo" } else { "redo" }, self.id)).with_data(json!({ "session": self.id, "revision": self.ptr }))),
        }
    }

    /// The edits between revisions `from` and `to` in application order (`from > to` lists the
    /// span backwards, newest first).
    // @spec CAP-11#5.3
    pub fn edits_between(&self, from: u64, to: u64) -> Result<Vec<Edit>, ErrorObject> {
        let i = self.index(self.rev(Some(from))?.revision).unwrap_or(0);
        let j = self.index(self.rev(Some(to))?.revision).unwrap_or(0);
        let span: Vec<&SessionRev> = if i <= j { self.revs.range(i + 1..=j).collect() } else { self.revs.range(j + 1..=i).rev().collect() };
        Ok(span.into_iter().flat_map(|r| r.edits.iter().cloned()).collect())
    }
}

/// Every open session of an engine.
#[derive(Default)]
pub struct Sessions {
    pub map: BTreeMap<String, Session>,
    next: u64,
}

impl Sessions {
    /// Open a session over `build_id` with `base` as revision 0; returns its id (`x1`, `x2`, …).
    // @spec CAP-11#5.3
    pub fn open(&mut self, build_id: String, base: SessionRev) -> String {
        self.next += 1;
        let id = format!("x{}", self.next);
        self.map.insert(id.clone(), Session::open(id.clone(), build_id, base, DEFAULT_HISTORY_LIMIT));
        id
    }

    // @spec CAP-11#5.3, CAP-11#9
    pub fn get(&self, id: &str) -> Result<&Session, ErrorObject> {
        self.map.get(id).ok_or_else(|| ErrorObject::not_found(format!("no session {id}")).with_data(json!({ "session": id })))
    }

    // @spec CAP-11#5.3, CAP-11#9
    pub fn get_mut(&mut self, id: &str) -> Result<&mut Session, ErrorObject> {
        self.map.get_mut(id).ok_or_else(|| ErrorObject::not_found(format!("no session {id}")).with_data(json!({ "session": id })))
    }
}

// ---------------------------------------------------------------------------
// Edit application (CAP-09 §3)
// ---------------------------------------------------------------------------

/// `not_found` + `tree.unknown_node` for a node that is not in the build's tree.
// @spec CAP-11#9, CAP-04#8
fn unknown_node(node: &str, version: &str) -> ErrorObject {
    let msg = format!("node {node} is not in tree {version}");
    ErrorObject::not_found(msg.clone()).with_data(json!({ "diagnostic": Diagnostic::error("tree.unknown_node", "CAP-04", node.to_owned(), msg) }))
}

/// The tree node a reference names in `doc`'s tree version: a node id, or (when `by_name`) a
/// node name (notables first).
// @spec CAP-11#5.3, CAP-04#8
pub(crate) fn node_of(pack: &Pack, doc: &BuildDoc, r: &NodeRef, by_name: bool) -> Result<(u32, String), ErrorObject> {
    let v = &doc.tree_version;
    if let Some(id) = r.id() {
        return pack.node(v, id).map(|n| (id, pack.str(n.name).to_owned())).ok_or_else(|| unknown_node(&id.to_string(), v));
    }
    let text = match r {
        NodeRef::Text(s) => s.trim().to_owned(),
        NodeRef::Id(n) => n.to_string(),
    };
    if !by_name {
        return Err(ErrorObject::bad_args(format!("node {text:?} must be a node id")));
    }
    let nodes = pack.nodes_by_name(v, &text);
    nodes
        .iter()
        .find(|n| n.has(pob2_data::model::node_flags::NOTABLE))
        .or(nodes.first())
        .map(|n| (n.hash, pack.str(n.name).to_owned()))
        .ok_or_else(|| unknown_node(&text, v))
}

/// The active skill set's groups, mutably.
// @spec CAP-02#4
fn groups_mut(doc: &mut BuildDoc) -> &mut Vec<SocketGroup> {
    let want = doc.selection.active_skill_set;
    if doc.skill_sets.is_empty() {
        doc.skill_sets.push(pob2_model::SkillSet { id: want.max(1), title: None, groups: Vec::new(), xml_extra: Default::default() });
    }
    let i = doc.skill_sets.iter().position(|s| s.id == want).unwrap_or(0);
    &mut doc.skill_sets[i].groups
}

/// The active config set, mutably (created when the build has none).
// @spec CAP-02#4, CAP-10#6.7
fn config_set_mut(doc: &mut BuildDoc) -> &mut ConfigSet {
    let want = doc.selection.active_config_set;
    if doc.config.sets.is_empty() {
        doc.config.sets.push(ConfigSet { id: want.max(1), title: None, inputs: BTreeMap::new(), placeholders: BTreeMap::new(), custom_mods: Vec::new(), unresolved_vars: Vec::new(), xml_extra: Default::default() });
    }
    let i = doc.config.sets.iter().position(|s| s.id == want).unwrap_or(0);
    &mut doc.config.sets[i]
}

/// Index of the active item set (created when the build has none).
// @spec CAP-02#4
fn item_set_index(doc: &mut BuildDoc) -> usize {
    let want = doc.selection.active_item_set;
    if doc.item_sets.is_empty() {
        doc.item_sets.push(pob2_model::ItemSet { id: want.max(1), title: None, use_second_weapon_set: false, slots: Vec::new(), rune_slots: Vec::new(), xml_extra: Default::default() });
    }
    doc.item_sets.iter().position(|s| s.id == want).unwrap_or(0)
}

/// The item equipped in `slot` of the active item set; `not_found` when the slot is empty.
// @spec CAP-11#9, CAP-05#4.4
fn slot_item(doc: &mut BuildDoc, slot: &str) -> Result<u32, ErrorObject> {
    let si = item_set_index(doc);
    doc.item_sets[si].slot(slot).filter(|id| *id != 0 && doc.items.contains_key(id)).ok_or_else(|| ErrorObject::not_found(format!("no item in slot {slot}")).with_data(json!({ "slot": slot })))
}

/// Mark `group`'s gem `index` (1-based) unresolved so [`pob2_model::resolve::resolve`] looks it up again.
// @spec CAP-02#6.2
fn reset_gem(g: &mut GemInstance) {
    g.gem_id = None;
    g.variant_id = None;
    g.skill_id = None;
    g.resolved_gem = None;
    g.res = Res::Unchecked;
}

/// A new gem instance named `name` (PoB defaults: level 20 for supports' level-less entry, quality 0).
// @spec CAP-02#4
fn new_gem(name: &str, support: bool) -> GemInstance {
    GemInstance {
        name_spec: name.to_owned(),
        gem_id: None,
        variant_id: None,
        skill_id: None,
        resolved_gem: None,
        res: Res::Unchecked,
        support,
        level: 20,
        quality: 0,
        enabled: true,
        enable_global1: true,
        enable_global2: true,
        count: 1,
        corrupted: false,
        corrupt_level: None,
        skill_minion: None,
        minion_res: Res::Unchecked,
        reservation: None,
        xml_extra: Default::default(),
    }
}

/// A socket group of the active skill set by 1-based index, mutably; `not_found` otherwise.
// @spec CAP-11#9
fn group_mut(doc: &mut BuildDoc, group: u32) -> Result<&mut SocketGroup, ErrorObject> {
    let groups = groups_mut(doc);
    let n = groups.len();
    (group as usize).checked_sub(1).and_then(|i| groups.get_mut(i)).ok_or_else(|| ErrorObject::not_found(format!("no socket group {group}")).with_data(json!({ "group": group, "groups": n })))
}

/// Set the `includeInFullDPS` flags of the active skill set: `all`, `none` or exactly the given
/// 1-based groups (`not_found` for an index outside the set).
// @spec CAP-11#7.2, CAP-08#6.6
pub fn set_fulldps(doc: &mut BuildDoc, groups: &FullDpsGroups) -> Result<(), ErrorObject> {
    let n = doc.groups().len() as u32;
    let pick: Box<dyn Fn(u32) -> bool> = match groups {
        FullDpsGroups::Keyword(FullDpsKeyword::All) => Box::new(|_| true),
        FullDpsGroups::Keyword(FullDpsKeyword::None) => Box::new(|_| false),
        FullDpsGroups::Indices(ix) => {
            if let Some(bad) = ix.iter().find(|i| **i == 0 || **i > n) {
                return Err(ErrorObject::not_found(format!("no socket group {bad}")).with_data(json!({ "group": bad, "groups": n })));
            }
            let set: BTreeSet<u32> = ix.iter().copied().collect();
            Box::new(move |i| set.contains(&i))
        }
    };
    for (i, g) in groups_mut(doc).iter_mut().enumerate() {
        g.include_in_full_dps = pick(i as u32 + 1);
    }
    Ok(())
}

/// Allocate `ids` on weapon set `mode` (0 = both, 1, 2); `not_found` for a node outside the
/// build's tree, `bad_args` for an empty list or a bad mode.
// @spec CAP-11#7.2, CAP-04#5
pub fn allocate(doc: &mut BuildDoc, pack: &Pack, ids: &[NodeRef], mode: Option<u8>) -> Result<(), ErrorObject> {
    if ids.is_empty() {
        return Err(ErrorObject::bad_args("ids must name at least one node"));
    }
    let ws = check_mode(mode, "allocate")?;
    for r in ids {
        let (id, _) = node_of(pack, doc, r, false)?;
        doc.passives.nodes.insert(id, AllocNode { weapon_set: ws, res: Res::Resolved });
    }
    Ok(())
}

/// Deallocate `ids` (and their attribute choices / mastery effects); nodes not allocated are
/// left alone. `not_found` for a node outside the build's tree.
// @spec CAP-11#7.2, CAP-04#5
pub fn deallocate(doc: &mut BuildDoc, pack: &Pack, ids: &[NodeRef]) -> Result<(), ErrorObject> {
    if ids.is_empty() {
        return Err(ErrorObject::bad_args("ids must name at least one node"));
    }
    for r in ids {
        let (id, _) = node_of(pack, doc, r, false)?;
        doc.passives.nodes.remove(&id);
        doc.passives.attribute_choices.remove(&id);
        doc.passives.mastery_effects.remove(&id);
    }
    Ok(())
}

/// Attribute choice from its wire name (`Str` / `Dex` / `Int` or the full attribute name).
// @spec CAP-09#3, CAP-02#4
fn attribute(s: &str) -> Option<Attribute> {
    match s.trim().to_ascii_lowercase().as_str() {
        "str" | "strength" => Some(Attribute::Str),
        "dex" | "dexterity" => Some(Attribute::Dex),
        "int" | "intelligence" => Some(Attribute::Int),
        _ => None,
    }
}

/// Toggle the `active` flag of the flask / charm slot `slot` (`prefix` = `Flask` / `Charm`).
// @spec CAP-09#3, CAP-05#6.1
fn toggle_slot(doc: &mut BuildDoc, slot: &str, prefix: &str) -> Result<(), ErrorObject> {
    if !slot.starts_with(prefix) {
        return Err(ErrorObject::bad_args(format!("{slot} is not a {} slot", prefix.to_lowercase())));
    }
    slot_item(doc, slot)?;
    let si = item_set_index(doc);
    let s = doc.item_sets[si].slots.iter_mut().find(|s| s.name == slot).ok_or_else(|| ErrorObject::not_found(format!("no item in slot {slot}")))?;
    let on = s.xml_extra.get("active").is_some_and(|v| v == "true");
    s.xml_extra.insert("active".into(), (!on).to_string());
    Ok(())
}

/// Apply one edit to `doc`.
// @spec CAP-09#3, CAP-11#5.3, CAP-11#9
fn apply_one(doc: &mut BuildDoc, pack: &Pack, e: &Edit) -> Result<(), ErrorObject> {
    match e {
        Edit::AddNodes { ids, mode } => allocate(doc, pack, ids, *mode),
        Edit::RemoveNodes { ids } => deallocate(doc, pack, ids),
        Edit::SetAttributeChoice { node, attr } => {
            let (id, _) = node_of(pack, doc, node, false)?;
            let a = attribute(attr).ok_or_else(|| ErrorObject::bad_args(format!("choice must be Str, Dex or Int, got {attr:?}")))?;
            doc.passives.attribute_choices.insert(id, a);
            Ok(())
        }
        Edit::SetMain { group } => {
            doc.selection.main_socket_group = group.resolve(doc)?;
            doc.selection.main_group_guessed = false;
            Ok(())
        }
        Edit::SetFullDps { groups } => set_fulldps(doc, groups),
        Edit::SetConfig { config } => {
            let set = config_set_mut(doc);
            for (k, v) in config {
                match crate::calc::json_config(v).map_err(|e| ErrorObject::bad_args(format!("config {k}: {e}")))? {
                    Some(cv) => set.inputs.insert(k.clone(), cv),
                    None => set.inputs.remove(k),
                };
            }
            Ok(())
        }
        Edit::AddCustomMod { line } => {
            if line.trim().is_empty() {
                return Err(ErrorObject::bad_args("add_custom_mod needs a non-empty line"));
            }
            let set = config_set_mut(doc);
            match set.custom_mods.iter_mut().find(|b| b.enabled) {
                Some(b) => {
                    if !b.text.is_empty() && !b.text.ends_with('\n') {
                        b.text.push('\n');
                    }
                    b.text.push_str(line.trim());
                }
                None => set.custom_mods.push(CustomModBlock { title: None, enabled: true, text: line.trim().to_owned() }),
            }
            Ok(())
        }
        Edit::GrantPassive { notable } => {
            let (hash, name) = node_of(pack, doc, notable, true)?;
            let id = slot_item(doc, "Amulet")?;
            let item = doc.items.get_mut(&id).ok_or_else(|| ErrorObject::not_found("no item in slot Amulet"))?;
            item.anoints.retain(|a| a.hash != Some(hash));
            item.anoints.push(pob2_model::NodeRef { name: name.clone(), hash: Some(hash), res: Res::Resolved });
            item.mods.retain(|m| !(m.section == ModSection::Enchant && m.text.starts_with("Allocates ")));
            item.mods.insert(0, ModLine::new(ModSection::Enchant, format!("Allocates {name}")));
            item.raw = None;
            Ok(())
        }
        Edit::ReplaceItem { slot, item } => {
            if item.trim().is_empty() {
                return Err(ErrorObject::bad_args("replace_item needs the PoB item text"));
            }
            let id = doc.items.keys().next_back().copied().unwrap_or(0) + 1;
            let mut parsed = pob2_model::itemtext::parse(id, item);
            if pack.base(&parsed.base_name).is_none() && !parsed.rarity.has_title() {
                let full = parsed.display_name();
                if let Some((bn, pos)) = pob2_model::resolve::longest_base_in(pack, &full) {
                    let p = &full[..pos];
                    let s = &full[pos + bn.len()..];
                    parsed.name_prefix = (!p.is_empty()).then(|| p.to_owned());
                    parsed.name_suffix = (!s.is_empty()).then(|| s.to_owned());
                    parsed.base_name = bn.to_owned();
                }
            }
            doc.items.insert(id, parsed);
            let si = item_set_index(doc);
            let set = &mut doc.item_sets[si];
            match set.slots.iter_mut().find(|s| s.name == *slot) {
                Some(s) => s.item_id = id,
                None => set.slots.push(ItemSlot { name: slot.clone(), item_id: id, xml_extra: Default::default() }),
            }
            Ok(())
        }
        Edit::ReplaceRune { slot, index, rune } => {
            let id = slot_item(doc, slot)?;
            let item = doc.items.get_mut(&id).ok_or_else(|| ErrorObject::not_found(format!("no item in slot {slot}")))?;
            let i = (*index as usize).checked_sub(1).ok_or_else(|| ErrorObject::bad_args("replace_rune index is 1-based"))?;
            let r = RuneRef { name: rune.clone(), res: Res::Unchecked };
            if i < item.runes.len() {
                item.runes[i] = r;
            } else if i == item.runes.len() && (i as u32) < item.rune_sockets.max(1) {
                item.runes.push(r);
            } else {
                return Err(ErrorObject::not_found(format!("{slot} has no rune socket {index}")).with_data(json!({ "slot": slot, "index": index, "sockets": item.rune_sockets })));
            }
            item.raw = None;
            Ok(())
        }
        Edit::ToggleFlask { slot } => toggle_slot(doc, slot, "Flask"),
        Edit::ToggleCharm { slot } => toggle_slot(doc, slot, "Charm"),
        Edit::SetGem { group, index, gem, level, quality, enabled } => {
            let g = group_mut(doc, *group)?;
            let n = g.gems.len();
            let x = (*index as usize).checked_sub(1).and_then(|i| g.gems.get_mut(i)).ok_or_else(|| ErrorObject::not_found(format!("socket group {group} has no gem {index}")).with_data(json!({ "group": group, "index": index, "gems": n })))?;
            if let Some(name) = gem.as_deref().filter(|s| !s.trim().is_empty()) {
                x.name_spec = name.trim().to_owned();
                reset_gem(x);
            }
            if let Some(l) = level {
                x.level = *l;
            }
            if let Some(q) = quality {
                x.quality = *q;
            }
            if let Some(on) = enabled {
                x.enabled = *on;
            }
            Ok(())
        }
        Edit::AddSupport { group, gem } => {
            let name = gem.trim();
            if name.is_empty() {
                return Err(ErrorObject::bad_args("add_support needs a gem name"));
            }
            let mut g = new_gem(name, true);
            if let Some(found) = pob2_model::resolve::find_gem(pack, &g) {
                g.level = (found.natural_max_level.max(0.0) as u32).max(1);
            }
            group_mut(doc, *group)?.gems.push(g);
            Ok(())
        }
    }
}

/// Apply `edits` in order to `doc`, then resolve new references against `pack`. Returns the
/// resolution diagnostics of the new references (`import.unknown_gem`, …); the first failing
/// edit aborts with its error (the caller discards the partially edited clone).
// @spec CAP-09#3, CAP-11#5.3, CAP-11#9
pub fn apply_edits(doc: &mut BuildDoc, pack: &Pack, edits: &[Edit]) -> Result<Vec<Diagnostic>, ErrorObject> {
    for (i, e) in edits.iter().enumerate() {
        apply_one(doc, pack, e).map_err(|err| {
            let mut data = err.data.clone().unwrap_or_else(|| json!({}));
            if let Some(m) = data.as_object_mut() {
                m.insert("edit".into(), json!(i));
                m.insert("kind".into(), json!(e.kind()));
            }
            ErrorObject { data: Some(data), ..err }
        })?;
    }
    let before = doc.diagnostics.len();
    pob2_model::resolve::resolve(doc, pack);
    let new = doc.diagnostics.split_off(before);
    let mut seen = BTreeSet::new();
    let fresh: Vec<Diagnostic> = new.into_iter().filter(|d| !doc.diagnostics.contains(d) && seen.insert((d.code.clone(), d.subject.clone()))).collect();
    doc.diagnostics.extend(fresh.iter().cloned());
    Ok(fresh)
}

/// The CAP-09 overlay of wire [`Edit`]s on `doc` (never applied to it): node references and
/// group selectors are resolved against `doc` (`not_found` / `bad_args` as `session_apply`), the
/// 1-based `replace_rune.index` becomes the 0-based socket, `set_fulldps all` lists every group.
// @spec CAP-09#3, CAP-09#4, CAP-11#5.3, CAP-11#9
pub fn overlay_edits(doc: &BuildDoc, pack: &Pack, edits: &[Edit]) -> Result<Vec<OverlayEdit>, ErrorObject> {
    let ids = |refs: &[NodeRef]| -> Result<Vec<u32>, ErrorObject> { refs.iter().map(|r| node_of(pack, doc, r, false).map(|(id, _)| id)).collect() };
    let mut out = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        let one = (|| -> Result<Vec<OverlayEdit>, ErrorObject> {
            Ok(match e {
                Edit::AddNodes { ids: r, mode } => vec![OverlayEdit::AddNodes { ids: ids(r)?, mode: mode.unwrap_or(0) }],
                Edit::RemoveNodes { ids: r } => vec![OverlayEdit::RemoveNodes { ids: ids(r)? }],
                Edit::SetAttributeChoice { node, attr } => {
                    let (id, _) = node_of(pack, doc, node, false)?;
                    let a = attribute(attr).ok_or_else(|| ErrorObject::bad_args(format!("choice must be Str, Dex or Int, got {attr:?}")))?;
                    vec![OverlayEdit::SetAttributeChoice { node: id, attr: a }]
                }
                Edit::SetMain { group } => vec![OverlayEdit::SetMain { group: group.resolve(doc)? }],
                Edit::SetFullDps { groups } => {
                    let n = doc.groups().len() as u32;
                    let list = match groups {
                        FullDpsGroups::Keyword(FullDpsKeyword::All) => (1..=n).collect(),
                        FullDpsGroups::Keyword(FullDpsKeyword::None) => Vec::new(),
                        FullDpsGroups::Indices(ix) => {
                            if let Some(bad) = ix.iter().find(|i| **i == 0 || **i > n) {
                                return Err(ErrorObject::not_found(format!("no socket group {bad}")).with_data(json!({ "group": bad, "groups": n })));
                            }
                            ix.clone()
                        }
                    };
                    vec![OverlayEdit::SetFullDps { groups: list }]
                }
                Edit::SetConfig { config } => config
                    .iter()
                    .map(|(k, v)| crate::calc::json_config(v).map(|value| OverlayEdit::SetConfig { var: k.clone(), value }).map_err(|e| ErrorObject::bad_args(format!("config {k}: {e}"))))
                    .collect::<Result<_, _>>()?,
                Edit::AddCustomMod { line } => vec![OverlayEdit::AddCustomMod { line: line.clone() }],
                Edit::GrantPassive { notable } => vec![OverlayEdit::GrantPassive { node: node_of(pack, doc, notable, true)?.0 }],
                Edit::ReplaceItem { slot, item } => vec![OverlayEdit::ReplaceItem { slot: slot.clone(), raw: item.clone() }],
                Edit::ReplaceRune { slot, index, rune } => {
                    let socket = (*index as usize).checked_sub(1).ok_or_else(|| ErrorObject::bad_args("replace_rune index is 1-based"))?;
                    vec![OverlayEdit::ReplaceRune { slot: slot.clone(), socket, rune: rune.clone() }]
                }
                Edit::ToggleFlask { slot } => vec![OverlayEdit::ToggleFlask { slot: slot.clone() }],
                Edit::ToggleCharm { slot } => vec![OverlayEdit::ToggleCharm { slot: slot.clone() }],
                Edit::SetGem { group, index, gem, level, quality, enabled } => vec![OverlayEdit::SetGem { group: *group, index: *index, gem: gem.clone(), level: *level, quality: *quality, enabled: *enabled }],
                Edit::AddSupport { group, gem } => vec![OverlayEdit::AddSupport { group: *group, gem: gem.clone(), level: None }],
            })
        })()
        .map_err(|err| {
            let mut data = err.data.clone().unwrap_or_else(|| json!({}));
            if let Some(m) = data.as_object_mut() {
                m.insert("edit".into(), json!(i));
                m.insert("kind".into(), json!(e.kind()));
            }
            ErrorObject { data: Some(data), ..err }
        })?;
        out.extend(one);
    }
    Ok(out)
}

/// BuildDoc path an edit changes (`session_diff.build_diff`).
// @spec CAP-11#5.3
pub fn edit_path(e: &Edit) -> String {
    match e {
        Edit::AddNodes { .. } | Edit::RemoveNodes { .. } => "passives.hashes".into(),
        Edit::SetAttributeChoice { .. } => "passives.attributeChoices".into(),
        Edit::SetMain { .. } => "skills.mainSocketGroup".into(),
        Edit::SetFullDps { .. } => "skills.fullDPS".into(),
        Edit::SetConfig { .. } => "config.inputs".into(),
        Edit::AddCustomMod { .. } => "config.customMods".into(),
        Edit::GrantPassive { .. } => "items.Amulet.anoints".into(),
        Edit::ReplaceItem { slot, .. } => format!("items.{slot}"),
        Edit::ReplaceRune { slot, .. } => format!("items.{slot}.runes"),
        Edit::ToggleFlask { slot } | Edit::ToggleCharm { slot } => format!("items.{slot}.active"),
        Edit::SetGem { group, .. } | Edit::AddSupport { group, .. } => format!("skills.groups.{group}.gems"),
    }
}

/// Sorted, de-duplicated BuildDoc paths of `edits`.
// @spec CAP-11#5.3
pub fn build_diff(edits: &[Edit]) -> Vec<BuildDiffEntry> {
    edits.iter().map(edit_path).collect::<BTreeSet<_>>().into_iter().map(BuildDiffEntry::Path).collect()
}

/// `{from, to, delta, pct}` of one stat (`delta` / `pct` `null` unless both values are numbers;
/// `pct` also `null` when `from` is 0).
// @spec CAP-11#5.3, CAP-09#5
pub fn stat_delta(before: Option<f64>, after: Option<f64>) -> StatDelta {
    let delta = before.zip(after).map(|(a, z)| z - a);
    let pct = before.zip(delta).filter(|(a, _)| *a != 0.0).map(|(a, d)| d / a * 100.0);
    StatDelta { before, after, delta, pct }
}

/// Per-stat deltas of [`DELTA_STATS`] between two stat maps.
// @spec CAP-11#5.3, CAP-09#5
pub fn output_deltas(before: &BTreeMap<String, Option<f64>>, after: &BTreeMap<String, Option<f64>>) -> BTreeMap<String, StatDelta> {
    DELTA_STATS.iter().map(|k| ((*k).to_owned(), stat_delta(before.get(*k).copied().flatten(), after.get(*k).copied().flatten()))).collect()
}

/// `session_apply.summary_delta` of two stat maps.
// @spec CAP-11#5.3, CAP-09#5
pub fn summary_delta(before: &BTreeMap<String, Option<f64>>, after: &BTreeMap<String, Option<f64>>) -> SummaryDelta {
    let d = output_deltas(before, after);
    SummaryDelta {
        delta: Some(d.iter().map(|(k, v)| (k.clone(), v.delta)).collect()),
        pct: Some(d.iter().map(|(k, v)| (k.clone(), v.pct)).collect()),
        other: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#5.3
    fn rev(n: u64) -> SessionRev {
        SessionRev::new(n, format!("s{n}"), Arc::new(BuildDoc::empty(pob2_model::SourceFormat::Xml, "0_5")), Vec::new(), Arc::new(OnceLock::new()))
    }

    // @spec CAP-11#5.3, CAP-11#9
    #[test]
    fn history_is_linear_with_redo_tail_discard_and_eviction() {
        let mut s = Session::open("x1".into(), "b1".into(), rev(0), 3);
        let doc = Arc::new(BuildDoc::empty(pob2_model::SourceFormat::Xml, "0_5"));
        let e = |g: u32| Edit::SetMain { group: GroupRef::Index(u64::from(g)) };
        assert_eq!(s.push(Arc::clone(&doc), vec![e(1)]).0.revision, 1);
        assert_eq!(s.push(Arc::clone(&doc), vec![e(2)]).0.snapshot_id, "x1r2");
        assert_eq!(s.step(true).unwrap().revision, 1);
        assert_eq!(s.step(false).unwrap().revision, 2);
        assert_eq!(s.step(false).unwrap_err().code, ErrorCode::NotFound, "nothing to redo");
        s.step(true).unwrap();
        // Applying after an undo discards revision 2; numbers are never reused.
        assert_eq!(s.push(Arc::clone(&doc), vec![e(3)]).0.revision, 3);
        assert!(s.rev(Some(2)).is_err());
        assert_eq!(s.edits_between(0, 3).unwrap(), vec![e(1), e(3)]);
        assert_eq!(s.edits_between(3, 0).unwrap(), vec![e(3), e(1)]);
        // Limit 3: revision 0 is evicted with session.history_evicted.
        let (_, diags) = s.push(Arc::clone(&doc), vec![e(4)]);
        assert_eq!(diags.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(), vec!["session.history_evicted"]);
        assert_eq!(s.floor, 1);
        let gone = s.rev(Some(0)).unwrap_err();
        assert_eq!(gone.data.unwrap()["diagnostic"]["code"], "session.history_evicted");
        s.step(true).unwrap();
        s.step(true).unwrap();
        let floor = s.step(true).unwrap_err();
        assert_eq!((floor.code, floor.data.unwrap()["diagnostic"]["code"].clone()), (ErrorCode::NotFound, json!("session.history_evicted")));
    }

    // @spec CAP-11#5.3, CAP-09#5
    #[test]
    fn deltas_and_build_diff_are_deterministic() {
        assert_eq!(stat_delta(Some(100.0), Some(150.0)), StatDelta { before: Some(100.0), after: Some(150.0), delta: Some(50.0), pct: Some(50.0) });
        assert_eq!(stat_delta(Some(0.0), Some(1.0)).pct, None);
        assert_eq!(stat_delta(None, Some(1.0)).delta, None);
        let edits = vec![
            Edit::SetMain { group: GroupRef::Index(2) },
            Edit::AddNodes { ids: vec![NodeRef::Id(1)], mode: None },
            Edit::RemoveNodes { ids: vec![NodeRef::Id(1)] },
        ];
        assert_eq!(build_diff(&edits), vec![BuildDiffEntry::Path("passives.hashes".into()), BuildDiffEntry::Path("skills.mainSocketGroup".into())]);
        let b: BTreeMap<String, Option<f64>> = [("Life".to_owned(), Some(10.0))].into_iter().collect();
        let a: BTreeMap<String, Option<f64>> = [("Life".to_owned(), Some(12.0))].into_iter().collect();
        let d = summary_delta(&b, &a);
        assert_eq!(d.delta.as_ref().unwrap()["Life"], Some(2.0));
        assert_eq!(d.pct.as_ref().unwrap()["FullDPS"], None);
        assert_eq!(output_deltas(&b, &a).len(), DELTA_STATS.len());
    }

    // @spec CAP-09#3, CAP-11#7.2, CAP-08#6.6
    #[test]
    fn edits_mutate_a_cloned_build_doc() {
        let pack = Pack::open(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-0_5.pack")).unwrap();
        let base = pob2_model::import(crate::MICRO_XML, Some(&pack), &Default::default()).unwrap();
        let mut doc = base.clone();
        let edits = vec![
            Edit::SetFullDps { groups: FullDpsGroups::Keyword(FullDpsKeyword::All) },
            Edit::AddSupport { group: 1, gem: "Muster".into() },
            Edit::SetGem { group: 1, index: 1, gem: None, level: Some(5), quality: Some(10), enabled: None },
            Edit::SetConfig { config: [("enemyIsBoss".to_owned(), json!("None"))].into_iter().collect() },
            Edit::AddCustomMod { line: "+10 to maximum Life".into() },
        ];
        apply_edits(&mut doc, &pack, &edits).unwrap();
        assert!(doc.groups()[0].include_in_full_dps);
        assert_eq!(doc.groups()[0].gems.len(), 2);
        assert_eq!((doc.groups()[0].gems[0].level, doc.groups()[0].gems[0].quality), (5, 10));
        assert_eq!(doc.groups()[0].gems[1].res, Res::Resolved, "new support resolved against the pack");
        assert_eq!(doc.active_config_set().unwrap().inputs["enemyIsBoss"], pob2_model::ConfigValue::String("None".into()));
        assert_eq!(doc.active_config_set().unwrap().custom_mods[0].text, "+10 to maximum Life");
        assert!(!base.groups()[0].include_in_full_dps, "the source document is untouched");
        // Errors: unknown group / node, bad mode, bad attribute.
        let mut d = base.clone();
        assert_eq!(apply_edits(&mut d, &pack, &[Edit::SetFullDps { groups: FullDpsGroups::Indices(vec![2]) }]).unwrap_err().code, ErrorCode::NotFound);
        let unknown = apply_edits(&mut d, &pack, &[Edit::AddNodes { ids: vec![NodeRef::Id(4_000_000_000)], mode: None }]).unwrap_err();
        assert_eq!((unknown.code, unknown.data.unwrap()["kind"].clone()), (ErrorCode::NotFound, json!("add_nodes")));
        assert_eq!(apply_edits(&mut d, &pack, &[Edit::AddNodes { ids: vec![], mode: None }]).unwrap_err().code, ErrorCode::BadArgs);
        assert_eq!(apply_edits(&mut d, &pack, &[Edit::ToggleFlask { slot: "Flask 1".into() }]).unwrap_err().code, ErrorCode::NotFound);
        // allocate / deallocate round trip on a real node.
        let node = pack.tree("0_5").unwrap().nodes.iter().map(|n| n.hash).find(|h| *h != 0).unwrap();
        allocate(&mut d, &pack, &[NodeRef::Id(node)], Some(2)).unwrap();
        assert_eq!(d.passives.nodes[&node].weapon_set, 2);
        assert_eq!(allocate(&mut d, &pack, &[NodeRef::Id(node)], Some(3)).unwrap_err().code, ErrorCode::BadArgs);
        deallocate(&mut d, &pack, &[NodeRef::Text(node.to_string())]).unwrap();
        assert!(!d.passives.nodes.contains_key(&node));
    }
}
