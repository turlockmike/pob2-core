//! Active gem role inventory and per-consumer state evaluation helpers.

use std::collections::{BTreeMap, BTreeSet};

use pob2_model::BuildDoc;

use super::apl::slug;
use super::ComboSkill;
use crate::fulldps::FullDpsResult;
use crate::gem::{GemData, GrantedEffect, SkillCatalog};
use crate::overlay::{StatSelector, StatSource};

/// The catalog gem and granted effect of a socketed gem.
// @spec CAP-08#6.10, CAP-06#4.1
pub(crate) fn gem_effect<'c>(cat: &'c SkillCatalog, g: &pob2_model::GemInstance) -> (Option<&'c GemData>, Option<&'c GrantedEffect>) {
    let gem = g.resolved_gem.as_deref().and_then(|k| cat.gem(k)).or_else(|| g.gem_id.as_deref().and_then(|k| cat.gem_by_game_id(k))).or_else(|| cat.gem_for_display_name(&g.name_spec));
    let eff = g.skill_id.as_deref().and_then(|id| cat.effect(id)).or_else(|| gem.and_then(|x| cat.effect(&x.granted_effect_id)));
    (gem, eff)
}

/// Every stat name of an effect (constant stats and level stats of all stat sets), lower-case.
// @spec CAP-08#6.10
fn stat_names(e: &GrantedEffect) -> Vec<String> {
    e.stat_sets.iter().flat_map(|s| s.constant_stats.iter().map(|c| c.0.to_lowercase()).chain(s.stats.iter().map(|x| x.to_lowercase()))).collect()
}

/// A constant stat (first stat set that has it) or the stat's value at `level`.
// @spec CAP-08#6.10
fn effect_stat(e: &GrantedEffect, level: u32, name: &str) -> Option<f64> {
    for s in &e.stat_sets {
        if let Some(c) = s.constant_stats.iter().find(|c| c.0 == name) {
            return Some(c.1);
        }
        if let Some(i) = s.stats.iter().position(|x| x == name) {
            let lv = s.levels.get(&level).or_else(|| s.levels.values().next_back());
            if let Some(v) = lv.and_then(|l| l.values.get(&(i + 1))) {
                return Some(*v);
            }
        }
    }
    None
}

/// Skill type names of an effect.
// @spec CAP-08#6.10
fn type_names(cat: &SkillCatalog, e: &GrantedEffect) -> BTreeSet<String> {
    e.skill_types.iter().filter_map(|t| cat.skill_types.name(*t)).map(str::to_string).collect()
}

/// Inventory entry before cadence is read.
#[derive(Debug, Clone)]
pub(super) struct Raw {
    pub(super) skill: ComboSkill,
    /// Main active skill of its group (its cadence comes from the group's evaluation).
    pub(super) main_of_group: bool,
    pub(super) cat_cast_time: f64,
    pub(super) cat_uses: f64,
    /// Kind of the timed state (`exposure`, `curse`, ...).
    pub(super) state_kind: Option<String>,
    /// Exposure: detonation time after support increases (s).
    pub(super) detonation: f64,
    pub(super) secondary_duration: f64,
    pub(super) base_duration: f64,
    pub(super) curse_delay: f64,
    pub(super) counters_gain: BTreeMap<String, f64>,
    pub(super) counters_spend: BTreeMap<String, f64>,
}

/// Classify every enabled active gem of `doc`.
// @spec CAP-08#6.10, CAP-06#6.1
pub(super) fn inventory(cat: &SkillCatalog, doc: &BuildDoc) -> Vec<Raw> {
    let mut out = Vec::new();
    for (gi, grp) in doc.groups().iter().enumerate() {
        if !grp.enabled {
            continue;
        }
        let group = gi as u32 + 1;
        let weapon_set = match (grp.set1, grp.set2) {
            (true, false) => Some(1),
            (false, true) => Some(2),
            _ => None,
        };
        let support_stats: Vec<(String, f64)> = grp
            .gems
            .iter()
            .filter(|g| g.enabled)
            .filter_map(|g| gem_effect(cat, g).1.filter(|e| e.support).map(|e| (e, g.level)))
            .flat_map(|(e, _)| e.stat_sets.iter().take(1).flat_map(|s| s.constant_stats.iter().map(|(k, v)| (k.to_lowercase(), *v))).collect::<Vec<_>>())
            .collect();
        let support_sum = |pred: &dyn Fn(&str) -> bool| support_stats.iter().filter(|(k, _)| pred(k)).map(|(_, v)| v).sum::<f64>();
        let support_final = |pred: &dyn Fn(&str) -> bool| support_stats.iter().filter(|(k, _)| pred(k)).fold(1.0, |a, (_, v)| a * (1.0 + v / 100.0));
        let has_seal_support = support_stats.iter().any(|(k, _)| k.contains("seal"));
        let actives: Vec<(usize, &pob2_model::GemInstance, &GrantedEffect)> = grp.gems.iter().enumerate().filter(|(_, g)| g.enabled).filter_map(|(i, g)| gem_effect(cat, g).1.filter(|e| !e.support).map(|e| (i, g, e))).collect();
        let aura_curses = actives.iter().any(|(_, _, e)| stat_names(e).iter().any(|s| s == "curse_apply_as_aura"));
        for (n, (i, g, e)) in actives.iter().enumerate() {
            let types = type_names(cat, e);
            let stats = stat_names(e);
            let has = |s: &str| stats.iter().any(|x| x.contains(s));
            let ty = |t: &str| types.contains(t);
            let name = if g.name_spec.is_empty() { e.name.clone() } else { g.name_spec.clone() };
            let lname = name.to_lowercase();
            let mut roles: Vec<&str> = Vec::new();
            let minion_like = ty("CreatesMinion") || ty("Minion");
            let persistent_type = ty("Persistent");
            let mut persistent = false;
            if persistent_type && minion_like {
                roles.push("persistent_minion");
                persistent = true;
            }
            if ty("SummonsTotem") || (ty("Totem") && e.skill_totem_id.is_some()) {
                roles.push("totem");
                persistent = true;
            }
            if persistent_type && (ty("Aura") || ty("IsBlasphemy")) {
                roles.push("persistent_aura");
                persistent = true;
            }
            let mut state_kind = None;
            if ty("AppliesCurse") {
                roles.push("curse");
                if aura_curses {
                    persistent = true;
                }
                state_kind = Some("curse");
            }
            if ty("Mark") {
                roles.push("mark");
                state_kind = Some("mark");
            }
            if has("exposure") {
                roles.push("exposure");
                state_kind = Some("exposure");
            }
            if ty("Offering") {
                roles.push("offering");
                state_kind = Some("offering");
            }
            if ty("Buff") && ty("Duration") && !persistent && state_kind.is_none() {
                roles.push("buff");
                state_kind = Some("buff");
            }
            if (has("armour_break") || has("break_armour") || has("broken_armour")) && !has("consume") {
                roles.push("armour_break");
            }
            if has("consume") && (has("broken") || has("armour")) {
                roles.push("armour_consume");
            }
            if lname.contains("gas") || has("gas_cloud") {
                roles.push("gas_cloud");
            }
            if lname.contains("detonat") || has("detonate_") {
                roles.push("detonator");
            }
            if lname.contains("flame wall") || has("flame_wall") || has("firewall") {
                roles.push("flame_wall");
                state_kind = state_kind.or(Some("flame_wall"));
            }
            if lname.contains("tempest bell") || has("tempest_bell") {
                roles.push("tempest_bell");
                state_kind = state_kind.or(Some("tempest_bell"));
            }
            if ty("GeneratesInfusion") {
                roles.push("infusion");
            }
            if types.iter().any(|t| t.contains("ConsumesInfusion") || t.contains("InfusionConsumer")) {
                roles.push("infusion_spender");
            }
            if (has("charge") && (has("gain") || has("generate") || has("grant"))) && !has("consume") {
                roles.push("charge_generator");
            }
            if has("charge") && (has("consume") || has("spend")) {
                roles.push("charge_spender");
            }
            if has_seal_support || has("seal") {
                roles.push("seal");
            }
            if has("combo") {
                roles.push(if has("consume") || has("spend") || has("finisher") { "combo_spender" } else { "combo_builder" });
            }
            if ty("Damage") || (ty("Attack") && !minion_like) {
                roles.push("damage");
            }
            if weapon_set.is_some() && state_kind.is_some() {
                roles.push("weapon_set_debuff");
            }
            if persistent {
                state_kind = state_kind.filter(|k| *k == "curse");
            }
            let level = g.level.max(1);
            let detonation = effect_stat(e, level, "base_skill_detonation_time").map_or(0.0, |v| v / 1000.0) * (1.0 + support_sum(&|k| k == "skill_detonation_time_+%") / 100.0);
            let secondary_duration = effect_stat(e, level, "base_secondary_skill_effect_duration").map_or(0.0, |v| v / 1000.0);
            let base_duration = effect_stat(e, level, "base_skill_effect_duration").map_or(0.0, |v| v / 1000.0);
            let curse_delay = effect_stat(e, level, "curse_delay_duration_ms").map_or(0.0, |v| v / 1000.0) * support_final(&|k| k.ends_with("curse_delay_+%_final"));
            let cat_uses = e.level(level).or_else(|| e.levels.values().next_back()).and_then(|l| l.values.get("storedUses").copied()).unwrap_or(1.0);
            let mut counters_gain = BTreeMap::new();
            let mut counters_spend = BTreeMap::new();
            for r in &roles {
                match *r {
                    "infusion" => {
                        counters_gain.insert("infusions".to_string(), 1.0);
                    }
                    "infusion_spender" => {
                        counters_spend.insert("infusions".to_string(), 1.0);
                    }
                    "armour_break" => {
                        counters_gain.insert("broken_armour".to_string(), 1.0);
                    }
                    "armour_consume" => {
                        counters_spend.insert("broken_armour".to_string(), -1.0);
                    }
                    "gas_cloud" => {
                        counters_gain.insert("gas_clouds".to_string(), 1.0);
                    }
                    "detonator" if !roles.contains(&"gas_cloud") => {
                        counters_spend.insert("gas_clouds".to_string(), -1.0);
                    }
                    "charge_generator" => {
                        counters_gain.insert("charges".to_string(), 1.0);
                    }
                    "charge_spender" => {
                        counters_spend.insert("charges".to_string(), -1.0);
                    }
                    "combo_builder" => {
                        counters_gain.insert("combo".to_string(), 1.0);
                    }
                    "combo_spender" => {
                        counters_spend.insert("combo".to_string(), -1.0);
                    }
                    _ => {}
                }
            }
            out.push(Raw {
                skill: ComboSkill {
                    group,
                    index: *i as u32 + 1,
                    name: name.clone(),
                    slug: slug(&name),
                    effect_id: e.id.clone(),
                    roles: roles.iter().map(|r| r.to_string()).collect(),
                    persistent,
                    weapon_set,
                    ..Default::default()
                },
                main_of_group: n + 1 == grp.main_active_skill.max(1) as usize,
                cat_cast_time: e.cast_time.unwrap_or(0.0),
                cat_uses,
                state_kind: state_kind.map(str::to_string),
                detonation,
                secondary_duration,
                base_duration,
                curse_delay,
                counters_gain,
                counters_spend,
            });
        }
    }
    out
}

/// Cadence outputs read from each group's main-skill evaluation.
pub(super) const CADENCE_KEYS: &[&str] = &["CastRate", "Speed", "Cooldown", "Duration", "DurationMod", "TotalDPS", "ChannelTime", "EffectiveReloadTime", "TotalFiringTime", "EffectiveBoltCount"];

// ---------------------------------------------------------------------------------------------
// Memoized states
// ---------------------------------------------------------------------------------------------

/// One memoized combat state: continuous DPS and its per-consumer split.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct StateEval {
    pub(super) full_dps: f64,
    pub(super) il: f64,
    /// Σ `dps × count` of the Full DPS rows per consumer node id (`g<group>` / `ailment:<src>`).
    pub(super) consumers: BTreeMap<String, f64>,
    /// Rows of player payoff skills (removed from the continuous DPS; they deal damage per use).
    pub(super) player_rows: f64,
}

/// Split a Full DPS result per consumer.
// @spec CAP-08#6.10, CAP-08#6.6
pub(super) fn state_eval(f: &FullDpsResult, payoff_groups: &BTreeSet<u32>) -> StateEval {
    let mut s = StateEval { full_dps: f.full_dps, ..Default::default() };
    let src = StatSource { eval: None, fulldps: Some(f), used_full_dps: f.has_rows() };
    s.il = StatSelector::Il.read_stat(&src).ok().flatten().unwrap_or(0.0);
    let mut by_source: BTreeMap<&str, u32> = BTreeMap::new();
    for r in &f.skills {
        let v = r.dps * r.count;
        if payoff_groups.contains(&r.group) && !r.is_minion {
            s.player_rows += v;
        }
        *s.consumers.entry(format!("g{}", r.group)).or_insert(0.0) += v;
        by_source.entry(r.source.as_str()).or_insert(r.group);
    }
    for (k, b) in &f.best_ailments {
        if b.dps > 0.0 {
            let base = b.source.trim_end_matches(crate::overlay::IL_SUFFIX).trim();
            let id = match by_source.get(base).or_else(|| by_source.get(b.source.as_str())) {
                Some(g) => format!("g{g}"),
                None => format!("ailment:{}", b.source),
            };
            let _ = k;
            *s.consumers.entry(id).or_insert(0.0) += b.dps;
        }
    }
    s
}

impl StateEval {
    // @spec CAP-08#6.10
    pub(super) fn continuous(&self) -> f64 {
        self.full_dps - self.player_rows
    }
}
