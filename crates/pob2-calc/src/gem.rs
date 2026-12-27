//! Gems and granted effects from the Data Pack (docs/specs/CAP-06 §4.1) and the per-gem math of
//! CAP-06 §6.2 / §6.3 / §6.5: skill-type postfix expressions (`doesTypeExpressionMatch`),
//! `gemIsType`, the gem attribute requirement formula, `getGrantedSkillLevel`, the oracle's
//! `validateGemLevel`, `buildSkillInstanceStats` (quality, level rows, interpolation 1/2/3,
//! constant stats) and the SkillStatMap translation of instance stats into typed [`Mod`]s
//! (`mergeStatSet`: `div` / `mult` / `base` / `value`, groups, scalar multipliers, GlobalEffect
//! selection, `notMinionStat`), with behavior hooks recorded by id.
//!
//! Everything is decoded once from the pack into a [`SkillCatalog`]; nothing here knows any
//! specific skill.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Pack;
use pob2_mods::lit::Lit;
use pob2_mods::{ListPayload, Mod, ModDB, ModKind, ModValue, QueryConfig, Tag, TagKind};
use serde_json::{Map, Value as J};

use crate::modjson::mod_from_oracle_json;

// ---------------------------------------------------------------------------
// Skill types
// ---------------------------------------------------------------------------

/// `Data/Global.lua` `SkillType` enum from the pack (name → id) with the postfix operators.
#[derive(Debug, Clone, Default)]
pub struct SkillTypeTable {
    by_name: BTreeMap<String, u32>,
    by_id: BTreeMap<u32, String>,
    pub and: u32,
    pub or: u32,
    pub not: u32,
}

impl SkillTypeTable {
    /// Build from a `name → id` table (`SkillType` of the pack globals).
    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, u32)>) -> SkillTypeTable {
        let mut t = SkillTypeTable::default();
        for (name, id) in pairs {
            t.by_id.insert(id, name.clone());
            t.by_name.insert(name, id);
        }
        t.and = t.id("AND").unwrap_or(u32::MAX);
        t.or = t.id("OR").unwrap_or(u32::MAX - 1);
        t.not = t.id("NOT").unwrap_or(u32::MAX - 2);
        t
    }

    /// Id of a skill type by enum name.
    pub fn id(&self, name: &str) -> Option<u32> {
        self.by_name.get(name).copied()
    }

    /// Enum name of a skill type id.
    pub fn name(&self, id: u32) -> Option<&str> {
        self.by_id.get(&id).map(String::as_str)
    }

    /// `true` when `types` contains the named type.
    pub fn has(&self, types: &BTreeSet<u32>, name: &str) -> bool {
        self.id(name).is_some_and(|id| types.contains(&id))
    }
}

/// `calcLib.doesTypeExpressionMatch`: evaluate a pre-tokenised postfix expression over
/// `AND` / `OR` / `NOT`; a leftover stack value that is true makes the expression match.
pub fn does_type_expression_match(check: &[u32], types: &BTreeSet<u32>, minion: Option<&BTreeSet<u32>>, t: &SkillTypeTable) -> bool {
    let mut stack: Vec<bool> = Vec::with_capacity(check.len());
    for &ty in check {
        if ty == t.or {
            let other = stack.pop().unwrap_or(false);
            if let Some(top) = stack.last_mut() {
                *top = *top || other;
            }
        } else if ty == t.and {
            let other = stack.pop().unwrap_or(false);
            if let Some(top) = stack.last_mut() {
                *top = *top && other;
            }
        } else if ty == t.not {
            if let Some(top) = stack.last_mut() {
                *top = !*top;
            }
        } else {
            stack.push(types.contains(&ty) || minion.is_some_and(|m| m.contains(&ty)));
        }
    }
    stack.into_iter().any(|b| b)
}

// ---------------------------------------------------------------------------
// Decoded data
// ---------------------------------------------------------------------------

/// One gem (`Data/Gems.lua`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GemData {
    /// Pack gem key (`Metadata/Items/Gems/SkillGemFrostBomb`).
    pub id: String,
    pub name: String,
    pub base_type_name: Option<String>,
    pub game_id: String,
    pub variant_id: String,
    pub granted_effect_id: String,
    pub additional_granted_effects: Vec<String>,
    /// `gemData.grantedEffectDisplayOrder` (0-based positions into the unordered list).
    pub granted_effect_display_order: Vec<usize>,
    pub support: bool,
    /// Set tag keys (`gemData.tags`), lower-case as authored.
    pub tags: Vec<String>,
    pub gem_family: Vec<String>,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
    pub tier: f64,
    pub natural_max_level: u32,
}

impl GemData {
    /// `gem.grantedEffectList` ids: the granted effect then the additional ones, reordered by
    /// `grantedEffectDisplayOrder` exactly as `Data.lua` does (an out-of-range or reused
    /// position keeps the effect at that slot; unused effects are appended in order).
    pub fn granted_effect_list(&self) -> Vec<&str> {
        let list: Vec<&str> = std::iter::once(self.granted_effect_id.as_str()).chain(self.additional_granted_effects.iter().map(String::as_str)).collect();
        if self.granted_effect_display_order.is_empty() {
            return list;
        }
        let mut used = vec![false; list.len().max(self.granted_effect_display_order.len())];
        let mut out = Vec::with_capacity(list.len());
        for (i, &order) in self.granted_effect_display_order.iter().enumerate() {
            if order < list.len() && !used[order] {
                out.push(list[order]);
                used[order] = true;
            } else if i < list.len() {
                out.push(list[i]);
                used[i] = true;
            }
        }
        for (i, e) in list.iter().enumerate() {
            if !used[i] {
                out.push(e);
            }
        }
        out
    }

    /// `gemData.tags[tag]`.
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}

/// One `grantedEffect.levels[n]` row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LevelRow {
    pub level_requirement: f64,
    /// `cost` table (`Mana`, `Life`, `ManaPerMinute`, …).
    pub cost: BTreeMap<String, f64>,
    /// Every other numeric field (`cooldown`, `storedUses`, `critChance`, `baseMultiplier`,
    /// `attackSpeedMultiplier`, `attackTime`, `spiritReservationFlat`, `manaMultiplier`,
    /// `reservationMultiplier`, `PvPDamageMultiplier`, `damageEffectiveness`, …).
    pub values: BTreeMap<String, f64>,
}

impl LevelRow {
    /// Numeric field of the row.
    pub fn get(&self, key: &str) -> Option<f64> {
        if key == "levelRequirement" {
            return Some(self.level_requirement);
        }
        self.values.get(key).copied()
    }
}

/// One `statSet.levels[n]` row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatSetLevel {
    /// Positional stat values (`[1] .. [n]`), keyed by 1-based index.
    pub values: BTreeMap<usize, f64>,
    pub interpolation: Vec<u32>,
    pub actor_level: Option<f64>,
    /// Named numeric fields that override the granted-effect row (`baseMultiplier`, `critChance`).
    pub extra: BTreeMap<String, f64>,
}

/// One entry inside a stat map list: a mod, or a group sharing one value with its own scale.
#[derive(Debug, Clone, PartialEq)]
pub enum StatMapItem {
    Mod(Mod),
    Group(StatMapEntry),
}

/// `statMap[stat]`: mods with `value` / `mult` / `div` / `base`, a `skillFlag`, or a hook.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatMapEntry {
    pub items: Vec<StatMapItem>,
    pub value: Option<f64>,
    pub mult: Option<f64>,
    pub div: Option<f64>,
    pub base: Option<f64>,
    pub skill_flag: Option<String>,
    /// `fakeHitAilment`: the skill never hits; its damage only seeds this ailment.
    pub fake_hit_ailment: Option<String>,
    /// Behavior hook id when the entry is Lua code (`{"$hook": id}`).
    pub hook: Option<String>,
}

impl StatMapEntry {
    /// Scaled value of a stat through this entry (`value or stat × mult × scalar / div + base`).
    pub fn scale(&self, stat: f64, scalar: f64) -> f64 {
        self.value.unwrap_or(stat * self.mult.unwrap_or(1.0) * scalar / self.div.unwrap_or(1.0) + self.base.unwrap_or(0.0))
    }
}

/// One `grantedEffect.statSets[n]`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatSet {
    pub label: String,
    pub base_effectiveness: Option<f64>,
    pub incremental_effectiveness: f64,
    pub damage_incremental_effectiveness: f64,
    pub base_flags: Vec<String>,
    pub constant_stats: Vec<(String, f64)>,
    pub stats: Vec<String>,
    pub levels: BTreeMap<u32, StatSetLevel>,
    pub stat_map: BTreeMap<String, StatMapEntry>,
    pub not_minion_stat: Vec<String>,
    pub base_mods: Vec<Mod>,
}

/// One granted effect (`Data/Skills/*.lua`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GrantedEffect {
    pub id: String,
    pub name: String,
    pub support: bool,
    pub hidden: bool,
    pub hide_from_sidebar: bool,
    pub from_item: bool,
    pub from_tree: bool,
    /// `grantedEffect.legacy` (retired support kept for old builds; not in the gem selector).
    pub legacy: bool,
    pub color: Option<f64>,
    /// `grantedEffect.skillTotemId` (index into `data.totemLifeMult`).
    pub skill_totem_id: Option<f64>,
    pub cast_time: Option<f64>,
    pub skill_types: BTreeSet<u32>,
    pub minion_skill_types: Option<BTreeSet<u32>>,
    pub add_skill_types: Vec<u32>,
    pub exclude_skill_types: Vec<u32>,
    pub require_skill_types: Vec<u32>,
    pub ignore_minion_types: bool,
    pub gem_family: Vec<String>,
    pub is_lineage: bool,
    pub is_trigger: bool,
    pub cannot_be_supported: bool,
    pub support_gems_only: bool,
    pub plus_version_of: Option<String>,
    pub weapon_types: Vec<String>,
    pub add_flags: Vec<String>,
    pub minion_list: Vec<String>,
    /// `minionList` is present (Lua: an empty table is still truthy — Spectre / Companion).
    pub minion_list_present: bool,
    /// `minionUses` item slots (the minion uses the player's item in each slot), sorted.
    pub minion_uses: Vec<String>,
    /// `minionHasItemSet` (the minion uses an item set; item sets are not modelled).
    pub minion_has_item_set: bool,
    pub levels: BTreeMap<u32, LevelRow>,
    pub quality_stats: Vec<(String, f64)>,
    pub alt_quality_stats: Vec<(String, f64)>,
    pub stat_sets: Vec<StatSet>,
    /// Behavior hook ids carried by the effect (`preDamageFunc`, stat-map closures).
    pub hooks: Vec<String>,
    /// A stat map or base mod carries a `GlobalEffect` tag (`grantedEffect.hasGlobalEffect`).
    pub has_global_effect: bool,
}

impl GrantedEffect {
    /// `grantedEffect.levels[level]`.
    pub fn level(&self, level: u32) -> Option<&LevelRow> {
        self.levels.get(&level)
    }

    /// `#grantedEffect.levels` (largest contiguous key from 1, Lua border).
    pub fn level_border(&self) -> u32 {
        let mut n = 0;
        while self.levels.contains_key(&(n + 1)) {
            n += 1;
        }
        n
    }
}

/// Minion facts a skill reads (display rename, spectre / companion reservation).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MonsterInfo {
    pub name: String,
    pub spectre_reservation: Option<f64>,
    pub companion_reservation: Option<f64>,
}

/// Resource cost row of `data.costs` (`Resource`, `Divisor`).
#[derive(Debug, Clone, PartialEq)]
pub struct CostRow {
    pub resource: String,
    pub stat: String,
    pub divisor: f64,
}

/// All gems, granted effects and the global SkillStatMap of one pack, decoded once.
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    pub gems: BTreeMap<String, GemData>,
    pub effects: BTreeMap<String, GrantedEffect>,
    /// `Data/SkillStatMap.lua`.
    pub global_stat_map: BTreeMap<String, StatMapEntry>,
    pub skill_types: SkillTypeTable,
    /// Hook id → natively implemented (pack hook registry).
    pub hooks: BTreeMap<String, bool>,
    pub costs: Vec<CostRow>,
    /// `data.gameConstants.SkillDamageBaseEffectiveness`.
    pub base_effectiveness: f64,
    /// Leave out the stats Path of Building has no mapping for, as [`crate::GameData::pob_model`].
    pub pob_model: bool,
    /// `ModFlag` name → bits (pack globals), for weapon-type flags.
    pub mod_flag_bits: BTreeMap<String, u64>,
    /// Minion / spectre id → display name and Spirit reservations.
    pub monsters: BTreeMap<String, MonsterInfo>,
    /// `env.data.minions[id]` decoded once (CAP-07 §4.2, §10.6): minion keys, then spectre
    /// metadata ids not shadowed by a minion key.
    pub templates: BTreeMap<String, std::sync::Arc<crate::minions::MinionTemplate>>,
    pub(crate) gem_by_effect: BTreeMap<String, String>,
    pub(crate) gem_by_variant: BTreeMap<String, String>,
    pub(crate) gem_by_game_id: BTreeMap<String, String>,
    pub(crate) gem_by_name: BTreeMap<String, Vec<String>>,
    /// `data.gemForBaseName` (lower-case; supports carry ` support`).
    pub(crate) gem_by_base_name: BTreeMap<String, String>,
    /// `calcLib.getGameIdFromGemName(name, true)` for every `data.gemForBaseName` key (the
    /// `cfg.gem_game_ids` table of `includeTransfigured` `SkillName` tags; PoE2 has no Vaal gems).
    pub gem_game_ids: std::sync::Arc<BTreeMap<String, String>>,
}

// ---------------------------------------------------------------------------
// JSON decoding helpers
// ---------------------------------------------------------------------------

/// Number field.
fn num(v: Option<&J>) -> Option<f64> {
    v.and_then(J::as_f64)
}

/// Boolean field (absent = false).
fn flag(o: &J, key: &str) -> bool {
    o.get(key).and_then(J::as_bool).unwrap_or(false)
}

/// Skill-type set: `{ "12": true, … }` or an array of ids.
fn type_set(v: Option<&J>) -> BTreeSet<u32> {
    match v {
        Some(J::Object(o)) => o.iter().filter(|(_, x)| x.as_bool().unwrap_or(true)).filter_map(|(k, _)| k.parse().ok()).collect(),
        Some(J::Array(a)) => a.iter().filter_map(J::as_u64).map(|x| x as u32).collect(),
        _ => BTreeSet::new(),
    }
}

/// Ordered skill-type token list (postfix expressions).
fn type_list(v: Option<&J>) -> Vec<u32> {
    crate::constants::jseq(v).iter().filter_map(J::as_u64).map(|x| x as u32).collect()
}

/// String list: an array of strings, a single string, or the true keys of an object.
fn str_list(v: Option<&J>) -> Vec<String> {
    match v {
        Some(J::Array(a)) => a.iter().filter_map(J::as_str).map(str::to_string).collect(),
        Some(J::String(s)) => vec![s.clone()],
        Some(J::Object(o)) => o.iter().filter(|(_, x)| x.as_bool().unwrap_or(false)).map(|(k, _)| k.clone()).collect(),
        _ => Vec::new(),
    }
}

/// `[[stat, value, …], …]` pairs (`qualityStats`, `constantStats`).
fn stat_pairs(v: Option<&J>) -> Vec<(String, f64)> {
    v.and_then(J::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1).and_then(J::as_f64).unwrap_or(0.0))))
        .collect()
}

/// Lua level table: an array (1-based) or an object keyed by level number.
fn level_table(v: Option<&J>) -> Vec<(u32, &J)> {
    match v {
        Some(J::Array(a)) => a.iter().enumerate().map(|(i, x)| (i as u32 + 1, x)).collect(),
        Some(J::Object(o)) => {
            let mut out: Vec<(u32, &J)> = o.iter().filter_map(|(k, x)| k.parse().ok().map(|n| (n, x))).collect();
            out.sort_by_key(|(n, _)| *n);
            out
        }
        _ => Vec::new(),
    }
}

/// Raw IR mod constructor → the oracle mod JSON form (`$ctor` `skill` → `SkillData {key,value}`,
/// `flag` → value `true`), recursively for wrapped `value.mod`.
fn ir_mod_json(v: &J) -> J {
    let Some(o) = v.as_object() else { return v.clone() };
    let mut x: Map<String, J> = o.clone();
    let ctor = x.remove("$ctor");
    match ctor.as_ref().and_then(J::as_str) {
        Some("skill") => {
            let key = x.remove("key").unwrap_or(J::Null);
            let mut payload = Map::new();
            payload.insert("key".into(), key);
            if let Some(val) = x.remove("value") {
                payload.insert("value".into(), val);
            }
            x.insert("value".into(), J::Object(payload));
        }
        Some("flag") => {
            x.entry("value").or_insert(J::Bool(true));
        }
        _ => {}
    }
    if let Some(J::Object(vo)) = x.get_mut("value") {
        if let Some(inner) = vo.get("mod").cloned() {
            vo.insert("mod".into(), ir_mod_json(&inner));
        }
    }
    J::Object(x)
}

/// Decode one Raw IR mod constructor into a [`Mod`] sourced `Skill:<id>` (`processMod`).
pub fn mod_from_ir(v: &J, effect_id: &str) -> Option<Mod> {
    let mut m = mod_from_oracle_json(&ir_mod_json(v))?;
    let src = format!("Skill:{effect_id}");
    m.source_label = Some(src.clone());
    if let ModValue::List(ListPayload::Wrapped { inner, .. }) = &mut m.value {
        inner.source_label = Some(src);
    }
    Some(m)
}

/// `true` when a JSON value is a mod constructor.
fn is_ctor(v: &J) -> bool {
    v.get("$ctor").is_some()
}

/// Decode one `statMap[stat]` value (list, `{[1]=…, div=…}` table, `skillFlag` or hook).
pub fn decode_stat_map_entry(v: &J, effect_id: &str) -> StatMapEntry {
    let mut e = StatMapEntry::default();
    let item = |x: &J, e: &mut StatMapEntry| {
        if let Some(h) = x.get("$hook").and_then(J::as_str) {
            e.hook = Some(h.to_string());
        } else if is_ctor(x) {
            if let Some(m) = mod_from_ir(x, effect_id) {
                e.items.push(StatMapItem::Mod(m));
            }
        } else if x.is_object() {
            e.items.push(StatMapItem::Group(decode_stat_map_entry(x, effect_id)));
        }
    };
    match v {
        J::Array(a) => {
            for x in a {
                item(x, &mut e);
            }
        }
        J::Object(o) => {
            if let Some(h) = o.get("$hook").and_then(J::as_str) {
                e.hook = Some(h.to_string());
                return e;
            }
            e.value = num(o.get("value"));
            e.mult = num(o.get("mult"));
            e.div = num(o.get("div"));
            e.base = num(o.get("base"));
            e.skill_flag = o.get("skillFlag").and_then(J::as_str).map(str::to_string);
            e.fake_hit_ailment = o.get("fakeHitAilment").and_then(J::as_str).map(str::to_string);
            for x in crate::constants::jseq(Some(v)) {
                item(&x, &mut e);
            }
        }
        _ => {}
    }
    e
}

/// Populate PoE2 1.0 / 1.0.1 skill stat-map entries that upstream SkillStatMap omitted (pack
/// entries win whenever already present).
fn install_poe2_1_0_stat_map_fallbacks(map: &mut BTreeMap<String, StatMapEntry>) {
    let ignite_kw = pob2_mods::KeywordFlags::IGNITE.0;
    let entries: [(&str, J); 14] = [
        (
            "ravenous_swarm_maximum_swarm_count",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "ActiveRavenousSwarmLimit", "tags": [], "type": "BASE"}]),
        ),
        (
            "infernal_familiar_minion_burns_for_%_max_life",
            serde_json::json!([
                {"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "MinionModifier", "tags": [], "type": "LIST", "value": {"mod": {"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "Multiplier:InfernalLegionBaseDamage", "tags": [{"type": "PercentStat", "stat": "Life", "percent": 1}], "type": "BASE"}}},
                {"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "ExtraMinionSkill", "tags": [], "type": "LIST", "value": {"skillId": "InfernalLegion"}}
            ]),
        ),
        (
            "infernal_familiar_minion_burn_radius",
            serde_json::json!([{"$ctor": "skill", "flags": 0, "key": "radius", "keywordFlags": 0, "name": "SkillData", "tags": [], "type": "LIST"}]),
        ),
        (
            "number_of_infernal_familiars_allowed",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "ActiveInfernalHoundLimit", "tags": [], "type": "BASE"}]),
        ),
        (
            "enduring_legacy_aura_effect_+%_final",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "AuraEffect", "tags": [], "type": "MORE"}]),
        ),
        (
            "enduring_legacy_banner_area_of_effect_+%_final",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "AreaOfEffect", "tags": [], "type": "MORE"}]),
        ),
        // PoE2 1.0.1 Trap / Buried Blade / Aftershock / Living Bomb stat fallbacks:
        (
            "base_number_of_additional_traps_to_attempt_to_throw",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "TrapThrowCount", "tags": [], "type": "BASE"}]),
        ),
        (
            "contingency_plan_additional_traps_to_attempt_to_throw",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "TrapThrowCount", "tags": [], "type": "BASE"}]),
        ),
        (
            "support_multitrap_additional_cooldown_uses",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "AdditionalCooldownUses", "tags": [], "type": "BASE"}]),
        ),
        (
            "active_skill_aftershock_damage_+%_final",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "AftershockDamage", "tags": [], "type": "MORE"}]),
        ),
        (
            "active_skill_ignite_effect_+%_final",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": ignite_kw, "name": "AilmentMagnitude", "tags": [], "type": "MORE"}]),
        ),
        (
            "base_maximum_number_of_blade_pillars_allowed",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "BuriedBladeLimit", "tags": [], "type": "BASE"}]),
        ),
        // PoE2 1.0 Chronal Sceptre `Transience` aura (`TransiencePlayer`):
        (
            "base_skill_aura_buff_skill_speed_+%_to_apply",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "Speed", "tags": [{"type": "GlobalEffect", "effectType": "Aura"}], "type": "INC"}]),
        ),
        (
            "base_skill_aura_buff_cooldown_recovery_speed_+%_to_apply",
            serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "CooldownRecovery", "tags": [{"type": "GlobalEffect", "effectType": "Aura"}], "type": "INC"}]),
        ),
    ];
    for (stat, json) in entries {
        map.entry(stat.to_string()).or_insert_with(|| decode_stat_map_entry(&json, "SkillStatMap"));
    }
}

/// Apply verified PoE2 `1.0.1` skill & support balance/bugfix overrides onto a `1.0.0` Data Pack.
///
/// Only runs when `pack.header().game_version == "1.0.0"` so:
/// - `0.5.5h` packs remain 100% untouched for Phase 0..6 parity;
/// - future native `1.0.1+` GGPK-extracted packs never double-apply balance multipliers.
fn install_poe2_1_0_1_skill_overrides(cat: &mut SkillCatalog) {
    let set_cstat = |eff: &mut GrantedEffect, set_idx: usize, key: &str, val: f64| {
        if let Some(ss) = eff.stat_sets.get_mut(set_idx) {
            if let Some(pair) = ss.constant_stats.iter_mut().find(|(k, _)| k == key) {
                pair.1 = val;
            } else {
                ss.constant_stats.push((key.to_string(), val));
            }
        }
    };

    // 1. Azmerian Swarm & Ravenous Swarm are undamageable minions (Last Gasp / Pale Sovereign fix),
    //    and Ravenous Swarm carries `ReserveInAllSets` (no Weapon Set I/II toggle; always reserves
    //    40 Spirit across both weapon sets).
    if let Some(undamageable_id) = cat.skill_types.id("MinionsAreUndamagable").or_else(|| cat.skill_types.id("MinionsAreUndamageable")) {
        for id in ["RavenousSwarmPlayer", "AzmerianSwarmPlayer"] {
            if let Some(eff) = cat.effects.get_mut(id) {
                eff.skill_types.insert(undamageable_id);
            }
        }
    }
    if let Some(reserve_all_id) = cat.skill_types.id("ReserveInAllSets") {
        if let Some(eff) = cat.effects.get_mut("RavenousSwarmPlayer") {
            eff.skill_types.insert(reserve_all_id);
        }
    }

    // 2. Heart of Ice: see `install_poe2_1_0_1_heart_of_ice` (client packs need it too).

    // 3. Multitrap Support: +2 traps thrown (was +1), 20% less damage (was 30%), -1 cooldown count.
    if let Some(eff) = cat.effects.get_mut("SupportMultiTrapPlayer") {
        set_cstat(eff, 0, "base_number_of_additional_traps_to_attempt_to_throw", 2.0);
        set_cstat(eff, 0, "support_clustertrap_damage_+%_final", -20.0);
        set_cstat(eff, 0, "support_multitrap_additional_cooldown_uses", -1.0);
    }

    // 4. Contingency Plan: +2 traps thrown (was +1).
    if let Some(eff) = cat.effects.get_mut("ContingencyPlanPlayer") {
        set_cstat(eff, 0, "contingency_plan_additional_traps_to_attempt_to_throw", 2.0);
    }

    // 5. Streamlined Rounds Support: mana cost multiplier 120% -> 100% (remove manaMultiplier).
    if let Some(eff) = cat.effects.get_mut("SupportStreamlinedRoundsPlayer") {
        for row in eff.levels.values_mut() {
            row.values.remove("manaMultiplier");
        }
    }

    // 6. Skills that create Molten Fissures: aftershocks deal 40% less damage (was 70% less).
    if let Some(eff) = cat.effects.get_mut("VolcanicFissurePlayer") {
        set_cstat(eff, 0, "active_skill_aftershock_damage_+%_final", -40.0);
    }

    // 7. Living Bomb: quality now grants 30% more Ignite Magnitude at Q20 (1.5% per quality, was Flammability).
    if let Some(eff) = cat.effects.get_mut("LivingBombPlayer") {
        eff.quality_stats = vec![("active_skill_ignite_effect_+%_final".to_string(), 1.5)];
    }

    // 8. Cyclone: ~28% more base damage at all levels.
    if let Some(eff) = cat.effects.get_mut("CyclonePlayer") {
        for row in eff.levels.values_mut() {
            if let Some(bm) = row.values.get_mut("baseMultiplier") {
                *bm *= 1.28;
            }
        }
        for ss in &mut eff.stat_sets {
            for sl in ss.levels.values_mut() {
                if let Some(bm) = sl.extra.get_mut("baseMultiplier") {
                    *bm *= 1.28;
                }
            }
        }
    }

    // 9. Worldcutter: 15% more damage at all levels; Blood Pools (SS[1]) deal 40% more damage.
    if let Some(eff) = cat.effects.get_mut("WorldcutterPlayer") {
        for row in eff.levels.values_mut() {
            if let Some(bm) = row.values.get_mut("baseMultiplier") {
                *bm *= 1.15;
            }
        }
        if let Some(ss0) = eff.stat_sets.first_mut() {
            for sl in ss0.levels.values_mut() {
                if let Some(bm) = sl.extra.get_mut("baseMultiplier") {
                    *bm *= 1.15;
                }
            }
        }
        if let Some(ss1) = eff.stat_sets.get_mut(1) {
            if let Some(dot_idx) = ss1.stats.iter().position(|s| s == "base_physical_damage_to_deal_per_minute") {
                let col = dot_idx + 1;
                for sl in ss1.levels.values_mut() {
                    if let Some(v) = sl.values.get_mut(&col) {
                        *v *= 1.40;
                    }
                }
            }
        }
    }

    // 10. Blade Vortex: channeling MS penalty 35% (was 70%), 85% slower durability loss vs Normal/Magic (was 65%).
    if let Some(eff) = cat.effects.get_mut("BladeVortexPlayer") {
        set_cstat(eff, 0, "movement_speed_+%_final_while_performing_action", -35.0);
        for si in [1usize, 2usize] {
            set_cstat(eff, si, "blade_vortex_blade_hits_vs_normal_and_magic_monsters_use_+%_durability", -85.0);
        }
    }

    // 11. Buried Blades: default limit 10 -> 12.
    for id in [
        "TriggeredBladePillarOnHitPlayer",
        "TriggeredBladePillarPlayer",
        "TriggeredBuriedBladeFromFrenzyChargePlayer",
    ] {
        if let Some(eff) = cat.effects.get_mut(id) {
            set_cstat(eff, 0, "base_maximum_number_of_blade_pillars_allowed", 12.0);
        }
    }

    // 12. PoE2 1.0.1 new support gems (`Toxic Residue` & `Scattered Fragments`) and verified
    //     Lineage support constants (`Innocence's Ambition` & `Sin's Lament`).
    if let Some(eff) = cat.effects.get_mut("SupportFlamepiercePlayer") {
        set_cstat(eff, 0, "flamepierce_minimum_added_fire_damage_if_pierced_ignited_enemy", 20.0);
        set_cstat(eff, 0, "flamepierce_maximum_added_fire_damage_if_pierced_ignited_enemy", 30.0);
    }
    if let Some(eff) = cat.effects.get_mut("SupportFreezeforkPlayer") {
        set_cstat(eff, 0, "freezefork_minimum_added_cold_damage_if_forked_from_frozen_enemy", 40.0);
        set_cstat(eff, 0, "freezefork_maximum_added_cold_damage_if_forked_from_frozen_enemy", 60.0);
    }
    if !cat.effects.contains_key("SupportToxicResiduePlayer") {
        let mut req_types = Vec::new();
        if let Some(t) = cat.skill_types.id("CreatesGasCloud") {
            req_types.push(t);
        }
        let mut levels = BTreeMap::new();
        let mut lv1 = LevelRow { level_requirement: 1.0, ..Default::default() };
        lv1.values.insert("manaMultiplier".into(), 20.0);
        levels.insert(1, lv1);
        cat.effects.insert(
            "SupportToxicResiduePlayer".into(),
            GrantedEffect {
                id: "SupportToxicResiduePlayer".into(),
                name: "Toxic Residue".into(),
                support: true,
                cast_time: Some(1.0),
                require_skill_types: req_types,
                levels,
                stat_sets: vec![StatSet {
                    label: "Toxic Residue".into(),
                    constant_stats: vec![
                        ("support_toxic_residue_poison_effect_+%_final".into(), 15.0),
                        ("support_poison_gas_clouds_applies_residue_to_projectile".into(), 1.0),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
    if !cat.effects.contains_key("SupportScatteredFragmentsPlayer") {
        let mut req_types = Vec::new();
        if let Some(t) = cat.skill_types.id("Fragment") {
            req_types.push(t);
        }
        let mut levels = BTreeMap::new();
        levels.insert(1, LevelRow { level_requirement: 1.0, ..Default::default() });
        cat.effects.insert(
            "SupportScatteredFragmentsPlayer".into(),
            GrantedEffect {
                id: "SupportScatteredFragmentsPlayer".into(),
                name: "Scattered Fragments".into(),
                support: true,
                cast_time: Some(1.0),
                require_skill_types: req_types,
                levels,
                stat_sets: vec![StatSet {
                    label: "Scattered Fragments".into(),
                    constant_stats: vec![
                        ("support_scattered_fragments_projectile_speed_+%_final".into(), 30.0),
                        ("support_scattered_fragments_projectile_speed_+%_variation_final".into(), 90.0),
                        ("skill_fragment_min_firing_distance_override".into(), 1.0),
                        ("skill_fragment_max_firing_distance_override".into(), 90.0),
                        ("skill_fragments_use_normal_distribution".into(), 1.0),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
}

/// Heart of Ice (Whispering Ice / Pandemonius) can be supported by damage-modifying supports since
/// 1.0.1, but the 1.0.1 client tables still lack its `Hit` skill type. Runs for every `1.x` pack.
fn install_poe2_1_0_1_heart_of_ice(cat: &mut SkillCatalog) {
    let ids = ["Damage", "Hit"].map(|t| cat.skill_types.id(t));
    if let Some(eff) = cat.effects.get_mut("HeartOfIcePlayer") {
        eff.skill_types.extend(ids.into_iter().flatten());
    }
}

/// Register the PoE2 1.0.1 spectres the client tables do not list as spectres (Act 6 `Serrated
/// Vermin` and `Nettle Ant`, datamined from `poe2db.tw` / `poe2spectrewiki.com`).
///
/// Runs for every `1.x` pack, 1.0.1 client packs included: those lack them too. Pack entries win.
fn install_poe2_1_0_1_spectres(cat: &mut SkillCatalog) {
    for (id, name, life, damage, spectre_res, comp_res) in [
        ("Metadata/Monsters/NettleAnt/NettleAntMonster_", "Serrated Vermin", 1.0, 1.0, 32.0, 30.0),
        ("Metadata/Monsters/NettleAnt/NettleAnt__", "Nettle Ant", 0.7, 0.7, 38.0, 24.9),
    ] {
        cat.monsters.entry(id.to_string()).or_insert_with(|| MonsterInfo {
            name: name.to_string(),
            spectre_reservation: Some(spectre_res),
            companion_reservation: Some(comp_res),
        });
        cat.templates.entry(id.to_string()).or_insert_with(|| {
            std::sync::Arc::new(crate::minions::MinionTemplate {
                id: id.to_string(),
                name: name.to_string(),
                life,
                energy_shield: None,
                armour: None,
                evasion: Some(0.3),
                resists: [0.0, 0.0, 0.0, 0.0],
                companion_resists: [0.0, 0.0, 0.0, 0.0],
                damage,
                damage_spread: 0.2,
                attack_time: 0.69,
                base_damage_ignores_attack_speed: true,
                crit_chance: 5.0,
                attack_range: Some(11.0),
                weapon_type1: None,
                weapon_type2: None,
                skill_list: vec!["MeleeAtAnimationSpeed".into()],
                mod_list: Vec::new(),
                monster_tags: vec![
                    "beast".into(),
                    "fast_movement".into(),
                    "insect".into(),
                    "not_int".into(),
                    "not_str".into(),
                    "red_blood".into(),
                    "Unarmed_onhit_audio".into(),
                ],
                limit: Some("ActiveSpectreLimit".into()),
                hostile: false,
                spectre_reservation: Some(spectre_res),
                companion_reservation: Some(comp_res),
            })
        });
    }
}

/// Register PoE2 1.0.1 new gem entries (`Toxic Residue`, `Scattered Fragments`) onto a `1.0.0`
/// Data Pack after the pack gem table is indexed. Never overwrites native 1.0.1+ pack gems.
fn install_poe2_1_0_1_gem_overrides(cat: &mut SkillCatalog) {
    let extras = [
        (
            "Metadata/Items/Gem/SupportGemToxicResidue",
            "Toxic Residue",
            "SupportToxicResidue",
            "SupportToxicResiduePlayer",
            vec!["support", "chaos", "poison", "projectile"],
            vec!["Toxic Residue"],
        ),
        (
            "Metadata/Items/Gems/SupportGemScatteredFragments",
            "Scattered Fragments",
            "SupportScatteredFragments",
            "SupportScatteredFragmentsPlayer",
            vec!["support", "projectile", "speed"],
            vec!["Scattered Fragments"],
        ),
    ];
    for (id, name, variant, eff_id, tags, family) in extras {
        if cat.gems.contains_key(id) || cat.gem_by_effect.contains_key(eff_id) {
            continue;
        }
        let gem = GemData {
            id: id.into(),
            name: name.into(),
            base_type_name: Some(format!("{name} Support")),
            game_id: id.into(),
            variant_id: variant.into(),
            granted_effect_id: eff_id.into(),
            support: true,
            tags: tags.into_iter().map(str::to_string).collect(),
            gem_family: family.into_iter().map(str::to_string).collect(),
            tier: 1.0,
            natural_max_level: 1,
            ..Default::default()
        };
        cat.gem_by_effect.insert(eff_id.into(), id.into());
        cat.gem_by_variant.entry(variant.into()).or_insert_with(|| id.into());
        cat.gem_by_game_id.entry(id.into()).or_insert_with(|| id.into());
        cat.gem_by_name.entry(name.to_lowercase()).or_default().push(id.into());
        cat.gem_by_base_name.entry(format!("{} support", name.to_lowercase())).or_insert_with(|| id.into());
        cat.gems.insert(id.into(), gem);
    }
}

/// Decode one stat set.
fn decode_stat_set(v: &J, effect_id: &str) -> StatSet {
    let mut levels = BTreeMap::new();
    for (n, row) in level_table(v.get("levels")) {
        let mut l = StatSetLevel::default();
        for (k, x) in row.as_object().into_iter().flatten() {
            if let Ok(i) = k.parse::<usize>() {
                if let Some(f) = x.as_f64() {
                    l.values.insert(i, f);
                }
            } else if k == "statInterpolation" {
                l.interpolation = crate::constants::jseq(Some(x)).iter().filter_map(J::as_u64).map(|i| i as u32).collect();
            } else if k == "actorLevel" {
                l.actor_level = x.as_f64();
            } else if let Some(f) = x.as_f64() {
                l.extra.insert(k.clone(), f);
            }
        }
        levels.insert(n, l);
    }
    let stat_map = v
        .get("statMap")
        .and_then(J::as_object)
        .map(|o| o.iter().map(|(k, x)| (k.clone(), decode_stat_map_entry(x, effect_id))).collect())
        .unwrap_or_default();
    StatSet {
        label: v.get("label").and_then(J::as_str).unwrap_or("").to_string(),
        base_effectiveness: num(v.get("baseEffectiveness")),
        incremental_effectiveness: num(v.get("incrementalEffectiveness")).unwrap_or(0.0),
        damage_incremental_effectiveness: num(v.get("damageIncrementalEffectiveness")).unwrap_or(0.0),
        base_flags: str_list(v.get("baseFlags")),
        constant_stats: stat_pairs(v.get("constantStats")),
        stats: str_list(v.get("stats")),
        levels,
        stat_map,
        not_minion_stat: str_list(v.get("notMinionStat")),
        base_mods: crate::constants::jseq(v.get("baseMods")).iter().filter_map(|m| mod_from_ir(m, effect_id)).collect(),
    }
}

/// `true` when a mod carries a `GlobalEffect` tag.
pub fn is_global_mod(m: &Mod) -> bool {
    m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect))
}

/// `isGlobalEffect(modOrGroup)` for a stat map item.
fn item_is_global(item: &StatMapItem) -> bool {
    match item {
        StatMapItem::Mod(m) => is_global_mod(m),
        StatMapItem::Group(g) => g.items.iter().any(item_is_global),
    }
}

/// Decode one granted effect from its Raw IR detail object.
pub fn decode_granted_effect(id: &str, v: &J) -> GrantedEffect {
    let mut levels = BTreeMap::new();
    for (n, row) in level_table(v.get("levels")) {
        let mut l = LevelRow::default();
        for (k, x) in row.as_object().into_iter().flatten() {
            match k.as_str() {
                "levelRequirement" => l.level_requirement = x.as_f64().unwrap_or(0.0),
                "cost" => {
                    l.cost = x.as_object().map(|c| c.iter().filter_map(|(r, a)| a.as_f64().map(|f| (r.clone(), f))).collect()).unwrap_or_default();
                }
                _ => {
                    if let Some(f) = x.as_f64() {
                        l.values.insert(k.clone(), f);
                    }
                }
            }
        }
        levels.insert(n, l);
    }
    let stat_sets: Vec<StatSet> = v.get("statSets").and_then(J::as_array).into_iter().flatten().map(|s| decode_stat_set(s, id)).collect();
    let mut hooks = Vec::new();
    for x in v.as_object().into_iter().flatten().map(|(_, x)| x) {
        if let Some(h) = x.get("$hook").and_then(J::as_str) {
            hooks.push(h.to_string());
        }
    }
    for s in &stat_sets {
        for e in s.stat_map.values() {
            if let Some(h) = &e.hook {
                hooks.push(h.clone());
            }
        }
    }
    hooks.sort();
    hooks.dedup();
    let has_global_effect = stat_sets.iter().any(|s| s.base_mods.iter().any(is_global_mod) || s.stat_map.values().any(|e| e.items.iter().any(item_is_global)));
    let minion = v.get("minionSkillTypes").map(|m| type_set(Some(m)));
    GrantedEffect {
        id: id.to_string(),
        name: v.get("name").and_then(J::as_str).unwrap_or(id).to_string(),
        support: flag(v, "support"),
        hidden: flag(v, "hidden"),
        hide_from_sidebar: flag(v, "hideFromSideBar"),
        from_item: flag(v, "fromItem"),
        from_tree: flag(v, "fromTree"),
        legacy: flag(v, "legacy"),
        color: num(v.get("color")),
        skill_totem_id: num(v.get("skillTotemId")),
        cast_time: num(v.get("castTime")),
        skill_types: type_set(v.get("skillTypes")),
        minion_skill_types: minion,
        add_skill_types: type_list(v.get("addSkillTypes")),
        exclude_skill_types: type_list(v.get("excludeSkillTypes")),
        require_skill_types: type_list(v.get("requireSkillTypes")),
        ignore_minion_types: flag(v, "ignoreMinionTypes"),
        gem_family: str_list(v.get("gemFamily")),
        is_lineage: flag(v, "isLineage"),
        is_trigger: flag(v, "isTrigger"),
        cannot_be_supported: flag(v, "cannotBeSupported"),
        support_gems_only: flag(v, "supportGemsOnly"),
        plus_version_of: v.get("plusVersionOf").and_then(J::as_str).map(str::to_string),
        weapon_types: str_list(v.get("weaponTypes")),
        add_flags: str_list(v.get("addFlags")),
        minion_list: str_list(v.get("minionList")),
        minion_list_present: v.get("minionList").is_some_and(|m| !m.is_null()),
        minion_uses: v.get("minionUses").and_then(J::as_object).map(|o| o.iter().filter(|(_, x)| x.as_bool() == Some(true)).map(|(k, _)| k.clone()).collect()).unwrap_or_default(),
        minion_has_item_set: v.get("minionHasItemSet").and_then(J::as_bool).unwrap_or(false),
        levels,
        quality_stats: stat_pairs(v.get("qualityStats")),
        alt_quality_stats: stat_pairs(v.get("altQualityStats")),
        stat_sets,
        hooks,
        has_global_effect,
    }
}

impl SkillCatalog {
    /// Decode gems, granted effects, the global stat map, skill types, hooks and costs.
    pub fn from_pack(pack: &Pack) -> Result<SkillCatalog, String> {
        let syms = pack.symbols();
        let s = |x| pack.str(x).to_string();
        let globals = pack.skills().globals.to_json(syms);
        let skill_types = SkillTypeTable::from_pairs(
            globals.get("SkillType").and_then(J::as_object).into_iter().flatten().filter_map(|(k, v)| v.as_u64().map(|i| (k.clone(), i as u32))),
        );
        let mod_flag_bits = globals.get("ModFlag").and_then(J::as_object).into_iter().flatten().filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f as u64))).collect();
        let details = pack.skill_details().map_err(|e| format!("pack skill details: {e}"))?;
        let mut cat = SkillCatalog { skill_types, mod_flag_bits, ..Default::default() };
        let monsters = pack.monsters();
        for m in monsters.minions.iter().chain(monsters.spectres.iter()) {
            cat.monsters.insert(s(m.id), MonsterInfo { name: s(m.name), spectre_reservation: m.spectre_reservation, companion_reservation: m.companion_reservation });
            cat.templates.entry(s(m.id)).or_insert_with(|| std::sync::Arc::new(crate::minions::MinionTemplate::from_monster(pack, m)));
        }
        for (i, sk) in pack.skills().skills.iter().enumerate() {
            let id = s(sk.id);
            let detail = details.details.get(i).map(|d| d.to_json(syms)).unwrap_or(J::Null);
            let mut ge = decode_granted_effect(&id, &detail);
            for h in &sk.hooks {
                ge.hooks.push(s(*h));
            }
            ge.hooks.sort();
            ge.hooks.dedup();
            cat.effects.insert(id, ge);
        }
        cat.global_stat_map = details.stat_map.to_json(syms).as_object().map(|o| o.iter().map(|(k, x)| (k.clone(), decode_stat_map_entry(x, "SkillStatMap"))).collect()).unwrap_or_default();
        install_poe2_1_0_stat_map_fallbacks(&mut cat.global_stat_map);
        if crate::constants::RulesVersion::from_game_version(&pack.header().game_version).is_1_0() {
            install_poe2_1_0_1_spectres(&mut cat);
            install_poe2_1_0_1_heart_of_ice(&mut cat);
        }
        if pack.header().game_version.trim() == "1.0.0" {
            install_poe2_1_0_1_skill_overrides(&mut cat);
        }
        for g in &pack.skills().gems {
            let mut gem = GemData {
                id: s(g.id),
                name: s(g.name),
                base_type_name: g.base_type_name.map(s),
                game_id: s(g.game_id),
                variant_id: s(g.variant_id),
                granted_effect_id: s(g.granted_effect_id),
                additional_granted_effects: g.additional_granted_effects.iter().map(|x| s(*x)).collect(),
                granted_effect_display_order: g.extra.to_json(syms).get("grantedEffectDisplayOrder").and_then(J::as_array).map(|a| a.iter().filter_map(J::as_f64).map(|f| f.max(0.0) as usize).collect()).unwrap_or_default(),
                support: g.support,
                tags: g.tags.iter().map(|x| s(*x)).collect(),
                gem_family: g.gem_family.iter().map(|x| s(*x)).collect(),
                req_str: g.req_str,
                req_dex: g.req_dex,
                req_int: g.req_int,
                tier: g.tier,
                natural_max_level: g.natural_max_level.max(0.0) as u32,
            };
            let is_legacy = gem.has_tag("legacy");
            if !is_legacy
                || cat.gem_by_effect.get(&gem.granted_effect_id).and_then(|old| cat.gems.get(old)).is_none_or(|g| g.has_tag("legacy"))
            {
                cat.gem_by_effect.insert(gem.granted_effect_id.clone(), gem.id.clone());
            }
            cat.gem_by_variant.entry(gem.variant_id.clone()).or_insert_with(|| gem.id.clone());
            cat.gem_by_game_id.entry(gem.game_id.clone()).or_insert_with(|| gem.id.clone());
            cat.gem_by_name.entry(gem.name.to_lowercase()).or_default().push(gem.id.clone());
            let support_effect = cat.effects.get(&gem.granted_effect_id).is_some_and(|e| e.support) && gem.granted_effect_id != "SupportBarrage";
            let base = if support_effect { format!("{} support", gem.name.to_lowercase()) } else { gem.name.to_lowercase() };
            let put_base = |map: &mut BTreeMap<String, String>, k: String, id: &str, gems: &BTreeMap<String, GemData>| {
                if !is_legacy || map.get(&k).and_then(|old| gems.get(old)).is_none_or(|g| g.has_tag("legacy")) {
                    map.insert(k, id.to_string());
                }
            };
            put_base(&mut cat.gem_by_base_name, base.clone(), &gem.id, &cat.gems);
            if let Some(bt) = &gem.base_type_name {
                let btl = bt.to_lowercase();
                if btl != base {
                    put_base(&mut cat.gem_by_base_name, btl, &gem.id, &cat.gems);
                }
            }
            // `Data/Uniques/Special/Generated.lua` (Prism of Belief, loaded after `Data.lua`)
            // renames listed gems in place: `gemData.name` of the Spectre / Companion gems
            // becomes `Summon Spectre` / `Tamed Companion` for `gemIsType` (`+2 to Level of all
            // Summon Spectre Skills`) while the name lookups above keep the pack names.
            let effect = cat.effects.get(&gem.granted_effect_id);
            if !gem.has_tag("support") && effect.is_some_and(|e| !e.hidden && !e.from_item && !e.from_tree) {
                gem.name = generated_gem_name(&gem.name);
            }
            cat.gems.insert(gem.id.clone(), gem);
        }
        if pack.header().game_version.trim() == "1.0.0" {
            install_poe2_1_0_1_gem_overrides(&mut cat);
        }
        // Prefer live (non-legacy) gems ahead of retired/consolidated legacy duplicates when
        // resolving by display name (e.g. `Elemental Penetration` in PoE2 1.0).
        for ids in cat.gem_by_name.values_mut() {
            if ids.len() > 1 {
                ids.sort_by_key(|id| cat.gems.get(id).is_some_and(|g| g.has_tag("legacy")));
            }
        }
        for h in pack.hooks() {
            cat.hooks.insert(s(h.id), h.implemented);
        }
        let constants = pack.constants().map_err(|e| format!("pack constants: {e}"))?.to_json(syms);
        cat.costs = constants
            .get("costs")
            .and_then(J::as_array)
            .into_iter()
            .flatten()
            .map(|c| CostRow {
                resource: c.get("Resource").and_then(J::as_str).unwrap_or("").to_string(),
                stat: c.get("Stat").and_then(J::as_str).unwrap_or("").to_string(),
                divisor: num(c.get("Divisor")).unwrap_or(1.0),
            })
            .collect();
        cat.base_effectiveness = constants.pointer("/misc_data/gameConstants/SkillDamageBaseEffectiveness").and_then(J::as_f64).unwrap_or(1.0);
        cat.gem_game_ids = std::sync::Arc::new(cat.gem_by_base_name.iter().filter_map(|(k, id)| cat.gems.get(id).map(|g| (k.clone(), g.game_id.clone()))).collect());
        Ok(cat)
    }

    /// Pre-decoded minion / spectre template by id (`env.data.minions[id]`).
    pub fn template(&self, id: &str) -> Option<&std::sync::Arc<crate::minions::MinionTemplate>> {
        self.templates.get(id)
    }

    /// Granted effect by id.
    pub fn effect(&self, id: &str) -> Option<&GrantedEffect> {
        self.effects.get(id)
    }

    /// Gem by pack key.
    pub fn gem(&self, id: &str) -> Option<&GemData> {
        self.gems.get(id)
    }

    /// `data.gemForSkill[grantedEffect]`.
    pub fn gem_for_effect(&self, effect_id: &str) -> Option<&GemData> {
        self.gem_by_effect.get(effect_id).and_then(|k| self.gems.get(k))
    }

    /// Gem by variant id.
    pub fn gem_by_variant(&self, variant: &str) -> Option<&GemData> {
        self.gem_by_variant.get(variant).and_then(|k| self.gems.get(k))
    }

    /// Gem by game id (`Metadata/Items/Gem/...`).
    pub fn gem_by_game_id(&self, game_id: &str) -> Option<&GemData> {
        self.gem_by_game_id.get(game_id).and_then(|k| self.gems.get(k))
    }

    /// First gem with this display name (case-insensitive).
    pub fn gem_by_name(&self, name: &str) -> Option<&GemData> {
        self.gem_by_name.get(&name.to_lowercase()).and_then(|v| v.first()).and_then(|k| self.gems.get(k))
    }

    /// Gem picked for a display name typed into an overlay edit (`add_support` / `set_gem`): a
    /// unique display name is that gem; a name several gems share (`Unleash`: the support and the
    /// staff skill) resolves through `data.gemForBaseName[name]`, where support base names carry a
    /// ` Support` suffix, so the bare name is the non-support gem.
    pub fn gem_for_display_name(&self, name: &str) -> Option<&GemData> {
        let key = name.to_lowercase();
        let ids = self.gem_by_name.get(&key)?;
        let id = match ids.as_slice() {
            [one] => one,
            _ => self.gem_by_base_name.get(&key).filter(|b| ids.contains(b)).or(ids.first())?,
        };
        self.gems.get(id)
    }

    /// Support gem picked for a display name typed into an `add_support` edit. A name shared with
    /// a skill gem (`Unleash`, `Bone Shrapnel`) means the support here; a name no support has
    /// falls back to [`Self::gem_for_display_name`].
    pub fn support_for_display_name(&self, name: &str) -> Option<&GemData> {
        let ids = self.gem_by_name.get(&name.to_lowercase())?;
        ids.iter().filter_map(|id| self.gems.get(id)).find(|g| self.effect(&g.granted_effect_id).is_some_and(|e| e.support)).or_else(|| self.gem_for_display_name(name))
    }

    /// `calcLib.getGameIdFromGemName(name, true)`.
    pub fn game_id_for_base_name(&self, name: &str) -> Option<&str> {
        self.gem_by_base_name.get(&name.to_lowercase()).and_then(|k| self.gems.get(k)).map(|g| g.game_id.as_str())
    }

    /// Stat map entry of `stat` in a stat set, falling back to the global SkillStatMap.
    pub fn stat_map<'s>(&'s self, set: &'s StatSet, stat: &str) -> Option<&'s StatMapEntry> {
        set.stat_map.get(stat).or_else(|| self.global_stat_map.get(stat))
    }

    /// `true` when the engine implements a hook natively (pack registry flag or a hook
    /// registered in [`crate::hooks`]).
    pub fn hook_implemented(&self, hook: &str) -> bool {
        self.hooks.get(hook).copied().unwrap_or(false) || crate::hooks::is_native(hook)
    }
}

// ---------------------------------------------------------------------------
// Gem levels and requirements
// ---------------------------------------------------------------------------

/// The runtime gem name after `Data/Uniques/Special/Generated.lua`
/// (`gsub("Spectre: {0}", "Summon Spectre"):gsub("Companion: {0}", "Tamed Companion")`).
pub fn generated_gem_name(name: &str) -> String {
    name.replace("Spectre: {0}", "Summon Spectre").replace("Companion: {0}", "Tamed Companion")
}

/// `calcLib.gemIsType(gem, type, includeTransfigured)`.
pub fn gem_is_type(cat: &SkillCatalog, gem: &GemData, keyword: &str, corrupted: bool, include_transfigured: bool) -> bool {
    let name = gem.name.to_lowercase();
    let active_kw = matches!(keyword, "active skill" | "grants_active_skill" | "skill");
    keyword == "all"
        || (keyword == "corrupted" && corrupted)
        || (keyword == "elemental" && (gem.has_tag("fire") || gem.has_tag("cold") || gem.has_tag("lightning")))
        || (keyword == "aoe" && gem.has_tag("area"))
        || (keyword == "trap or mine" && (gem.has_tag("trap") || gem.has_tag("mine")))
        || (active_kw && gem.has_tag("grants_active_skill") && !gem.has_tag("support"))
        || (keyword == "non-vaal" && !gem.has_tag("vaal"))
        || keyword == name
        || keyword == name.strip_prefix("vaal ").unwrap_or(&name)
        || (include_transfigured && {
            let a = cat.game_id_for_base_name(&gem.name);
            a.is_some() && a == cat.game_id_for_base_name(keyword)
        })
        || (!active_kw && gem.has_tag(keyword))
}

/// `calcLib.getGemStatRequirement(level, multi, isSupport)`.
pub fn gem_stat_requirement(level: f64, multi: f64, is_support: bool) -> f64 {
    if multi == 0.0 || is_support {
        return 0.0;
    }
    let req = pob2_mods::round::round0((5.0 + (level - 3.0) * 1.7) * libm::pow(multi / 100.0, 0.9)) + 4.0;
    if req < 8.0 {
        0.0
    } else {
        req
    }
}

/// Attribute values (`round(val(Str|Dex|Int))`, floored at 0) used by requirement checks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Attributes {
    pub str: f64,
    pub dex: f64,
    pub int: f64,
}

/// `getGrantedSkillLevel`: the highest level ≤ `max_level` whose level requirement and
/// (when `attrs` is given) attribute requirements are met; else the lowest defined level.
pub fn granted_skill_level(effect: &GrantedEffect, gem: &GemData, max_level: u32, character_level: f64, attrs: Option<Attributes>) -> u32 {
    for level in (1..=max_level).rev() {
        let Some(row) = effect.level(level) else { continue };
        let req = row.level_requirement;
        let ok_attr = attrs.is_none_or(|a| {
            gem_stat_requirement(req, gem.req_str, false) <= a.str && gem_stat_requirement(req, gem.req_dex, false) <= a.dex && gem_stat_requirement(req, gem.req_int, false) <= a.int
        });
        if req <= character_level && ok_attr {
            return level;
        }
    }
    effect.levels.keys().next().copied().unwrap_or(1)
}

/// `calcLib.validateGemLevel`: the level the oracle evaluates when `level` has no row
/// (clamp to `[1, #levels]`, then `naturalMaxLevel`, then any defined level).
pub fn validate_gem_level(effect: &GrantedEffect, level: u32, natural_max: Option<u32>) -> u32 {
    if effect.level(level).is_some() {
        return level;
    }
    let mut l = level.max(1);
    let border = effect.level_border();
    if border > 0 {
        l = l.min(border);
    }
    if effect.level(l).is_none() {
        if let Some(n) = natural_max {
            l = n;
        }
    }
    if effect.level(l).is_none() {
        l = effect.levels.keys().next().copied().unwrap_or(l);
    }
    l
}

// ---------------------------------------------------------------------------
// Instance stats and stat map translation
// ---------------------------------------------------------------------------

/// Ordered stat table (`stats[stat] = (stats[stat] or 0) + v`), insertion order kept.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatTable {
    pub entries: Vec<(String, f64)>,
}

impl StatTable {
    /// Add `v` to `stat`.
    pub fn add(&mut self, stat: &str, v: f64) {
        match self.entries.iter_mut().find(|(k, _)| k == stat) {
            Some((_, x)) => *x += v,
            None => self.entries.push((stat.to_string(), v)),
        }
    }

    /// Value of `stat`.
    pub fn get(&self, stat: &str) -> Option<f64> {
        self.entries.iter().find(|(k, _)| k == stat).map(|(_, v)| *v)
    }
}

/// Inputs of `buildSkillInstanceStats` for one effect instance.
#[derive(Debug, Clone, Copy)]
pub struct InstanceInput {
    pub level: u32,
    pub quality: f64,
    /// `skillInstance.actorLevel` (minion actor level), if any.
    pub actor_level: Option<f64>,
    pub include_alt_quality: bool,
}

/// `calcLib.buildSkillInstanceStats` for one stat set.
pub fn build_instance_stats(cat: &SkillCatalog, effect: &GrantedEffect, set: &StatSet, inp: InstanceInput) -> StatTable {
    let cap = set.stats.len() + set.constant_stats.len() + if inp.quality > 0.0 { effect.quality_stats.len() } else { 0 };
    let mut stats = StatTable { entries: Vec::with_capacity(cap) };
    if inp.quality > 0.0 {
        for (stat, per) in &effect.quality_stats {
            stats.add(stat, pob2_mods::round::trunc(per * inp.quality));
        }
        if inp.include_alt_quality {
            for (stat, per) in &effect.alt_quality_stats {
                stats.add(stat, pob2_mods::round::trunc(per * inp.quality));
            }
        }
    }
    let ge_level = effect.level(inp.level);
    let row = set.levels.get(&inp.level).or_else(|| set.levels.get(&1));
    let mut actor_level = inp.actor_level.or(ge_level.map(|l| l.level_requirement)).unwrap_or(1.0);
    let mut effectiveness: Option<f64> = None;
    for (i, stat) in set.stats.iter().enumerate() {
        let idx = i + 1;
        let mut value = row.and_then(|r| r.values.get(&idx).copied()).unwrap_or(1.0);
        match row.and_then(|r| r.interpolation.get(i).copied()) {
            Some(3) => {
                let eff = *effectiveness.get_or_insert_with(|| {
                    actor_level = if set.levels.len() < 5 { inp.actor_level.unwrap_or(actor_level) } else { row.and_then(|r| r.actor_level).unwrap_or(actor_level) };
                    cat.base_effectiveness
                        * set.base_effectiveness.unwrap_or(1.0)
                        * (1.0 + set.incremental_effectiveness * (actor_level - 1.0))
                        * libm::pow(1.0 + set.damage_incremental_effectiveness, actor_level - 1.0)
                });
                value = pob2_mods::round::round0(eff * row.and_then(|r| r.values.get(&idx).copied()).unwrap_or(0.0));
            }
            Some(2) => value = interpolate_linear(effect, set, inp.level, idx, actor_level),
            _ => {}
        }
        stats.add(stat, value);
    }
    for (stat, v) in &set.constant_stats {
        stats.add(stat, *v);
    }
    stats
}

/// Interpolation 2: linear between the neighbouring defined levels by `levelRequirement`.
fn interpolate_linear(effect: &GrantedEffect, set: &StatSet, level: u32, idx: usize, actor_level: f64) -> f64 {
    let ordered: Vec<u32> = effect.levels.keys().copied().collect();
    let stat_at = |l: u32| set.levels.get(&l).and_then(|r| r.values.get(&idx)).copied().unwrap_or(0.0);
    let Some(cur) = ordered.iter().position(|&l| l == level) else { return stat_at(level) };
    if ordered.len() < 2 {
        return pob2_mods::round::round0(stat_at(ordered[cur]));
    }
    let next = (cur + 1).min(ordered.len() - 1);
    let prev = next - 1;
    let (nl, pl) = (ordered[next], ordered[prev]);
    let next_req = effect.level(nl).map(|r| r.level_requirement).unwrap_or(0.0);
    let prev_req = effect.level(pl).map(|r| r.level_requirement).unwrap_or(0.0);
    if next_req == prev_req {
        return pob2_mods::round::round0(stat_at(pl));
    }
    pob2_mods::round::round0(stat_at(pl) + (stat_at(nl) - stat_at(pl)) * (actor_level - prev_req) / (next_req - prev_req))
}

/// `mergeLevelMod`: copy of `m` carrying `value` (wrapped `value.mod.value`, table `value.value`,
/// else the mod value itself).
pub fn with_level_value(m: &Mod, value: f64) -> Mod {
    let mut out = m.clone();
    match &mut out.value {
        ModValue::List(ListPayload::Wrapped { inner, .. }) => inner.value = ModValue::Number(value),
        ModValue::List(ListPayload::Custom(t)) => t.set("value", Lit::Num(value)),
        other => *other = ModValue::Number(value),
    }
    out
}

/// `checkForScalarMultiplier`: `1 + Multiplier:<scalar> / 100` for the first tag naming a scalar.
pub fn scalar_multiplier(m: &Mod, db: &ModDB<'_>) -> f64 {
    match m.tags.iter().find_map(|t| t.str("scalar")) {
        Some(s) => 1.0 + crate::stat_keys::with_concat(&["Multiplier:", s], |k| db.sum(ModKind::Base, &QueryConfig::new(), &[k])) / 100.0,
        None => 1.0,
    }
}

/// Result of translating one stat set's instance stats.
#[derive(Debug, Clone, Default)]
pub struct StatTranslation {
    pub mods: Vec<Mod>,
    /// Stats with no map entry (`skill.unmapped_stat`).
    pub unmapped: Vec<String>,
    /// Hook ids met on the way (`skill.unsupported_hook` when not native).
    pub hooks: Vec<String>,
}

/// Options of one `mergeStatSet` call.
#[derive(Debug, Clone, Copy)]
pub struct MergeOptions<'a> {
    /// Only GlobalEffect mods (the non-selected stat sets of the active effect).
    pub only_globals: bool,
    /// `grantedEffect.support or grantedEffect.skillTypes[Buff]` (enables `notMinionStat`).
    pub not_minion_eligible: bool,
    /// Every stat set of the effect (their `notMinionStat` lists apply to all).
    pub all_sets: &'a [StatSet],
}

/// `mergeStatSet`: translate `stats` through the stat map of `set` (falling back to the
/// global SkillStatMap), applying `div` / `mult` / `base` / `value`, group scales, scalar
/// multipliers and `notMinionStat`; `selected` carries the GlobalEffect stats already merged.
pub fn translate_stats(cat: &SkillCatalog, set: &StatSet, stats: &StatTable, db: &ModDB<'_>, opts: MergeOptions<'_>, selected: &mut BTreeSet<String>) -> StatTranslation {
    let mut out = StatTranslation::default();
    for (stat, value) in &stats.entries {
        let Some(map) = cat.stat_map(set, stat) else {
            if !opts.only_globals {
                // Stats PoB2 leaves unmapped (mechanics::supports).
                match crate::mechanics::native_stat_mods(stat, *value).filter(|_| !cat.pob_model) {
                    Some(mods) => out.mods.extend(mods),
                    None => out.unmapped.push(stat.clone()),
                }
            }
            continue;
        };
        if let Some(h) = &map.hook {
            out.hooks.push(h.clone());
        }
        let not_minion = opts.not_minion_eligible && opts.all_sets.iter().any(|s| s.not_minion_stat.iter().any(|n| n == stat));
        let finish = |m: Mod| -> Mod {
            if not_minion {
                m.tag(Tag::new(TagKind::ActorCondition).with("actor", "parent").with("neg", true))
            } else {
                m
            }
        };
        for item in &map.items {
            let global = item_is_global(item);
            if global && !opts.only_globals {
                selected.insert(stat.clone());
            }
            if opts.only_globals && (!global || selected.contains(stat)) {
                continue;
            }
            match item {
                StatMapItem::Mod(m) => {
                    let v = map.scale(*value, scalar_multiplier(m, db));
                    out.mods.push(finish(with_level_value(m, v)));
                }
                StatMapItem::Group(g) => {
                    for inner in &g.items {
                        if let StatMapItem::Mod(m) = inner {
                            let v = g.scale(*value, scalar_multiplier(m, db));
                            out.mods.push(finish(with_level_value(m, v)));
                        }
                    }
                }
            }
        }
    }
    crate::mechanics::supports::combine_native(&mut out.mods);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny type table: Attack=1, Spell=2, Minion=6, OR=73, AND=74, NOT=75.
    fn types() -> SkillTypeTable {
        SkillTypeTable::from_pairs([("Attack".into(), 1), ("Spell".into(), 2), ("Minion".into(), 6), ("OR".into(), 73), ("AND".into(), 74), ("NOT".into(), 75)])
    }

    #[test]
    fn postfix_type_expressions_follow_the_oracle_stack() {
        let t = types();
        let spell: BTreeSet<u32> = [2].into();
        let minion: BTreeSet<u32> = [6].into();
        assert!(does_type_expression_match(&[2], &spell, None, &t));
        assert!(!does_type_expression_match(&[1], &spell, None, &t));
        assert!(does_type_expression_match(&[1, 2, 73], &spell, None, &t));
        assert!(!does_type_expression_match(&[1, 2, 74], &spell, None, &t));
        assert!(does_type_expression_match(&[1, 75], &spell, None, &t));
        assert!(does_type_expression_match(&[6], &spell, Some(&minion), &t));
        // leftover stack: any true value matches (`for index = 1, stackSize`).
        assert!(does_type_expression_match(&[1, 2], &spell, None, &t));
        assert!(!does_type_expression_match(&[], &spell, None, &t));
        assert_eq!(t.name(2), Some("Spell"));
        assert!(t.has(&spell, "Spell"));
    }

    #[test]
    fn gem_requirement_formula_matches_get_gem_stat_requirement() {
        assert_eq!(gem_stat_requirement(90.0, 100.0, false), libm::floor(5.0 + 87.0 * 1.7 + 0.5) + 4.0);
        assert_eq!(gem_stat_requirement(1.0, 100.0, false), 0.0);
        assert_eq!(gem_stat_requirement(90.0, 0.0, false), 0.0);
        assert_eq!(gem_stat_requirement(90.0, 100.0, true), 0.0);
        let half = gem_stat_requirement(40.0, 50.0, false);
        assert_eq!(half, libm::floor((5.0 + 37.0 * 1.7) * libm::pow(0.5, 0.9) + 0.5) + 4.0);
    }

    /// Effect with levels 1..=3 at requirements 1, 10, 20.
    fn three_levels() -> GrantedEffect {
        let mut e = GrantedEffect { id: "X".into(), ..Default::default() };
        for (n, r) in [(1, 1.0), (2, 10.0), (3, 20.0)] {
            e.levels.insert(n, LevelRow { level_requirement: r, ..Default::default() });
        }
        e
    }

    #[test]
    fn granted_skill_level_and_validate_gem_level() {
        let e = three_levels();
        let gem = GemData { req_int: 100.0, natural_max_level: 3, ..Default::default() };
        assert_eq!(granted_skill_level(&e, &gem, 3, 15.0, None), 2);
        assert_eq!(granted_skill_level(&e, &gem, 3, 0.0, None), 1);
        let weak = Attributes { str: 0.0, dex: 0.0, int: 0.0 };
        assert_eq!(granted_skill_level(&e, &gem, 3, 90.0, Some(weak)), 1);
        assert_eq!(granted_skill_level(&e, &gem, 3, 90.0, Some(Attributes { int: 999.0, ..weak })), 3);
        assert_eq!(validate_gem_level(&e, 2, None), 2);
        assert_eq!(validate_gem_level(&e, 9, None), 3);
        assert_eq!(validate_gem_level(&e, 0, None), 1);
        let mut sparse = GrantedEffect::default();
        sparse.levels.insert(20, LevelRow::default());
        assert_eq!(validate_gem_level(&sparse, 1, Some(20)), 20);
        assert_eq!(validate_gem_level(&sparse, 5, None), 20);
        assert_eq!(sparse.level_border(), 0);
    }

    #[test]
    fn instance_stats_quality_levels_constants_and_effectiveness() {
        let cat = SkillCatalog { base_effectiveness: 3.885209, ..Default::default() };
        let mut e = three_levels();
        e.quality_stats = vec![("q".into(), 0.5)];
        let mut set = StatSet { stats: vec!["a".into(), "b".into()], constant_stats: vec![("c".into(), 7.0), ("a".into(), 1.0)], base_effectiveness: Some(2.0), incremental_effectiveness: 0.1, ..Default::default() };
        for n in 1..=3u32 {
            let mut l = StatSetLevel { interpolation: vec![1, 3], actor_level: Some(n as f64 * 10.0), ..Default::default() };
            l.values.insert(1, n as f64);
            l.values.insert(2, 1.0);
            set.levels.insert(n, l);
        }
        let st = build_instance_stats(&cat, &e, &set, InstanceInput { level: 2, quality: 15.0, actor_level: None, include_alt_quality: false });
        assert_eq!(st.get("q"), Some(7.0));
        assert_eq!(st.get("a"), Some(3.0));
        assert_eq!(st.get("c"), Some(7.0));
        // < 5 levels: actorLevel = instance actor level, else the level row's requirement (10).
        let eff = 3.885209 * 2.0 * (1.0 + 0.1 * 9.0);
        assert_eq!(st.get("b"), Some(libm::floor(eff + 0.5)));
        // missing level falls back to statSet.levels[1].
        let st1 = build_instance_stats(&cat, &e, &set, InstanceInput { level: 9, quality: 0.0, actor_level: Some(1.0), include_alt_quality: false });
        assert_eq!(st1.get("a"), Some(2.0));
        assert_eq!(st1.get("q"), None);
    }

    #[test]
    fn interpolation_two_is_linear_by_level_requirement() {
        let e = three_levels();
        let mut set = StatSet { stats: vec!["a".into()], ..Default::default() };
        for (n, v) in [(1u32, 10.0), (2, 20.0), (3, 40.0)] {
            let mut l = StatSetLevel { interpolation: vec![2], ..Default::default() };
            l.values.insert(1, v);
            set.levels.insert(n, l);
        }
        assert_eq!(interpolate_linear(&e, &set, 2, 1, 15.0), 30.0);
        let cat = SkillCatalog::default();
        let st = build_instance_stats(&cat, &e, &set, InstanceInput { level: 1, quality: 0.0, actor_level: None, include_alt_quality: false });
        assert_eq!(st.get("a"), Some(10.0));
    }

    #[test]
    fn stat_map_entries_decode_and_scale() {
        let j = serde_json::json!({"1": {"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "ManaCost", "tags": [], "type": "INC"}, "mult": -1});
        let e = decode_stat_map_entry(&j, "X");
        assert_eq!(e.items.len(), 1);
        assert_eq!(e.scale(20.0, 1.0), -20.0);
        let s = serde_json::json!([{"$ctor": "skill", "flags": 0, "key": "radius", "keywordFlags": 0, "name": "SkillData", "tags": [], "type": "LIST"}]);
        let e = decode_stat_map_entry(&s, "X");
        let StatMapItem::Mod(m) = &e.items[0] else { panic!("mod") };
        let m2 = with_level_value(m, 24.0);
        let ModValue::List(ListPayload::Custom(t)) = &m2.value else { panic!("custom") };
        assert_eq!(t.get("key").and_then(Lit::as_str), Some("radius"));
        assert_eq!(t.get("value").and_then(Lit::as_f64), Some(24.0));
        assert_eq!(m.source_label.as_deref(), Some("Skill:X"));
        let f = decode_stat_map_entry(&serde_json::json!({"skillFlag": "arrow"}), "X");
        assert_eq!(f.skill_flag.as_deref(), Some("arrow"));
        let h = decode_stat_map_entry(&serde_json::json!({"$hook": "skills:X.statMap"}), "X");
        assert_eq!(h.hook.as_deref(), Some("skills:X.statMap"));
        let g = decode_stat_map_entry(&serde_json::json!([{"1": {"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "A", "tags": [], "type": "BASE"}, "div": 1000}, {"$ctor": "flag", "flags": 0, "keywordFlags": 0, "name": "Condition:B", "tags": [], "type": "FLAG", "value": true}]), "X");
        assert!(matches!(g.items[0], StatMapItem::Group(_)));
        assert!(matches!(g.items[1], StatMapItem::Mod(_)));
    }

    #[test]
    fn translate_stats_applies_div_groups_globals_and_unmapped() {
        let mut cat = SkillCatalog::default();
        let gm = serde_json::json!({"1": {"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "Duration", "tags": [], "type": "BASE"}, "div": 1000});
        cat.global_stat_map.insert("base_skill_effect_duration".into(), decode_stat_map_entry(&gm, "SkillStatMap"));
        let mut set = StatSet::default();
        let glob = serde_json::json!([{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "Life", "tags": [{"type": "GlobalEffect", "effectType": "Buff"}], "type": "INC"}]);
        set.stat_map.insert("buff_life".into(), decode_stat_map_entry(&glob, "X"));
        set.not_minion_stat = vec!["buff_life".into()];
        let mut stats = StatTable::default();
        stats.add("base_skill_effect_duration", 4000.0);
        stats.add("buff_life", 10.0);
        stats.add("is_area_damage", 1.0);
        let db = ModDB::new();
        let sets = [set.clone()];
        let mut sel = BTreeSet::new();
        let r = translate_stats(&cat, &set, &stats, &db, MergeOptions { only_globals: false, not_minion_eligible: true, all_sets: &sets }, &mut sel);
        assert_eq!(r.mods.len(), 2);
        assert_eq!(r.mods[0].number(), Some(4.0));
        assert_eq!(r.mods[1].tags.last().and_then(|t| t.kind.clone()), Some(TagKind::ActorCondition));
        assert_eq!(r.unmapped, vec!["is_area_damage".to_string()]);
        assert!(sel.contains("buff_life"));
        // A second pass over another set with onlyGlobals skips already-selected global stats.
        let r2 = translate_stats(&cat, &set, &stats, &db, MergeOptions { only_globals: true, not_minion_eligible: false, all_sets: &sets }, &mut sel);
        assert!(r2.mods.is_empty());
        assert!(r2.unmapped.is_empty());
    }

    #[test]
    fn scalar_multiplier_reads_the_named_multiplier() {
        let mut db = ModDB::new();
        db.add_mod(Mod::num("Multiplier:ConsumedPowerChargeEffect", ModKind::Base, 50.0));
        let m = Mod::num("X", ModKind::Base, 1.0).tag(Tag::new(TagKind::Multiplier).with("var", "RemovablePowerCharges").with("scalar", "ConsumedPowerChargeEffect"));
        assert_eq!(scalar_multiplier(&m, &db), 1.5);
        assert_eq!(scalar_multiplier(&Mod::num("Y", ModKind::Base, 1.0), &db), 1.0);
    }

    #[test]
    fn granted_effect_decodes_levels_types_and_hooks() {
        let j = serde_json::json!({"name": "T", "support": true, "gemFamily": ["F"], "requireSkillTypes": [2, 6, 73], "addSkillTypes": [24],
            "skillTypes": {"2": true}, "minionSkillTypes": {"1": true}, "isLineage": true, "weaponTypes": {"Bow": true},
            "levels": {"8": {"levelRequirement": 3, "cost": {"Mana": 9}, "cooldown": 2}}, "preDamageFunc": {"$hook": "skills:T.preDamageFunc"},
            "statSets": [{"label": "T", "baseFlags": {"spell": true}, "stats": ["s"], "levels": [{"1": 5, "actorLevel": 1}, []],
                "constantStats": [["c", 2]], "statMap": {"s": [{"$ctor": "mod", "flags": 0, "keywordFlags": 0, "name": "S", "tags": [{"type": "GlobalEffect"}], "type": "BASE"}]}}]});
        let e = decode_granted_effect("T", &j);
        assert!(e.support && e.is_lineage && e.has_global_effect);
        assert_eq!(e.require_skill_types, vec![2, 6, 73]);
        assert_eq!(e.level(8).and_then(|l| l.get("cooldown")), Some(2.0));
        assert_eq!(e.level(8).map(|l| l.cost["Mana"]), Some(9.0));
        assert_eq!(e.level(8).and_then(|l| l.get("levelRequirement")), Some(3.0));
        assert_eq!(e.hooks, vec!["skills:T.preDamageFunc".to_string()]);
        assert_eq!(e.stat_sets[0].base_flags, vec!["spell".to_string()]);
        assert_eq!(e.stat_sets[0].levels.len(), 2);
        assert_eq!(e.weapon_types, vec!["Bow".to_string()]);
        assert!(e.minion_skill_types.as_ref().is_some_and(|m| m.contains(&1)));
        let gem = GemData { name: "Frost Bomb".into(), tags: vec!["cold".into(), "spell".into(), "grants_active_skill".into()], ..Default::default() };
        let cat = SkillCatalog::default();
        assert!(gem_is_type(&cat, &gem, "all", false, true));
        assert!(gem_is_type(&cat, &gem, "elemental", false, true));
        assert!(gem_is_type(&cat, &gem, "active skill", false, true));
        assert!(gem_is_type(&cat, &gem, "spell", false, true));
        assert!(gem_is_type(&cat, &gem, "frost bomb", false, true));
        assert!(!gem_is_type(&cat, &gem, "minion", false, true));
        assert!(gem_is_type(&cat, &gem, "corrupted", true, true));
    }

    #[test]
    fn poe2_1_0_stat_map_fallbacks_translate_swarm_and_hound_stats() {
        let mut cat = SkillCatalog::default();
        install_poe2_1_0_stat_map_fallbacks(&mut cat.global_stat_map);
        let set = StatSet::default();
        let mut stats = StatTable::default();
        stats.add("ravenous_swarm_maximum_swarm_count", 6.0);
        stats.add("infernal_familiar_minion_burns_for_%_max_life", 20.0);
        stats.add("number_of_infernal_familiars_allowed", 1.0);
        stats.add("enduring_legacy_aura_effect_+%_final", -56.0);
        stats.add("enduring_legacy_banner_area_of_effect_+%_final", -47.0);
        stats.add("base_skill_aura_buff_skill_speed_+%_to_apply", 8.0);
        stats.add("base_skill_aura_buff_cooldown_recovery_speed_+%_to_apply", 17.0);
        let db = ModDB::new();
        let sets = [set.clone()];
        let mut sel = BTreeSet::new();
        let r = translate_stats(&cat, &set, &stats, &db, MergeOptions { only_globals: false, not_minion_eligible: false, all_sets: &sets }, &mut sel);
        assert!(r.unmapped.is_empty());
        assert!(r.mods.iter().any(|m| m.name == "ActiveRavenousSwarmLimit" && m.number() == Some(6.0)));
        assert!(r.mods.iter().any(|m| m.name == "ActiveInfernalHoundLimit" && m.number() == Some(1.0)));
        assert!(r.mods.iter().any(|m| m.name == "AuraEffect" && m.kind == ModKind::More && m.number() == Some(-56.0)));
        assert!(r.mods.iter().any(|m| m.name == "AreaOfEffect" && m.kind == ModKind::More && m.number() == Some(-47.0)));
        assert!(r.mods.iter().any(|m| m.name == "ExtraMinionSkill"));
        assert!(r.mods.iter().any(|m| m.name == "MinionModifier"));
        assert!(r.mods.iter().any(|m| m.name == "Speed" && m.kind == ModKind::Inc && m.number() == Some(8.0) && m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect) && t.str("effectType") == Some("Aura"))));
        assert!(r.mods.iter().any(|m| m.name == "CooldownRecovery" && m.kind == ModKind::Inc && m.number() == Some(17.0) && m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect) && t.str("effectType") == Some("Aura"))));
    }
}
