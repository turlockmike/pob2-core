//! Port of PoB2 `calcs.buildModListForNode` and `calcs.buildModListForNodeList`
//! (`Modules/CalcSetup.lua`): radius-jewel passes (Other → effect scaling → Self / SelfUnalloc /
//! Threshold), the Time-Lost / Timeless per-node-type cache, `PassiveSkillHasNoEffect` /
//! `PassiveSkillHasOtherEffect`, `Condition: WeaponSet<n>` tagging for mode 1/2 nodes, jewel mods
//! inheriting the socket's weapon set, `JewelSmall/NotablePassiveSkillEffect` and corrupted-jewel
//! effect scaling (`runRadiusJewelFunc`).
//!
//! Lists are ordered `Vec`s (PoB `ModList` arrays); each entry carries PoB's `parsedLine` marker,
//! which jewel-produced mods use to inherit their socket's weapon set.

use std::borrow::Cow;
use std::collections::BTreeMap;

use pob2_mods::{ListPayload, Mod, ModDB, ModKind, ModValue, QueryConfig, Tag, TagKind};

use crate::effective::EffectiveTree;
use crate::graph::NodeType;
use crate::jewel::{global_effect_tag, labelled, FuncType, ItemFacts, JewelFunc, RadiusFunc};

/// One mod with PoB's `parsedLine` marker.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    m: Mod,
    parsed_line: bool,
}

// @spec CAP-04#6.5
fn plain(m: Mod) -> Entry {
    Entry { m, parsed_line: false }
}

/// One `env.radiusJewelList` entry.
#[derive(Debug, Clone)]
pub struct RadiusJewel<'a> {
    /// Socket node index (`rad.nodeId`).
    pub socket: u32,
    pub facts: &'a ItemFacts,
    /// `None` = PoB's `defaultRadiusJewelFunc` (type Self, tallies attributes).
    pub func: Option<&'a JewelFunc>,
    /// `node.nodesInRadius[jewelRadiusIndex]` (sorted node indices).
    pub nodes: Cow<'a, [u32]>,
    /// `rad.effectScale` (corrupted-jewel effect).
    pub effect_scale: Option<f64>,
}

impl RadiusJewel<'_> {
    // @spec CAP-04#6.5
    fn ftype(&self) -> FuncType {
        self.func.map_or(FuncType::Self_, |f| f.ftype)
    }

    // @spec CAP-04#6.5
    fn contains(&self, idx: u32) -> bool {
        self.nodes.binary_search(&idx).is_ok()
    }
}

/// The parts of `env` the port reads.
pub struct TreeEnv<'a> {
    pub tree: &'a EffectiveTree,
    pub rads: Vec<RadiusJewel<'a>>,
    /// `env.weaponSet`.
    pub weapon_set: u8,
}

/// `rad.data`: per-stat tallies, threshold total and the GrantUnallocatedSmall list.
#[derive(Debug, Clone, Default)]
struct JewelData {
    sums: BTreeMap<&'static str, f64>,
    list: Option<Vec<Entry>>,
    mod_source: String,
}

/// The node as radius functions see it (`node.type`, `node.isAttribute`, `node.modList`).
#[derive(Clone, Copy)]
struct FuncNode<'a> {
    ntype: NodeType,
    is_attribute: bool,
    mods: &'a [Mod],
}

/// `ModList:Sum("BASE", nil, stat)` over `out`.
// @spec CAP-04#6.5
fn sum_base(out: &[Entry], stat: &str) -> f64 {
    let mut db = ModDB::new();
    db.add_list(out.iter().filter(|e| e.m.name == stat).map(|e| e.m.clone()));
    db.sum(ModKind::Base, &QueryConfig::new(), &[stat])
}

/// `ModList:Flag(nil, name)` over `out`.
// @spec CAP-04#6.5
fn flag(out: &[Entry], name: &str) -> bool {
    let mut db = ModDB::new();
    db.add_list(out.iter().filter(|e| e.m.name == name).map(|e| e.m.clone()));
    db.flag(&QueryConfig::new(), &[name])
}

/// `calcLib.mod(modList, nil, name)` = `(1 + INC/100) · MORE`.
// @spec CAP-04#6.5
fn calc_mod(out: &[Entry], name: &str) -> f64 {
    let mut db = ModDB::new();
    db.add_list(out.iter().filter(|e| e.m.name == name).map(|e| e.m.clone()));
    let cfg = QueryConfig::new();
    (1.0 + db.sum(ModKind::Inc, &cfg, &[name]) / 100.0) * db.more(&cfg, &[name])
}

/// `ScaleAddMod(mod, scale)` for one mod (PoB2 truncating rule, `unscalable` respected).
// @spec CAP-04#6.5
fn scale_one(m: &Mod, scale: f64) -> Mod {
    if scale == 1.0 {
        return m.clone();
    }
    let mut db = ModDB::new();
    db.scaled_insert(std::slice::from_ref(m), scale, None);
    db.mods(&m.name)[0].clone()
}

/// `ScaleAddList(list, scale)` keeping the `parsedLine` markers.
// @spec CAP-04#6.5
fn scale_list(list: &[Entry], scale: f64) -> Vec<Entry> {
    list.iter().map(|e| Entry { m: scale_one(&e.m, scale), parsed_line: e.parsed_line }).collect()
}

/// `modLib.compareModParams`: name, type, flags, keyword flags and tags (not the source).
// @spec CAP-04#6.5
fn same_params(a: &Mod, b: &Mod) -> bool {
    a.name == b.name && a.kind == b.kind && a.flags == b.flags && a.keyword_flags == b.keyword_flags && a.tags == b.tags
}

/// `ModList:MergeNewMod`: additive kinds fold into the first mod with the same parameters.
// @spec CAP-04#6.5
fn merge_new(out: &mut Vec<Entry>, m: Mod) {
    if matches!(m.kind, ModKind::Base | ModKind::Inc | ModKind::More) {
        if let Some(e) = out.iter_mut().find(|e| same_params(&e.m, &m)) {
            if let (Some(a), Some(b)) = (e.m.number(), m.number()) {
                e.m.value = ModValue::Number(a + b);
                return;
            }
        }
    }
    out.push(plain(m));
}

/// New mod with a PoB source label.
// @spec CAP-04#6.5
fn sourced(mut m: Mod, source: &str) -> Mod {
    m.source_label = Some(source.to_string());
    m
}

/// `firstToUpper`.
// @spec CAP-04#6.5
fn first_upper(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Native body of one jewel closure (`rad.func(node, out, data)`).
// @spec CAP-04#6.5
fn call_func(func: Option<&JewelFunc>, also: &BTreeMap<String, Vec<Mod>>, node: Option<FuncNode<'_>>, out: &mut Vec<Entry>, data: &mut JewelData) {
    let src = data.mod_source.clone();
    let Some(f) = func else {
        // defaultRadiusJewelFunc: tally Str/Dex/Int in radius.
        if node.is_some() {
            for s in ["Str", "Dex", "Int"] {
                *data.sums.entry(s).or_insert(0.0) += sum_base(out, s);
            }
        }
        return;
    };
    match (&f.func, node) {
        (RadiusFunc::SimpleConv { src: srcs, dst, kind, remove, factor }, Some(n)) => {
            for s in srcs {
                for m in n.mods.iter().filter(|m| m.name == *s && m.kind == *kind) {
                    let Some(v) = m.number() else { continue };
                    let mk = |name: &str, val: f64| {
                        let mut x = Mod::num(name, kind.clone(), val).with_flags(m.flags).with_keywords(m.keyword_flags);
                        x.tags = m.tags.clone();
                        x.source_label = m.source_label.clone();
                        x
                    };
                    if *remove {
                        merge_new(out, mk(s, -v));
                    }
                    let nv = factor.map_or(v, |fa| (v * fa).floor());
                    merge_new(out, mk(dst, nv));
                }
            }
        }
        (RadiusFunc::SmallEffect(num), Some(n)) if n.ntype == NodeType::Normal && !n.is_attribute => {
            out.push(Entry { m: sourced(Mod::num("JewelSmallPassiveSkillEffect", ModKind::Inc, *num).tag(global_effect_tag()), &src), parsed_line: true });
        }
        (RadiusFunc::NotableEffect(num), Some(n)) if n.ntype == NodeType::Notable => {
            out.push(Entry { m: sourced(Mod::num("JewelNotablePassiveSkillEffect", ModKind::Inc, *num).tag(global_effect_tag()), &src), parsed_line: true });
        }
        (RadiusFunc::NonKeystoneEffect(num), Some(n)) if n.ntype != NodeType::Keystone && n.ntype != NodeType::ClassStart => {
            out.push(plain(sourced(Mod::num("PassiveSkillEffect", ModKind::Inc, *num), &src)));
        }
        (RadiusFunc::AlsoGrant { passive_type, text, conquered }, Some(n)) => {
            let pt = first_upper(passive_type);
            let hit = n.ntype.as_str() == pt
                || (n.ntype == NodeType::Normal && !n.is_attribute && pt == "Small")
                || (*conquered && n.ntype == NodeType::Normal && n.is_attribute && pt == "Attribute");
            if let (true, Some(mods)) = (hit, also.get(text.as_str())) {
                for m in mods {
                    out.push(Entry { m: labelled(m.clone(), &src), parsed_line: true });
                }
            }
        }
        (RadiusFunc::NotableGrantNothing, Some(n)) if n.ntype == NodeType::Notable => out.push(plain(sourced(Mod::flag("PassiveSkillHasNoEffect"), &src))),
        (RadiusFunc::AllocatedSmallGrantNothing, Some(n)) if n.ntype == NodeType::Normal => out.push(plain(sourced(Mod::flag("AllocatedPassiveSkillHasNoEffect"), &src))),
        (RadiusFunc::NotableInstead(mods), Some(n)) if n.ntype == NodeType::Notable => {
            out.push(plain(sourced(Mod::flag("PassiveSkillHasOtherEffect"), &src)));
            for m in mods {
                let inner = labelled(m.clone(), &src);
                let w = Mod::new("NodeModifier", ModKind::List, ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields: Default::default() }));
                out.push(plain(sourced(w, &src)));
            }
        }
        (RadiusFunc::PerStat { stat, .. }, Some(_)) => {
            *data.sums.entry(stat).or_insert(0.0) += sum_base(out, stat);
        }
        (RadiusFunc::PerStat { dst, kind, flags, stat, factor }, None) => {
            // `elseif data[stat] ~= 0`: a missing tally (nil) also passes and yields floor(0).
            let v = data.sums.get(stat).copied();
            if v != Some(0.0) {
                out.push(plain(sourced(Mod::num(dst, kind.clone(), (v.unwrap_or(0.0) * factor).floor()).with_flags(*flags), &src)));
            }
        }
        (RadiusFunc::GrantUnallocatedSmall, Some(n)) => {
            if n.ntype == NodeType::Normal {
                let list = data.list.get_or_insert_with(Vec::new);
                list.extend(out.iter().filter(|e| !e.m.name.starts_with("Condition:ConnectedTo")).cloned());
            }
        }
        (RadiusFunc::GrantUnallocatedSmall, None) => {
            if let Some(l) = &data.list {
                out.extend(l.iter().cloned());
            }
        }
        _ => {}
    }
}

/// `runRadiusJewelFunc`: run the closure, scaling what it appended by `rad.effectScale`.
// @spec CAP-04#6.5
fn run_radius(rad: &RadiusJewel<'_>, also: &BTreeMap<String, Vec<Mod>>, node: Option<FuncNode<'_>>, out: &mut Vec<Entry>, data: &mut JewelData) {
    match rad.effect_scale {
        Some(s) if s != 1.0 => {
            let start = out.len();
            call_func(rad.func, also, node, out, data);
            if out.len() > start {
                let added = out.split_off(start);
                out.extend(scale_list(&added, s));
            }
        }
        _ => call_func(rad.func, also, node, out, data),
    }
}

/// Time-Lost / Timeless per-node-type cache (`refreshJewelStatCache`), per socket.
#[derive(Debug, Clone, Default)]
struct TimelessCache {
    small: Vec<Entry>,
    attribute: Vec<Entry>,
    notable: Vec<Entry>,
}

/// `refreshJewelStatCache`: every radius function run on dummy Normal / attribute / Notable nodes.
// @spec CAP-04#6.5, CAP-04#6.6
fn timeless_cache(env: &TreeEnv<'_>, also: &BTreeMap<String, Vec<Mod>>) -> BTreeMap<u32, TimelessCache> {
    let mut out: BTreeMap<u32, TimelessCache> = BTreeMap::new();
    for rad in &env.rads {
        let c = out.entry(rad.socket).or_default();
        let mut data = JewelData { mod_source: format!("Tree:{}", env.tree.ctx.graph.hash(rad.socket)), ..JewelData::default() };
        let normal = FuncNode { ntype: NodeType::Normal, is_attribute: false, mods: &[] };
        let attribute = FuncNode { ntype: NodeType::Normal, is_attribute: true, mods: &[] };
        let notable = FuncNode { ntype: NodeType::Notable, is_attribute: false, mods: &[] };
        run_radius(rad, also, Some(normal), &mut c.small, &mut data);
        run_radius(rad, also, Some(attribute), &mut c.attribute, &mut data);
        run_radius(rad, also, Some(notable), &mut c.notable, &mut data);
    }
    out
}

/// `true` for a `Condition: WeaponSet…` tag.
// @spec CAP-04#6.2
fn is_ws_tag(t: &Tag) -> bool {
    t.kind == Some(TagKind::Condition) && t.str("var").is_some_and(|v| v.starts_with("WeaponSet"))
}

/// Weapon set number of a `WeaponSet<n>` tag.
// @spec CAP-04#6.2
fn ws_number(t: &Tag) -> Option<u8> {
    t.str("var").and_then(|v| v.chars().find(|c| c.is_ascii_digit())).and_then(|c| c.to_digit(10)).map(|d| d as u8)
}

/// State shared by every node of one `buildModListForNodeList` call.
struct ListState<'a> {
    data: Vec<JewelData>,
    cache: Option<BTreeMap<u32, TimelessCache>>,
    also: &'a BTreeMap<String, Vec<Mod>>,
}

/// `calcs.buildModListForNode(env, node, nil, incSmallPassiveSkill, includeKeystoneMods)`.
// @spec CAP-04#6.2, CAP-04#6.5, CAP-04#6.6
/// `allocated` / `node_mode` are the node's `env.allocNodes` membership and weapon set.
#[allow(clippy::too_many_arguments)]
fn build_node(env: &TreeEnv<'_>, st: &mut ListState<'_>, idx: u32, inc_small: f64, include_keystone_mods: bool, allocated: bool, node_mode: u8) -> Vec<Mod> {
    let t = env.tree;
    let g = &t.ctx.graph;
    let gn = g.node(idx);
    let raw = t.raw_mods(idx);
    let fnode = FuncNode { ntype: gn.ntype, is_attribute: gn.is_attribute, mods: raw };

    let mut list: Vec<Entry> = Vec::new();
    if gn.ntype == NodeType::Keystone {
        if include_keystone_mods {
            list.extend(raw.iter().cloned().map(plain));
        }
        if let Some(k) = t.keystone_mod(idx) {
            list.push(plain(k));
        }
    } else {
        list.extend(raw.iter().cloned().map(plain));
    }

    // First pass: Other functions (Time-Lost / Timeless through the per-type cache).
    for (ri, rad) in env.rads.iter().enumerate() {
        if rad.ftype() != FuncType::Other || !rad.contains(idx) {
            continue;
        }
        if !rad.facts.is_timeless_like() {
            run_radius(rad, st.also, Some(fnode), &mut list, &mut st.data[ri]);
        } else if matches!(gn.ntype, NodeType::Normal | NodeType::Notable) {
            if st.cache.is_none() {
                st.cache = Some(timeless_cache(env, st.also));
            }
            if let Some(c) = st.cache.as_ref().and_then(|c| c.get(&rad.socket)) {
                if gn.ntype == NodeType::Normal && gn.is_attribute && !c.attribute.is_empty() {
                    list.extend(c.attribute.iter().cloned());
                } else if gn.ntype == NodeType::Normal && !gn.is_attribute && !c.small.is_empty() {
                    list.extend(c.small.iter().cloned());
                } else if gn.ntype == NodeType::Notable && !c.notable.is_empty() {
                    list.extend(c.notable.iter().cloned());
                }
            }
            break;
        }
    }

    let has = |list: &[Entry], n: &str| list.iter().any(|e| e.m.name == n);
    let mut has_scale = has(&list, "PassiveSkillEffect");
    if (has(&list, "PassiveSkillHasNoEffect") && flag(&list, "PassiveSkillHasNoEffect"))
        || (allocated && has(&list, "AllocatedPassiveSkillHasNoEffect") && flag(&list, "AllocatedPassiveSkillHasNoEffect"))
    {
        list.clear();
        has_scale = false;
    }
    if has_scale {
        let scale = calc_mod(&list, "PassiveSkillEffect");
        if scale != 1.0 {
            list = scale_list(&list, scale);
        }
    }

    // Second pass: Threshold, Self (allocated), SelfUnalloc (unallocated).
    for (ri, rad) in env.rads.iter().enumerate() {
        let ft = rad.ftype();
        if rad.contains(idx) && (ft == FuncType::Threshold || (ft == FuncType::Self_ && allocated) || (ft == FuncType::SelfUnalloc && !allocated)) {
            run_radius(rad, st.also, Some(fnode), &mut list, &mut st.data[ri]);
        }
    }

    if has(&list, "PassiveSkillHasOtherEffect") && flag(&list, "PassiveSkillHasOtherEffect") {
        let new: Vec<Mod> = list.iter().filter(|e| e.m.name == "NodeModifier").filter_map(|e| e.m.inner().cloned()).collect();
        if !new.is_empty() {
            list = new.into_iter().map(plain).collect();
        }
    }

    // Weapon-set tagging and local jewel effect.
    let mut local_small = 0.0;
    let mut local_notable = 0.0;
    for e in &mut list {
        let m = &mut e.m;
        let mut added = false;
        let mut j = m.tags.len();
        while j > 0 {
            j -= 1;
            if is_ws_tag(&m.tags[j]) {
                added = true;
                if node_mode != 0 {
                    m.tags[j] = m.tags[j].clone().with("var", format!("WeaponSet{node_mode}").as_str());
                } else {
                    m.tags.remove(j);
                }
            }
        }
        if !added && node_mode != 0 {
            m.tags.push(Tag::condition(&format!("WeaponSet{node_mode}")));
        } else if e.parsed_line {
            let socket_mode = m
                .source_label
                .as_deref()
                .and_then(|s| s.trim_start_matches(|c: char| !c.is_ascii_digit()).split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|d| d.parse::<u32>().ok())
                .and_then(|h| g.index(h))
                .and_then(|i| t.mode.get(&i).copied())
                .unwrap_or(0);
            if socket_mode != 0 {
                m.tags.push(Tag::condition(&format!("WeaponSet{socket_mode}")));
            }
        }
        for (name, slot) in [("JewelSmallPassiveSkillEffect", &mut local_small), ("JewelNotablePassiveSkillEffect", &mut local_notable)] {
            if m.name != name {
                continue;
            }
            let mut has_ws = false;
            for tag in m.tags.iter().filter(|t| is_ws_tag(t)) {
                if ws_number(tag) == Some(env.weapon_set) {
                    *slot = m.number().unwrap_or(0.0);
                }
                has_ws = true;
            }
            if !has_ws {
                *slot = m.number().unwrap_or(0.0);
            }
        }
    }

    let plain_node = !gn.is_attribute && gn.asc == 0;
    if inc_small + local_small > 0.0 && gn.ntype == NodeType::Normal && plain_node {
        list = scale_list(&list, 1.0 + (inc_small + local_small) / 100.0);
    }
    if local_notable > 0.0 && gn.ntype == NodeType::Notable && plain_node {
        list = scale_list(&list, 1.0 + local_notable / 100.0);
    }
    list.into_iter().map(|e| e.m).collect()
}

/// `incSmallPassiveSkill`: the `SmallPassiveSkillEffect` INC sum over the active nodes' raw mods.
// @spec CAP-04#6.2
pub fn small_passive_inc(t: &EffectiveTree) -> f64 {
    t.active
        .keys()
        .map(|&i| {
            let mut db = ModDB::new();
            db.add_list(t.raw_mods(i).iter().filter(|m| m.name == "SmallPassiveSkillEffect").cloned());
            db.sum(ModKind::Inc, &QueryConfig::new(), &["SmallPassiveSkillEffect"])
        })
        .sum()
}

/// `buildModListForNode` of one node no radius jewel covers, as it would be with the given
/// `env.allocNodes` membership and weapon set (radius functions never run on it, so the result
/// depends on nothing but the node, `inc_small` and the env's weapon set).
// @spec CAP-04#6.2, CAP-09#6.2
pub fn isolated_node_mods(t: &EffectiveTree, idx: u32, allocated: bool, node_mode: u8, inc_small: f64) -> Vec<Mod> {
    let env = TreeEnv { tree: t, rads: Vec::new(), weapon_set: t.options.weapon_set };
    let mut st = ListState { data: Vec::new(), cache: None, also: &t.also_grant };
    build_node(&env, &mut st, idx, inc_small, false, allocated, node_mode)
}

/// `calcs.buildModListForNodeList(env, env.allocNodes, finishJewels = true, includeKeystoneMods)`:
/// final lists of the active nodes (hash order) and of the extra radius nodes, and the mods the
/// radius jewels add when they finish.
// @spec CAP-04#6.2, CAP-04#6.5
pub fn build_mod_list_for_node_list(env: &TreeEnv<'_>, include_keystone_mods: bool) -> (BTreeMap<u32, Vec<Mod>>, Vec<Mod>) {
    let t = env.tree;
    let g = &t.ctx.graph;
    let also = &t.also_grant;
    let mut st = ListState {
        data: env.rads.iter().map(|r| JewelData { mod_source: format!("Tree:{}", g.hash(r.socket)), ..JewelData::default() }).collect(),
        cache: None,
        also,
    };
    let inc = small_passive_inc(t);
    let mut out = BTreeMap::new();
    for &i in t.active.keys() {
        out.insert(i, build_node(env, &mut st, i, inc, include_keystone_mods, true, t.mode.get(&i).copied().unwrap_or(0)));
    }
    // extraRadiusNodeList: unallocated nodes in radius of non-Self functions.
    let mut extra: Vec<u32> = env.rads.iter().filter(|r| r.ftype() != FuncType::Self_).flat_map(|r| r.nodes.iter().copied()).filter(|i| !t.is_active(*i)).collect();
    extra.sort_unstable();
    extra.dedup();
    for i in extra {
        let m = build_node(env, &mut st, i, inc, false, false, t.mode.get(&i).copied().unwrap_or(0));
        out.insert(i, m);
    }
    let mut finish: Vec<Entry> = Vec::new();
    for (ri, rad) in env.rads.iter().enumerate() {
        run_radius(rad, also, None, &mut finish, &mut st.data[ri]);
    }
    (out, finish.into_iter().map(|e| e.m).collect())
}
