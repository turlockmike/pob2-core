//! PoB `modKey` formatting, Patch-0002 deduplication cache keys, sharding, and candidate
//! selection for Node Power and Power Report sweeps (CAP-09 §7.1, §7.2, §8).

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::model::node_flags;
use pob2_data::Diagnostic;
use pob2_mods::{ListPayload, Lit, LitTable, Mod, ModValue, Tag};
use pob2_tree::EffectiveTree;

use super::node_power::set_edit;
use super::{AscendancyFilter, NodePowerFilters, SweepSpec};
use crate::snapshot::{BaseSnapshot, TreeEdit};
use crate::CAP09;

/// The oracle's `pathDist` for an unreachable node.
const UNREACHABLE_DIST: u32 = 1000;

// ---- modKey / cache key -----------------------------------------------------------------------

/// Lua `tostring(number)` (`%.14g`).
// @spec CAP-09#7.2
pub(super) fn lua_num(v: f64) -> String {
    if v.is_finite() && v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{:.13e}", v);
    match s.split_once('e') {
        Some((m, e)) => {
            let exp: i32 = e.parse().unwrap_or(0);
            if (-5..14).contains(&exp) {
                let digits = (13 - exp).max(0) as usize;
                let f = format!("{:.*}", digits, v);
                if f.contains('.') {
                    f.trim_end_matches('0').trim_end_matches('.').to_string()
                } else {
                    f
                }
            } else {
                let m = m.trim_end_matches('0').trim_end_matches('.');
                format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
            }
        }
        None => s,
    }
}

/// Lua `tostring` of a scalar literal (tables fall back to [`fmt_lit`]).
// @spec CAP-09#7.2
fn lit_scalar(l: &Lit) -> String {
    match l {
        Lit::Nil => "nil".into(),
        Lit::Bool(b) => b.to_string(),
        Lit::Num(n) => lua_num(*n),
        Lit::Str(s) => s.clone(),
        Lit::Table(_) => fmt_lit(l),
    }
}

/// A Lua table key: array indices sort before string keys (`paramNameSort`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LuaKey {
    Index(usize),
    Name(String),
}

impl LuaKey {
    // @spec CAP-09#7.2
    fn render(&self) -> String {
        match self {
            LuaKey::Index(i) => i.to_string(),
            LuaKey::Name(n) => n.clone(),
        }
    }
}

/// The `(key, value)` pairs of a table, `type` first, then indices ascending, then names
/// ascending (the `formatValue` / `formatTag` parameter order).
// @spec CAP-09#7.2
fn table_entries(t: &LitTable) -> Vec<(LuaKey, &Lit)> {
    let mut e: Vec<(LuaKey, &Lit)> = t.seq.iter().enumerate().filter(|(_, v)| !v.is_nil()).map(|(i, v)| (LuaKey::Index(i + 1), v)).collect();
    e.extend(t.map.iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| (LuaKey::Name(k.clone()), v)));
    e.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(p) = e.iter().position(|(k, _)| *k == LuaKey::Name("type".into())) {
        let ty = e.remove(p);
        e.insert(0, ty);
    }
    e
}

/// `modLib.formatValue` of a literal: scalars via `tostring`; tables as `{k=v/…}` with a `mod`
/// field rendered `mod=[formatMod]`.
// @spec CAP-09#7.2
fn fmt_lit(l: &Lit) -> String {
    let Lit::Table(t) = l else { return lit_scalar(l) };
    let parts: Vec<String> = table_entries(t)
        .into_iter()
        .map(|(k, v)| match (&k, v) {
            (LuaKey::Name(n), Lit::Table(m)) if n == "mod" => format!("mod=[{}]", format_lit_mod(m)),
            _ => format!("{}={}", k.render(), fmt_lit(v)),
        })
        .collect();
    format!("{{{}}}", parts.join("/"))
}

/// `modLib.formatMod` of a mod still held as a Lua table (`value`, `name`, `type`, `flags`,
/// `keywordFlags`, tags in the array part).
// @spec CAP-09#7.2
fn format_lit_mod(t: &LitTable) -> String {
    let field = |k: &str| t.get(k).map(lit_scalar).unwrap_or_else(|| "nil".into());
    let bits = |k: &str| match t.get(k) {
        Some(Lit::Num(n)) => *n as u64,
        _ => 0,
    };
    let value = t.get("value").map_or_else(|| "nil".into(), fmt_lit);
    let tags: Vec<String> = t.seq.iter().filter_map(|v| if let Lit::Table(tag) = v { Some(fmt_tag_table(tag)) } else { None }).collect();
    let tags = if tags.is_empty() { "-".to_string() } else { tags.join(",") };
    format!("{value} = {}|{}|{}|{}|{tags}", field("name"), field("type"), fmt_flags(bits("flags"), &MOD_FLAG_NAMES), fmt_flags(bits("keywordFlags"), &KEYWORD_FLAG_NAMES))
}

/// A `formatTag` parameter value: tables become `{…}` — an array of tables via `formatTags`,
/// an array of scalars comma-joined, otherwise the table formatted as a tag.
// @spec CAP-09#7.2
fn fmt_tag_param(v: &Lit) -> String {
    let Lit::Table(t) = v else { return lit_scalar(v) };
    let inner = match t.seq.first() {
        Some(Lit::Table(_)) => t.seq.iter().map(|e| if let Lit::Table(x) = e { fmt_tag_table(x) } else { lit_scalar(e) }).collect::<Vec<_>>().join(","),
        Some(_) => t.seq.iter().map(lit_scalar).collect::<Vec<_>>().join(","),
        None => fmt_tag_table(t),
    };
    format!("{{{inner}}}")
}

/// `modLib.formatTag` of a tag held as a Lua table.
// @spec CAP-09#7.2
fn fmt_tag_table(t: &LitTable) -> String {
    table_entries(t).into_iter().map(|(k, v)| format!("{}={}", k.render(), fmt_tag_param(v))).collect::<Vec<_>>().join("/")
}

/// `modLib.formatTag`: `type=<kind>` then the parameters by key.
// @spec CAP-09#7.2
fn fmt_tag(t: &Tag) -> String {
    let mut parts = Vec::new();
    if let Some(k) = &t.kind {
        parts.push(format!("type={}", k.as_str()));
    }
    parts.extend(t.params.iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| format!("{k}={}", fmt_tag_param(v))));
    parts.join("/")
}

/// `modLib.formatValue` of a mod value (nested mods formatted without their source).
// @spec CAP-09#7.2
fn fmt_value(v: &ModValue) -> String {
    match v {
        ModValue::Nil => "nil".into(),
        ModValue::Number(n) => lua_num(*n),
        ModValue::Bool(b) => b.to_string(),
        ModValue::Str(s) => s.clone(),
        ModValue::List(ListPayload::Wrapped { inner, fields }) => {
            let mut parts: Vec<(LuaKey, String)> = vec![(LuaKey::Name("mod".into()), format!("mod=[{}]", format_mod(inner)))];
            parts.extend(fields.iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| (LuaKey::Name(k.clone()), format!("{k}={}", fmt_lit(v)))));
            parts.sort_by(|a, b| a.0.cmp(&b.0));
            if let Some(p) = parts.iter().position(|(k, _)| *k == LuaKey::Name("type".into())) {
                let ty = parts.remove(p);
                parts.insert(0, ty);
            }
            format!("{{{}}}", parts.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join("/"))
        }
        ModValue::List(ListPayload::JewelFunc { func_type, rule, caps }) => format!("{{func={func_type}:{rule}:{}}}", caps.join(",")),
        ModValue::List(ListPayload::Custom(t)) => fmt_lit(&Lit::Table(t.clone())),
    }
}

/// PoB `ModFlag` (`Data/Global.lua`), name → bit set.
const MOD_FLAG_NAMES: [(&str, u64); 33] = [
    ("Attack", 0x1),
    ("Spell", 0x2),
    ("Hit", 0x4),
    ("Dot", 0x8),
    ("Cast", 0x10),
    ("Thorns", 0x20),
    ("Melee", 0x100),
    ("Area", 0x200),
    ("Projectile", 0x400),
    ("SourceMask", 0x600),
    ("Ailment", 0x800),
    ("MeleeHit", 0x1000),
    ("Weapon", 0x2000),
    ("Axe", 0x1_0000),
    ("Bow", 0x2_0000),
    ("Claw", 0x4_0000),
    ("Dagger", 0x8_0000),
    ("Mace", 0x10_0000),
    ("Staff", 0x20_0000),
    ("Sword", 0x40_0000),
    ("Wand", 0x80_0000),
    ("Unarmed", 0x100_0000),
    ("Fishing", 0x200_0000),
    ("Crossbow", 0x400_0000),
    ("Flail", 0x800_0000),
    ("Spear", 0x1000_0000),
    ("Warstaff", 0x2000_0000),
    ("Talisman", 0x4000_0000),
    ("WeaponMelee", 0x1_0000_0000),
    ("WeaponRanged", 0x2_0000_0000),
    ("Weapon1H", 0x4_0000_0000),
    ("Weapon2H", 0x8_0000_0000),
    ("WeaponMask", 0xF_5FFF_0000),
];

/// PoB `KeywordFlag` (`Data/Global.lua`), name → bit set.
const KEYWORD_FLAG_NAMES: [(&str, u64); 30] = [
    ("Aura", 0x1),
    ("Curse", 0x2),
    ("Warcry", 0x4),
    ("Movement", 0x8),
    ("Physical", 0x10),
    ("Fire", 0x20),
    ("Cold", 0x40),
    ("Lightning", 0x80),
    ("Chaos", 0x100),
    ("Vaal", 0x200),
    ("Bow", 0x400),
    ("Arrow", 0x800),
    ("Trap", 0x1000),
    ("Mine", 0x2000),
    ("Totem", 0x4000),
    ("Minion", 0x8000),
    ("Attack", 0x1_0000),
    ("Spell", 0x2_0000),
    ("Hit", 0x4_0000),
    ("Ailment", 0x8_0000),
    ("Brand", 0x10_0000),
    ("Poison", 0x20_0000),
    ("Bleed", 0x40_0000),
    ("Ignite", 0x80_0000),
    ("PhysicalDot", 0x100_0000),
    ("LightningDot", 0x200_0000),
    ("ColdDot", 0x400_0000),
    ("FireDot", 0x800_0000),
    ("ChaosDot", 0x1000_0000),
    ("MatchAll", 0x4000_0000),
];

/// `modLib.formatFlags`: every named flag whose bits are all set, sorted by name and
/// comma-joined (`-` when none).
// @spec CAP-09#7.2
fn fmt_flags(flags: u64, names: &[(&str, u64)]) -> String {
    let mut hit: Vec<&str> = names.iter().filter(|(_, v)| flags & v == *v).map(|(n, _)| *n).collect();
    hit.sort_unstable();
    if hit.is_empty() {
        "-".into()
    } else {
        hit.join(",")
    }
}

/// `modLib.formatMod`: `value = name|TYPE|flags|keywordFlags|tags` (flag names via
/// `formatFlags`; tags `type=…/key=value`, comma-separated; `-` when empty).
// @spec CAP-09#7.2
pub fn format_mod(m: &Mod) -> String {
    let tags = if m.tags.is_empty() { "-".to_string() } else { m.tags.iter().map(fmt_tag).collect::<Vec<_>>().join(",") };
    format!("{} = {}|{}|{}|{}|{}", fmt_value(&m.value), m.name, m.kind.as_str(), fmt_flags(m.flags.0, &MOD_FLAG_NAMES), fmt_flags(m.keyword_flags.0, &KEYWORD_FLAG_NAMES), tags)
}

/// `true` for the class-start `Condition:ConnectedTo<Class>Start` FLAG that PoB adds to
/// `node.modList` *after* `ProcessStats` built `node.modKey` (`PassiveTree.lua`), so it never
/// takes part in the key.
// @spec CAP-09#7.2, CAP-04#4.1
fn is_connected_flag(m: &Mod) -> bool {
    m.name.starts_with("Condition:ConnectedTo") && m.name.ends_with("Start") && m.kind.as_str() == "FLAG"
}

/// PoB `node.modKey`: `[formatMod(mod)]` over the node's parsed-line mods (`""` = no mods); the
/// class-start `ConnectedTo` flag is excluded as in PoB.
// @spec CAP-09#7.1, CAP-09#7.2
pub fn mod_key(mods: &[Mod]) -> String {
    mods.iter().filter(|m| !is_connected_flag(m)).map(|m| format!("[{}]", format_mod(m))).collect()
}

/// `env.radiusJewelList` coverage: for every node index, the 1-based list indices of the radius
/// jewel functions whose radius holds it (one list entry per jewel function, a function-less
/// radius jewel counting once, active non-sinister sockets in socket order).
// @spec CAP-09#7.2, CAP-04#6.5
pub fn radius_jewel_indices(t: &EffectiveTree) -> Vec<Vec<u32>> {
    let g = &t.ctx.graph;
    let mut out = vec![Vec::new(); g.len()];
    let mut index = 0u32;
    for j in t.jewels.iter().filter(|j| j.active && !g.node(j.socket).has(node_flags::SINISTER)) {
        let Some(r) = j.facts.radius else { continue };
        let nodes = g.in_radius(j.socket, r);
        for _ in 0..j.facts.funcs.len().max(1) {
            index += 1;
            for &i in nodes {
                out[i as usize].push(index);
            }
        }
    }
    out
}

// ---- Candidates -------------------------------------------------------------------------------

/// One Node Power candidate (CAP-09 §4 `Candidate`).
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// Node hash.
    pub id: u32,
    /// Graph index.
    pub idx: u32,
    pub name: String,
    /// PoB `node.type`.
    pub node_type: String,
    pub is_attribute: bool,
    pub alloc: bool,
    pub dist: u32,
    pub asc: Option<String>,
    pub mod_key: String,
    /// `("+"|"-") .. modKey` (CAP-09 §7.2).
    pub effect_key: String,
    /// Patch-0002 suffix: `|type[|attribute]|allocMode[|r<i>…][|m<mode>]`.
    pub key_suffix: String,
    /// Weapon set an unallocated candidate is added in (0 = both).
    pub add_mode: u8,
}

impl Candidate {
    /// Patch-0002 cache key (`effect_key .. key_suffix`).
    // @spec CAP-09#7.2, CAP-09#8
    pub fn cache_key(&self) -> String {
        format!("{}{}", self.effect_key, self.key_suffix)
    }

    /// The single-node overlay (`add_nodes` / `remove_nodes`).
    // @spec CAP-09#7.3
    pub fn tree_edit(&self) -> TreeEdit {
        set_edit(self.alloc, &[self.id], self.add_mode)
    }
}

/// Candidates (id ASC) with their distinct effect keys and Patch-0002 cache keys.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CandidateSet {
    pub rows: Vec<Candidate>,
    /// Distinct effect keys (CAP-09 §7.2).
    pub unique_keys: usize,
    /// Distinct cache keys, sorted lexicographically (the §8 work units).
    pub cache_keys: Vec<String>,
    /// Per row: index into `cache_keys`.
    pub key_of: Vec<usize>,
}

impl CandidateSet {
    /// Distinct Patch-0002 cache keys.
    // @spec CAP-09#7.2
    pub fn unique_cache_keys(&self) -> usize {
        self.cache_keys.len()
    }

    /// Per cache key: the rows sharing it (id ASC).
    // @spec CAP-09#7.2, CAP-09#8
    pub fn members(&self) -> Vec<Vec<usize>> {
        let mut m = vec![Vec::new(); self.cache_keys.len()];
        for (r, &k) in self.key_of.iter().enumerate() {
            m[k].push(r);
        }
        m
    }

    /// Restrict to the cache keys of [`shard`] `(index, count)`; key indices are renumbered.
    // @spec CAP-09#8
    pub fn sharded(&self, index: u32, count: u32) -> CandidateSet {
        let own = shard(self.cache_keys.len(), index, count);
        let remap: BTreeMap<usize, usize> = own.iter().enumerate().map(|(n, &o)| (o, n)).collect();
        let mut out = CandidateSet { cache_keys: own.iter().map(|&k| self.cache_keys[k].clone()).collect(), ..Default::default() };
        let mut effects = BTreeSet::new();
        for (r, c) in self.rows.iter().enumerate() {
            if let Some(&n) = remap.get(&self.key_of[r]) {
                effects.insert(c.effect_key.clone());
                out.rows.push(c.clone());
                out.key_of.push(n);
            }
        }
        out.unique_keys = effects.len();
        out
    }
}

/// Key indices owned by shard `index` of `count` over `n` sorted keys (`i % count == index`):
/// the shards of `0..count` partition `0..n` exactly.
// @spec CAP-09#8
pub fn shard(n: usize, index: u32, count: u32) -> Vec<usize> {
    let count = count.max(1) as usize;
    (0..n).filter(|i| i % count == index as usize).collect()
}

/// The effective tree the candidates are read from (the main env's weapon set).
// @spec CAP-09#7.1
pub(super) fn main_tree(snap: &BaseSnapshot) -> &EffectiveTree {
    &snap.sets[usize::from(snap.weapon_set.clamp(1, 2) - 1)].effective
}

/// `sweep.unknown_node` error.
// @spec CAP-09#11
fn unknown_node(h: u32) -> Diagnostic {
    Diagnostic::error("sweep.unknown_node", CAP09, h.to_string(), format!("no passive node {h}"))
}

/// PowerBuilder distance (oracle `distance`): allocated = 0, else `pathDist` (1000 =
/// unreachable) lowered by allocated intuitive-leap-like providers to `max(min(leap.pathDist,
/// dist), 1)`.
// @spec CAP-09#7.1, CAP-04#10.3
fn distance(t: &EffectiveTree, idx: u32) -> u32 {
    if t.is_allocated(idx) {
        return 0;
    }
    let mut dist = t.path_dist(idx).map_or(UNREACHABLE_DIST, u32::from);
    for &p in t.paths.leap.get(&idx).map(Vec::as_slice).unwrap_or(&[]) {
        if t.is_allocated(p) {
            // An allocated provider has `leap.pathDist = 0`: `max(min(0, dist), 1) = 1`.
            dist = 1;
        }
    }
    dist
}

/// `true` when an `unlockConstraint` ascendancy node is not allocated (oracle
/// `hidden_by_locked_ascendancy`).
// @spec CAP-09#7.1
fn hidden_by_locked_ascendancy(t: &EffectiveTree, idx: u32) -> bool {
    let g = &t.ctx.graph;
    g.node(idx).unlock.iter().any(|&u| g.node(u).asc != 0 && !t.is_allocated(u))
}

/// Rust candidate filters (CAP-09 §7.1 item 7).
// @spec CAP-09#7.1
fn passes_filters(t: &EffectiveTree, idx: u32, f: &NodePowerFilters) -> bool {
    let g = &t.ctx.graph;
    let n = g.node(idx);
    if let Some(types) = &f.node_type {
        let ty = n.ntype.as_str().to_ascii_lowercase();
        if !types.iter().any(|w| {
            let w = w.to_ascii_lowercase();
            w == ty || (w == "attribute" && n.is_attribute)
        }) {
            return false;
        }
    }
    match f.ascendancy {
        Some(AscendancyFilter::Only) if n.asc == 0 => return false,
        Some(AscendancyFilter::Exclude) if n.asc != 0 => return false,
        _ => {}
    }
    if let Some(k) = f.keyword.as_deref().map(str::to_lowercase).filter(|k| !k.is_empty()) {
        let hit = t.name(idx).to_lowercase().contains(&k) || n.stats.iter().any(|s| s.to_lowercase().contains(&k));
        if !hit {
            return false;
        }
    }
    if let (Some(m), true) = (f.mode, t.is_allocated(idx)) {
        if t.paths.mode[idx as usize] != m {
            return false;
        }
    }
    true
}

/// CAP-09 §7.1 candidate selection (oracle `phase6_probe.candidate_list`), id ASC, with the §7.2
/// effect keys and the Patch-0002 cache keys.
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#10
pub fn select_candidates(snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<CandidateSet, Diagnostic> {
    select_candidates_inner(snap, spec, true)
}

/// [`select_candidates`] for [`super::power_report_multi`]: when `spec.shard` is `None`, skips
/// unused radius-jewel suffix / Patch-0002 `cache_keys` / `key_of` construction while keeping
/// `rows` (id ASC) and `unique_keys` identical.
// @spec CAP-09#7.1, CAP-09#7.4
pub(super) fn select_candidates_for_report(snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<CandidateSet, Diagnostic> {
    select_candidates_inner(snap, spec, spec.shard.is_some())
}

/// Core implementation of [`select_candidates`].
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#10
fn select_candidates_inner(snap: &BaseSnapshot, spec: &SweepSpec<'_>, need_cache_keys: bool) -> Result<CandidateSet, Diagnostic> {
    let t = main_tree(snap);
    let g = &t.ctx.graph;
    let only: Option<BTreeSet<u32>> = match &spec.ids {
        Some(ids) => Some(ids.iter().map(|&h| g.index(h).ok_or_else(|| unknown_node(h))).collect::<Result<_, _>>()?),
        None => None,
    };
    let radius = if need_cache_keys { Some(radius_jewel_indices(t)) } else { None };
    let add_mode = spec.filters.mode.filter(|m| *m == 1 || *m == 2).unwrap_or(0);
    let mut passed: Vec<(u32, u32, bool, u32, u8)> = Vec::new();
    for idx in 0..g.len() as u32 {
        if only.as_ref().is_some_and(|o| !o.contains(&idx)) {
            continue;
        }
        let stats = t.stats(idx);
        if !stats.has_mod_key {
            continue;
        }
        let h = g.hash(idx);
        let alloc = t.is_allocated(idx);
        if t.is_granted(idx) || snap.granted_ids.contains(&h) || hidden_by_locked_ascendancy(t, idx) || !(spec.allocated || only.is_some() || !alloc) {
            continue;
        }
        let dist = distance(t, idx);
        if !(alloc || dist < UNREACHABLE_DIST) || spec.max_depth.is_some_and(|m| dist > m) || !passes_filters(t, idx, &spec.filters) {
            continue;
        }
        let mode = if alloc { 0 } else { add_mode };
        passed.push((idx, h, alloc, dist, mode));
    }
    let build_one = |i: usize| -> Option<Candidate> {
        let (idx, h, alloc, dist, mode) = passed[i];
        let stats = t.stats(idx);
        let key = mod_key(&stats.mods);
        if key.is_empty() {
            return None;
        }
        let n = g.node(idx);
        let suffix = if let Some(ref rad) = radius {
            let alloc_mode = if alloc { t.paths.mode[idx as usize] } else { 0 };
            let mut s = format!("|{}{}|{}", n.ntype.as_str(), if n.is_attribute { "|attribute" } else { "" }, alloc_mode);
            for r in &rad[idx as usize] {
                s.push_str(&format!("|r{r}"));
            }
            if mode != 0 {
                s.push_str(&format!("|m{mode}"));
            }
            s
        } else {
            String::new()
        };
        let asc = (n.asc != 0).then(|| g.ascendancies.get(n.asc as usize).cloned().unwrap_or_default());
        let mut effect_key = String::with_capacity(key.len() + 1);
        effect_key.push(if alloc { '-' } else { '+' });
        effect_key.push_str(&key);
        Some(Candidate {
            id: h,
            idx,
            name: t.name(idx).to_string(),
            node_type: n.ntype.as_str().to_string(),
            is_attribute: n.is_attribute,
            alloc,
            dist,
            asc,
            effect_key,
            mod_key: key,
            key_suffix: suffix,
            add_mode: mode,
        })
    };
    let threads = super::thread_count(spec.threads);
    let mut rows: Vec<Candidate> = if threads > 1 && passed.len() > 256 {
        let no_ctl = super::SweepControl::default();
        super::par_run_chunked(passed.len(), threads, 64, &no_ctl, build_one).into_iter().flatten().flatten().collect()
    } else {
        (0..passed.len()).filter_map(build_one).collect()
    };
    rows.sort_by_key(|c| c.id);
    let (cache_keys, key_of, unique_keys) = if need_cache_keys {
        let keys: BTreeSet<String> = rows.iter().map(Candidate::cache_key).collect();
        let cache_keys: Vec<String> = keys.into_iter().collect();
        let index: BTreeMap<&str, usize> = cache_keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
        let key_of = rows.iter().map(|c| index[c.cache_key().as_str()]).collect();
        let unique_keys = rows.iter().map(|c| c.effect_key.as_str()).collect::<BTreeSet<_>>().len();
        (cache_keys, key_of, unique_keys)
    } else {
        let mut uniq: pob2_mods::db::FxHashMap<&str, ()> = pob2_mods::db::FxHashMap::with_capacity_and_hasher(rows.len(), Default::default());
        for c in &rows {
            uniq.insert(c.effect_key.as_str(), ());
        }
        (Vec::new(), Vec::new(), uniq.len())
    };
    let set = CandidateSet { key_of, unique_keys, cache_keys, rows };
    Ok(match spec.shard {
        Some((i, n)) => set.sharded(i, n),
        None => set,
    })
}
