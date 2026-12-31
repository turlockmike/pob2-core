//! Top-level skill resolution (`resolve_skills`, `resolve_skills_scoped`) and `SkillScope` pruning.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::lit::Lit;
use pob2_mods::round::round0;
use pob2_mods::{ListPayload, Mod, ModDB, ModKind, ModValue, QueryConfig};

use super::active::build_skill_ex;
use super::groups::{plan_groups, Draft, EnvFacts, GroupPlan};
use super::stat_map::{blasphemy_instances, crossbow_ammo_for, payload_key, reservation_with_pools, PoolReservation};
use super::supports::{add_best_support, apply_gem_mods, gem_property_list, SupportInstance};
use super::weapon_sets::WeaponSetBinding;
use super::{ActiveSkill, GemRequirementRow, SkillContext, SkillOptions, SkillSet, DEFAULT_SKILL_ID};
use crate::equipment::EquipmentState;
use crate::gem::{gem_stat_requirement, granted_skill_level, validate_gem_level, Attributes, GrantedEffect, SkillCatalog, StatMapEntry, StatMapItem};
use crate::phase1::doc_weapon_set;
use crate::CAP06;

/// Which socket groups' active skills [`resolve_skills_scoped`] builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillScope<'n> {
    /// Every group (PoB's active skill list).
    #[default]
    All,
    /// The main socket group plus every group whose skills could hold an own-layer mod named in
    /// the list; the other groups' skills are not built ([`SkillSet::omitted`]). Group planning,
    /// requirement rows and the group-level diagnostics are unchanged; only the per-skill build
    /// diagnostics of omitted skills are absent. Falls back to [`SkillScope::All`] whenever the
    /// omission cannot be proven exact (`scoped_groups`).
    MainAnd(&'n [&'n str]),
}

/// `resolve_skills` (CAP-06 §5): the SkillSet of one env from BuildDoc groups, CAP-05
/// equipment (granted skills, weapons) and the player ModDB (gem properties, attributes).
pub fn resolve_skills<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions) -> SkillSet<'a> {
    resolve_skills_scoped(cx, doc, eq, player, opts, SkillScope::All)
}

/// `true` when `m`, or a mod it wraps (`ExtraSkillMod`-style payloads), satisfies `pred`.
fn mod_any(m: &Mod, pred: &dyn Fn(&Mod) -> bool) -> bool {
    pred(m) || matches!(&m.value, ModValue::List(ListPayload::Wrapped { inner, .. }) if mod_any(inner, pred))
}

/// `true` when a stat map entry can emit a mod satisfying `pred` (any value).
fn entry_any(e: &StatMapEntry, pred: &dyn Fn(&Mod) -> bool) -> bool {
    e.items.iter().any(|it| match it {
        StatMapItem::Mod(m) => mod_any(m, pred),
        StatMapItem::Group(g) => entry_any(g, pred),
    })
}

/// Superset test: merging any instance of `eff` (any stat set, level or quality) could add a mod
/// satisfying `pred` to a skill layer — a set-specific stat map entry or base mod that emits one,
/// or a stat the effect can carry whose global `SkillStatMap` entry emits one.
fn effect_may_add(cat: &SkillCatalog, eff: &GrantedEffect, pred: &dyn Fn(&Mod) -> bool) -> bool {
    let global = |s: &String| cat.global_stat_map.get(s).is_some_and(|e| entry_any(e, pred));
    eff.quality_stats.iter().chain(&eff.alt_quality_stats).map(|(s, _)| s).any(global)
        || eff.stat_sets.iter().any(|set| {
            set.base_mods.iter().any(|m| mod_any(m, pred)) || set.stat_map.values().any(|e| entry_any(e, pred)) || set.stats.iter().chain(set.constant_stats.iter().map(|(s, _)| s)).any(global)
        })
}

/// The groups a [`SkillScope::MainAnd`] resolution builds, or `None` (build every group) when
/// omitting the rest cannot be proven exact. A group is omitted only when none of its effects
/// can add a mod named in `names` to a skill layer, directly, wrapped, or through an emitted
/// `ExtraSkillStat` whose stat maps to one ([`effect_may_add`]); and the scope is refused when any
/// player layer holds a mod so named with tags (a parent mod's tags are evaluated against the
/// skill layer), an `ExtraSkillMod` that wraps one, an `ExtraSkillStat` whose stat maps to one,
/// or an `ExtraSupport` whose effect may add one or the `CrossbowSkill` type; or when a built
/// group may yield a `CrossbowSkill` (its ammo comes from the first matching skill of the whole
/// list). The player reads are raw layer reads, so a snapshot trace covers this decision.
fn scoped_groups<'c>(cat: &SkillCatalog, player: &ModDB<'_>, groups: &[GroupPlan<'c>], main_group: usize, names: &[&str]) -> Option<BTreeSet<usize>> {
    let effects = |g: &GroupPlan<'c>| -> Vec<&'c GrantedEffect> { g.gems.iter().flat_map(|gp| gp.effects.iter().copied()).collect() };
    let all: Vec<&GrantedEffect> = groups.iter().flat_map(effects).collect();
    let named = |m: &Mod| names.contains(&m.name.as_str());
    // A stat that some map (global, or a set map of any effect here) turns into a named mod.
    let stat_adds = |k: &str| cat.global_stat_map.get(k).is_some_and(|e| entry_any(e, &named)) || all.iter().any(|e| e.stat_sets.iter().any(|s| s.stat_map.get(k).is_some_and(|x| entry_any(x, &named))));
    let extra_stat_adds = |m: &Mod| m.name == "ExtraSkillStat" && payload_key(&m.value).is_none_or(|k| stat_adds(&k));
    let target = |m: &Mod| named(m) || extra_stat_adds(m);
    let may_add = |e: &GrantedEffect| effect_may_add(cat, e, &target);
    let crossbow_type = |t: &u32| cat.skill_types.name(*t) == Some("CrossbowSkill");
    let mut layer = Some(player);
    while let Some(l) = layer {
        for n in names {
            if l.mods(n).iter().any(|m| !m.tags.is_empty()) {
                return None;
            }
        }
        if l.mods("ExtraSkillMod").iter().any(|m| mod_any(m, &target)) {
            return None;
        }
        if l.mods("ExtraSkillStat").iter().any(extra_stat_adds) {
            return None;
        }
        for m in l.mods("ExtraSupport") {
            let ModValue::List(ListPayload::Custom(t)) = &m.value else { continue };
            let Some(id) = t.get("skillId").and_then(Lit::as_str) else { continue };
            let se = cat.effect(id).filter(|e| e.support).or_else(|| cat.effect(&format!("Support{id}")));
            if se.is_some_and(|e| may_add(e) || e.add_skill_types.iter().any(crossbow_type)) {
                return None;
            }
        }
        layer = l.parent();
    }
    let keep: BTreeSet<usize> = groups.iter().filter(|g| g.index == main_group || effects(g).into_iter().any(may_add)).map(|g| g.index).collect();
    let crossbow = |e: &GrantedEffect| cat.skill_types.has(&e.skill_types, "CrossbowSkill") || e.add_skill_types.iter().any(crossbow_type);
    if groups.iter().filter(|g| keep.contains(&g.index)).flat_map(effects).any(crossbow) {
        return None;
    }
    Some(keep)
}

/// Per-group attribute threshold bounds `(group_index, min_req, next_req, used)`.
pub(crate) type GroupAttrBound = (usize, [f64; 3], [f64; 3], [bool; 3]);
/// Per-group granted-skill level table `(group_index, fallback_lv, desc_levels)`.
pub(crate) type GroupLevelTable = (usize, u32, Vec<(u32, [f64; 3])>);

/// Exact `[min, next_upper)` attribute interval keeping every item-granted skill's
/// `granted_skill_level` unchanged (for Pass-1 reuse in `BaseSnapshot`, CAP-09 §6.2).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GrantedAttrBounds {
    /// Base player `(Str, Dex, Int)` values (`round0(player.val(attr)).max(0)`).
    pub base: [f64; 3],
    /// Minimum attribute needed to keep the chosen granted level (`0.0` = no lower bound).
    pub min_req: [f64; 3],
    /// Attribute threshold that would unlock a higher granted level (`f64::INFINITY` = at max).
    pub next_req: [f64; 3],
    /// Whether any item-granted skill actually depended on this attribute axis.
    pub used: [bool; 3],
    /// Per-group `(group_index, min_req, next_req, used)` bounds for selective Pass-1 filtering.
    pub per_group: Vec<GroupAttrBound>,
    /// Per-group `(group_index, fallback_lv, desc_levels)` table mirroring [`granted_skill_level`]
    /// so `BaseSnapshot` can compute exact granted skill levels for any `(Str, Dex, Int)` in O(1).
    pub group_levels: Vec<GroupLevelTable>,
}

impl GrantedAttrBounds {
    /// Empty bounds (no item-granted skill depends on attributes).
    pub(crate) fn empty(base: [f64; 3]) -> Self {
        Self { base, min_req: [0.0; 3], next_req: [f64::INFINITY; 3], used: [false; 3], per_group: Vec::new(), group_levels: Vec::new() }
    }

    /// Fold one item-granted skill's `(Str, Dex, Int)` level thresholds into `self`.
    fn record(&mut self, group: usize, e: &GrantedEffect, gem: &crate::gem::GemData, max_level: u32, char_level: f64, chosen: u32) {
        let reqs_for = |lv: u32| -> Option<[f64; 3]> {
            let row = e.level(lv)?;
            if row.level_requirement > char_level {
                return None;
            }
            let r = row.level_requirement;
            Some([
                gem_stat_requirement(r, gem.req_str, false),
                gem_stat_requirement(r, gem.req_dex, false),
                gem_stat_requirement(r, gem.req_int, false),
            ])
        };
        let mut g_min = [0.0; 3];
        let mut g_next = [f64::INFINITY; 3];
        let mut g_used = [false; 3];
        if let Some(cur) = reqs_for(chosen) {
            for a in 0..3 {
                if cur[a] > 0.0 {
                    g_used[a] = true;
                    g_min[a] = f64::max(g_min[a], cur[a]);
                    self.used[a] = true;
                    self.min_req[a] = f64::max(self.min_req[a], cur[a]);
                }
            }
        }
        // Any higher level <= max_level that satisfies char_level would trigger if ALL 3 attrs pass.
        for lv in (chosen + 1)..=max_level {
            let Some(hi) = reqs_for(lv) else { continue };
            for a in 0..3 {
                if hi[a] > self.base[a] {
                    g_used[a] = true;
                    g_next[a] = f64::min(g_next[a], hi[a]);
                    self.used[a] = true;
                    self.next_req[a] = f64::min(self.next_req[a], hi[a]);
                }
            }
        }
        if g_used.iter().any(|&u| u) {
            self.per_group.push((group, g_min, g_next, g_used));
            let mut rows = Vec::new();
            for lv in (1..=max_level).rev() {
                if let Some(req) = reqs_for(lv) {
                    rows.push((lv, req));
                }
            }
            let fallback = e.levels.keys().next().copied().unwrap_or(1);
            self.group_levels.push((group, fallback, rows));
        }
    }

    /// Rebuild bounds retaining only groups for which `keep(group)` is `true`.
    pub(crate) fn filter_groups(&self, keep: impl Fn(usize) -> bool) -> Self {
        let mut out = Self::empty(self.base);
        for &(g, gmin, gnext, gused) in &self.per_group {
            if !keep(g) {
                continue;
            }
            for a in 0..3 {
                if gused[a] {
                    out.used[a] = true;
                    out.min_req[a] = f64::max(out.min_req[a], gmin[a]);
                    out.next_req[a] = f64::min(out.next_req[a], gnext[a]);
                }
            }
            out.per_group.push((g, gmin, gnext, gused));
        }
        for (g, fb, rows) in &self.group_levels {
            if keep(*g) {
                out.group_levels.push((*g, *fb, rows.clone()));
            }
        }
        out
    }

    /// Compute the exact `(group, granted_skill_level)` vector for candidate player `attrs`
    /// (`[Str, Dex, Int]`), matching [`granted_skill_level`] identically.
    pub(crate) fn levels_for(&self, attrs: [f64; 3]) -> Vec<(usize, u32)> {
        self.group_levels
            .iter()
            .map(|(g, fb, rows)| {
                for &(lv, req) in rows {
                    if req[0] <= attrs[0] && req[1] <= attrs[1] && req[2] <= attrs[2] {
                        return (*g, lv);
                    }
                }
                (*g, *fb)
            })
            .collect()
    }

    /// `true` if any item-granted skill depended on at least one attribute.
    pub(crate) fn any_used(&self) -> bool {
        self.used.iter().any(|&u| u)
    }
}

/// [`resolve_skills`] building only the groups `scope` selects (see [`SkillScope`]).
pub fn resolve_skills_scoped<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions, scope: SkillScope<'_>) -> SkillSet<'a> {
    resolve_skills_scoped_inner(cx, doc, eq, player, opts, scope, None, false, None)
}

/// Collect every enabled or main-group `(GemData, corrupted)` pair in `doc` + `eq` so
/// [`crate::snapshot::BaseSnapshot`] can soundly prune `GemProperty` mods matching zero gems.
pub(crate) fn build_gem_list(cat: &SkillCatalog, doc: &BuildDoc, eq: &EquipmentState, main_group_opt: Option<u32>) -> Vec<(crate::gem::GemData, bool)> {
    let mut diags = Vec::new();
    let groups = plan_groups(cat, doc, eq, &mut diags);
    let main_group = (main_group_opt.unwrap_or(doc.selection.main_socket_group) as usize).clamp(1, groups.len().max(1));
    let mut out = Vec::new();
    for g in &groups {
        if !(g.index == main_group || g.enabled) {
            continue;
        }
        for gp in &g.gems {
            if !gp.enabled {
                continue;
            }
            if let Some(gem) = gp.gem {
                if !out.iter().any(|(x, c): &(crate::gem::GemData, bool)| x.id == gem.id && *c == gp.corrupted) {
                    out.push((gem.clone(), gp.corrupted));
                }
            }
        }
    }
    out
}

/// [`resolve_skills_scoped`] with optional pre-supplied attributes and [`GrantedAttrBounds`]
/// recording (used by traced Pass 1 so item-granted skills do not unconditionally pull `Str` /
/// `Dex` / `Int` into `Pass1Snapshot::read`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_skills_scoped_with_bounds<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions, scope: SkillScope<'_>, bounds: Option<&mut GrantedAttrBounds>, res_pools: Option<[bool; 3]>) -> SkillSet<'a> {
    resolve_skills_scoped_inner(cx, doc, eq, player, opts, scope, bounds, false, res_pools)
}

/// [`resolve_skills_scoped`] for Pass 2 sweep evaluations: skips diagnostic-only `SkillSlots`,
/// `MaxLineageCount`, `GemRequirementRow` / `skill.gem_requirement_unmet` checks, and unused
/// Pass-2 `reservation` calculations.
pub(crate) fn resolve_skills_sweep<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions, scope: SkillScope<'_>, bounds: Option<&mut GrantedAttrBounds>) -> SkillSet<'a> {
    resolve_skills_scoped_inner(cx, doc, eq, player, opts, scope, bounds, true, Some([false, false, false]))
}

/// Core implementation of [`resolve_skills_scoped`].
#[allow(clippy::too_many_arguments)]
fn resolve_skills_scoped_inner<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions, scope: SkillScope<'_>, mut bounds: Option<&mut GrantedAttrBounds>, skip_diags: bool, res_pools: Option<[bool; 3]>) -> SkillSet<'a> {
    let cat = cx.catalog;
    let mut diags = Vec::new();
    let env_set = opts.weapon_set.unwrap_or_else(|| doc_weapon_set(doc)).clamp(1, 2);
    let item_set_second = doc.active_item_set().is_some_and(|s| s.use_second_weapon_set);
    let char_level = doc.character.level as f64;
    let q0 = QueryConfig::new();
    let mut cached_attr: [Option<f64>; 3] = match bounds.as_deref() {
        Some(b) => [Some(b.base[0]), Some(b.base[1]), Some(b.base[2])],
        None => [None, None, None],
    };
    let mut groups = plan_groups(cat, doc, eq, &mut diags);
    let n = groups.len();
    let main_group = (opts.main_socket_group.unwrap_or(doc.selection.main_socket_group) as usize).clamp(1, n.max(1));

    let w1 = eq.item("Weapon 1");
    let weapon1 = Some(w1.and_then(|i| i.weapon_data.as_ref()).map(|w| w.weapon_type.clone()).unwrap_or_else(|| "None".to_string()));
    let weapon1_attack_rate = w1.and_then(|i| i.weapon_data.as_ref()).map(|w| w.attack_rate);
    let weapon2 = eq.item("Weapon 2").and_then(|i| i.weapon_data.as_ref()).map(|w| w.weapon_type.clone());
    let mode = [player.conditions.get("Buffed").copied().unwrap_or(false), player.conditions.get("Combat").copied().unwrap_or(false), player.conditions.get("Effective").copied().unwrap_or(false)];
    let weapon2_is_shield = eq.item("Weapon 2").is_some_and(|i| crate::item::is_shield_type(&i.item_type));
    let env = EnvFacts { env_set, weapon1, weapon2, weapon1_attack_rate, weapon2_is_shield, mode, doc, opts };

    // Skill slots and lineage counts (`UpdateGlobalGemCountAssignments`).
    let mut group_count = 0u32;
    let mut lineage_counts: BTreeMap<&str, (u32, Vec<usize>)> = BTreeMap::new();
    for g in groups.iter().filter(|g| g.enabled) {
        let mut counted: Option<bool> = None;
        for gp in &g.gems {
            if gp.enabled && counted.is_none() {
                if let Some(e) = gp.primary(cat).filter(|e| !e.support) {
                    counted = Some(!(gp.from_item || e.from_item || e.from_tree));
                }
            }
            if let (Some(gem), true) = (gp.gem, gp.enabled) {
                if cat.effect(&gem.granted_effect_id).is_some_and(|e| e.support && e.is_lineage) {
                    let e = lineage_counts.entry(gem.name.as_str()).or_insert((0, Vec::new()));
                    e.0 += 1;
                    e.1.push(g.index);
                }
            }
        }
        if counted == Some(true) {
            group_count += 1;
        }
    }
    if !skip_diags {
        let slots = player.sum(ModKind::Base, &q0, &["SkillSlots"]);
        if group_count as f64 > slots {
            diags.push(Diagnostic::warning("skill.skill_slots_exceeded", CAP06, "skills", format!("{group_count} gem groups exceed {slots} skill slots")));
        }
        if !lineage_counts.is_empty() {
            let max_lineage = player.sum(ModKind::Base, &q0, &["MaxLineageCount"]);
            for (name, (count, gs)) in &lineage_counts {
                if *count as f64 > max_lineage {
                    diags.push(
                        Diagnostic::warning("skill.lineage_limit", CAP06, *name, format!("lineage support {name} is socketed {count} times (limit {max_lineage})"))
                            .with_data(serde_json::json!({"count": count, "limit": max_lineage, "groups": gs})),
                    );
                }
            }
        }
    }

    // Supports per group, then active skills.
    let mut drafts: Vec<Draft<'a>> = Vec::new();
    let mut requirements = Vec::new();
    let mut support_sockets = [0.0_f64; 3];
    for g in &mut groups {
        if !(g.index == main_group || g.enabled) {
            continue;
        }
        let using_set = g.binding.using_set(item_set_second);
        let slot_name = g.slot.as_deref().map(|s| s.trim_end_matches(" Swap"));
        let props = gem_property_list(player, slot_name, "GemProperty");
        if let Some(f) = g.gems.first_mut() {
            if let (true, Some(sl), Some(gem), Some(e)) = (f.from_item, f.source_level, f.gem, f.primary(cat)) {
                if using_set == env_set {
                    let mut get_a = |idx: usize, name: &str, req: f64| -> f64 {
                        if req <= 0.0 {
                            return 0.0;
                        }
                        *cached_attr[idx].get_or_insert_with(|| round0(player.val(&q0, name)).max(0.0))
                    };
                    let attrs = Attributes {
                        str: get_a(0, "Str", gem.req_str),
                        dex: get_a(1, "Dex", gem.req_dex),
                        int: get_a(2, "Int", gem.req_int),
                    };
                    let lv = granted_skill_level(e, gem, sl, char_level, Some(attrs));
                    if let Some(b) = bounds.as_deref_mut() {
                        b.record(g.index, e, gem, sl, char_level, lv);
                    }
                    f.level = lv;
                }
            }
        }
        let mut list: Vec<SupportInstance> = Vec::new();
        let mut superseded: Vec<SupportInstance> = Vec::new();
        if g.source_item.is_none() {
            let mut cfg = QueryConfig::new();
            cfg.slot_name = slot_name;
            for v in player.list(&cfg, &["ExtraSupport"]) {
                let ModValue::List(ListPayload::Custom(t)) = &v else { continue };
                let Some(id) = t.get("skillId").and_then(Lit::as_str) else { continue };
                let se = cat.effect(id).filter(|e| e.support).or_else(|| cat.effect(&format!("Support{id}")));
                if let Some(se) = se {
                    let lv = t.get("level").and_then(Lit::as_f64).unwrap_or(1.0).max(1.0) as u32;
                    list.push(SupportInstance {
                        effect_id: se.id.clone(),
                        gem_id: cat.gem_for_effect(&se.id).map(|g| g.id.clone()),
                        name: se.name.clone(),
                        group: g.index,
                        gem_index: 0,
                        authored_level: lv,
                        level: lv,
                        quality: 0.0,
                        from_item: true,
                        superseded: false,
                        level_clamped_from: None,
                    });
                }
            }
        }
        for (k, gp) in g.gems.iter().enumerate() {
            if !gp.enabled {
                continue;
            }
            for se in gp.effects.iter().filter(|e| e.support) {
                let mut level = gp.level as i64;
                let mut quality = gp.quality;
                if let Some(gem) = gp.gem {
                    apply_gem_mods(cat, gem, false, &props, &mut level, &mut quality);
                }
                let raw = level.max(0) as u32;
                let lv = validate_gem_level(se, raw, gp.gem.map(|g| g.natural_max_level));
                let inst = SupportInstance {
                    effect_id: se.id.clone(),
                    gem_id: gp.gem.map(|g| g.id.clone()),
                    name: gp.gem.map(|g| g.name.clone()).unwrap_or_else(|| se.name.clone()),
                    group: g.index,
                    gem_index: k + 1,
                    authored_level: gp.level,
                    level: lv,
                    quality,
                    from_item: gp.from_item,
                    superseded: false,
                    level_clamped_from: (lv != raw).then_some(raw),
                };
                if lv != raw {
                    diags.push(Diagnostic::info("skill.level_out_of_table", CAP06, format!("group {} {}", g.index, se.id), format!("support level {raw} has no row; the oracle evaluates level {lv} (validateGemLevel)")));
                }
                for l in add_best_support(cat, &mut list, inst) {
                    diags.push(
                        Diagnostic::info("skill.support_superseded", CAP06, format!("group {}", g.index), format!("{} (gem {}) is superseded by a better or same-family support", l.effect_id, l.gem_index))
                            .with_data(serde_json::json!({"support": l.effect_id, "gem": l.gem_index})),
                    );
                    superseded.push(l);
                }
            }
        }
        let mut produced = false;
        let is_squire_group = g.gems.iter().any(|gp| {
            gp.enabled
                && gp.primary(cat).is_some_and(|e| crate::squire::is_squire_skill_id(&e.id))
        });
        for (k, gp) in g.gems.iter().enumerate() {
            if !gp.enabled || gp.effects.is_empty() {
                continue;
            }
            for (ei, ae) in gp.effects.iter().enumerate() {
                let global_ok = !ae.has_global_effect || gp.enable_global.get(ei).copied().unwrap_or(false);
                if ae.support || ae.hide_from_sidebar || !global_ok {
                    continue;
                }
                produced = true;
                // Passive/ascendancy-granted and item-granted skills cannot receive Gemcutter's
                // Prisms (base quality is always 0%) or Vaal Orb +1 corruption levels. External
                // `SupportedGemProperty` quality/level mods (e.g. Dialla's Desire) still apply
                // via `apply_gem_mods` below.
                let is_granted = gp.from_item
                    || ae.from_item
                    || ae.from_tree
                    || ae.id == "SquireCompanionPlayer"
                    || ae.id.starts_with("CulturalBanner");
                let mut level = gp.level as i64;
                if !is_granted {
                    if let Some(c) = gp.corrupt_level {
                        level = (level + c as i64).max(1);
                    }
                }
                let mut quality = if is_granted {
                    if gp.quality > 0.0 && !skip_diags {
                        diags.push(
                            Diagnostic::warning(
                                "skill.granted_quality_ignored",
                                CAP06,
                                &ae.name,
                                format!(
                                    "{} is granted by a passive/item and cannot take Gemcutter's Prism quality ({}% ignored)",
                                    ae.name, gp.quality
                                ),
                            )
                            .at(format!("groups[{}].gems[{}]", g.index, k + 1)),
                        );
                    }
                    0.0
                } else {
                    gp.quality
                };
                // PoE2 1.0: Player-side global `+X to Level of all <Attack/Melee/Whirling Assault>
                // Skills` (e.g. `Prism of Belief`, player Amulet/Gloves) does NOT apply to skills
                // socketed inside `Summon Squire` — only the gem's own level/corruption, linked
                // support-gem property mods, and Squire's own equipment (`gear.melee_skill_levels`)
                // scale Squire's socketed skills.
                let is_squire_socketed_skill = is_squire_group && !crate::squire::is_squire_skill_id(&ae.id);
                let gem_properties = match gp.gem {
                    Some(gem) if !is_squire_socketed_skill => {
                        apply_gem_mods(cat, gem, !is_granted && gp.corrupted, &props, &mut level, &mut quality)
                    }
                    _ => Vec::new(),
                };
                drafts.push(Draft {
                    group: g.index,
                    gem_index: k + 1,
                    effect_index: ei + 1,
                    effect: ae,
                    gem: gp.gem,
                    name_spec: gp.name_spec.clone(),
                    authored_level: gp.level,
                    level,
                    quality,
                    corrupted: gp.corrupted,
                    corrupt_level: gp.corrupt_level,
                    from_item: gp.from_item,
                    slot: g.slot.clone(),
                    binding: g.binding,
                    using_set,
                    include_full_dps: g.include_full_dps,
                    stat_set_index: gp.stat_sets.get(&ae.id).copied(),
                    skill_part: gp.skill_part,
                    stage_count: gp.stage_count,
                    minion: gp.minion.clone(),
                    minion_skill: gp.minion_skill,
                    active_count: g.group_count.unwrap_or(gp.count) as f64,
                    gem_properties,
                    supports: list.clone(),
                    superseded: superseded.clone(),
                });
            }
            if !skip_diags {
                // PoE2 1.0.1: Summon Squire checks its OWN attributes (not the player's) for
                // Skill Gems socketed in its group.
                let is_squire_socketed = is_squire_group
                    && gp.primary(cat).is_none_or(|e| !crate::squire::is_squire_skill_id(&e.id));
                if let (Some(gem), false, false) = (gp.gem, gp.from_item, is_squire_socketed) {
                    let se = gp.primary(cat);
                    let support = se.is_some_and(|e| e.support);
                    let lvl = se.map(|e| validate_gem_level(e, gp.level, Some(gem.natural_max_level))).unwrap_or(gp.level);
                    let req = se.and_then(|e| e.level(lvl)).map(|r| r.level_requirement).unwrap_or(0.0);
                    let row = GemRequirementRow {
                        group: g.index,
                        gem_index: k + 1,
                        name: gem.name.clone(),
                        level_requirement: req,
                        str: gem_stat_requirement(req, gem.req_str, support),
                        dex: gem_stat_requirement(req, gem.req_dex, support),
                        int: gem_stat_requirement(req, gem.req_int, support),
                        melee: gem.tags.iter().any(|t| t == "melee"),
                        support_gems: false,
                    };
                    let mut cur_attr = |idx: usize, name: &str| *cached_attr[idx].get_or_insert_with(|| round0(player.val(&q0, name)).max(0.0));
                    let (a_str, a_dex, a_int) = (cur_attr(0, "Str"), cur_attr(1, "Dex"), cur_attr(2, "Int"));
                    if row.str > a_str || row.dex > a_dex || row.int > a_int || req > char_level {
                        let unmet: Vec<&str> = [("Str", row.str, a_str), ("Dex", row.dex, a_dex), ("Int", row.int, a_int)].iter().filter(|(_, need, have)| need > have).map(|(n, _, _)| *n).collect();
                        diags.push(
                            Diagnostic::warning("skill.gem_requirement_unmet", CAP06, &gem.name, format!("requirements not met (level {req}, Str {}, Dex {}, Int {})", row.str, row.dex, row.int))
                                .with_data(serde_json::json!({"group": g.index, "gem": k + 1, "unmet": unmet, "level": req})),
                        );
                    }
                    requirements.push(row);
                }
            }
        }
        if g.enabled {
            // `gem.supportEffect`: the last support effect `processGrantedEffect` saw (granted
            // effect, then the additional ones) of each enabled gem.
            for gp in g.gems.iter().filter(|gp| gp.enabled) {
                let support = match gp.gem {
                    Some(gem) => std::iter::once(&gem.granted_effect_id).chain(gem.additional_granted_effects.iter()).filter_map(|id| cat.effect(id)).rfind(|e| e.support),
                    None => gp.effects.iter().copied().rfind(|e| e.support),
                };
                if let Some(e) = support.filter(|e| !e.hidden) {
                    match e.color {
                        Some(1.0) => support_sockets[0] += 1.0,
                        Some(2.0) => support_sockets[1] += 1.0,
                        Some(3.0) => support_sockets[2] += 1.0,
                        _ => {}
                    }
                }
            }
        }
        if !produced && g.enabled && g.gems.iter().any(|gp| gp.enabled) {
            diags.push(Diagnostic::info("skill.no_active_skill", CAP06, format!("group {}", g.index), "enabled group produces no active skill"));
        }
    }

    requirements.push(GemRequirementRow {
        name: "Support Gems".into(),
        str: support_sockets[0] * 5.0,
        dex: support_sockets[1] * 5.0,
        int: support_sockets[2] * 5.0,
        support_gems: true,
        ..Default::default()
    });

    // Main skill.
    let main_draft = {
        let in_main: Vec<usize> = drafts.iter().enumerate().filter(|(_, d)| d.group == main_group).map(|(i, _)| i).collect();
        match groups.get(main_group - 1) {
            Some(_) if !in_main.is_empty() => {
                let authored = doc.groups().get(main_group - 1).map(|g| g.main_active_skill.max(1) as usize).unwrap_or(1);
                let pick = opts.main_active_skill.map(|a| a.max(1) as usize).unwrap_or(authored).min(in_main.len());
                Some(in_main[pick - 1])
            }
            _ => None,
        }
    };

    // Build mod lists: support-granted active skills last (they inherit levels).
    let keep = match scope {
        SkillScope::All => None,
        SkillScope::MainAnd(names) => scoped_groups(cat, player, &groups, main_group, names),
    };
    let deferred = |d: &Draft<'_>| d.gem.is_some_and(|g| cat.effect(&g.granted_effect_id).is_some_and(|e| e.support));
    let order: Vec<usize> = (0..drafts.len()).filter(|&i| !deferred(&drafts[i])).chain((0..drafts.len()).filter(|&i| deferred(&drafts[i]))).collect();
    let mut built: Vec<Option<ActiveSkill<'a>>> = (0..drafts.len()).map(|_| None).collect();
    // The corruption level of the supported gem is not inherited.
    let corrupt_levels: Vec<i32> = drafts.iter().map(|d| if d.corrupted { d.corrupt_level.unwrap_or(0) } else { 0 }).collect();
    let mut slots_d: Vec<Option<Draft<'a>>> = drafts.into_iter().map(Some).collect();
    for i in order {
        if keep.as_ref().is_some_and(|k| slots_d[i].as_ref().is_some_and(|d| !k.contains(&d.group))) {
            continue;
        }
        let Some(d) = slots_d[i].take() else { continue };
        let inherited = if deferred(&d) {
            built.iter().enumerate().filter_map(|(j, s)| Some((j, s.as_ref()?))).find(|(_, s)| s.group == d.group && !s.gem.is_some_and(|g| cat.effect(&g.granted_effect_id).is_some_and(|e| e.support)) && s.supports.iter().any(|sp| sp.gem_index == d.gem_index)).map(|(j, s)| s.level.saturating_add_signed(-corrupt_levels[j]).max(1))
        } else {
            None
        };
        built[i] = Some(build_skill_ex(cx, d, Some(player), &env, inherited, None, res_pools, &mut diags));
    }
    // Omitted skills keep their full-list positions; the main group is always built.
    let omitted: Vec<usize> = built.iter().enumerate().filter(|(_, b)| b.is_none()).map(|(i, _)| i).collect();
    let mut skills: Vec<ActiveSkill<'a>> = built.into_iter().flatten().collect();
    let mut main_skill = main_draft.map(|i| i - omitted.iter().take_while(|&&o| o < i).count());
    if main_skill.is_none() {
        if let Some(e) = cat.effect(DEFAULT_SKILL_ID) {
            let d = Draft {
                group: 0,
                gem_index: 0,
                effect_index: 1,
                effect: e,
                gem: None,
                name_spec: e.name.clone(),
                authored_level: 1,
                level: 1,
                quality: 0.0,
                corrupted: false,
                corrupt_level: None,
                from_item: false,
                slot: None,
                binding: WeaponSetBinding::Both,
                using_set: env_set,
                include_full_dps: false,
                stat_set_index: Some(1),
                skill_part: None,
                stage_count: None,
                minion: None,
                minion_skill: None,
                active_count: 1.0,
                gem_properties: Vec::new(),
                supports: Vec::new(),
                superseded: Vec::new(),
            };
            skills.push(build_skill_ex(cx, d, Some(player), &env, None, None, res_pools, &mut diags));
            main_skill = Some(skills.len() - 1);
        }
    }

    for i in 0..skills.len() {
        skills[i].crossbow_ammo = crossbow_ammo_for(cat, &skills, i);
        if skills[i].has_type(cat, "IsBlasphemy") && res_pools != Some([false, false, false]) {
            let n = blasphemy_instances(&skills, i);
            skills[i].reservation = reservation_with_pools(cat, &skills[i], n, res_pools);
        }
    }
    if res_pools != Some([false, false, false]) {
        let bound: BTreeSet<&str> = skills
            .iter()
            .filter(|s| s.cfg.skill_name.starts_with("Spectre:") && s.reservation.spirit.flat > 0.0)
            .map(|s| s.cfg.skill_name.as_str())
            .collect();
        if !bound.is_empty() {
            diags.push(Diagnostic::info(
                "skill.spectre_spirit_estimate",
                CAP06,
                bound.into_iter().collect::<Vec<_>>().join(", "),
                "Spirit cost is an estimate: 1.0 made weaker Spectres up to 35% cheaper, but the client data does not say by how much each one",
            ));
        }
    }
    // PoE2 1.0 `Enduring Legacy` (granted by The Fallen Formation):
    // Reserves 60 Spirit per socketed Banner skill, replacing each Banner's standalone 30-Spirit
    // reservation while honoring each Banner's ReservationEfficiency (e.g. Q20 = 10%) and any
    // additional flat reservation / multipliers from supports (e.g. Refraction II +10 Spirit).
    if res_pools != Some([false, false, false]) {
        let el_indices: Vec<usize> = skills
            .iter()
            .enumerate()
            .filter(|(_, s)| s.effect.id == "EnduringLegacyReservationPlayer" && s.disabled.is_none())
            .map(|(i, _)| i)
            .collect();
        for el_i in el_indices {
            let el_group = skills[el_i].group;
            let banner_idxs: Vec<usize> = skills
                .iter()
                .enumerate()
                .filter(|&(j, t)| {
                    j != el_i
                        && t.group == el_group
                        && t.disabled.is_none()
                        && t.has_type(cat, "Banner")
                        && t.supports.iter().any(|sp| sp.effect_id == "SupportEnduringLegacyReservationPlayer")
                })
                .map(|(j, _)| j)
                .collect();
            if !banner_idxs.is_empty() {
                let mut raw_total = 0.0_f64;
                let mut base_total = 0.0_f64;
                for &j in &banner_idxs {
                    let b = &skills[j];
                    let prev = b.reservation.spirit;
                    let extra = (prev.base_flat - 30.0).max(0.0);
                    let b_base = 60.0 + extra;
                    base_total += b_base;
                    let eff_denom = (1.0 + prev.efficiency.max(-100.0) / 100.0) * prev.efficiency_more;
                    if prev.more > 0.0 && prev.inc > -100.0 && eff_denom > 0.0 {
                        let mult = b.reservation.multiplier.max(0.0);
                        raw_total += b_base * mult * (100.0 + prev.inc) / 100.0 * prev.more / eff_denom;
                    }
                    skills[j].reservation.spirit = PoolReservation::default();
                }
                skills[el_i].reservation.applies = true;
                skills[el_i].reservation.spirit = PoolReservation {
                    flat: round0(raw_total).max(0.0),
                    base_flat: base_total,
                    ..Default::default()
                };
            }
        }
    }

    let other_set_groups = groups
        .iter()
        .filter(|g| g.enabled && g.binding.using_set(item_set_second) != env_set && (g.source_item.is_none() || g.gems.len() > 1 || g.include_full_dps))
        .map(|g| g.index)
        .collect();
    SkillSet { skills, main_skill, weapon_set: env_set, main_socket_group: main_group, group_count, other_set_groups, requirements, diagnostics: diags, omitted }
}
