//! Unit tests for hit chance, armour/resist mitigation, conversion tables, and enemy stun duration.

use pob2_mods::KeywordFlags;
use super::*;

// @spec CAP-08#6.4
#[test]
fn enemy_stun_duration_follows_crit_and_double_branches() {
    let base = StunDurationInputs { base: 0.35, inc_dur: 0.0, inc_dur_crit: 0.0, more_dur: 1.0, chance_to_double: 0.0, inc_recov: 0.0 };
    assert_eq!(enemy_stun_duration(base, 5.0), 0.35);
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} != {b}");
    // inc + recovery: 0.35 * 1.5 / 1.25 * (1 + 20%).
    close(enemy_stun_duration(StunDurationInputs { inc_dur: 20.0, more_dur: 1.5, inc_recov: 25.0, ..base }, 0.0), 0.35 * 1.5 / 1.25 * 1.2);
    // On-crit increase ignored at 0% crit, weighted at partial crit, full at 100% crit.
    let crit = StunDurationInputs { inc_dur: 10.0, inc_dur_crit: 50.0, ..base };
    close(enemy_stun_duration(crit, 0.0), 0.35 * 1.1);
    close(enemy_stun_duration(crit, 40.0), 0.35 * (1.0 + (10.0 + 50.0 * 0.4) / 100.0));
    close(enemy_stun_duration(crit, 100.0), 0.35 * 1.6);
    // Chance to double scales the average by (1 + chance).
    close(enemy_stun_duration(StunDurationInputs { chance_to_double: 30.0, ..base }, 0.0), 0.35 * 1.3);
    close(enemy_stun_duration(StunDurationInputs { chance_to_double: 100.0, ..base }, 0.0), 0.7);
}

// @spec CAP-08#6.3, CAP-08#6.9
#[test]
fn hit_chance_rounds_and_clamps() {
    assert_eq!(hit_chance(0.0, 100.0), 100.0);
    assert_eq!(hit_chance(4000.0, 1973.0), 78.0);
    assert_eq!(hit_chance(1e9, 10.0), 5.0);
    assert_eq!(hit_chance(100.0, -1.0), 5.0);
}

// @spec CAP-08#6.3
#[test]
fn armour_and_resist_helpers() {
    assert_eq!(armour_reduction_f(0.0, 0.0, 10.0), 0.0);
    assert!((armour_reduction_f(1000.0, 100.0, 10.0) - 50.0).abs() < 1e-12);
    assert!((armour_reduction_f(-1000.0, 100.0, 10.0) + 50.0).abs() < 1e-12);
    assert_eq!(calc_hit_resist(50.0, 0.0, 30.0, false, false), 20.0);
    assert_eq!(calc_hit_resist(10.0, 0.0, 30.0, false, false), 0.0);
    assert_eq!(calc_hit_resist(-10.0, 0.0, 30.0, false, false), -10.0);
    assert_eq!(calc_hit_resist(50.0, 0.0, 30.0, true, false), 50.0);
    assert_eq!(calc_hit_resist(50.0, 0.0, 30.0, false, true), 0.0);
    assert!(is_elemental("Cold") && !is_elemental("Chaos"));
    assert_eq!(dot_keyword("Fire"), KeywordFlags::FIRE_DOT);
    assert_eq!(floor4(1.23456), 1.2345);
    assert_eq!(or0(None), 0.0);
}

// @spec CAP-08#6.3, CAP-08#6.9, CAP-06#6.7
#[test]
fn conversion_scales_over_100_and_chains_globals() {
    let (c, t) = scale_conversion([0.0, 40.0, 70.0, 0.0, 0.0]);
    assert_eq!(t, 100.0);
    assert!((c[1] - 40.0 / 110.0).abs() < 1e-12 && (c[2] - 70.0 / 110.0).abs() < 1e-12);
    let mut skill = [[0.0; 5]; 5];
    let mut global = [[0.0; 5]; 5];
    skill[0][1] = 100.0; // Physical -> Lightning (skill)
    global[1][2] = 50.0; // Lightning -> Cold (global)
    let t = conversion_table(&skill, &global);
    assert_eq!(t.mult[0], 0.0);
    assert_eq!((t.conv[0][1], t.conv[0][2]), (0.5, 0.5));
    assert_eq!(t.mult[1], 0.5);
    assert_eq!(skill_cooldown(None, Some(6.0), 0.0, 1.3, false, 1.0 / 0.033), libm::ceil(6.0 / 1.3 / 0.033) * 0.033);
    assert_eq!(skill_cooldown(Some(2.0), Some(6.0), 0.0, 1.0, true, 30.0), 2.0);
}
