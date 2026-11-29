//! Slice #4: Skills (`ActiveSkills`, `ActiveSkillType`, `ActiveSkillWeaponRequirement`,
//! `SupportGemFamily`, `CostTypes`), Buffs (`BuffDefinitions`, `BuffTemplates`, `GenericBuffAuras`),
//! Shapeshift (`ShapeShiftForms`, `CharacterShapeshiftBasicSkills`), Minions/Spectres
//! (`SpectreOverrides`, `SummonedSpecificMonsters`, `MonsterResistances`, `MonsterTypes`,
//! `MinionStats`), and `.ot` template integration (`Character.ot`, `Monster.ot` parity vs `poe2-0_5.pack`).

use crate::bundle::BundleIndex;
use crate::datc64::Dat64Table;
use crate::slice1::{compare_map_f64, NumericTableParity};
use crate::templates::GggTemplate;
use pob2_data::Pack;
use serde::Serialize;
use serde_json::Value as J;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct CostTypeEntry {
    pub resource: String,
    pub resource_string: String,
    pub divisor: i32,
    pub per_minute: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Slice4Report {
    pub active_skills_count: usize,
    pub active_skill_types_count: usize,
    pub active_skill_weapon_reqs_count: usize,
    pub support_gem_families_count: usize,
    pub cost_types: Vec<CostTypeEntry>,
    pub buff_definitions_count: usize,
    pub buff_templates_count: usize,
    pub generic_buff_auras_count: usize,
    pub shapeshift_forms_count: usize,
    pub character_shapeshift_basic_skills_count: usize,
    pub spectre_overrides_count: usize,
    pub summoned_specific_monsters_count: usize,
    pub monster_resistances_count: usize,
    pub monster_types_count: usize,
    pub minion_stats_count: usize,
    pub character_constants_parity: NumericTableParity,
    pub monster_constants_parity: NumericTableParity,
}

pub struct Slice4Tables<'a> {
    pub active_skills: &'a Dat64Table,
    pub active_skill_type: &'a Dat64Table,
    pub active_skill_weapon_req: &'a Dat64Table,
    pub support_gem_family: &'a Dat64Table,
    pub cost_types: &'a Dat64Table,
    pub buff_defs: &'a Dat64Table,
    pub buff_templates: &'a Dat64Table,
    pub generic_buff_auras: &'a Dat64Table,
    pub shapeshift_forms: &'a Dat64Table,
    pub char_shapeshift_skills: &'a Dat64Table,
    pub spectre_overrides: &'a Dat64Table,
    pub summoned_monsters: &'a Dat64Table,
    pub monster_resistances: &'a Dat64Table,
    pub monster_types: &'a Dat64Table,
    pub minion_stats: &'a Dat64Table,
}

// @spec CAP-01#6
fn json_f64_map(v: Option<&J>) -> BTreeMap<String, f64> {
    v.and_then(J::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, val)| val.as_f64().map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default()
}

// @spec CAP-01#4, CAP-01#5, CAP-01#6
pub fn decode_slice4(
    t: &Slice4Tables<'_>,
    idx: &BundleIndex,
    pack: &Pack,
    codec_hist: &mut BTreeMap<String, usize>,
) -> Result<Slice4Report, String> {
    let mut cost_types = Vec::with_capacity(t.cost_types.row_count);
    for r in 0..t.cost_types.row_count {
        cost_types.push(CostTypeEntry {
            resource: t.cost_types.get_str(r, "Resource"),
            resource_string: t.cost_types.get_str(r, "ResourceString"),
            divisor: t.cost_types.get_i32(r, "Divisor"),
            per_minute: t.cost_types.get_bool(r, "PerMinute"),
        });
    }

    // Parse `Metadata/Characters/Character.ot` and `Metadata/Monsters/Monster.ot`
    let char_ot_raw = idx.extract("metadata/characters/character.ot", codec_hist)?;
    let char_ot = GggTemplate::parse(&char_ot_raw);
    let live_char_consts = char_ot.numeric_constants(&["Stats", "Pathfinding"]);

    let mon_ot_raw = idx.extract("metadata/monsters/monster.ot", codec_hist)?;
    let mon_ot = GggTemplate::parse(&mon_ot_raw);
    let live_mon_consts = mon_ot.numeric_constants(&["Stats"]);

    let constants = pack
        .constants()
        .map_err(|e| format!("pack.constants(): {e}"))?
        .to_json(pack.symbols());
    let misc = constants.get("misc_data").unwrap_or(&J::Null);

    let character_constants_parity =
        compare_map_f64(&live_char_consts, &json_f64_map(misc.get("characterConstants")));
    let monster_constants_parity =
        compare_map_f64(&live_mon_consts, &json_f64_map(misc.get("monsterConstants")));

    Ok(Slice4Report {
        active_skills_count: t.active_skills.row_count,
        active_skill_types_count: t.active_skill_type.row_count,
        active_skill_weapon_reqs_count: t.active_skill_weapon_req.row_count,
        support_gem_families_count: t.support_gem_family.row_count,
        cost_types,
        buff_definitions_count: t.buff_defs.row_count,
        buff_templates_count: t.buff_templates.row_count,
        generic_buff_auras_count: t.generic_buff_auras.row_count,
        shapeshift_forms_count: t.shapeshift_forms.row_count,
        character_shapeshift_basic_skills_count: t.char_shapeshift_skills.row_count,
        spectre_overrides_count: t.spectre_overrides.row_count,
        summoned_specific_monsters_count: t.summoned_monsters.row_count,
        monster_resistances_count: t.monster_resistances.row_count,
        monster_types_count: t.monster_types.row_count,
        minion_stats_count: t.minion_stats.row_count,
        character_constants_parity,
        monster_constants_parity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5, CAP-01#6
    #[test]
    fn extracts_json_f64_map_cleanly() {
        let j = serde_json::json!({"life": 12, "speed": 1.5, "label": "ignored"});
        let m = json_f64_map(Some(&j));
        assert_eq!(m.len(), 2);
        assert_eq!(m.get("life"), Some(&12.0));
        assert_eq!(m.get("speed"), Some(&1.5));
    }
}
