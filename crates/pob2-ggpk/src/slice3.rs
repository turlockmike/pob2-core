//! Slice #3: Items, Weapons, Armours, Shields, Flasks, Charges, Attribute Requirements,
//! Instill Anoints (`BlightCraftingRecipes`/`Results`/`Items`), `LiquidEmotionOutcomes`,
//! `Essences`/`EssenceMods`, `SoulCoreLimits`/`Types`/`StatCategories`, `Incursion2*`, `Expedition2Runes`,
//! and `.it` item template integration.

use crate::bundle::BundleIndex;
use crate::datc64::{BaseItemTypeRow, Dat64Table, PassiveSkillRow};
use crate::diff::strip_ggg_markup;
use crate::templates::GggTemplate;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct WeaponTypeEntry {
    pub base_name: String,
    pub crit_chance: i32,
    pub speed_ms: i32,
    pub damage_min: i32,
    pub damage_max: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArmourTypeEntry {
    pub base_name: String,
    pub armour: i32,
    pub evasion: i32,
    pub energy_shield: i32,
    pub movement_penalty: i32,
    pub ward: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnointRecipeEntry {
    pub passive_hash: u16,
    pub passive_id: String,
    pub passive_name: String,
    pub emotions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Slice3Report {
    pub weapon_types_count: usize,
    pub armour_types_count: usize,
    pub shield_types_count: usize,
    pub flasks_count: usize,
    pub component_charges_count: usize,
    pub attribute_requirements_count: usize,
    pub wieldable_classes_count: usize,
    pub instill_anoint_recipes: usize,
    pub liquid_emotion_outcomes_count: usize,
    pub essences_count: usize,
    pub essence_mods_count: usize,
    pub soul_core_limits_count: usize,
    pub soul_core_types_count: usize,
    pub soul_core_stat_categories_count: usize,
    pub incursion2_crafting_count: usize,
    pub incursion2_mutated_unique_mods_count: usize,
    pub expedition2_runes_count: usize,
    pub sample_it_templates_parsed: usize,
    pub sample_weapons: Vec<WeaponTypeEntry>,
    pub sample_armours: Vec<ArmourTypeEntry>,
    pub sample_anoints: Vec<AnointRecipeEntry>,
}

pub struct Slice3Tables<'a> {
    pub weapon_types: &'a Dat64Table,
    pub armour_types: &'a Dat64Table,
    pub shield_types: &'a Dat64Table,
    pub flasks: &'a Dat64Table,
    pub component_charges: &'a Dat64Table,
    pub attr_reqs: &'a Dat64Table,
    pub wieldable_classes: &'a Dat64Table,
    pub blight_recipes: &'a Dat64Table,
    pub blight_results: &'a Dat64Table,
    pub blight_items: &'a Dat64Table,
    pub liquid_emotions: &'a Dat64Table,
    pub essences: &'a Dat64Table,
    pub essence_mods: &'a Dat64Table,
    pub sc_limits: &'a Dat64Table,
    pub sc_types: &'a Dat64Table,
    pub sc_categories: &'a Dat64Table,
    pub inc2_crafting: &'a Dat64Table,
    pub inc2_mutated: &'a Dat64Table,
    pub exp2_runes: &'a Dat64Table,
    pub base_rows: &'a [BaseItemTypeRow],
    pub passive_rows: &'a [PassiveSkillRow],
}

// @spec CAP-01#4, CAP-01#5
pub fn decode_slice3(
    t: &Slice3Tables<'_>,
    idx: &BundleIndex,
    codec_hist: &mut BTreeMap<String, usize>,
) -> Slice3Report {
    let base_name = |row_opt: Option<usize>| -> String {
        row_opt
            .and_then(|r| t.base_rows.get(r))
            .map(|b| strip_ggg_markup(&b.name))
            .unwrap_or_default()
    };

    let mut sample_weapons = Vec::new();
    for r in 0..t.weapon_types.row_count.min(10) {
        sample_weapons.push(WeaponTypeEntry {
            base_name: base_name(t.weapon_types.get_key(r, "BaseItemType")),
            crit_chance: t.weapon_types.get_i32(r, "CritChance"),
            speed_ms: t.weapon_types.get_i32(r, "Speed"),
            damage_min: t.weapon_types.get_i32(r, "DamageMin"),
            damage_max: t.weapon_types.get_i32(r, "DamageMax"),
        });
    }

    let mut sample_armours = Vec::new();
    for r in 0..t.armour_types.row_count.min(10) {
        sample_armours.push(ArmourTypeEntry {
            base_name: base_name(t.armour_types.get_key(r, "BaseItemType")),
            armour: t.armour_types.get_i32(r, "Armour"),
            evasion: t.armour_types.get_i32(r, "Evasion"),
            energy_shield: t.armour_types.get_i32(r, "EnergyShield"),
            movement_penalty: t.armour_types.get_i32(r, "MovementPenalty"),
            ward: t.armour_types.get_i32(r, "Ward"),
        });
    }

    // Resolve Instill anoint recipes: BlightCraftingRecipes -> BlightCraftingResults -> PassiveSkills + BlightCraftingItems
    let mut anoints = Vec::new();
    for r in 0..t.blight_recipes.row_count {
        let Some(res_row) = t.blight_recipes.get_key(r, "BlightCraftingResultsKey") else {
            continue;
        };
        if res_row >= t.blight_results.row_count {
            continue;
        }
        let Some(ps_row) = t.blight_results.get_key(res_row, "PassiveSkillsKey") else {
            continue;
        };
        let Some(ps) = t.passive_rows.get(ps_row) else {
            continue;
        };
        let recipe_items = t.blight_recipes.get_key_list(r, "Recipe");
        let emotions: Vec<String> = recipe_items
            .into_iter()
            .filter_map(|bi_row| {
                if bi_row < t.blight_items.row_count {
                    let short = t.blight_items.get_str(bi_row, "NameShort");
                    if !short.is_empty() {
                        Some(short)
                    } else {
                        Some(base_name(t.blight_items.get_key(bi_row, "Oil")))
                    }
                } else {
                    None
                }
            })
            .collect();
        anoints.push(AnointRecipeEntry {
            passive_hash: ps.node_hash,
            passive_id: ps.id.clone(),
            passive_name: strip_ggg_markup(&ps.name),
            emotions,
        });
    }

    // Parse core PoE2 `.it` item templates (with inheritance)
    let core_it_paths = [
        "metadata/items/weapons/twohandweapons/crossbows/abstractcrossbow.it",
        "metadata/items/sceptres/abstractsceptre.it",
        "metadata/items/armours/bodyarmours/abstractbodyarmour.it",
        "metadata/items/flasks/abstractlifeflask.it",
        "metadata/items/soulcores/abstractsoulcore.it",
    ];
    let mut it_parsed = 0usize;
    for p in core_it_paths {
        if GggTemplate::load_with_inheritance(idx, p, ".it", codec_hist).is_ok() {
            it_parsed += 1;
        }
    }

    let sample_anoints = anoints.iter().take(10).cloned().collect();
    Slice3Report {
        weapon_types_count: t.weapon_types.row_count,
        armour_types_count: t.armour_types.row_count,
        shield_types_count: t.shield_types.row_count,
        flasks_count: t.flasks.row_count,
        component_charges_count: t.component_charges.row_count,
        attribute_requirements_count: t.attr_reqs.row_count,
        wieldable_classes_count: t.wieldable_classes.row_count,
        instill_anoint_recipes: anoints.len(),
        liquid_emotion_outcomes_count: t.liquid_emotions.row_count,
        essences_count: t.essences.row_count,
        essence_mods_count: t.essence_mods.row_count,
        soul_core_limits_count: t.sc_limits.row_count,
        soul_core_types_count: t.sc_types.row_count,
        soul_core_stat_categories_count: t.sc_categories.row_count,
        incursion2_crafting_count: t.inc2_crafting.row_count,
        incursion2_mutated_unique_mods_count: t.inc2_mutated.row_count,
        expedition2_runes_count: t.exp2_runes.row_count,
        sample_it_templates_parsed: it_parsed,
        sample_weapons,
        sample_armours,
        sample_anoints,
    }
}

/// Format an Instill recipe list deterministically (`"Emotion1, Emotion2, Emotion3"`).
// @spec CAP-01#4, CAP-01#5.3
pub fn format_anoint_recipe(emotions: &[String]) -> String {
    emotions.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5, CAP-01#5.3
    #[test]
    fn formats_anoint_recipe() {
        let r = format_anoint_recipe(&["Distilled Ire".into(), "Distilled Guilt".into(), "Distilled Paranoia".into()]);
        assert_eq!(r, "Distilled Ire, Distilled Guilt, Distilled Paranoia");
    }
}
