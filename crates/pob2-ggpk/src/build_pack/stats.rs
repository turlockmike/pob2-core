//! Skill stat-set JSON builder, cost types, and skill globals (`ActiveSkillType`, `ModFlag`).

use crate::datc64::Dat64Table;
use pob2_data::{Interner, Value};
use serde_json::{json, Map, Value as J};
use std::collections::HashMap;

/// Canonical 0.5.5h `SkillType` name → ID table matching `parser-rules-0.5.5h.p2pr.deflate`
/// and `pob2-calc`'s pinned `SKILL_TYPE_*` constants.
const CANONICAL_SKILL_TYPES_JSON: &str = include_str!("../../schemas/skill-types-0.5.5h.json");

/// Map each row of `ActiveSkillType.datc64` to its canonical `SkillType` numeric ID so
/// `parser-rules` `Tag::SkillType` numbers stay aligned even when GGPK adds/reorders rows
/// between PoE2 patches (e.g. 0.5.5h → 1.0 shifted 280 of 290 `ActiveSkillType` rows).
pub(super) fn build_skill_type_id_map(ast_tbl: &Dat64Table) -> (Vec<u32>, Map<String, J>) {
    let canonical: HashMap<String, u32> =
        serde_json::from_str(CANONICAL_SKILL_TYPES_JSON).unwrap_or_default();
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

/// Assemble one StatSet JSON from `GrantedEffectStatSets` + `GrantedEffectStatSetsPerLevel`.
pub(super) fn build_stat_set_json(
    gess_tbl: &Dat64Table,
    gesspl_tbl: &Dat64Table,
    stats_tbl: &Dat64Table,
    gesspl_by_set: &HashMap<usize, Vec<usize>>,
    ecc_vals: &[f64],
    ss_row: usize,
    fallback_label: &str,
) -> J {
        let base_eff = f64::from(gess_tbl.get_f32(ss_row, "BaseEffectiveness"));
        let inc_eff = f64::from(gess_tbl.get_f32(ss_row, "IncrementalEffectiveness"));
        let dmg_inc_eff = f64::from(gess_tbl.get_f32(ss_row, "DamageIncrementalEffectiveness"));
        let const_keys = gess_tbl.get_key_list(ss_row, "ConstantStats");
        let const_vals = gess_tbl.get_i32_list(ss_row, "ConstantStatsValues");
        let mut constant_stats: Vec<J> = Vec::new();
        for (idx, &sr) in const_keys.iter().enumerate() {
            if sr < stats_tbl.row_count {
                let sid = stats_tbl.get_str(sr, "Id");
                let v = const_vals.get(idx).copied().unwrap_or(0);
                constant_stats.push(json!([sid, v]));
            }
        }
        let mut stat_order: Vec<String> = Vec::new();
        let mut stat_pos: HashMap<String, usize> = HashMap::new();
        let mut levels_map = Map::new();
        let mut spl_rows = gesspl_by_set.get(&ss_row).cloned().unwrap_or_default();
        spl_rows.sort_by_key(|&r| gesspl_tbl.get_i32(r, "GemLevel"));
        let resolve_interp = spl_rows.len() > 5;
        for &r in &spl_rows {
            let glvl = gesspl_tbl.get_i32(r, "GemLevel");
            if glvl <= 0 {
                continue;
            }
            let fstats = gesspl_tbl.get_key_list(r, "FloatStats");
            let bres = gesspl_tbl.get_i32_list(r, "BaseResolvedValues");
            let fvals = gesspl_tbl.get_f32_list(r, "FloatStatsValues");
            let ibases = gesspl_tbl.get_key_list(r, "InterpolationBases");
            let astats = gesspl_tbl.get_key_list(r, "AdditionalStats");
            let avals = gesspl_tbl.get_i32_list(r, "AdditionalStatsValues");
            let interps = gesspl_tbl.get_i32_list(r, "StatInterpolations");
            let actor_lvl = f64::from(gesspl_tbl.get_f32(r, "ActorLevel"));
            let crit = gesspl_tbl.get_i32(r, "AttackCritChance");
            let base_mult = gesspl_tbl.get_i32(r, "BaseMultiplier");

            let mut lobj = Map::new();
            let mut interp_out: Vec<u32> = Vec::new();
            for (idx, &sr) in fstats.iter().enumerate() {
                if sr >= stats_tbl.row_count {
                    continue;
                }
                let sid = stats_tbl.get_str(sr, "Id");
                let pos = *stat_pos.entry(sid.clone()).or_insert_with(|| {
                    stat_order.push(sid);
                    stat_order.len()
                });
                let val = if resolve_interp {
                    f64::from(bres.get(idx).copied().unwrap_or(0))
                } else {
                    let denom = ibases
                        .get(idx)
                        .and_then(|&er| ecc_vals.get(er))
                        .copied()
                        .unwrap_or(1.0)
                        .max(0.00001);
                    f64::from(fvals.get(idx).copied().unwrap_or(0.0)) / denom
                };
                lobj.insert(pos.to_string(), json!(val));
                let ip = if resolve_interp {
                    1u32
                } else {
                    interps.get(idx).copied().unwrap_or(1).max(0) as u32
                };
                interp_out.push(ip);
            }
            for (idx, &sr) in astats.iter().enumerate() {
                if sr >= stats_tbl.row_count {
                    continue;
                }
                let sid = stats_tbl.get_str(sr, "Id");
                let pos = *stat_pos.entry(sid.clone()).or_insert_with(|| {
                    stat_order.push(sid);
                    stat_order.len()
                });
                let val = f64::from(avals.get(idx).copied().unwrap_or(0));
                lobj.insert(pos.to_string(), json!(val));
                interp_out.push(1);
            }
            lobj.insert("statInterpolation".into(), json!(interp_out));
            if actor_lvl > 0.0 {
                lobj.insert("actorLevel".into(), json!(actor_lvl));
            }
            if crit != 0 {
                lobj.insert("critChance".into(), json!(f64::from(crit) / 100.0));
            }
            if base_mult != 0 {
                lobj.insert(
                    "baseMultiplier".into(),
                    json!(f64::from(base_mult) / 10000.0 + 1.0),
                );
            }
            levels_map.insert(glvl.to_string(), J::Object(lobj));
        }
        // Append ImplicitStats (boolean/flag stats) to stat_order
        for sr in gess_tbl.get_key_list(ss_row, "ImplicitStats") {
            if sr < stats_tbl.row_count {
                let sid = stats_tbl.get_str(sr, "Id");
                stat_pos.entry(sid.clone()).or_insert_with(|| {
                    stat_order.push(sid);
                    stat_order.len()
                });
            }
        }
        json!({
            "label": fallback_label,
            "baseEffectiveness": base_eff,
            "incrementalEffectiveness": inc_eff,
            "damageIncrementalEffectiveness": dmg_inc_eff,
            "constantStats": constant_stats,
            "stats": stat_order,
            "levels": levels_map,
        })
}
