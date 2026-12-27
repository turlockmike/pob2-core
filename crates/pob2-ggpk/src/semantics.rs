//! Standalone versioned semantic overlay tables owned by `pob2-core` (Phase 8).
//!
//! GGG's live `.datc64`/`.psg`/`.csd`/`.ot` files provide 100% of numeric game data (passive tree,
//! item bases, runes, emotions, gem links, skill level tables, stat sets, monster base stats,
//! and engine constants). The only remaining layer is engine-domain semantics
//! (`SkillStatMap`, per-skill `baseFlags`/`baseMods`/`statMap`/`minionList`/hooks, player minion
//! templates, `data_lua` caps/ailment rules, `world.bosses`, and static `ConfigOptions` metadata).
//!
//! `SemanticBundle` serializes this pure semantic layer into a compact, deterministic JSON file
//! (`crates/pob2-ggpk/schemas/skill-stat-map-1.0.1.json`) with zero PoB2 runtime dependency.

use pob2_data::Pack;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as J};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Per-`StatSet` non-`.datc64` semantic overlay (flags, base mods, local stat map, minion filters).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatSetOverlay {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_flags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_mods: Vec<J>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stat_map: BTreeMap<String, J>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_minion_stat: Vec<String>,
}

/// Per-`GrantedEffect` non-`.datc64` semantic overlay.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillSemanticOverlay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_override: Option<String>,
    /// Upstream's name of a hidden skill (monster attacks, commands). [`apply_skill_overlay`] uses it
    /// only where the client has no usable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_item: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_tree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plus_version_of: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_flags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weapon_types: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_skill_types_extra: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion_list: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub minion_uses: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub minion_has_item_set: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_detail_hooks: BTreeMap<String, J>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stat_sets: BTreeMap<usize, StatSetOverlay>,
    /// The skill's stat sets in PathOfBuilding's order, when not just the one named after it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stat_set_ids: Vec<String>,
}

/// Standalone player minion template (`MonstersSection::minions`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MinionSemanticEntry {
    pub id: String,
    pub name: String,
    pub life: f64,
    pub damage: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectre_reservation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_reservation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monster_category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monster_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_list: Vec<String>,
    #[serde(default)]
    pub stats: J,
}

/// Non-`.datc64` semantic overlay for one Spectre (`modList`, weapon types, tags, extra skills).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpectreSemanticOverlay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monster_category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monster_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_type1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_type2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damage_fixup: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mod_list: Vec<J>,
}

/// Static (non-generated) `ConfigOption` entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOptionSemantic {
    pub index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_hook: Option<String>,
    #[serde(default)]
    pub extra: J,
}

/// Versioned standalone Phase 8 semantic bundle (`crates/pob2-ggpk/schemas/skill-stat-map-1.0.1.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SemanticBundle {
    pub schema_version: u32,
    pub game_version: String,
    /// PathOfBuilding-PoE2 commit the semantics were exported from; becomes the pack's `fork_commit`.
    pub upstream_commit: String,
    pub skill_stat_map: BTreeMap<String, J>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_allowlist: Vec<String>,
    pub skill_overlays: BTreeMap<String, SkillSemanticOverlay>,
    /// Synthetic skills that do not exist in GGG `GrantedEffects.datc64` (e.g. `InfernalLegion`,
    /// `MeleeUnarmedPlayer`), stored as `(id -> full detail JSON, hooks, minion_list)`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub synthetic_skills: BTreeMap<String, J>,
    pub minions: Vec<MinionSemanticEntry>,
    pub spectre_allowlist: Vec<String>,
    pub spectre_overlays: BTreeMap<String, SpectreSemanticOverlay>,
    pub data_lua: J,
    pub world_bosses: J,
    pub config_options: Vec<ConfigOptionSemantic>,
    pub hooks: Vec<(String, bool)>,
}

impl SemanticBundle {
    /// Load a `SemanticBundle` from a JSON file on disk.
    pub fn load(path: &Path) -> Result<Self, String> {
        let txt = fs::read_to_string(path)
            .map_err(|e| format!("read semantics {}: {e}", path.display()))?;
        serde_json::from_str(&txt).map_err(|e| format!("parse semantics {}: {e}", path.display()))
    }
}

/// pob2-core's own additions to a [`SemanticBundle`] (`schemas/semantics-extensions-<version>.json`):
/// stats and minions the client has but PoB2 does not model. `evidence` says why each one is right.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticExtensions {
    pub description: String,
    pub evidence: BTreeMap<String, String>,
    pub skill_stat_map: BTreeMap<String, J>,
    /// `minionList` of a skill that has none in the bundle.
    pub minion_lists: BTreeMap<String, Vec<String>>,
    pub minions: Vec<MinionSemanticEntry>,
    /// Bindable monsters missing from the bundle's list. The numbers come from their client rows.
    pub spectres: BTreeMap<String, SpectreSemanticOverlay>,
}

impl SemanticExtensions {
    pub fn load(path: &Path) -> Result<Self, String> {
        let txt = fs::read_to_string(path).map_err(|e| format!("read semantic extensions {}: {e}", path.display()))?;
        serde_json::from_str(&txt).map_err(|e| format!("parse semantic extensions {}: {e}", path.display()))
    }
}

impl SemanticBundle {
    /// Merge pob2-core's additions. An addition that the bundle already has is an error: PoB2 closed
    /// the gap, so the addition must be reviewed and dropped rather than override it unnoticed.
    pub fn extend(&mut self, ext: &SemanticExtensions) -> Result<(), String> {
        let taken = |what: &str, k: &str| Err(format!("semantic extension {what} {k:?} is already in the bundle; compare the two and drop the extension"));
        for (k, v) in &ext.skill_stat_map {
            if self.skill_stat_map.insert(k.clone(), v.clone()).is_some() {
                return taken("stat", k);
            }
        }
        for (k, list) in &ext.minion_lists {
            let ov = self.skill_overlays.entry(k.clone()).or_default();
            if ov.minion_list.as_ref().is_some_and(|l| !l.is_empty()) {
                return taken("minion list", k);
            }
            ov.minion_list = Some(list.clone());
        }
        for m in &ext.minions {
            if self.minions.iter().any(|x| x.id == m.id) {
                return taken("minion", &m.id);
            }
            self.minions.push(m.clone());
        }
        for (id, ov) in &ext.spectres {
            if self.spectre_allowlist.contains(id) || self.spectre_overlays.insert(id.clone(), ov.clone()).is_some() {
                return taken("spectre", id);
            }
            self.spectre_allowlist.push(id.clone());
        }
        Ok(())
    }
}

/// Helper: extract string list from JSON array or object-with-true-flags.
/// `baseFlags` of a stat set: the flags that are true, plus `noHit` for an explicit `hit = false`
/// (a part whose skill types say it deals damage but which never hits).
fn base_flag_list(v: Option<&J>) -> Vec<String> {
    let mut out = json_str_list(v);
    if v.and_then(|f| f.get("hit")).and_then(J::as_bool) == Some(false) {
        out.push("noHit".to_string());
        out.sort();
    }
    out
}

fn json_str_list(v: Option<&J>) -> Vec<String> {
    match v {
        Some(J::Array(a)) => a
            .iter()
            .filter_map(J::as_str)
            .map(str::to_string)
            .collect(),
        Some(J::Object(o)) => {
            let mut out: Vec<String> = o
                .iter()
                .filter(|(_, x)| x.as_bool() == Some(true))
                .map(|(k, _)| k.clone())
                .collect();
            out.sort();
            out
        }
        _ => Vec::new(),
    }
}

/// Extract the pure engine semantic layer from a reference `Pack` (excluding all GGG `.datc64`
/// numeric tables, trees, bases, gem level tables, and quest rewards) into a standalone versioned
/// JSON file owned by `pob2-core`. `known_ggpk_skill_ids` identifies which skills exist in live
/// `GrantedEffects.datc64` so any remaining synthetic skills (e.g. `InfernalLegion`) are preserved.
pub fn export_semantics_from_pack(
    pack: &Pack,
    game_version: &str,
    known_ggpk_skill_ids: &BTreeSet<String>,
) -> Result<SemanticBundle, String> {
    let syms = pack.symbols();
    let s = |sym| pack.str(sym).to_string();

    // 1. Global SkillStatMap
    let sd = pack
        .skill_details()
        .map_err(|e| format!("skill_details: {e}"))?;
    let skill_stat_map: BTreeMap<String, J> = sd
        .stat_map
        .to_json(syms)
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    // 2. Per-skill non-datc64 overlays (`baseFlags`, `baseMods`, local `statMap`, `minionList`, hooks)
    let mut skill_allowlist: Vec<String> = Vec::with_capacity(pack.skills().skills.len());
    let mut skill_overlays: BTreeMap<String, SkillSemanticOverlay> = BTreeMap::new();
    let mut synthetic_skills: BTreeMap<String, J> = BTreeMap::new();
    for (idx, sk) in pack.skills().skills.iter().enumerate() {
        let id = s(sk.id);
        skill_allowlist.push(id.clone());
        let detail = sd
            .details
            .get(idx)
            .map(|v| v.to_json(syms))
            .unwrap_or(J::Null);
        if !known_ggpk_skill_ids.is_empty() && !known_ggpk_skill_ids.contains(&id) {
            synthetic_skills.insert(id.clone(), detail.clone());
        }
        let Some(obj) = detail.as_object() else {
            continue;
        };
        let mut ov = SkillSemanticOverlay::default();
        if let Some(nm) = obj.get("name").and_then(J::as_str) {
            if nm.starts_with("Spectre") || nm.starts_with("Companion") {
                ov.name_override = Some(nm.to_string());
            } else if !nm.is_empty() && nm != id && obj.get("hidden").and_then(J::as_bool).unwrap_or(false) {
                ov.fallback_name = Some(nm.to_string());
            }
        }
        ov.from_item = obj.get("fromItem").and_then(J::as_bool).unwrap_or(false);
        ov.from_tree = obj.get("fromTree").and_then(J::as_bool).unwrap_or(false);
        ov.plus_version_of = obj
            .get("plusVersionOf")
            .and_then(J::as_str)
            .map(str::to_string);
        ov.add_flags = json_str_list(obj.get("addFlags"));
        ov.weapon_types = json_str_list(obj.get("weaponTypes"));
        if let Some(ml) = obj.get("minionList") {
            if !ml.is_null() {
                ov.minion_list = Some(json_str_list(Some(ml)));
            }
        }
        ov.minion_uses = json_str_list(obj.get("minionUses"));
        ov.minion_has_item_set = obj
            .get("minionHasItemSet")
            .and_then(J::as_bool)
            .unwrap_or(false);
        ov.hooks = sk.hooks.iter().map(|&h| s(h)).collect();
        for (k, v) in obj {
            if v.get("$hook").is_some() {
                ov.extra_detail_hooks.insert(k.clone(), v.clone());
            }
        }
        ov.stat_set_ids = json_str_list(obj.get("statSetIds"));
        if ov.stat_set_ids == [id.as_str()] {
            ov.stat_set_ids.clear();
        }
        if let Some(arr) = obj.get("statSets").and_then(J::as_array) {
            for (ss_i, ss) in arr.iter().enumerate() {
                let mut sso = StatSetOverlay {
                    base_flags: base_flag_list(ss.get("baseFlags")),
                    base_mods: match ss.get("baseMods") {
                        Some(J::Array(a)) => a.clone(),
                        Some(J::Object(o)) => {
                            let mut out = Vec::new();
                            let mut k = 1usize;
                            while let Some(v) = o.get(&k.to_string()) {
                                out.push(v.clone());
                                k += 1;
                            }
                            out
                        }
                        _ => Vec::new(),
                    },
                    stat_map: ss
                        .get("statMap")
                        .and_then(J::as_object)
                        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                        .unwrap_or_default(),
                    not_minion_stat: json_str_list(ss.get("notMinionStat")),
                };
                sso.base_flags.sort();
                sso.not_minion_stat.sort();
                if !sso.base_flags.is_empty()
                    || !sso.base_mods.is_empty()
                    || !sso.stat_map.is_empty()
                    || !sso.not_minion_stat.is_empty()
                {
                    ov.stat_sets.insert(ss_i, sso);
                }
            }
        }
        let non_empty = ov.name_override.is_some()
            || ov.fallback_name.is_some()
            || ov.from_item
            || ov.from_tree
            || ov.plus_version_of.is_some()
            || !ov.add_flags.is_empty()
            || !ov.weapon_types.is_empty()
            || ov.minion_list.is_some()
            || !ov.minion_uses.is_empty()
            || ov.minion_has_item_set
            || !ov.hooks.is_empty()
            || !ov.extra_detail_hooks.is_empty()
            || !ov.stat_set_ids.is_empty()
            || !ov.stat_sets.is_empty();
        if non_empty {
            skill_overlays.insert(id, ov);
        }
    }

    // 3. Player minion templates & Spectre semantic overlays + allowlist
    let minions: Vec<MinionSemanticEntry> = pack
        .monsters()
        .minions
        .iter()
        .map(|m| MinionSemanticEntry {
            id: s(m.id),
            name: s(m.name),
            life: m.life,
            damage: m.damage,
            spectre_reservation: m.spectre_reservation,
            companion_reservation: m.companion_reservation,
            monster_category: m.monster_category.map(s),
            monster_tags: m.monster_tags.iter().map(|&t| s(t)).collect(),
            skill_list: m.skill_list.iter().map(|&k| s(k)).collect(),
            stats: m.stats.to_json(syms),
        })
        .collect();

    let mut spectre_allowlist: Vec<String> = Vec::with_capacity(pack.monsters().spectres.len());
    let mut spectre_overlays: BTreeMap<String, SpectreSemanticOverlay> = BTreeMap::new();
    for m in &pack.monsters().spectres {
        let id = s(m.id);
        spectre_allowlist.push(id.clone());
        let st = m.stats.to_json(syms);
        let ov = SpectreSemanticOverlay {
            monster_category: m.monster_category.map(s),
            monster_tags: m.monster_tags.iter().map(|&t| s(t)).collect(),
            extra_skills: m.skill_list.iter().map(|&k| s(k)).collect(),
            weapon_type1: st.get("weaponType1").and_then(J::as_str).map(str::to_string),
            weapon_type2: st.get("weaponType2").and_then(J::as_str).map(str::to_string),
            damage_fixup: st.get("damageFixup").and_then(J::as_f64),
            mod_list: st
                .get("modList")
                .and_then(J::as_array)
                .cloned()
                .unwrap_or_default(),
        };
        if ov.monster_category.is_some()
            || !ov.monster_tags.is_empty()
            || !ov.extra_skills.is_empty()
            || ov.weapon_type1.is_some()
            || ov.weapon_type2.is_some()
            || ov.damage_fixup.is_some()
            || !ov.mod_list.is_empty()
        {
            spectre_overlays.insert(id, ov);
        }
    }
    spectre_allowlist.sort();
    spectre_allowlist.dedup();

    // 4. Constants `data_lua`, `world.bosses`, static `ConfigOptions`, and `Hooks`
    let constants = pack
        .constants()
        .map_err(|e| format!("constants: {e}"))?
        .to_json(syms);
    let data_lua = constants.get("data_lua").cloned().unwrap_or(J::Null);
    let world_bosses = pack
        .world()
        .map(|w| w.bosses.to_json(syms))
        .unwrap_or(J::Null);

    let config_options: Vec<ConfigOptionSemantic> = pack
        .config()
        .options
        .iter()
        .filter(|o| !o.generated)
        .map(|o| ConfigOptionSemantic {
            index: o.index,
            var: o.var.map(s),
            label: o.label.map(s),
            kind: o.kind.map(s),
            section: o.section.map(s),
            apply_hook: o.apply_hook.map(s),
            extra: o.extra.to_json(syms),
        })
        .collect();

    let hooks: Vec<(String, bool)> = pack
        .hooks()
        .iter()
        .map(|h| (s(h.id), h.implemented))
        .collect();

    skill_allowlist.sort();
    skill_allowlist.dedup();
    Ok(SemanticBundle {
        schema_version: 1,
        game_version: game_version.to_string(),
        upstream_commit: pack.header().fork_commit.clone(),
        skill_stat_map,
        skill_allowlist,
        skill_overlays,
        synthetic_skills,
        minions,
        spectre_allowlist,
        spectre_overlays,
        data_lua,
        world_bosses,
        config_options,
        hooks,
    })
}

/// Apply one `SkillSemanticOverlay` on top of a live-extracted `GrantedEffect` JSON object.
pub fn apply_skill_overlay(detail: &mut Map<String, J>, ov: &SkillSemanticOverlay) -> Vec<String> {
    if let Some(nm) = &ov.name_override {
        detail.insert("name".into(), J::String(nm.clone()));
    }
    if ov.from_item {
        detail.insert("fromItem".into(), J::Bool(true));
    }
    if ov.from_tree {
        detail.insert("fromTree".into(), J::Bool(true));
    }
    if let Some(pv) = &ov.plus_version_of {
        detail.insert("plusVersionOf".into(), J::String(pv.clone()));
    }
    if !ov.add_flags.is_empty() {
        let mut m = Map::new();
        for f in &ov.add_flags {
            m.insert(f.clone(), J::Bool(true));
        }
        detail.insert("addFlags".into(), J::Object(m));
    }
    if !ov.weapon_types.is_empty() {
        let mut m = Map::new();
        for w in &ov.weapon_types {
            m.insert(w.clone(), J::Bool(true));
        }
        detail.insert("weaponTypes".into(), J::Object(m));
    }
    if let Some(ml) = &ov.minion_list {
        detail.insert(
            "minionList".into(),
            J::Array(ml.iter().map(|x| J::String(x.clone())).collect()),
        );
    }
    if !ov.minion_uses.is_empty() {
        let mut m = Map::new();
        for u in &ov.minion_uses {
            m.insert(u.clone(), J::Bool(true));
        }
        detail.insert("minionUses".into(), J::Object(m));
    }
    if ov.minion_has_item_set {
        detail.insert("minionHasItemSet".into(), J::Bool(true));
    }
    for (k, v) in &ov.extra_detail_hooks {
        detail.insert(k.clone(), v.clone());
    }
    if !ov.stat_sets.is_empty() {
        let entry = detail
            .entry("statSets".to_string())
            .or_insert_with(|| J::Array(Vec::new()));
        if let J::Array(arr) = entry {
            for (&ss_i, sso) in &ov.stat_sets {
                while arr.len() <= ss_i {
                    arr.push(J::Object(Map::new()));
                }
                if let Some(ss_obj) = arr[ss_i].as_object_mut() {
                    if !sso.base_flags.is_empty() {
                        let mut fm = Map::new();
                        for f in &sso.base_flags {
                            fm.insert(f.clone(), J::Bool(true));
                        }
                        ss_obj.insert("baseFlags".into(), J::Object(fm));
                    }
                    if !sso.base_mods.is_empty() {
                        ss_obj.insert("baseMods".into(), J::Array(sso.base_mods.clone()));
                    }
                    if !sso.stat_map.is_empty() {
                        let sm: Map<String, J> = sso
                            .stat_map
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
                        ss_obj.insert("statMap".into(), J::Object(sm));
                    }
                    if !sso.not_minion_stat.is_empty() {
                        ss_obj.insert(
                            "notMinionStat".into(),
                            J::Array(
                                sso.not_minion_stat
                                    .iter()
                                    .map(|x| J::String(x.clone()))
                                    .collect(),
                            ),
                        );
                    }
                }
            }
        }
    }
    ov.hooks.clone()
}

/// Merge extra skills from a `SpectreSemanticOverlay` into a live-extracted skill list without dupes.
pub fn merge_spectre_skills(base: Vec<String>, extra: &[String]) -> Vec<String> {
    let mut seen: BTreeSet<String> = base.iter().cloned().collect();
    let mut out = base;
    for sk in extra {
        if seen.insert(sk.clone()) {
            out.push(sk.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn applies_skill_overlay_and_roundtrips_bundle_offline() {
        let mut detail = Map::new();
        detail.insert("name".into(), json!("Frost Bomb"));
        detail.insert("statSets".into(), json!([{"stats": ["spell_minimum_base_cold_damage"]}]));

        let mut ov = SkillSemanticOverlay {
            minion_list: Some(vec![]),
            hooks: vec!["InfernalLegion".into()],
            ..Default::default()
        };
        ov.stat_sets.insert(
            0,
            StatSetOverlay {
                base_flags: vec!["spell".into(), "area".into()],
                base_mods: vec![json!({"$ctor": "flag", "name": "Hit"})],
                stat_map: BTreeMap::new(),
                not_minion_stat: vec![],
            },
        );

        let hooks = apply_skill_overlay(&mut detail, &ov);
        assert_eq!(hooks, vec!["InfernalLegion"]);
        assert_eq!(detail["statSets"][0]["baseFlags"]["spell"], json!(true));
        assert_eq!(detail["minionList"], json!([]));

        let merged = merge_spectre_skills(
            vec!["A".into()],
            &["A".into(), "B".into()],
        );
        assert_eq!(merged, vec!["A", "B"]);

        let bundle = SemanticBundle {
            schema_version: 1,
            game_version: "1.0.1".into(),
            ..Default::default()
        };
        let encoded = serde_json::to_string(&bundle).expect("ser");
        let decoded: SemanticBundle = serde_json::from_str(&encoded).expect("de");
        assert_eq!(decoded.game_version, "1.0.1");
    }

    #[test]
    fn extensions_add_to_the_bundle_but_never_override_it() {
        let ext: SemanticExtensions = serde_json::from_value(json!({
            "description": "", "evidence": {}, "skill_stat_map": {"new_stat": []}, "minion_lists": {"S": ["M"]}, "minions": [], "spectres": {"Ant": {}}
        }))
        .unwrap();
        let mut b = SemanticBundle::default();
        b.extend(&ext).unwrap();
        assert!(b.skill_stat_map.contains_key("new_stat"));
        assert_eq!(b.skill_overlays["S"].minion_list.as_deref(), Some(&["M".to_string()][..]));
        assert_eq!(b.spectre_allowlist, ["Ant"]);
        assert!(b.extend(&ext).unwrap_err().contains("already in the bundle"));
    }

    #[test]
    fn committed_extensions_fit_the_committed_bundle_and_are_all_explained() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas");
        let mut b = SemanticBundle::load(&dir.join("skill-stat-map-1.0.1.json")).unwrap();
        let ext = SemanticExtensions::load(&dir.join("semantics-extensions-1.0.1.json")).unwrap();
        b.extend(&ext).unwrap();
        for k in ext.skill_stat_map.keys().chain(ext.minion_lists.keys()).chain(ext.spectres.keys()) {
            assert!(ext.evidence.contains_key(k), "{k} has no evidence");
        }
    }
}
