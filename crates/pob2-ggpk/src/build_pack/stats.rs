//! Cost types and skill globals (`ActiveSkillType`, `ModFlag`).

use crate::datc64::Dat64Table;
use pob2_data::{Interner, Value};
use serde_json::{json, Map, Value as J};
use std::collections::HashMap;

/// Canonical `SkillType` name → ID table (PoB2 0.28.1 `Data/Global.lua`), matching the ids in
/// `parser-rules-1.0.1.p2pr.deflate` and `pob2-calc`'s pinned `SKILL_TYPE_*` constants.
const CANONICAL_SKILL_TYPES_JSON: &str = include_str!("../../schemas/skill-types-1.0.1.json");

/// Map each row of `ActiveSkillType.datc64` to its canonical `SkillType` numeric ID so
/// `parser-rules` `Tag::SkillType` numbers stay aligned even when GGPK adds/reorders rows
/// between PoE2 patches.
pub(super) fn build_skill_type_id_map(ast_tbl: &Dat64Table) -> (Vec<u32>, Map<String, J>) {
    let canonical: HashMap<String, u32> =
        serde_json::from_str(CANONICAL_SKILL_TYPES_JSON).expect("committed skill-types JSON");
    let mut next_id: u32 = canonical.values().copied().max().unwrap_or(0) + 1;
    let mut row_to_id = Vec::with_capacity(ast_tbl.row_count);
    let mut skill_type_map = Map::new();
    for (k, &v) in &canonical {
        skill_type_map.insert(k.clone(), json!(v));
    }
    for r in 0..ast_tbl.row_count {
        let id_str = ast_tbl.get_str(r, "Id");
        let assigned = if let Some(&cid) = canonical.get(&id_str) {
            cid
        } else {
            let fresh = next_id;
            next_id += 1;
            if !id_str.is_empty() {
                skill_type_map.insert(id_str, json!(fresh));
            }
            fresh
        };
        row_to_id.push(assigned);
    }
    (row_to_id, skill_type_map)
}

/// Build `SkillsSection::globals` (`SkillType` from `ActiveSkillType.datc64` + standard `ModFlag`
/// / `KeywordFlag` bitmasks).
pub(super) fn build_skills_globals(skill_type_map: Map<String, J>, i: &mut Interner) -> Value {
    let mod_flags = json!({
        "Attack": 1u64,
        "Spell": 2u64,
        "Hit": 4u64,
        "Dot": 8u64,
        "Cast": 16u64,
        "Thorns": 32u64,
        "Melee": 256u64,
        "Area": 512u64,
        "Projectile": 1024u64,
        "SourceMask": 1536u64,
        "Ailment": 2048u64,
        "MeleeHit": 4096u64,
        "Weapon": 8192u64,
        "Axe": 0x10000u64,
        "Bow": 0x20000u64,
        "Claw": 0x40000u64,
        "Dagger": 0x80000u64,
        "Mace": 0x100000u64,
        "Staff": 0x200000u64,
        "Sword": 0x400000u64,
        "Wand": 0x800000u64,
        "Unarmed": 0x1000000u64,
        "Fishing": 0x2000000u64,
        "Crossbow": 0x4000000u64,
        "Flail": 0x8000000u64,
        "Spear": 0x10000000u64,
        "Warstaff": 0x20000000u64,
        "Talisman": 0x40000000u64,
        "WeaponMelee": 0x100000000u64,
        "WeaponRanged": 0x200000000u64,
        "Weapon1H": 0x400000000u64,
        "Weapon2H": 0x800000000u64,
    });
    Value::from_json(&json!({ "SkillType": skill_type_map, "ModFlag": mod_flags }), i)
}

/// Decode `CostTypes.datc64` into `(cost_resources, costs_json_arr)` matching `costs.lua`.
pub(super) fn build_cost_types(
    ct_tbl: &Dat64Table,
    stats_tbl: &Dat64Table,
) -> (Vec<String>, Vec<J>) {
    // CostTypes (1-based index & constants.costs array matching `costs.lua`)
    let mut cost_resources: Vec<String> = Vec::with_capacity(ct_tbl.row_count);
    let mut costs_json_arr: Vec<J> = Vec::with_capacity(ct_tbl.row_count + 1);
    for r in 0..ct_tbl.row_count {
        let res = ct_tbl.get_str(r, "Resource");
        let stat_id = ct_tbl
            .get_key(r, "Stat")
            .filter(|&sr| sr < stats_tbl.row_count)
            .map(|sr| stats_tbl.get_str(sr, "Id"))
            .unwrap_or_default();
        let mut rstr = ct_tbl.get_str(r, "ResourceString");
        if res.starts_with("Ward") {
            rstr = rstr.replace("Ward", "Runic Ward");
        }
        let div = ct_tbl.get_i32(r, "Divisor");
        cost_resources.push(res.clone());
        costs_json_arr.push(json!({
            "Resource": res,
            "Stat": stat_id,
            "ResourceString": rstr,
            "Divisor": div,
        }));
    }
    costs_json_arr.push(json!({
        "Resource": "Soul",
        "Stat": " ",
        "ResourceString": "{0} Souls Per Use",
        "Divisor": 1,
    }));
    (cost_resources, costs_json_arr)
}
