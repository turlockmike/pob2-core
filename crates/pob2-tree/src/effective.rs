//! Effective tree assembly (CAP-04 §4.3, §5, §6): allocation → jewels and granted passives →
//! connectivity / paths / dependency sets → node replacement → effective node mods.
//!
//! [`EffectiveTree`] is an immutable value derived from an [`Allocation`] (C2): every edit helper
//! returns a new `Allocation` instead of mutating. The effective mod lists are a port of PoB2
//! `calcs.buildModListForNode` / `buildModListForNodeList` ([`crate::modlist`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_data::model::node_flags;
use pob2_data::{Diagnostic, Pack};
use pob2_model::{Attribute, BuildDoc, Item, Rarity};
use pob2_mods::lit::Lit;
use pob2_mods::{ListPayload, Mod, ModKind, ModParser, ModValue};

use crate::graph::{resolve_time_lost_radius_index, NodeType, TreeGraph, CAP};
use crate::jewel::{item_facts, GrantedRef, ItemFacts, RadiusFunc};
use crate::modlist::{self, RadiusJewel, TreeEnv};
use crate::node::{resolve_node, Conquest, NodeCatalog, NodeStats, ReplaceCtx, ResolvedNode};
use crate::paths::{LeapJewel, LeapMap, NodePath, PathIndex, PathState, UNREACHABLE};

/// Graph plus parsed node catalog for one tree version, shared read-only by every allocation.
#[derive(Debug)]
pub struct TreeContext {
    pub graph: Arc<TreeGraph>,
    pub catalog: NodeCatalog,
}

impl TreeContext {
    /// Build the graph and parse every node of `version`.
    // @spec CAP-04#4.1, CAP-04#8
    #[allow(clippy::result_large_err)]
    pub fn new(pack: &Pack, version: &str, parser: &ModParser) -> Result<TreeContext, Diagnostic> {
        let graph = Arc::new(TreeGraph::new(pack, version)?);
        let catalog = NodeCatalog::new(Arc::clone(&graph), parser);
        Ok(TreeContext { graph, catalog })
    }
}

/// Allocation state (CAP-04 §4.2). Class / ascendancy start nodes are implied, not listed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Allocation {
    pub tree_version: String,
    pub class: String,
    pub ascendancy: Option<String>,
    pub secondary_ascendancy: Option<String>,
    /// Node hash → weapon set (0 = both, 1 / 2).
    pub nodes: BTreeMap<u32, u8>,
    pub attribute_choices: BTreeMap<u32, Attribute>,
    /// Socket hash → item id.
    pub jewels: BTreeMap<u32, u32>,
}

impl Allocation {
    /// Allocation of a BuildDoc's passive section.
    // @spec CAP-04#4.2
    pub fn from_doc(doc: &BuildDoc) -> Allocation {
        Allocation {
            tree_version: doc.tree_version.clone(),
            class: doc.character.class.clone(),
            ascendancy: doc.character.ascendancy.clone().filter(|a| !a.is_empty() && a != "None"),
            secondary_ascendancy: doc.character.secondary_ascendancy.clone().filter(|a| !a.is_empty() && a != "None"),
            nodes: doc.passives.nodes.iter().map(|(&h, n)| (h, n.weapon_set)).collect(),
            attribute_choices: doc.passives.attribute_choices.clone(),
            jewels: doc.passives.jewel_sockets.clone(),
        }
    }
}

/// Evaluation options.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeOptions {
    /// Active weapon set (1 or 2), `env.weaponSet`.
    pub weapon_set: u8,
    /// Config `ignoreJewelLimits`.
    pub ignore_jewel_limits: bool,
    /// Optional jewel-radius scale (`Some(0.7)` for PoE2 1.0 `-30%` jewel radii over a 0.5 pack).
    pub radius_scale: Option<f64>,
}

impl Default for TreeOptions {
    // @spec CAP-04#6.2
    fn default() -> Self {
        TreeOptions { weapon_set: 1, ignore_jewel_limits: false, radius_scale: None }
    }
}

/// Equipped items the tree reads (granted passives, point mods) and socketed jewels.
#[derive(Debug, Clone, Default)]
pub struct TreeItems {
    /// Items in the active item set's equipment slots, in slot order.
    pub equipped: Vec<ItemFacts>,
    /// Socket hash → jewel facts.
    pub jewels: BTreeMap<u32, ItemFacts>,
}

/// Equipment slots bound to a weapon set (`slot.weaponSet`).
// @spec CAP-04#6.2
fn slot_weapon_set(slot: &str) -> Option<u8> {
    match slot {
        "Weapon 1" | "Weapon 2" => Some(1),
        "Weapon 1 Swap" | "Weapon 2 Swap" => Some(2),
        _ => None,
    }
}

impl TreeItems {
    /// Facts of the BuildDoc's active item set and its socketed jewels.
    // @spec CAP-04#6.4, CAP-04#6.5
    pub fn from_doc(pack: &Pack, graph: &TreeGraph, parser: &ModParser, doc: &BuildDoc) -> TreeItems {
        let mut out = TreeItems::default();
        let get = |id: u32| -> Option<&Item> { doc.items.get(&id) };
        if let Some(set) = doc.active_item_set() {
            for s in &set.slots {
                if s.item_id == 0 || s.name.starts_with("Jewel ") {
                    continue;
                }
                if let Some(item) = get(s.item_id) {
                    out.equipped.push(item_facts(pack, graph, parser, item, &s.name));
                }
            }
            for s in set.slots.iter().filter(|s| s.item_id != 0) {
                if let Some(node) = s.name.strip_prefix("Jewel ").and_then(|n| n.parse::<u32>().ok()) {
                    if let Some(item) = get(s.item_id) {
                        out.jewels.entry(node).or_insert_with(|| item_facts(pack, graph, parser, item, &s.name));
                    }
                }
            }
        }
        for (&socket, &id) in &doc.passives.jewel_sockets {
            if let Some(item) = get(id) {
                out.jewels.insert(socket, item_facts(pack, graph, parser, item, &format!("Jewel {socket}")));
            }
        }
        out
    }
}

/// How a node is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeSource {
    ClassStart,
    Allocated,
    /// Item-granted notable / keystone (`Allocates X`, Megalomaniac, anoints).
    Granted,
    /// Item-granted socket (`isFreeAllocate`).
    GrantedSocket,
}

impl NodeSource {
    // @spec CAP-04#4.3
    pub fn as_str(self) -> &'static str {
        match self {
            NodeSource::ClassStart => "class_start",
            NodeSource::Allocated => "allocated",
            NodeSource::Granted => "granted",
            NodeSource::GrantedSocket => "jewel",
        }
    }
}

/// `CountAllocNodes` plus the weapon-set budget (CAP-04 §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Points {
    /// Allocated non-ascendancy nodes (PoB `used`).
    pub allocated: u32,
    /// `allocated − min(ws1, ws2)`.
    pub normal: u32,
    pub ascendancy: u32,
    pub secondary: u32,
    pub sockets: u32,
    pub ws1: u32,
    pub ws2: u32,
    /// `99 + quest points + ExtraPoints`.
    pub normal_available: u32,
    /// Weapon-set points: quest points + `PassivePointsToWeaponSetPoints`.
    pub weapon_set_available: u32,
}

/// One active jewel.
#[derive(Debug, Clone, PartialEq)]
pub struct SocketedJewel {
    pub socket: u32,
    pub facts: ItemFacts,
    /// Within its `Limited to` and valid for the slot.
    pub active: bool,
}

/// The derived, immutable effective tree (CAP-04 §4.3).
#[derive(Debug, Clone)]
pub struct EffectiveTree {
    pub ctx: Arc<TreeContext>,
    pub alloc: Allocation,
    pub options: TreeOptions,
    /// Allocation as the path engine saw it (before pruning).
    pub state: PathState,
    /// Connectivity, dependency sets and `pathDist`.
    pub paths: PathIndex,
    /// Active nodes (env.allocNodes: allocated, granted sockets, granted passives) by index.
    pub active: BTreeMap<u32, NodeSource>,
    /// Weapon set per active node.
    pub mode: BTreeMap<u32, u8>,
    /// Nodes whose effective stats differ from the tree node (switch, attribute, conquest).
    pub resolved: BTreeMap<u32, ResolvedNode>,
    /// Effective mod list per active node (and per extra radius node), PoB `node.finalModList`.
    pub node_mods: BTreeMap<u32, Vec<Mod>>,
    /// Mods produced when radius jewels finish (`runRadiusJewelFunc(rad, nil, …)`).
    pub jewel_mods: Vec<Mod>,
    pub jewels: Vec<SocketedJewel>,
    /// Fully parsed `… Passive Skills in Radius also grant <text>` lines of the active jewels.
    pub also_grant: BTreeMap<String, Vec<Mod>>,
    pub points: Points,
    pub diagnostics: Vec<Diagnostic>,
}

/// `normalisePassiveName`.
// @spec CAP-04#6.4
fn norm(name: &str) -> String {
    name.trim().to_lowercase()
}

/// `voicesSinisterSocketAliases`.
const SINISTER_ALIASES: [&str; 5] = ["voices_jewel_slot1", "voices_jewel_slot2", "voices_jewel_slot3__", "voices_jewel_slot4", "voices_jewel_slot5"];

/// `ResolveGrantedPassiveNodes`: notable map, then keystone map, then sockets by name.
// @spec CAP-04#6.4
pub fn resolve_granted(g: &TreeGraph, r: &GrantedRef) -> Vec<u32> {
    match r {
        GrantedRef::SinisterSockets(count) => SINISTER_ALIASES
            .iter()
            .take(*count as usize)
            .filter_map(|a| g.sockets.iter().copied().find(|&s| g.node(s).has(node_flags::SINISTER) && g.node(s).alias_socket.as_deref() == Some(a)))
            .collect(),
        GrantedRef::Name(name) => {
            let key = norm(name);
            if let Some(&n) = g.notable_by_name.get(&key) {
                return vec![n];
            }
            g.keystone_by_name.get(&key).copied().or_else(|| g.sockets.iter().copied().find(|&s| norm(&g.node(s).name) == key)).into_iter().collect()
        }
    }
}

/// `AllocateFromNodeRadius` records from a mod list.
// @spec CAP-04#6.4
fn leap_maps(mods: &[Mod]) -> Vec<LeapMap> {
    let mut out = Vec::new();
    for m in mods.iter().filter(|m| m.name == "AllocateFromNodeRadius") {
        if let ModValue::List(ListPayload::Custom(t)) = &m.value {
            let from = t.get("from").and_then(Lit::as_str).and_then(NodeType::parse);
            let radius = t.get("radiusIndex").and_then(Lit::as_f64).unwrap_or(1.0) as usize;
            let to = match t.get("to") {
                Some(Lit::Table(l)) => l.seq.iter().filter_map(Lit::as_str).filter_map(NodeType::parse).collect(),
                _ => Vec::new(),
            };
            if let Some(from) = from {
                out.push(LeapMap { from, radius: radius.saturating_sub(1), to });
            }
        }
    }
    out
}

/// Untagged BASE sum of `name` over mod lists (`modDB:Sum("BASE", nil, name)` for point mods).
// @spec CAP-04#6.1
fn base_sum<'a>(mods: impl Iterator<Item = &'a Mod>, name: &str) -> f64 {
    mods.filter(|m| m.name == name && m.kind == ModKind::Base && m.tags.is_empty()).filter_map(Mod::number).sum()
}

impl EffectiveTree {
    /// `effective_tree` of a BuildDoc (CAP-04 §5).
    // @spec CAP-04#5, CAP-04#4.3
    pub fn from_doc(ctx: &Arc<TreeContext>, pack: &Pack, parser: &ModParser, doc: &BuildDoc) -> EffectiveTree {
        let items = TreeItems::from_doc(pack, &ctx.graph, parser, doc);
        let ws = if doc.selection.use_second_weapon_set || doc.active_item_set().is_some_and(|s| s.use_second_weapon_set) { 2 } else { 1 };
        Self::build(ctx, parser, Allocation::from_doc(doc), &items, TreeOptions { weapon_set: ws, ..TreeOptions::default() })
    }

    /// Build the effective tree of `alloc` with `items`.
    // @spec CAP-04#5, CAP-04#4.3, CAP-04#6.1, CAP-04#6.2, CAP-04#6.4, CAP-04#6.5, CAP-04#6.6, CAP-04#7
    pub fn build(ctx: &Arc<TreeContext>, parser: &ModParser, alloc: Allocation, items: &TreeItems, options: TreeOptions) -> EffectiveTree {
        let g: &TreeGraph = &ctx.graph;
        let mut diags = Vec::new();
        if alloc.tree_version != g.version && !alloc.tree_version.is_empty() {
            diags.push(Diagnostic::warning("tree.unknown_version", CAP, &alloc.tree_version, format!("allocation is for tree {}, evaluated on {}", alloc.tree_version, g.version)));
        }

        // ---- allocation → path state (class / ascendancy starts are implied)
        let mut st = PathState::new(g);
        st.radius_scale = options.radius_scale;
        let set = |st: &mut PathState, i: u32, ws: u8| {
            let n = g.node(i);
            let forced = n.asc != 0 || matches!(n.ntype, NodeType::Keystone | NodeType::Socket) || n.has(node_flags::CONTAIN_JEWEL_SOCKET) || n.ntype.is_start();
            st.alloc[i as usize] = true;
            st.mode[i as usize] = if forced { 0 } else { ws.min(2) };
        };
        match g.class(&alloc.class) {
            Some(c) => {
                if let Some(s) = c.start {
                    set(&mut st, s, 0);
                }
            }
            None => diags.push(Diagnostic::error("tree.unknown_node", CAP, &alloc.class, format!("class {} is not in tree {}", alloc.class, g.version))),
        }
        if let Some(s) = alloc.ascendancy.as_deref().and_then(|a| g.ascendancy_start(a)) {
            set(&mut st, s, 0);
        }
        for (&h, &ws) in &alloc.nodes {
            match g.index(h) {
                Some(i) => set(&mut st, i, ws),
                None => diags.push(Diagnostic::error("tree.unknown_node", CAP, h.to_string(), format!("node {h} is not in tree {}", g.version)).at(format!("passives.nodes.{h}"))),
            }
        }

        // ---- jewels in allocated sockets, `Limited to` in socket order
        let mut jewels = Self::socket_jewels(g, &st.alloc, items, &options, &mut Vec::new());
        // Granted sockets (`CollectGrantedPassiveNodesFromItems`, sockets only) are free allocations.
        let granted_sockets = Self::granted_sockets(g, &st.alloc, items, &jewels, &options);
        for &s in &granted_sockets {
            if !st.alloc[s as usize] {
                st.alloc[s as usize] = true;
                st.free[s as usize] = true;
            }
        }
        if !granted_sockets.is_empty() {
            jewels = Self::socket_jewels(g, &st.alloc, items, &options, &mut Vec::new());
        }
        for j in jewels.iter().filter(|j| j.active) {
            if let Some(cls) = &j.facts.alternate_class_start {
                if let Some(s) = g.class(cls).and_then(|c| c.start) {
                    st.alt_start.push(s);
                }
            }
            if let (Some(r), true) = (j.facts.radius, j.facts.intuitive_leap_like || !j.facts.from_nothing.is_empty()) {
                st.leap_jewels.push(LeapJewel {
                    socket: j.socket,
                    radius: r,
                    intuitive: j.facts.intuitive_leap_like,
                    keystones: j.facts.from_nothing.iter().filter_map(|k| g.keystone_by_name.get(k).copied()).collect(),
                    active: true,
                });
            }
        }
        for i in 0..g.len() as u32 {
            if st.alloc[i as usize] && g.node(i).asc != 0 {
                st.leap_maps.extend(leap_maps(&ctx.catalog.base(i).mods));
            }
        }

        // ---- connectivity, pruning, dependency sets, pathDist
        let paths = PathIndex::build(g, &st);
        for &p in &paths.pruned {
            diags.push(
                Diagnostic::warning("tree.disconnected_node", CAP, g.hash(p).to_string(), format!("{} is not connected to the class start in its weapon set and was deallocated", g.node(p).name))
                    .at(format!("passives.nodes.{}", g.hash(p))),
            );
        }
        let alloc_now = &paths.alloc;
        let mut jdiags = Vec::new();
        let jewels = Self::socket_jewels(g, alloc_now, items, &options, &mut jdiags);
        diags.extend(jdiags);
        for &s in &g.sockets {
            let n = g.node(s);
            if alloc_now[s as usize] && n.ntype == NodeType::Socket && !jewels.iter().any(|j| j.socket == s) {
                diags.push(Diagnostic::info("tree.jewel_socket_empty", CAP, n.hash.to_string(), "allocated jewel socket holds no jewel").at(format!("passives.jewel_sockets.{}", n.hash)));
            }
        }

        // ---- timeless conquest (last socket in hash order wins, as PoB overwrites `conqueredBy`)
        let conquest = Self::conquest_map(g, &jewels, options.radius_scale);

        // ---- node replacement in PoB order for every node
        let cx = ReplaceCtx { class: &alloc.class, ascendancy: alloc.ascendancy.as_deref() };
        let mut resolved = BTreeMap::new();
        for i in 0..g.len() as u32 {
            let n = g.node(i);
            let attr = alloc.attribute_choices.get(&n.hash).map(|a| a.name());
            if !(n.has(node_flags::SWITCHABLE) || attr.is_some() || conquest.contains_key(&i)) {
                continue;
            }
            if let Some(r) = resolve_node(&ctx.catalog, parser, cx, i, alloc_now[i as usize], attr, conquest.get(&i), &mut diags) {
                resolved.insert(i, r);
            }
        }
        for i in 0..g.len() as u32 {
            let n = g.node(i);
            if alloc_now[i as usize] && n.is_attribute && !alloc.attribute_choices.contains_key(&n.hash) {
                diags.push(Diagnostic::info("tree.attribute_choice_missing", CAP, n.hash.to_string(), "attribute node has no chosen attribute; base stats used").at(format!("passives.attribute_choices.{}", n.hash)));
            }
        }

        // ---- active nodes: allocated (starts included), granted sockets, granted passives
        let mut active: BTreeMap<u32, NodeSource> = BTreeMap::new();
        let mut mode = BTreeMap::new();
        for i in 0..g.len() as u32 {
            if alloc_now[i as usize] {
                let src = if st.free[i as usize] {
                    NodeSource::GrantedSocket
                } else if g.node(i).ntype.is_start() {
                    NodeSource::ClassStart
                } else {
                    NodeSource::Allocated
                };
                active.insert(i, src);
                mode.insert(i, paths.mode[i as usize]);
            }
        }
        let granted_items = items.equipped.iter().filter(|f| slot_weapon_set(&f.slot).is_none_or(|w| w == options.weapon_set) && f.slot != "Ring 3");
        let granted_jewels = jewels.iter().filter(|j| j.active).map(|j| &j.facts);
        for f in granted_items.chain(granted_jewels) {
            for r in &f.granted {
                let ids = resolve_granted(g, r);
                if ids.is_empty() {
                    if let GrantedRef::Name(name) = r {
                        diags.push(Diagnostic::warning("tree.unknown_granted_passive", CAP, name, format!("{} grants unknown passive {name}", f.slot)).at(f.slot.clone()));
                    }
                }
                for i in ids {
                    active.entry(i).or_insert(NodeSource::Granted);
                    mode.entry(i).or_insert(0);
                }
            }
        }

        // ---- points
        let mut points = Points::default();
        for (&i, &src) in &active {
            if src != NodeSource::Allocated {
                continue;
            }
            let n = g.node(i);
            if n.has(node_flags::FREE_ALLOCATE) {
                continue;
            }
            if n.asc != 0 {
                if !n.has(node_flags::MULTIPLE_CHOICE_OPTION) {
                    if alloc.secondary_ascendancy.as_deref() == g.ascendancy_name(i) {
                        points.secondary += 1;
                    } else {
                        points.ascendancy += 1;
                    }
                }
            } else {
                points.allocated += 1;
            }
            if n.ntype == NodeType::Socket {
                points.sockets += 1;
            }
            match paths.mode[i as usize] {
                1 => points.ws1 += 1,
                2 => points.ws2 += 1,
                _ => {}
            }
        }
        points.normal = points.allocated - points.ws1.min(points.ws2);

        let mut tree = EffectiveTree {
            ctx: Arc::clone(ctx),
            alloc,
            options,
            state: st,
            paths,
            active,
            mode,
            resolved,
            node_mods: BTreeMap::new(),
            jewel_mods: Vec::new(),
            also_grant: BTreeMap::new(),
            jewels,
            points,
            diagnostics: Vec::new(),
        };
        for j in tree.jewels.iter().filter(|j| j.active) {
            for f in &j.facts.funcs {
                match &f.func {
                    RadiusFunc::AlsoGrant { text, .. } => {
                        let r = parser.parse(text);
                        if r.extra.is_none() && !r.mods.is_empty() {
                            tree.also_grant.insert(text.clone(), r.mods.clone());
                        }
                    }
                    RadiusFunc::Unmodelled => diags.push(
                        Diagnostic::warning("tree.jewel_func_unmodelled", CAP, ctx.graph.hash(j.socket).to_string(), format!("jewel radius function \"{}\" has no native implementation", f.rule))
                            .at(format!("passives.jewel_sockets.{}", ctx.graph.hash(j.socket))),
                    ),
                    _ => {}
                }
            }
        }

        // ---- effective node mods (buildModListForNodeList, finishJewels)
        let (node_mods, jewel_mods) = tree.build_mod_lists(false);
        tree.node_mods = node_mods;
        tree.jewel_mods = jewel_mods;

        // ---- point budget warnings (EstimatePlayerProgress)
        let all_mods = tree.node_mods.values().flatten().chain(tree.jewel_mods.iter()).chain(items.equipped.iter().flat_map(|f| f.mods.iter()));
        let extra = base_sum(all_mods.clone(), "ExtraPoints");
        let to_ws = base_sum(all_mods, "PassivePointsToWeaponSetPoints");
        let quest = g.quest_points;
        let p = &mut tree.points;
        p.normal_available = (99.0 + quest + extra).max(0.0) as u32;
        p.weapon_set_available = (quest + to_ws).max(0.0) as u32;
        if p.normal > p.normal_available {
            diags.push(Diagnostic::warning("tree.too_many_points", CAP, "normal", format!("{} passive points allocated, {} available", p.normal, p.normal_available)));
        }
        if p.ascendancy > 8 {
            diags.push(Diagnostic::warning("tree.too_many_points", CAP, "ascendancy", format!("{} ascendancy points allocated, 8 available", p.ascendancy)));
        }
        if p.secondary > 8 {
            diags.push(Diagnostic::warning("tree.too_many_points", CAP, "secondary", format!("{} secondary ascendancy points allocated, 8 available", p.secondary)));
        }
        let mut ws_over = false;
        for (set, used) in [(1, p.ws1), (2, p.ws2)] {
            if used > p.weapon_set_available {
                ws_over = true;
                diags.push(Diagnostic::warning("tree.too_many_points", CAP, format!("ws{set}"), format!("allocated {} too many weapon set {set} passives", used - p.weapon_set_available)));
            }
        }
        if !ws_over && p.ws1 != p.ws2 {
            let (fewer, diff) = if p.ws1 < p.ws2 { (1, p.ws2 - p.ws1) } else { (2, p.ws1 - p.ws2) };
            diags.push(
                Diagnostic::warning("tree.weapon_set_imbalance", CAP, format!("ws{fewer}"), format!("You have {diff} Weapon set {fewer} passives available (ws1 {}, ws2 {})", p.ws1, p.ws2)),
            );
        }
        tree.diagnostics = diags;
        tree
    }

    /// Timeless conquest per node: the last active timeless jewel (socket-hash order) whose radius
    /// holds it wins, as PoB overwrites `conqueredBy`.
    // @spec CAP-04#6.6
    fn conquest_map(g: &TreeGraph, jewels: &[SocketedJewel], radius_scale: Option<f64>) -> BTreeMap<u32, Conquest> {
        let mut conquest: BTreeMap<u32, Conquest> = BTreeMap::new();
        for j in jewels.iter().filter(|j| j.active) {
            let (Some(c), Some(r)) = (&j.facts.conquered_by, j.facts.radius) else { continue };
            for &i in g.in_radius_scaled(j.socket, r, radius_scale).iter() {
                let n = g.node(i);
                if n.ntype != NodeType::ClassStart && n.ntype != NodeType::Socket && n.asc == 0 {
                    conquest.insert(i, Conquest { socket: j.socket, ctype: c.ctype.clone(), id: c.id });
                }
            }
        }
        conquest
    }

    /// What-if copy of this tree with the active node set edited exactly like PoB's
    /// `calcs.initEnv` overrides (`CalcSetup.lua` `override.addNodes` / `removeNodes`): nodes are
    /// added to / removed from `env.allocNodes` as given — no pathing, no BFS, no pruning — and
    /// only the effective mod lists are rebuilt (`buildModListForNodeList`). Every argument is a
    /// node hash; `attr_edits` switch attribute nodes, `granted_add` adds item-granted passives.
    /// Paths, points, jewels and diagnostics stay those of the base allocation; unknown hashes are
    /// ignored.
    // @spec CAP-04#6.2, CAP-04#6.3, CAP-09#6.2
    pub fn with_edited_nodes(&self, parser: &ModParser, add: &[u32], remove: &[u32], attr_edits: &[(u32, Attribute)], granted_add: &[u32]) -> EffectiveTree {
        self.with_edited_nodes_modes(parser, add, &[], remove, attr_edits, granted_add)
    }

    /// [`Self::with_edited_nodes`] with weapon-set bound additions (`(hash, mode)`): removals
    /// clear active state and mode first, then `add` (mode 0) and `add_mode` (mode `0..=2`)
    /// activate nodes with their requested mode.
    // @spec CAP-04#6.2, CAP-04#6.3, CAP-09#6.2
    pub fn with_edited_nodes_modes(&self, parser: &ModParser, add: &[u32], add_mode: &[(u32, u8)], remove: &[u32], attr_edits: &[(u32, Attribute)], granted_add: &[u32]) -> EffectiveTree {
        let g = &self.ctx.graph;
        let mut t = self.clone();
        for i in remove.iter().filter_map(|&h| g.index(h)) {
            t.active.remove(&i);
            t.mode.remove(&i);
        }
        for i in add.iter().filter_map(|&h| g.index(h)) {
            t.active.entry(i).or_insert(NodeSource::Allocated);
            t.mode.entry(i).or_insert(0);
        }
        for &(h, mode) in add_mode {
            if let Some(i) = g.index(h) {
                t.active.entry(i).or_insert(NodeSource::Allocated);
                t.mode.entry(i).or_insert(mode.min(2));
            }
        }
        for i in granted_add.iter().filter_map(|&h| g.index(h)) {
            t.active.entry(i).or_insert(NodeSource::Granted);
            t.mode.entry(i).or_insert(0);
        }
        if !attr_edits.is_empty() {
            let conquest = Self::conquest_map(g, &t.jewels, t.options.radius_scale);
            let mut diags = Vec::new();
            for &(h, a) in attr_edits {
                let Some(i) = g.index(h).filter(|&i| g.node(i).is_attribute) else { continue };
                t.alloc.attribute_choices.insert(h, a);
                let cx = ReplaceCtx { class: &t.alloc.class, ascendancy: t.alloc.ascendancy.as_deref() };
                match resolve_node(&t.ctx.catalog, parser, cx, i, self.paths.alloc[i as usize], Some(a.name()), conquest.get(&i), &mut diags) {
                    Some(r) => t.resolved.insert(i, r),
                    None => t.resolved.remove(&i),
                };
            }
        }
        let (node_mods, jewel_mods) = t.build_mod_lists(false);
        t.node_mods = node_mods;
        t.jewel_mods = jewel_mods;
        t
    }

    /// Total `NonUniqueTimeLostJewelRadius` INC across active passives (e.g. Baryanic Leylines, PoB2 #1804).
    // @spec CAP-04#6.5
    pub fn time_lost_radius_increase(&self) -> f64 {
        let mut total = 0.0;
        for &idx in self.active.keys() {
            for m in self.raw_mods(idx) {
                if m.name == "NonUniqueTimeLostJewelRadius" && m.kind == ModKind::Inc && m.tags.is_empty() {
                    total += m.number().unwrap_or(0.0);
                }
            }
        }
        total
    }

    /// Effective 0-based `graph.radii` index of a jewel in this tree, applying non-unique
    /// Time-Lost Jewel radius upgrades (PoB2 #1804 / Baryanic Leylines).
    // @spec CAP-04#6.5
    pub fn effective_jewel_radius(&self, facts: &ItemFacts) -> Option<usize> {
        let base = facts.radius?;
        if facts.sub_type.as_deref() == Some("Radius") && !matches!(facts.rarity, Rarity::Unique | Rarity::Relic) {
            let upgraded = resolve_time_lost_radius_index(base, self.time_lost_radius_increase());
            if upgraded < self.ctx.graph.radii.len() {
                return Some(upgraded);
            }
        }
        Some(base)
    }

    /// Socket indices of the active radius jewels whose radius holds node `idx` (the jewels whose
    /// functions can rewrite that node's mods), in socket order.
    // @spec CAP-04#6.5
    pub fn affecting_radius_jewels(&self, idx: u32) -> Vec<u32> {
        let g = &self.ctx.graph;
        self.jewels
            .iter()
            .filter(|j| j.active && !g.node(j.socket).has(node_flags::SINISTER))
            .filter(|j| self.effective_jewel_radius(&j.facts).is_some_and(|r| g.is_in_radius_scaled(j.socket, r, idx, self.options.radius_scale)))
            .map(|j| j.socket)
            .collect()
    }

    /// `incSmallPassiveSkill` of the active node set (`SmallPassiveSkillEffect` INC over raw mods).
    // @spec CAP-04#6.2
    pub fn small_passive_inc(&self) -> f64 {
        modlist::small_passive_inc(self)
    }

    /// The effective mod list (`node.finalModList`) node `idx` would have if it were active
    /// (`active`) in weapon set `mode` — what [`Self::with_edited_nodes`] would build for it —
    /// or `None` when a radius jewel covers it or it is a keystone (those lists depend on more
    /// than the node). `inc_small` is [`Self::small_passive_inc`] of the edited node set.
    // @spec CAP-04#6.2, CAP-09#6.2
    pub fn isolated_node_mods(&self, idx: u32, active: bool, mode: u8, inc_small: f64) -> Option<Vec<Mod>> {
        if self.ctx.graph.node(idx).ntype == NodeType::Keystone || !self.affecting_radius_jewels(idx).is_empty() {
            return None;
        }
        Some(modlist::isolated_node_mods(self, idx, active, mode, inc_small))
    }

    /// [`Self::affecting_radius_jewels`] for every node index (cache-key input for what-if sweeps).
    // @spec CAP-04#6.5
    pub fn radius_jewel_coverage(&self) -> Vec<Vec<u32>> {
        let g = &self.ctx.graph;
        let mut out = vec![Vec::new(); g.len()];
        for j in self.jewels.iter().filter(|j| j.active && !g.node(j.socket).has(node_flags::SINISTER)) {
            let Some(r) = self.effective_jewel_radius(&j.facts) else { continue };
            for &i in g.in_radius_scaled(j.socket, r, self.options.radius_scale).iter() {
                let row: &mut Vec<u32> = &mut out[i as usize];
                if row.last() != Some(&j.socket) {
                    row.push(j.socket);
                }
            }
        }
        out
    }

    /// Jewels of allocated sockets in socket-hash order (`orderedSlots`), with `Limited to`.
    // @spec CAP-04#6.5
    fn socket_jewels(g: &TreeGraph, alloc: &[bool], items: &TreeItems, opts: &TreeOptions, diags: &mut Vec<Diagnostic>) -> Vec<SocketedJewel> {
        let mut limits: BTreeMap<String, u32> = BTreeMap::new();
        let mut out = Vec::new();
        for (&socket, facts) in &items.jewels {
            let Some(i) = g.index(socket) else {
                diags.push(Diagnostic::error("tree.unknown_node", CAP, socket.to_string(), format!("jewel socket {socket} is not in tree {}", g.version)).at(format!("passives.jewel_sockets.{socket}")));
                continue;
            };
            if !alloc[i as usize] {
                continue;
            }
            let mut active = facts.is_jewel;
            if let (true, Some(limit)) = (active && !opts.ignore_jewel_limits, facts.limit) {
                let key = facts.limit_key();
                let used = limits.entry(key.clone()).or_insert(0);
                if *used >= limit {
                    active = false;
                    diags.push(Diagnostic::warning("tree.jewel_limit_exceeded", CAP, socket.to_string(), format!("{key} is limited to {limit}; the jewel in socket {socket} is disabled")).at(format!("passives.jewel_sockets.{socket}")));
                } else {
                    *used += 1;
                }
            }
            out.push(SocketedJewel { socket: i, facts: facts.clone(), active });
        }
        out
    }

    /// Item-granted socket nodes (`CollectGrantedPassiveNodesFromItems` only grants sockets).
    // @spec CAP-04#6.4
    fn granted_sockets(g: &TreeGraph, alloc: &[bool], items: &TreeItems, jewels: &[SocketedJewel], opts: &TreeOptions) -> Vec<u32> {
        let mut out = Vec::new();
        let eq = items.equipped.iter().filter(|f| slot_weapon_set(&f.slot).is_none_or(|w| w == opts.weapon_set));
        for f in eq.chain(jewels.iter().filter(|j| j.active && alloc[j.socket as usize]).map(|j| &j.facts)) {
            for r in &f.granted {
                out.extend(resolve_granted(g, r).into_iter().filter(|&i| g.node(i).ntype == NodeType::Socket));
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Stat block of a node after replacement.
    // @spec CAP-04#4.3, CAP-04#6.3
    pub fn stats(&self, idx: u32) -> &NodeStats {
        self.resolved.get(&idx).map_or_else(|| self.ctx.catalog.base(idx), |r| &r.stats)
    }

    /// Effective name (`node.dn`) of a node.
    // @spec CAP-04#4.3
    pub fn name(&self, idx: u32) -> &str {
        self.resolved.get(&idx).map_or(self.ctx.graph.node(idx).name.as_str(), |r| r.name.as_str())
    }

    /// The node's raw mod list (`node.modList`) after replacement.
    // @spec CAP-04#4.3, CAP-04#10.2
    pub fn raw_mods(&self, idx: u32) -> &[Mod] {
        &self.stats(idx).mods
    }

    /// `node.keystoneMod` of a keystone.
    // @spec CAP-04#4.3
    pub fn keystone_mod(&self, idx: u32) -> Option<Mod> {
        let g = &self.ctx.graph;
        if g.node(idx).ntype != NodeType::Keystone {
            return None;
        }
        Some(self.resolved.get(&idx).and_then(|r| r.keystone_mod.clone()).unwrap_or_else(|| crate::node::keystone_mod(&g.node(idx).name, &g.hash(idx).to_string())))
    }

    /// Environment of the radius jewels for the mod-list port.
    // @spec CAP-04#6.5
    fn env(&self) -> TreeEnv<'_> {
        let g = &self.ctx.graph;
        let mut mults: BTreeMap<String, f64> = BTreeMap::new();
        for j in self.jewels.iter().filter(|j| j.active) {
            for (rarity, pct) in &j.facts.corrupted_inc_effect {
                mults.insert(format!("Corrupted{rarity}JewelEffect"), pct / 100.0);
            }
        }
        let mut rads = Vec::new();
        for j in self.jewels.iter().filter(|j| j.active) {
            let node = g.node(j.socket);
            let Some(r) = self.effective_jewel_radius(&j.facts) else { continue };
            if node.has(node_flags::SINISTER) {
                continue;
            }
            let effect = if j.facts.is_jewel && j.facts.corrupted && !node.has(node_flags::CONTAIN_JEWEL_SOCKET) && j.facts.sub_type.as_deref() != Some("Charm") {
                mults.get(&format!("Corrupted{}JewelEffect", rarity_word(j.facts.rarity))).copied().unwrap_or(0.0)
            } else {
                0.0
            };
            let scale = if effect != 0.0 { Some(1.0 + effect) } else { None };
            let funcs = if j.facts.funcs.is_empty() { vec![None] } else { j.facts.funcs.iter().map(Some).collect() };
            for f in funcs {
                rads.push(RadiusJewel { socket: j.socket, facts: &j.facts, func: f, nodes: g.in_radius_scaled(j.socket, r, self.options.radius_scale), effect_scale: scale });
            }
        }
        TreeEnv { tree: self, rads, weapon_set: self.options.weapon_set }
    }

    /// `buildModListForNodeList(env, allocNodes, true, includeKeystoneMods)`: per-node final lists
    /// (allocated, granted and extra radius nodes) and the jewel-finish mods.
    // @spec CAP-04#6.2, CAP-04#6.5
    fn build_mod_lists(&self, include_keystone_mods: bool) -> (BTreeMap<u32, Vec<Mod>>, Vec<Mod>) {
        let env = self.env();
        modlist::build_mod_list_for_node_list(&env, include_keystone_mods)
    }

    /// The combined tree mod list pob2-calc consumes (`buildModListForNodeList(env, allocNodes,
    /// true, includeKeystoneMods)`): every active node's final list in hash order, then the
    /// radius-jewel finish mods.
    // @spec CAP-04#6.2, CAP-04#6.5, CAP-04#4.3
    pub fn mod_list(&self, include_keystone_mods: bool) -> Vec<Mod> {
        let (nodes, jewel) = if include_keystone_mods { self.build_mod_lists(true) } else { (self.node_mods.clone(), self.jewel_mods.clone()) };
        let mut out = Vec::new();
        for (i, m) in nodes {
            if self.active.contains_key(&i) {
                out.extend(m);
            }
        }
        out.extend(jewel);
        out
    }

    /// Effective mods of one node (`node.finalModList`), `None` for nodes outside the env.
    // @spec CAP-04#4.3, CAP-04#6.5
    pub fn effective_mods(&self, idx: u32) -> Option<&[Mod]> {
        self.node_mods.get(&idx).map(Vec::as_slice)
    }

    /// `true` for an active node.
    // @spec CAP-04#4.3
    pub fn is_active(&self, idx: u32) -> bool {
        self.active.contains_key(&idx)
    }

    /// `true` for a node allocated in the passive spec (granted notables are not).
    // @spec CAP-04#6.1
    pub fn is_allocated(&self, idx: u32) -> bool {
        self.paths.alloc[idx as usize]
    }

    /// `true` for an item-granted passive (never a sweep candidate).
    // @spec CAP-04#6.4
    pub fn is_granted(&self, idx: u32) -> bool {
        self.active.get(&idx) == Some(&NodeSource::Granted)
    }

    /// Item-granted passives in hash order.
    // @spec CAP-04#6.4
    pub fn granted(&self) -> Vec<u32> {
        self.active.iter().filter(|(_, &s)| s == NodeSource::Granted).map(|(&i, _)| i).collect()
    }

    /// Allocated non-start nodes in hash order (PoB `allocNodes` minus starts).
    // @spec CAP-04#6.1
    pub fn allocated(&self) -> Vec<u32> {
        self.active.iter().filter(|(_, &s)| s == NodeSource::Allocated).map(|(&i, _)| i).collect()
    }

    /// PoB `pathDist` of an unallocated node (`None` when unreachable).
    // @spec CAP-04#5, CAP-04#6.7
    pub fn path_dist(&self, idx: u32) -> Option<u16> {
        let d = self.paths.dist[idx as usize];
        (d < UNREACHABLE).then_some(d)
    }

    /// Sweep candidates: reachable unallocated nodes with mods that are not item-granted.
    // @spec CAP-04#6.4, CAP-04#5
    pub fn sweep_candidates(&self) -> Vec<u32> {
        (0..self.ctx.graph.len() as u32).filter(|&i| !self.is_allocated(i) && self.path_dist(i).is_some() && self.stats(i).has_mod_key && !self.is_granted(i)).collect()
    }

    /// `path_to(target, mode)` (CAP-04 §5).
    // @spec CAP-04#5, CAP-04#6.2, CAP-04#6.7
    pub fn path_to(&self, target: u32, mode: u8) -> Option<NodePath> {
        self.paths.path_to(&self.ctx.graph, target, mode)
    }

    /// `orphans_if_removed(node)`: the node's dependency set (itself included).
    // @spec CAP-04#5, CAP-04#6.7
    pub fn orphans_if_removed(&self, idx: u32) -> &[u32] {
        self.paths.depends(idx)
    }

    /// `allocate(nodes, mode)`: allocate each target with its path (`AllocNode`), path attribute
    /// nodes defaulting to `attribute` (PoB: Strength). Unreachable targets are reported.
    // @spec CAP-04#5, CAP-04#6.2, CAP-04#6.3
    pub fn allocate(&self, targets: &[u32], mode: u8, attribute: Attribute) -> (Allocation, Vec<Diagnostic>) {
        let g = &self.ctx.graph;
        let mut out = self.alloc.clone();
        let mut diags = Vec::new();
        for &t in targets {
            let Some(i) = g.index(t) else {
                diags.push(Diagnostic::error("tree.unknown_node", CAP, t.to_string(), format!("node {t} is not in tree {}", g.version)));
                continue;
            };
            let leap = self.paths.leap.contains_key(&i);
            let nodes = if leap {
                vec![i]
            } else {
                match self.path_to(i, mode) {
                    Some(p) => p.nodes,
                    None => {
                        diags.push(Diagnostic::warning("tree.disconnected_node", CAP, t.to_string(), format!("no path to {} in weapon set {mode}", g.node(i).name)));
                        continue;
                    }
                }
            };
            for p in nodes {
                let n = g.node(p);
                out.nodes.insert(n.hash, mode);
                if n.is_attribute {
                    out.attribute_choices.entry(n.hash).or_insert(attribute);
                }
            }
        }
        (out, diags)
    }

    /// `deallocate(nodes)` (`DeallocNode`): each node and everything that depends on it; attribute
    /// choices of removed nodes are reset.
    // @spec CAP-04#5, CAP-04#7
    pub fn deallocate(&self, targets: &[u32]) -> (Allocation, Vec<Diagnostic>) {
        let g = &self.ctx.graph;
        let mut out = self.alloc.clone();
        let mut diags = Vec::new();
        for &t in targets {
            let Some(i) = g.index(t).filter(|&i| self.is_allocated(i)) else {
                diags.push(Diagnostic::warning("tree.unknown_node", CAP, t.to_string(), format!("node {t} is not allocated")));
                continue;
            };
            for &d in self.orphans_if_removed(i) {
                let h = g.hash(d);
                out.nodes.remove(&h);
                out.attribute_choices.remove(&h);
            }
        }
        (out, diags)
    }

    /// `switch_attribute(node, Str|Dex|Int)` (`SwitchAttributeNode`).
    // @spec CAP-04#5, CAP-04#6.3
    pub fn switch_attribute(&self, node: u32, attribute: Attribute) -> (Allocation, Vec<Diagnostic>) {
        let mut out = self.alloc.clone();
        match self.ctx.graph.by_hash(node) {
            Some(n) if n.is_attribute => {
                out.attribute_choices.insert(node, attribute);
                (out, Vec::new())
            }
            _ => (out, vec![Diagnostic::warning("tree.unknown_node", CAP, node.to_string(), format!("node {node} is not an attribute node"))]),
        }
    }

    /// Diagnostics of codes in `codes`.
    // @spec CAP-04#8
    pub fn diagnostics_of(&self, code: &str) -> Vec<&Diagnostic> {
        self.diagnostics.iter().filter(|d| d.code == code).collect()
    }

    /// Active node hashes.
    // @spec CAP-04#4.3
    pub fn active_hashes(&self) -> BTreeSet<u32> {
        self.active.keys().map(|&i| self.ctx.graph.hash(i)).collect()
    }
}

/// `item.rarity:gsub("(%a)(%u*)", capitaliseWord)`: `UNIQUE` → `Unique`.
// @spec CAP-04#6.5
fn rarity_word(r: pob2_model::Rarity) -> String {
    let s = r.as_str();
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        out.push(if i == 0 { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() });
    }
    out
}
