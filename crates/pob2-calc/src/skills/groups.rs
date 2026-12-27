//! Socket group planning, gem resolution against `SkillCatalog`, and item-granted / innate skill binding.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::{BuildDoc, GroupOrigin};

use super::supports::{GemProperty, SupportInstance};
use super::weapon_sets::{slot_weapon_set, WeaponSetBinding};
use super::SkillOptions;
use crate::equipment::EquipmentState;
use crate::gem::{GemData, GrantedEffect, SkillCatalog};
use crate::CAP06;

/// One gem of a planned group.
#[derive(Debug, Clone)]
pub(super) struct GemPlan<'c> {
    pub(super) name_spec: String,
    pub(super) gem: Option<&'c GemData>,
    pub(super) effects: Vec<&'c GrantedEffect>,
    pub(super) level: u32,
    pub(super) quality: f64,
    pub(super) enabled: bool,
    pub(super) enable_global: [bool; 2],
    pub(super) corrupted: bool,
    pub(super) corrupt_level: Option<i32>,
    pub(super) count: u32,
    pub(super) from_item: bool,
    pub(super) source_level: Option<u32>,
    /// `gemInstance.statSet[grantedEffectId]` (`<StatSetIndex grantedEffect index>` children).
    pub(super) stat_sets: BTreeMap<String, usize>,
    pub(super) skill_part: Option<u32>,
    pub(super) stage_count: Option<u32>,
    pub(super) minion: Option<String>,
    /// `skillMinionSkill` (1-based minion skill index).
    pub(super) minion_skill: Option<u32>,
}

impl<'c> GemPlan<'c> {
    /// `gemData.grantedEffect` (the gem's primary effect, before the display reordering of
    /// `grantedEffectList`), else the first resolved effect.
    pub(super) fn primary(&self, cat: &'c SkillCatalog) -> Option<&'c GrantedEffect> {
        self.gem.and_then(|g| cat.effect(&g.granted_effect_id)).or_else(|| self.effects.first().copied())
    }
}

/// One planned socket group.
#[derive(Debug, Clone)]
pub(super) struct GroupPlan<'c> {
    pub(super) index: usize,
    pub(super) enabled: bool,
    pub(super) include_full_dps: bool,
    pub(super) slot: Option<String>,
    pub(super) source_item: Option<String>,
    /// The BuildDoc group is an innate item-skill group bound to `source_item`
    /// ([`pob2_model::SocketGroup::innate`]).
    pub(super) innate: bool,
    pub(super) binding: WeaponSetBinding,
    /// `socketGroup.groupCount` (overrides per-gem counts in `getActiveSkillCount`).
    pub(super) group_count: Option<u32>,
    pub(super) gems: Vec<GemPlan<'c>>,
}

/// Per-effect stat set choice of a PoB gem (`gemInstance.statSet[grantedEffectId]`): the
/// `<StatSetIndex grantedEffect="…" index="…"/>` children kept in the BuildDoc passthrough at
/// `Skills/SkillSet[set]/Skill[group]/Gem[gem]`. The `statSetIndex` attribute itself is not read
/// by `calcs.initEnv` (only these per-effect entries are).
fn gem_stat_sets(doc: &BuildDoc, set_pos: usize, gi: usize, k: usize) -> BTreeMap<String, usize> {
    if doc.passthrough.elements.is_empty() {
        return BTreeMap::new();
    }
    let path = format!("Skills/SkillSet[{set_pos}]/Skill[{}]/Gem[{}]", gi + 1, k + 1);
    doc.passthrough
        .children_of(&path)
        .filter(|e| e.name == "StatSetIndex")
        .filter_map(|e| Some((e.attr("grantedEffect")?.to_string(), e.attr("index")?.trim().parse::<f64>().ok()? as usize)))
        .collect()
}

/// Number from a gem's remaining XML attributes.
fn xml_num(g: &pob2_model::GemInstance, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| g.xml_extra.get(*k)).and_then(|v| v.parse::<f64>().ok())
}

/// Resolve a BuildDoc gem against the catalog (resolved key, variant, game id, effect, name).
fn resolve_gem<'c>(cat: &'c SkillCatalog, g: &pob2_model::GemInstance) -> (Option<&'c GemData>, Vec<&'c GrantedEffect>) {
    let gem = g
        .resolved_gem
        .as_deref()
        .and_then(|k| cat.gem(k))
        .or_else(|| g.variant_id.as_deref().and_then(|v| cat.gem_by_variant(v)))
        .or_else(|| g.gem_id.as_deref().and_then(|v| cat.gem_by_game_id(v)))
        .or_else(|| g.skill_id.as_deref().and_then(|v| cat.gem_for_effect(v)))
        .or_else(|| cat.gem_by_name(&g.name_spec));
    match gem {
        Some(gd) => {
            let effects: Vec<&GrantedEffect> = gd.granted_effect_list().into_iter().filter_map(|id| cat.effect(id)).collect();
            (Some(gd), effects)
        }
        None => (None, g.skill_id.as_deref().and_then(|id| cat.effect(id)).into_iter().collect()),
    }
}

/// BuildDoc groups → plans, then CAP-05 item-granted skills merged into matching groups (or
/// appended as new groups bound to their slot).
pub(super) fn plan_groups<'c>(cat: &'c SkillCatalog, doc: &BuildDoc, eq: &EquipmentState, diags: &mut Vec<Diagnostic>) -> Vec<GroupPlan<'c>> {
    let mut out = Vec::new();
    let set_pos = doc.active_skill_set().and_then(|a| doc.skill_sets.iter().position(|s| std::ptr::eq(s, a))).map_or(1, |p| p + 1);
    for (gi, g) in doc.groups().iter().enumerate() {
        let mut gems = Vec::new();
        for (k, gm) in g.gems.iter().enumerate() {
            let (gem, effects) = resolve_gem(cat, gm);
            if gem.is_none() && effects.is_empty() {
                diags.push(
                    Diagnostic::error("skill.unknown_gem", CAP06, &gm.name_spec, format!("gem {:?} resolves to no gem or granted effect in the pack", gm.name_spec))
                        .at(format!("groups[{}].gems[{}]", gi + 1, k + 1)),
                );
            }
            gems.push(GemPlan {
                name_spec: gm.name_spec.clone(),
                gem,
                effects,
                level: gm.level,
                quality: gm.quality as f64,
                enabled: gm.enabled,
                enable_global: [gm.enable_global1, gm.enable_global2],
                corrupted: gm.corrupted,
                corrupt_level: gm.corrupt_level,
                count: gm.count.max(1),
                from_item: false,
                source_level: None,
                stat_sets: gem_stat_sets(doc, set_pos, gi, k),
                skill_part: xml_num(gm, &["skillPart"]).map(|v| v as u32),
                stage_count: xml_num(gm, &["skillStageCount"]).map(|v| v as u32),
                minion: gm.skill_minion.clone(),
                minion_skill: xml_num(gm, &["skillMinionSkill"]).map(|v| v as u32),
            });
        }
        let item_slot = match &g.origin {
            GroupOrigin::Item { slot } => Some(slot.clone()),
            GroupOrigin::Gem => g.innate_slot.clone(),
        };
        out.push(GroupPlan {
            index: gi + 1,
            enabled: g.enabled,
            include_full_dps: g.include_in_full_dps,
            slot: g.slot.clone().or_else(|| item_slot.clone()),
            innate: g.innate().is_some(),
            source_item: item_slot,
            binding: WeaponSetBinding::from_flags(g.set1, g.set2),
            group_count: g.group_count,
            gems,
        });
    }
    let mut merged: BTreeSet<usize> = BTreeSet::new();
    for (slot, gs) in &eq.granted_skills {
        let Some(effect) = cat.effect(&gs.skill_id) else { continue };
        let level = granted_level(cat, effect, gs, doc.character.level);
        let first_is = |p: &GroupPlan<'_>| p.gems.first().is_some_and(|f| f.primary(cat).is_some_and(|e| e.id == gs.skill_id));
        let exact = out.iter().position(|p| !merged.contains(&p.index) && first_is(p) && p.slot.as_deref() == Some(slot.as_str()));
        let legacy = || out.iter().position(|p| !merged.contains(&p.index) && first_is(p) && p.source_item.is_none() && p.gems[0].level == level);
        // Innate slot group whose item now grants a different skill: re-bind its active gem to the
        // new skill and keep the player's supports (ineligible ones report `skill.support_ineligible`).
        let rebind = || out.iter().position(|p| !merged.contains(&p.index) && p.innate && p.source_item.as_deref() == Some(slot.as_str()) && !p.gems.is_empty());
        let idx = match exact.or_else(legacy).or_else(rebind) {
            Some(i) => {
                if !first_is(&out[i]) {
                    let p = &mut out[i];
                    diags.push(
                        Diagnostic::info("skill.innate_rebound", CAP06, slot.as_str(), format!("{slot} now grants {}; group {} re-bound from {} with its {} support(s) kept", effect.name, p.index, p.gems[0].name_spec, p.gems.len() - 1))
                            .at(format!("groups[{}]", p.index)),
                    );
                    p.gems[0] = granted_gem(cat, effect, level);
                }
                i
            }
            None => {
                out.push(GroupPlan {
                    index: out.len() + 1,
                    enabled: true,
                    include_full_dps: false,
                    slot: Some(slot.clone()),
                    source_item: Some(slot.clone()),
                    innate: false,
                    binding: WeaponSetBinding::Both,
                    group_count: None,
                    gems: vec![granted_gem(cat, effect, level)],
                });
                out.len() - 1
            }
        };
        let p = &mut out[idx];
        merged.insert(p.index);
        p.slot = Some(slot.clone());
        p.source_item = Some(slot.clone());
        if let Some(ws) = slot_weapon_set(slot) {
            p.binding = if ws == 2 { WeaponSetBinding::Set2 } else { WeaponSetBinding::Set1 };
        }
        let f = &mut p.gems[0];
        f.from_item = true;
        f.source_level = Some(level);
        f.level = level;
        f.quality = 0.0;
        f.enabled = true;
        f.count = 1;
        f.corrupted = false;
        f.corrupt_level = Some(0);
        f.enable_global = [true, true];
    }
    // Innate slot groups whose slot no longer grants any skill (item swapped for one without an
    // innate skill, or removed) are disabled for this evaluation only: the BuildDoc group and its
    // supports are untouched, so swapping back or undoing restores them.
    for p in out.iter_mut().filter(|p| p.innate && p.enabled && !merged.contains(&p.index)) {
        let Some(slot) = p.source_item.as_deref() else { continue };
        if eq.granted_skills.iter().any(|(s, _)| s == slot) {
            continue;
        }
        p.enabled = false;
        diags.push(
            Diagnostic::info("skill.innate_unbound", CAP06, slot, format!("{slot} grants no skill; innate group {} is disabled (supports kept)", p.index))
                .at(format!("groups[{}]", p.index)),
        );
    }
    out
}

/// Level of an item-granted skill. A default attack ("Grants Skill: Raise Shield", no level) is
/// used at the highest level whose requirement the character meets (upstream's
/// `getGrantedSkillLevel`); any other skill has the level its line states, or 1.
fn granted_level(cat: &SkillCatalog, effect: &GrantedEffect, gs: &crate::item::GrantedSkill, character_level: u32) -> u32 {
    if !gs.states_level && cat.skill_types.has(&effect.skill_types, "Attack") {
        let cap = cat.gem_for_effect(&effect.id).map_or(u32::MAX, |g| g.natural_max_level);
        let usable = effect.levels.range(..=cap).rev().find(|(_, row)| row.level_requirement <= f64::from(character_level));
        return usable.map_or(1, |(n, _)| *n);
    }
    gs.level.max(1.0) as u32
}

/// Active gem of an item-granted skill (`activeGemInstance` of CalcSetup's granted-skill update).
fn granted_gem<'c>(cat: &'c SkillCatalog, effect: &'c GrantedEffect, level: u32) -> GemPlan<'c> {
    GemPlan {
        name_spec: effect.name.clone(),
        gem: cat.gem_for_effect(&effect.id),
        effects: vec![effect],
        level,
        quality: 0.0,
        enabled: true,
        enable_global: [true, true],
        corrupted: false,
        corrupt_level: Some(0),
        count: 1,
        from_item: true,
        source_level: Some(level),
        stat_sets: BTreeMap::new(),
        skill_part: None,
        stage_count: None,
        minion: None,
        minion_skill: None,
    }
}

/// An active skill between creation and mod-list build.
pub(super) struct Draft<'a> {
    pub(super) group: usize,
    pub(super) gem_index: usize,
    pub(super) effect_index: usize,
    pub(super) effect: &'a GrantedEffect,
    pub(super) gem: Option<&'a GemData>,
    pub(super) name_spec: String,
    pub(super) authored_level: u32,
    pub(super) level: i64,
    pub(super) quality: f64,
    pub(super) corrupted: bool,
    pub(super) corrupt_level: Option<i32>,
    pub(super) from_item: bool,
    pub(super) slot: Option<String>,
    pub(super) binding: WeaponSetBinding,
    pub(super) using_set: u8,
    pub(super) include_full_dps: bool,
    pub(super) stat_set_index: Option<usize>,
    pub(super) skill_part: Option<u32>,
    pub(super) stage_count: Option<u32>,
    pub(super) minion: Option<String>,
    /// `skillMinionSkill` of the source gem.
    pub(super) minion_skill: Option<u32>,
    /// `calcs.getActiveSkillCount`: group count, else the source gem's count.
    pub(super) active_count: f64,
    pub(super) gem_properties: Vec<GemProperty>,
    pub(super) supports: Vec<SupportInstance>,
    pub(super) superseded: Vec<SupportInstance>,
}

/// Env facts used while building skills.
pub(super) struct EnvFacts<'e> {
    pub(super) env_set: u8,
    pub(super) weapon1: Option<String>,
    pub(super) weapon2: Option<String>,
    pub(super) weapon1_attack_rate: Option<f64>,
    pub(super) weapon2_is_shield: bool,
    pub(super) mode: [bool; 3],
    pub(super) doc: &'e BuildDoc,
    pub(super) opts: &'e SkillOptions,
}
