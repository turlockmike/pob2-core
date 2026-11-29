//! Unit tests for Red-Flash Slam, Pack Swarm ES interruption / Runic Ward, Sustained DoT, Pinnacle Boss Cycle, and binomial quantile.

use super::math::binomial_quantile;
use super::*;

// @spec CAP-08#6.11
fn base_inputs() -> SurvivalInputs {
    SurvivalInputs {
        life: 2000.0,
        es: 0.0,
        mana_unreserved: 500.0,
        runic_ward: 0.0,
        shared_aegis: 0.0,
        ele_aegis: 0.0,
        guard_absorb: 0.0,
        guard_rate: 0.0,
        mom_share: 0.0,
        chaos_inoculation: false,
        chaos_not_double_es: false,
        dot_cannot_bypass_es: false,
        es_recharge_uninterruptible: false,
        armour: 10000.0,
        armour_applies_to_ele_frac: 0.0,
        evasion: 0.0,
        block_chance: 0.0,
        damage_taken_on_block: 0.0,
        deflect_chance: 0.0,
        deflect_effect: 0.40,
        resists: [0.0, 0.75, 0.75, 0.75, 0.0],
        hit_taken_mult: [1.0; 5],
        dot_taken_mult: [1.0, 0.25, 0.25, 0.25, 1.0],
        life_regen: 100.0,
        es_regen: 0.0,
        mana_regen: 50.0,
        ward_regen: 0.0,
        life_leech: 0.0,
        es_leech: 0.0,
        es_recharge_rate: 0.0,
        es_recharge_delay_s: 4.0,
        life_recoup_frac: 0.0,
        es_recoup_frac: 0.0,
        life_on_block: 0.0,
        ward_on_block: 0.0,
        monster_damage_base: 1000.0,
        monster_accuracy_base: 1000.0,
        enemy_ele_pen: 0.0,
        enemy_chaos_pen: 0.0,
    }
}

// @spec CAP-08#6.11
#[test]
fn red_flash_slam_zeroes_evasion_and_block_and_bounds_deflect() {
    let mut inp = base_inputs();
    inp.evasion = 50000.0;
    inp.block_chance = 0.50;
    inp.deflect_chance = 0.95;
    inp.armour = 0.0;

    let cfg = SurvivalConfig {
        slam_raw_override: Some(2500.0),
        ..Default::default()
    };

    let r = evaluate_red_flash_slam(&inp, &cfg);
    // Evasion & Block forced to 0%: undeflected max phys hit = 2000 (not boosted by evasion/block!)
    assert!((r.guaranteed_max_hit.physical.unwrap() - 2000.0).abs() < 1.0);
    // Deflected (40% DR -> 0.6x taken) max phys hit = 2000 / 0.6 = 3333.33
    assert!((r.deflected_max_hit.physical.unwrap() - 3333.33).abs() < 1.0);
    // 2500 raw slam lies between guaranteed (2000) and deflected (3333) -> 5% one-shot risk (1 - 0.95)!
    assert!((r.one_shot_risk - 0.05).abs() < 1e-9);
}

// @spec CAP-08#6.11
#[test]
fn binomial_quantile_is_underflow_safe_for_large_n_and_high_p() {
    // q = 0.01 -> q^200 = 1e-400 underflows f64, yet median of Bin(200, 0.99) is 198!
    let q50 = binomial_quantile(200, 0.99, 0.50);
    assert!((197..=199).contains(&q50), "expected median ~198, got {q50}");
    let q99 = binomial_quantile(200, 0.99, 0.99);
    assert!((199..=200).contains(&q99), "expected p99 ~200, got {q99}");
    let q01 = binomial_quantile(200, 0.99, 0.01);
    assert!((193..=196).contains(&q01), "expected p01 ~194-195, got {q01}");
}

// @spec CAP-08#6.11
#[test]
fn pack_swarm_interrupts_es_recharge_while_runic_ward_persists() {
    let mut es_build = base_inputs();
    es_build.life = 1500.0;
    es_build.es = 4000.0;
    es_build.es_recharge_rate = 1500.0;
    es_build.es_recharge_delay_s = 4.0;
    // Turtle Charm: 75% block with 20% damage taken still interrupts ES recharge!
    es_build.block_chance = 0.75;
    es_build.damage_taken_on_block = 0.20;

    let cfg = SurvivalConfig::default();
    let es_rep = evaluate_pack_swarm(&es_build, &cfg);
    assert!(!es_rep.es_recharge_active_in_swarm);
    assert_eq!(es_rep.es_recharge_effective_per_sec, 0.0);

    let mut ward_build = base_inputs();
    ward_build.life = 1500.0;
    ward_build.runic_ward = 2000.0;
    ward_build.ward_regen = 2000.0 * 0.05; // 100/s uninterruptible!
    let ward_rep = evaluate_pack_swarm(&ward_build, &cfg);
    assert_eq!(ward_rep.ward_recovery_per_sec, 100.0);
}

// @spec CAP-08#6.11
#[test]
fn sustained_dot_splits_chaos_2x_es_and_poison_bypass_and_ci_immunity() {
    let mut es_build = base_inputs();
    es_build.life = 1200.0;
    es_build.es = 4000.0;
    es_build.es_regen = 200.0;
    es_build.life_regen = 50.0;
    es_build.dot_taken_mult[CHAOS] = 1.0;

    let cfg = SurvivalConfig::default();
    let rep = evaluate_sustained_dot(&es_build, &cfg);
    // Ele ground sees 1x ES: 4000 + 1200 = 5200
    assert!((rep.ele_ground.effective_pool.unwrap() - 5200.0).abs() < 1e-6);
    // Non-poison Chaos sees 2x ES: 4000/2 + 1200 = 3200
    assert!((rep.non_poison_chaos.effective_pool.unwrap() - 3200.0).abs() < 1e-6);
    // Poison bypasses ES completely: 1200 Life only!
    assert!((rep.poison.effective_pool.unwrap() - 1200.0).abs() < 1e-6);
    // Aggravated bleed deals 2x player standard bleed
    assert!((rep.bleed_aggravated.taken_multiplier - 2.0 * rep.bleed_standard.taken_multiplier).abs() < 1e-9);

    // Chaos Inoculation grants immunity to Chaos, Poison, and Bleed (`None` effective_pool)
    es_build.chaos_inoculation = true;
    let ci_rep = evaluate_sustained_dot(&es_build, &cfg);
    assert!(ci_rep.non_poison_chaos.effective_pool.is_none());
    assert!(ci_rep.poison.effective_pool.is_none());
    assert!(ci_rep.poison.time_to_die_s.is_none());
    assert!(ci_rep.bleed_aggravated.effective_pool.is_none());
    assert!(ci_rep.bleed_aggravated.time_to_die_s.is_none());
}

// @spec CAP-08#6.11
#[test]
fn pinnacle_boss_cycle_tracks_recovery_stability_and_slams_in_row() {
    let mut tank = base_inputs();
    tank.life = 4000.0;
    tank.armour = 20000.0;
    tank.life_regen = 800.0;
    tank.runic_ward = 1000.0;
    tank.ward_regen = 50.0;

    let cfg = SurvivalConfig {
        slam_raw_override: Some(3000.0),
        slam_interval_s: 4.0,
        boss_degen_raw_dps: 200.0,
        ..Default::default()
    };

    let rep = evaluate_pinnacle_boss_cycle(&tank, &cfg);
    assert!(rep.boss_cycle_stable);
    assert_eq!(rep.survivable_slams_in_row, 10);
    assert!(rep.slam_recovery_time_s.unwrap() <= 4.0);

    // Glass cannon dies immediately on Slam #1
    let mut glass = base_inputs();
    glass.life = 1500.0;
    glass.armour = 0.0;
    let glass_rep = evaluate_pinnacle_boss_cycle(&glass, &cfg);
    assert!(!glass_rep.boss_cycle_stable);
    assert_eq!(glass_rep.survivable_slams_in_row, 0);
}
