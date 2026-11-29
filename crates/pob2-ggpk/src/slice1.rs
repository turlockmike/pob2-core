//! Slice #1: Engine math & scaling tables (`GameConstants`, `DefaultMonsterStats`,
//! `MonsterMapDifficulty`, `MonsterMapBossDifficulty`, `ResistancePenaltyPerAreaLevel`,
//! `AttackSkillDamageScalingValues`, `FlatPhysicalDamageValues`, `EffectivenessCostConstants`,
//! `MinionGemLevelScaling`, `PlayerMinionIntrinsicStats`) + live diff against `poe2-0_5.pack`.

use crate::datc64::Dat64Table;
use pob2_data::Pack;
use serde::Serialize;
use serde_json::Value as J;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct DefaultMonsterStatRow {
    pub level: String,
    pub damage: f32,
    pub evasion: i32,
    pub accuracy: i32,
    pub monster_life: i32,
    pub minion_life: i32,
    pub armour: i32,
    pub minion_damage: f32,
    pub ailment_threshold: i32,
    pub poise_threshold: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Slice1Data {
    pub game_constants: BTreeMap<String, f64>,
    pub default_monster_stats: Vec<DefaultMonsterStatRow>,
    pub map_level_life_mult: BTreeMap<i32, f64>,
    pub map_level_boss_life_mult: BTreeMap<i32, f64>,
    pub map_level_boss_ailment_mult: BTreeMap<i32, f64>,
    pub resistance_penalty_per_area_level: BTreeMap<i32, i32>,
    pub attack_skill_damage_scaling_rows: usize,
    pub flat_physical_damage_rows: usize,
    pub effectiveness_cost_constants: BTreeMap<String, f64>,
    pub minion_gem_level_scaling: BTreeMap<i32, i32>,
    pub player_minion_intrinsic_stats: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NumericTableParity {
    pub live_len: usize,
    pub pack_len: usize,
    pub exact_matches: usize,
    pub max_rel_diff: f64,
    pub sample_diffs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Slice1PackDiff {
    pub game_constants: NumericTableParity,
    pub monster_life: NumericTableParity,
    pub monster_damage: NumericTableParity,
    pub monster_armour: NumericTableParity,
    pub monster_evasion: NumericTableParity,
    pub monster_accuracy: NumericTableParity,
    pub monster_ailment_threshold: NumericTableParity,
    pub monster_poise_threshold: NumericTableParity,
    pub monster_ally_life: NumericTableParity,
    pub monster_ally_damage: NumericTableParity,
    pub minion_level_table: NumericTableParity,
    pub player_minion_intrinsic: NumericTableParity,
}

pub struct Slice1Tables<'a> {
    pub game_constants: &'a Dat64Table,
    pub default_monster_stats: &'a Dat64Table,
    pub monster_map_diff: &'a Dat64Table,
    pub monster_map_boss_diff: &'a Dat64Table,
    pub res_penalty: &'a Dat64Table,
    pub attack_scaling: &'a Dat64Table,
    pub flat_phys: &'a Dat64Table,
    pub eff_cost: &'a Dat64Table,
    pub minion_gem_lvl: &'a Dat64Table,
    pub player_minion_intrinsic: &'a Dat64Table,
    pub stats: &'a Dat64Table,
}

// @spec CAP-01#4, CAP-01#5
pub fn decode_slice1(t: &Slice1Tables<'_>) -> Slice1Data {
    let mut game_constants = BTreeMap::new();
    for r in 0..t.game_constants.row_count {
        let id = t.game_constants.get_str(r, "Id");
        let val = f64::from(t.game_constants.get_i32(r, "Value"));
        let div = f64::from(t.game_constants.get_i32(r, "Divisor"));
        let eff = if div.abs() > 0.0 { val / div } else { val };
        game_constants.insert(id, eff);
    }

    let mut default_monster_stats = Vec::with_capacity(t.default_monster_stats.row_count);
    for r in 0..t.default_monster_stats.row_count {
        default_monster_stats.push(DefaultMonsterStatRow {
            level: t.default_monster_stats.get_str(r, "Level"),
            damage: t.default_monster_stats.get_f32(r, "Damage"),
            evasion: t.default_monster_stats.get_i32(r, "Evasion"),
            accuracy: t.default_monster_stats.get_i32(r, "Accuracy"),
            monster_life: t.default_monster_stats.get_i32(r, "MonsterLife"),
            minion_life: t.default_monster_stats.get_i32(r, "MinionLife"),
            armour: t.default_monster_stats.get_i32(r, "Armour"),
            minion_damage: t.default_monster_stats.get_f32(r, "MinionDamage"),
            ailment_threshold: t.default_monster_stats.get_i32(r, "AilmentThreshold"),
            poise_threshold: t.default_monster_stats.get_i32(r, "PoiseThreshold"),
        });
    }

    let mut map_level_life_mult = BTreeMap::new();
    for r in 0..t.monster_map_diff.row_count {
        let lvl = t.monster_map_diff.get_i32(r, "AreaLevel");
        let inc = f64::from(t.monster_map_diff.get_i32(r, "LifePercentIncrease"));
        map_level_life_mult.insert(lvl, 1.0 + inc / 100.0);
    }

    let mut map_level_boss_life_mult = BTreeMap::new();
    let mut map_level_boss_ailment_mult = BTreeMap::new();
    for r in 0..t.monster_map_boss_diff.row_count {
        let lvl = t.monster_map_boss_diff.get_i32(r, "AreaLevel");
        let linc = f64::from(t.monster_map_boss_diff.get_i32(r, "BossLifePercentIncrease"));
        let adec = f64::from(t.monster_map_boss_diff.get_i32(r, "BossAilmentPercentDecrease"));
        map_level_boss_life_mult.insert(lvl, 1.0 + linc / 100.0);
        map_level_boss_ailment_mult.insert(lvl, (100.0 + adec) / 100.0);
    }

    let mut resistance_penalty_per_area_level = BTreeMap::new();
    for r in 0..t.res_penalty.row_count {
        resistance_penalty_per_area_level.insert(
            t.res_penalty.get_i32(r, "Level"),
            t.res_penalty.get_i32(r, "Penalty"),
        );
    }

    let mut effectiveness_cost_constants = BTreeMap::new();
    for r in 0..t.eff_cost.row_count {
        effectiveness_cost_constants.insert(
            t.eff_cost.get_str(r, "Id"),
            f64::from(t.eff_cost.get_f32(r, "Value")),
        );
    }

    let mut minion_gem_level_scaling = BTreeMap::new();
    for r in 0..t.minion_gem_lvl.row_count {
        minion_gem_level_scaling.insert(
            t.minion_gem_lvl.get_i32(r, "GemLevel"),
            t.minion_gem_lvl.get_i32(r, "MinionLevel"),
        );
    }

    let mut player_minion_intrinsic_stats = BTreeMap::new();
    for r in 0..t.player_minion_intrinsic.row_count {
        if let Some(srow) = t.player_minion_intrinsic.get_key(r, "Id") {
            if srow < t.stats.row_count {
                player_minion_intrinsic_stats.insert(
                    t.stats.get_str(srow, "Id"),
                    t.player_minion_intrinsic.get_i32(r, "Value"),
                );
            }
        }
    }

    Slice1Data {
        game_constants,
        default_monster_stats,
        map_level_life_mult,
        map_level_boss_life_mult,
        map_level_boss_ailment_mult,
        resistance_penalty_per_area_level,
        attack_skill_damage_scaling_rows: t.attack_scaling.row_count,
        flat_physical_damage_rows: t.flat_phys.row_count,
        effectiveness_cost_constants,
        minion_gem_level_scaling,
        player_minion_intrinsic_stats,
    }
}

// @spec CAP-01#6
fn jnums(v: Option<&J>) -> Vec<f64> {
    v.and_then(J::as_array)
        .map(|a| a.iter().filter_map(J::as_f64).collect())
        .unwrap_or_default()
}

// @spec CAP-01#6
fn jmap(v: Option<&J>) -> BTreeMap<String, f64> {
    v.and_then(J::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, val)| val.as_f64().map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default()
}

// @spec CAP-01#6
pub fn compare_vec_f64(live: &[f64], pack: &[f64]) -> NumericTableParity {
    let n = live.len().min(pack.len());
    let mut exact = 0usize;
    let mut max_rel = 0.0f64;
    let mut diffs = Vec::new();
    for i in 0..n {
        let a = live[i];
        let b = pack[i];
        let rel = (a - b).abs() / b.abs().max(1.0);
        if rel <= 1e-6 {
            exact += 1;
        } else {
            if rel > max_rel {
                max_rel = rel;
            }
            if diffs.len() < 8 {
                diffs.push(format!("[{}] live={a} vs pack={b}", i + 1));
            }
        }
    }
    NumericTableParity {
        live_len: live.len(),
        pack_len: pack.len(),
        exact_matches: exact,
        max_rel_diff: max_rel,
        sample_diffs: diffs,
    }
}

// @spec CAP-01#6
pub fn compare_map_f64(
    live: &BTreeMap<String, f64>,
    pack: &BTreeMap<String, f64>,
) -> NumericTableParity {
    let mut exact = 0usize;
    let mut max_rel = 0.0f64;
    let mut diffs = Vec::new();
    for (k, &b) in pack {
        match live.get(k) {
            Some(&a) => {
                let rel = (a - b).abs() / b.abs().max(1.0);
                if rel <= 1e-6 {
                    exact += 1;
                } else {
                    if rel > max_rel {
                        max_rel = rel;
                    }
                    if diffs.len() < 10 {
                        diffs.push(format!("{k}: live={a} vs pack={b}"));
                    }
                }
            }
            None => {
                if diffs.len() < 10 {
                    diffs.push(format!("{k}: missing in live (pack={b})"));
                }
            }
        }
    }
    NumericTableParity {
        live_len: live.len(),
        pack_len: pack.len(),
        exact_matches: exact,
        max_rel_diff: max_rel,
        sample_diffs: diffs,
    }
}

/// Diff extracted `0.5.5h` Slice #1 engine constants & scaling tables directly against `poe2-0_5.pack`.
// @spec CAP-01#4, CAP-01#5, CAP-01#6
pub fn diff_slice1_against_pack(live: &Slice1Data, pack: &Pack) -> Result<Slice1PackDiff, String> {
    let constants = pack
        .constants()
        .map_err(|e| format!("pack.constants(): {e}"))?
        .to_json(pack.symbols());
    let misc = constants.get("misc_data").unwrap_or(&J::Null);

    let dms = &live.default_monster_stats;
    let life: Vec<f64> = dms.iter().map(|r| f64::from(r.monster_life)).collect();
    let dmg: Vec<f64> = dms.iter().map(|r| f64::from(r.damage)).collect();
    let arm: Vec<f64> = dms.iter().map(|r| f64::from(r.armour)).collect();
    let eva: Vec<f64> = dms.iter().map(|r| f64::from(r.evasion)).collect();
    let acc: Vec<f64> = dms.iter().map(|r| f64::from(r.accuracy)).collect();
    let ail: Vec<f64> = dms.iter().map(|r| f64::from(r.ailment_threshold)).collect();
    let poi: Vec<f64> = dms.iter().map(|r| f64::from(r.poise_threshold)).collect();
    let alife: Vec<f64> = dms.iter().map(|r| f64::from(r.minion_life)).collect();
    let admg: Vec<f64> = dms.iter().map(|r| f64::from(r.minion_damage)).collect();
    let mlvl: Vec<f64> = live
        .minion_gem_level_scaling
        .values()
        .map(|&v| f64::from(v))
        .collect();
    let pmi_f64: BTreeMap<String, f64> = live
        .player_minion_intrinsic_stats
        .iter()
        .map(|(k, &v)| (k.clone(), f64::from(v)))
        .collect();

    Ok(Slice1PackDiff {
        game_constants: compare_map_f64(&live.game_constants, &jmap(misc.get("gameConstants"))),
        monster_life: compare_vec_f64(&life, &jnums(misc.get("monsterLifeTable"))),
        monster_damage: compare_vec_f64(&dmg, &jnums(misc.get("monsterDamageTable"))),
        monster_armour: compare_vec_f64(&arm, &jnums(misc.get("monsterArmourTable"))),
        monster_evasion: compare_vec_f64(&eva, &jnums(misc.get("monsterEvasionTable"))),
        monster_accuracy: compare_vec_f64(&acc, &jnums(misc.get("monsterAccuracyTable"))),
        monster_ailment_threshold: compare_vec_f64(
            &ail,
            &jnums(misc.get("monsterAilmentThresholdTable")),
        ),
        monster_poise_threshold: compare_vec_f64(
            &poi,
            &jnums(misc.get("monsterPoiseThresholdTable")),
        ),
        monster_ally_life: compare_vec_f64(&alife, &jnums(misc.get("monsterAllyLifeTable"))),
        monster_ally_damage: compare_vec_f64(&admg, &jnums(misc.get("monsterAllyDamageTable"))),
        minion_level_table: compare_vec_f64(&mlvl, &jnums(misc.get("minionLevelTable"))),
        player_minion_intrinsic: compare_map_f64(
            &pmi_f64,
            &jmap(misc.get("playerMinionIntrinsicStats")),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5, CAP-01#6
    #[test]
    fn compares_numeric_tables_and_maps() {
        let p = compare_vec_f64(&[10.0, 20.0, 31.0], &[10.0, 20.0, 30.0]);
        assert_eq!(p.exact_matches, 2);
        assert_eq!(p.sample_diffs.len(), 1);

        let live = BTreeMap::from([("ArmourRatio".into(), 10.0), ("MaxResistCap".into(), 90.0)]);
        let pack = BTreeMap::from([("ArmourRatio".into(), 10.0), ("MaxResistCap".into(), 90.0)]);
        let mp = compare_map_f64(&live, &pack);
        assert_eq!(mp.exact_matches, 2);
        assert!(mp.sample_diffs.is_empty());
    }
}
