//! The 4 deterministic PoE2 survival profiles (`RedFlashSlam`, `PackSwarm`, `SustainedDoT`, `PinnacleBossCycle`).

use serde::{Deserialize, Serialize};

use super::math::{binomial_quantile, deplete_hit_pools, mitigate_hit_raw, solve_max_hit, PerTypeMaxHit, PoolSnapshot};
use super::{finite_opt, SurvivalConfig, SurvivalInputs, CHAOS, COLD, FIRE, LIGHTNING, PHYS};

/// Profile 1: Boss Red-Flash One-Shot Slam (`Evasion = 0%`, `Block = 0%`, dual-bound Deflect).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedFlashSlamReport {
    /// Guaranteed max raw hit survived with 100% certainty (undeflected, `Evasion = Block = 0%`).
    pub guaranteed_max_hit: PerTypeMaxHit,
    /// Max raw hit survived when Deflect triggers (`40%` base DR; never guaranteed since cap is 95%).
    pub deflected_max_hit: PerTypeMaxHit,
    /// Weakest damage type under guaranteed (undeflected) Red-Flash slam.
    pub weakest_type: String,
    /// Weakest guaranteed max hit (`None` if immune to all types).
    pub weakest_guaranteed_max_hit: Option<f64>,
    /// Benchmark raw Red-Flash slam damage used for margin and one-shot risk.
    pub benchmark_slam_raw: f64,
    /// `weakest_guaranteed_max_hit / benchmark_slam_raw` (`>= 1.0` means 0% one-shot risk; `None` if unbounded/immune).
    pub red_flash_margin: Option<f64>,
    /// One-shot probability `[0.0, 1.0]` (`0.0` if guaranteed, `1 - deflect_chance` if deflect-gated, `1.0` if fatal even deflected).
    pub one_shot_risk: f64,
}

/// Evaluate Profile 1: Boss Red-Flash One-Shot Slam.
// @spec CAP-08#6.11
pub fn evaluate_red_flash_slam(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> RedFlashSlamReport {
    let guaranteed = PerTypeMaxHit {
        physical: solve_max_hit(PHYS, inp, false),
        fire: solve_max_hit(FIRE, inp, false),
        cold: solve_max_hit(COLD, inp, false),
        lightning: solve_max_hit(LIGHTNING, inp, false),
        chaos: solve_max_hit(CHAOS, inp, false),
    };
    let deflected = PerTypeMaxHit {
        physical: solve_max_hit(PHYS, inp, true),
        fire: solve_max_hit(FIRE, inp, true),
        cold: solve_max_hit(COLD, inp, true),
        lightning: solve_max_hit(LIGHTNING, inp, true),
        chaos: solve_max_hit(CHAOS, inp, true),
    };

    let (weak_name, weak_g) = guaranteed.weakest();
    let weak_d = match weak_name {
        "Physical" => deflected.physical,
        "Fire" => deflected.fire,
        "Cold" => deflected.cold,
        "Lightning" => deflected.lightning,
        _ => deflected.chaos,
    };

    let bench = cfg
        .slam_raw_override
        .unwrap_or(inp.monster_damage_base * cfg.slam_damage_mult);
    let margin = match weak_g {
        Some(wg) if bench > 0.0 => finite_opt(wg / bench),
        _ => None,
    };
    let one_shot_risk = match weak_g {
        None => 0.0,
        Some(wg) if bench <= wg => 0.0,
        Some(_) => match weak_d {
            None => (1.0 - inp.deflect_chance).clamp(0.0, 1.0),
            Some(wd) if bench <= wd => (1.0 - inp.deflect_chance).clamp(0.0, 1.0),
            Some(_) => 1.0,
        },
    };

    RedFlashSlamReport {
        guaranteed_max_hit: guaranteed,
        deflected_max_hit: deflected,
        weakest_type: weak_name.to_string(),
        weakest_guaranteed_max_hit: weak_g,
        benchmark_slam_raw: bench,
        red_flash_margin: margin,
        one_shot_risk,
    }
}

/// Profile 2: Rapid Pack Swarm — Multi-Hit Roller Coaster & ES Recharge Interruption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackSwarmReport {
    /// Post-evasion entropy hit arrival rate (hits/s).
    pub landed_hits_per_sec: f64,
    /// Mean time between hits that deal >0 damage (`None` if 0 damaging hits/s).
    pub dt_damaging_hit_s: Option<f64>,
    /// Whether ES Recharge can activate during swarm pressure (`false` whenever `dt_damaging_hit_s < delay`).
    pub es_recharge_active_in_swarm: bool,
    /// Effective ES Recharge/s during swarm (`0.0` when interrupted).
    pub es_recharge_effective_per_sec: f64,
    /// Uninterruptible `0.5` Runic Ward recovery/s during swarm.
    pub ward_recovery_per_sec: f64,
    pub swarm_incoming_dps: f64,
    pub swarm_active_recovery: f64,
    pub swarm_net_sustain: f64,
    /// Seconds to die under sustained swarm (`None` / infinite when `swarm_net_sustain >= 0`).
    pub swarm_time_to_die_s: Option<f64>,
    /// Deterministic 99th-percentile 1-second burst spike damage.
    pub spike_1s_damage: f64,
    /// `(spike_1s_damage - swarm_active_recovery).max(0) / total_hit_pool` (`>= 1.0` = burst death risk).
    pub swarm_roller_coaster_risk: f64,
}

/// Evaluate Profile 2: Rapid Pack Swarm.
// @spec CAP-08#6.11
pub fn evaluate_pack_swarm(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> PackSwarmReport {
    // Monster hit chance vs player (CAP-08 §6.5): clamp(1 - 0.95*E/(E + 4*A_mon), 0.05, 1.0)
    let h_ev = if inp.evasion > 0.0 {
        (1.0 - (0.95 * inp.evasion) / (inp.evasion + 4.0 * inp.monster_accuracy_base)).clamp(0.05, 1.0)
    } else {
        1.0
    };
    let lambda_ev = (cfg.swarm_hits_per_sec * h_ev).max(0.0);

    // Block (50% base cap; Turtle Charm deals 20% chip so `b_full = 0` — STILL interrupts ES Recharge!)
    let b = inp.block_chance;
    let b_taken = inp.damage_taken_on_block;
    let b_full = if b_taken <= 1e-9 { b } else { 0.0 };
    let m_block = (1.0 - b) + b * b_taken;
    let m_defl = 1.0 - inp.deflect_chance * inp.deflect_effect;

    // Mixed swarm hit: 50% Physical + 50% Elemental (split evenly across Fire/Cold/Light)
    let d_raw = (inp.monster_damage_base * cfg.swarm_hit_scale).max(1.0);
    let d_mit_phys = mitigate_hit_raw(PHYS, d_raw * 0.5, inp, false, false);
    let d_mit_ele = (mitigate_hit_raw(FIRE, d_raw * (0.5 / 3.0), inp, false, false)
        + mitigate_hit_raw(COLD, d_raw * (0.5 / 3.0), inp, false, false)
        + mitigate_hit_raw(LIGHTNING, d_raw * (0.5 / 3.0), inp, false, false))
        .max(0.0);
    let d_mit = d_mit_phys + d_mit_ele;

    let swarm_incoming_dps = lambda_ev * m_block * m_defl * d_mit;

    // Exact ES Recharge Interruption Criterion
    let lambda_dmg = lambda_ev * (1.0 - b_full);
    let dt_hit_dmg = if lambda_dmg > 1e-9 { finite_opt(1.0 / lambda_dmg) } else { None };
    let t_delay = inp.es_recharge_delay_s.max(0.01);
    let es_recharge_effective = if inp.es_recharge_rate <= 0.0 {
        0.0
    } else if inp.es_recharge_uninterruptible {
        inp.es_recharge_rate
    } else {
        match dt_hit_dmg {
            None => inp.es_recharge_rate,
            Some(dt) if dt < t_delay => 0.0,
            Some(dt) => inp.es_recharge_rate * ((dt - t_delay) / dt).clamp(0.0, 1.0),
        }
    };
    let es_recharge_active = es_recharge_effective > 0.0;

    // Runic Ward NEVER interrupts on hit (continuous 5%/s regen + WardOnBlock)
    let ward_recovery = inp.ward_regen + lambda_ev * b * inp.ward_on_block;
    let recoup = (inp.life_recoup_frac + inp.es_recoup_frac) * swarm_incoming_dps;
    let on_block = lambda_ev * b * inp.life_on_block;
    let active_recovery = inp.life_regen
        + inp.life_leech
        + inp.es_regen
        + inp.es_leech
        + es_recharge_effective
        + ward_recovery
        + recoup
        + on_block
        + cfg.pack_remnant_recovery_per_sec;

    let net_sustain = active_recovery - swarm_incoming_dps;
    let total_pool = inp.total_hit_pool().max(1.0);
    let ttd = if net_sustain >= -1e-9 {
        None
    } else {
        finite_opt(total_pool / (-net_sustain))
    };

    // Deterministic 99th-percentile 1-second burst spike (closed-form Binomial quantile)
    let n_1s = lambda_ev.ceil().clamp(1.0, 200.0) as u32;
    let p_full_unmit = ((1.0 - b) * (1.0 - inp.deflect_chance)).clamp(0.0, 1.0);
    let k99 = binomial_quantile(n_1s, p_full_unmit, 0.99);
    // Remaining `n_1s - k99` hits in the 1s window still contribute their expected deflected/blocked chip
    let rem_hits = f64::from(n_1s.saturating_sub(k99));
    let rem_mult = if p_full_unmit < 1.0 {
        ((m_block * m_defl - p_full_unmit).max(0.0)) / (1.0 - p_full_unmit)
    } else {
        0.0
    };
    let spike_1s = (f64::from(k99) + rem_hits * rem_mult) * d_mit;
    let roller_coaster_risk = ((spike_1s - active_recovery).max(0.0)) / total_pool;

    PackSwarmReport {
        landed_hits_per_sec: lambda_ev,
        dt_damaging_hit_s: dt_hit_dmg,
        es_recharge_active_in_swarm: es_recharge_active,
        es_recharge_effective_per_sec: es_recharge_effective,
        ward_recovery_per_sec: ward_recovery,
        swarm_incoming_dps,
        swarm_active_recovery: active_recovery,
        swarm_net_sustain: net_sustain,
        swarm_time_to_die_s: ttd,
        spike_1s_damage: spike_1s,
        swarm_roller_coaster_risk: roller_coaster_risk,
    }
}

/// Metrics for one individual DoT channel in Profile 3 (`SustainedDoT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DotChannelReport {
    /// Effective pool absorbing this DoT channel (`None` = immune / infinite).
    pub effective_pool: Option<f64>,
    pub active_recovery_per_sec: f64,
    pub taken_multiplier: f64,
    /// Maximum raw DoT DPS sustainable indefinitely (`None` / infinite if immune).
    pub max_survivable_raw_dps: Option<f64>,
    pub benchmark_raw_dps: f64,
    pub benchmark_taken_dps: f64,
    /// Seconds to die under benchmark raw DoT (`None` if sustained indefinitely or immune).
    pub time_to_die_s: Option<f64>,
}

/// Profile 3: Sustained DoT / Ground Degen / Chaos / Poison / Bleed (`Evasion = Block = Deflect = Armour = ESRecharge = 0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SustainedDoTReport {
    /// Elemental Ground DoT (`1x` ES, worst of Fire/Cold/Lightning).
    pub ele_ground: DotChannelReport,
    /// Non-Poison Chaos DoT (e.g. Caustic Ground, `2x` damage to ES unless CI or `ChaosNotDoubleESDamage`).
    pub non_poison_chaos: DotChannelReport,
    /// Poison DoT (`100%` ES bypass straight to Life+Ward unless CI or 0.5 Decree of Loyalty).
    pub poison: DotChannelReport,
    /// Bleed DoT on player (`1x` moving per `Character.ot:243`, CI immune).
    pub bleed_standard: DotChannelReport,
    /// Aggravated Bleed DoT on player (`2x`, CI immune).
    pub bleed_aggravated: DotChannelReport,
    pub weakest_channel: String,
    pub weakest_time_to_die_s: Option<f64>,
}

// @spec CAP-08#6.11
fn eval_dot_channel(
    pool: f64,
    recovery: f64,
    taken_mult: f64,
    bench_raw: f64,
    immune: bool,
) -> DotChannelReport {
    if immune || taken_mult <= 1e-12 {
        return DotChannelReport {
            effective_pool: if immune { None } else { finite_opt(pool) },
            active_recovery_per_sec: recovery,
            taken_multiplier: 0.0,
            max_survivable_raw_dps: None,
            benchmark_raw_dps: bench_raw,
            benchmark_taken_dps: 0.0,
            time_to_die_s: None,
        };
    }
    let taken_dps = bench_raw * taken_mult;
    let max_raw = finite_opt(recovery / taken_mult);
    let net_loss = taken_dps - recovery;
    let ttd = if net_loss <= 1e-9 {
        None
    } else {
        finite_opt(pool / net_loss)
    };
    DotChannelReport {
        effective_pool: finite_opt(pool),
        active_recovery_per_sec: recovery,
        taken_multiplier: taken_mult,
        max_survivable_raw_dps: max_raw,
        benchmark_raw_dps: bench_raw,
        benchmark_taken_dps: taken_dps,
        time_to_die_s: ttd,
    }
}

/// Evaluate Profile 3: Sustained DoT across 4 separate channels (never averaged).
// @spec CAP-08#6.11
pub fn evaluate_sustained_dot(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> SustainedDoTReport {
    let mom_eff = if inp.mom_share >= 1.0 {
        inp.mana_unreserved
    } else if inp.mom_share > 0.0 {
        inp.mana_unreserved
            .min(inp.life * inp.mom_share / (1.0 - inp.mom_share))
    } else {
        0.0
    };
    // ES Recharge is 0/s under continuous DoT unless uninterruptible.
    let es_rec = inp.es_regen
        + inp.es_leech
        + if inp.es_recharge_uninterruptible { inp.es_recharge_rate } else { 0.0 };
    let life_ward_rec = inp.life_regen + inp.life_leech + inp.ward_regen;
    let mom_rec = if inp.mom_share > 0.0 { inp.mana_regen } else { 0.0 };
    let full_dot_rec = life_ward_rec + es_rec + mom_rec;

    // 1. Elemental Ground DoT (1x ES, worst of Fire / Cold / Lightning)
    let worst_ele_mult = inp.dot_taken_mult[FIRE]
        .max(inp.dot_taken_mult[COLD])
        .max(inp.dot_taken_mult[LIGHTNING]);
    let ele_pool = inp.es + mom_eff + inp.life + inp.runic_ward;
    let ele_ground = eval_dot_channel(ele_pool, full_dot_rec, worst_ele_mult, cfg.dot_ele_raw_dps, false);

    // 2. Non-Poison Chaos DoT (2x ES unless ChaosNotDoubleESDamage or CI)
    let es_chaos_div = if inp.chaos_not_double_es { 1.0 } else { 2.0 };
    let chaos_pool = inp.es / es_chaos_div + mom_eff + inp.life + inp.runic_ward;
    let chaos_rec = life_ward_rec + es_rec / es_chaos_div + mom_rec;
    let non_poison_chaos = eval_dot_channel(
        chaos_pool,
        chaos_rec,
        inp.dot_taken_mult[CHAOS],
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );

    // 3. Poison DoT (100% ES bypass unless CI or Decree of Loyalty)
    let (poison_pool, poison_rec) = if inp.dot_cannot_bypass_es {
        (chaos_pool, chaos_rec)
    } else {
        (inp.life + inp.runic_ward, life_ward_rec)
    };
    let poison = eval_dot_channel(
        poison_pool,
        poison_rec,
        inp.dot_taken_mult[CHAOS],
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );

    // 4. Bleed DoT (1x moving on players, 2x Aggravated; CI is immune to Bleeding in PoE2)
    let bleed_pool = inp.life + inp.runic_ward;
    let bleed_std = eval_dot_channel(
        bleed_pool,
        life_ward_rec,
        inp.dot_taken_mult[PHYS],
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );
    let bleed_agg = eval_dot_channel(
        bleed_pool,
        life_ward_rec,
        inp.dot_taken_mult[PHYS] * 2.0,
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );

    let channels = [
        ("ele_ground", ele_ground.time_to_die_s),
        ("non_poison_chaos", non_poison_chaos.time_to_die_s),
        ("poison", poison.time_to_die_s),
        ("bleed_standard", bleed_std.time_to_die_s),
        ("bleed_aggravated", bleed_agg.time_to_die_s),
    ];
    let mut weakest_name = "none";
    let mut weakest_ttd: Option<f64> = None;
    for (name, ttd) in channels {
        if let Some(t) = ttd {
            if weakest_ttd.is_none_or(|cur| t < cur) {
                weakest_ttd = Some(t);
                weakest_name = name;
            }
        }
    }

    SustainedDoTReport {
        ele_ground,
        non_poison_chaos,
        poison,
        bleed_standard: bleed_std,
        bleed_aggravated: bleed_agg,
        weakest_channel: weakest_name.to_string(),
        weakest_time_to_die_s: weakest_ttd,
    }
}

/// Profile 4: Mixed Pinnacle Boss Fight — Continuous Chip + Degen + Periodic Red-Flash Slams.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnacleBossCycleReport {
    pub slam_interval_s: f64,
    pub slam_raw_damage: f64,
    pub boss_cycle_stable: bool,
    /// Seconds required to recover pools after Slam #1 under chip + degen (`None` if net <= 0).
    pub slam_recovery_time_s: Option<f64>,
    /// Exact consecutive slams survived (`0..=10`; `0` = instant 1-shot on Slam #1).
    pub survivable_slams_in_row: u32,
    pub life_before_slam2_pct: f64,
    pub es_before_slam2_pct: f64,
    pub ward_before_slam2_pct: f64,
    pub es_recharge_interrupted_by_boss: bool,
}

/// Evaluate Profile 4: Pinnacle Boss Cycle (deterministic per-pool recovery between Red-Flash slams).
// @spec CAP-08#6.11
pub fn evaluate_pinnacle_boss_cycle(
    inp: &SurvivalInputs,
    cfg: &SurvivalConfig,
) -> PinnacleBossCycleReport {
    let t_slam = cfg.slam_interval_s.max(0.5);
    let full = PoolSnapshot::full(inp);

    // Pick worst non-immune hit type for the Red-Flash slam (Phys or worst Ele)
    let slam_raw = cfg
        .slam_raw_override
        .unwrap_or(inp.monster_damage_base * cfg.slam_damage_mult);
    let slam_dmg_idx = {
        let candidates = [PHYS, FIRE, COLD, LIGHTNING];
        candidates
            .into_iter()
            .max_by(|&a, &b| {
                mitigate_hit_raw(a, slam_raw, inp, true, false)
                    .total_cmp(&mitigate_hit_raw(b, slam_raw, inp, true, false))
            })
            .unwrap_or(PHYS)
    };
    let slam_post = mitigate_hit_raw(slam_dmg_idx, slam_raw, inp, true, false);

    // Chip stream (evadable, blockable, deflectable)
    let h_ev = if inp.evasion > 0.0 {
        (1.0 - (0.95 * inp.evasion) / (inp.evasion + 4.0 * inp.monster_accuracy_base)).clamp(0.05, 1.0)
    } else {
        1.0
    };
    let lambda_chip = cfg.boss_chip_hits_per_sec * h_ev;
    let b = inp.block_chance;
    let b_full = if inp.damage_taken_on_block <= 1e-9 { b } else { 0.0 };
    let m_block = (1.0 - b) + b * inp.damage_taken_on_block;
    let m_defl = 1.0 - inp.deflect_chance * inp.deflect_effect;
    let chip_raw = inp.monster_damage_base * cfg.boss_chip_scale;
    let chip_mit = mitigate_hit_raw(PHYS, chip_raw * 0.5, inp, true, false)
        + mitigate_hit_raw(FIRE, chip_raw * 0.5, inp, true, false);
    let chip_dps = lambda_chip * m_block * m_defl * chip_mit;

    // Arena degen (Ele)
    let worst_ele_dot = inp.dot_taken_mult[FIRE]
        .max(inp.dot_taken_mult[COLD])
        .max(inp.dot_taken_mult[LIGHTNING]);
    let degen_dps = cfg.boss_degen_raw_dps * worst_ele_dot;
    let ongoing_dps = chip_dps + degen_dps;

    let lambda_chip_dmg = lambda_chip * (1.0 - b_full);
    let dt_chip_dmg = if lambda_chip_dmg > 1e-9 { 1.0 / lambda_chip_dmg } else { f64::INFINITY };
    let es_interrupted = !inp.es_recharge_uninterruptible
        && (dt_chip_dmg < inp.es_recharge_delay_s || degen_dps > 0.0);

    // Effective ES recharge over [0, t_slam]
    let es_recharge_window = if inp.es_recharge_rate <= 0.0 || es_interrupted {
        0.0
    } else if inp.es_recharge_uninterruptible {
        inp.es_recharge_rate * t_slam
    } else {
        inp.es_recharge_rate * (t_slam - inp.es_recharge_delay_s).max(0.0)
    };

    // Recover pools across `t_slam` seconds while absorbing ongoing chip + degen in PoE2 stack order
    let recover_step = |mut p: PoolSnapshot| -> PoolSnapshot {
        // Apply recovery per pool
        let es_gain = (inp.es_regen + inp.es_leech + inp.es_recoup_frac * chip_dps) * t_slam
            + es_recharge_window;
        let mana_gain = inp.mana_regen * t_slam;
        let life_gain = (inp.life_regen
            + inp.life_leech
            + inp.life_recoup_frac * chip_dps
            + lambda_chip * b * inp.life_on_block
            + cfg.boss_flask_recovery_per_sec)
            * t_slam;
        let ward_gain = (inp.ward_regen + lambda_chip * b * inp.ward_on_block) * t_slam;

        p.es = (p.es + es_gain).min(full.es);
        p.mana = (p.mana + mana_gain).min(full.mana);
        p.life = (p.life + life_gain).min(full.life);
        p.ward = (p.ward + ward_gain).min(full.ward);
        // Apply ongoing chip + degen damage over `t_slam` through the exact 0.5 stack
        deplete_hit_pools(p, FIRE, ongoing_dps * t_slam, inp)
    };

    // Slam #1
    let p1 = deplete_hit_pools(full, slam_dmg_idx, slam_post, inp);
    if p1.life <= 0.0 || p1.overkill > 0.0 {
        return PinnacleBossCycleReport {
            slam_interval_s: t_slam,
            slam_raw_damage: slam_raw,
            boss_cycle_stable: false,
            slam_recovery_time_s: None,
            survivable_slams_in_row: 0,
            life_before_slam2_pct: 0.0,
            es_before_slam2_pct: 0.0,
            ward_before_slam2_pct: 0.0,
            es_recharge_interrupted_by_boss: es_interrupted,
        };
    }

    // Recovery window before Slam #2
    let p2 = recover_step(p1);
    let life_pct = if full.life > 0.0 { (p2.life / full.life * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    let es_pct = if full.es > 0.0 { (p2.es / full.es * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    let ward_pct = if full.ward > 0.0 { (p2.ward / full.ward * 100.0).clamp(0.0, 100.0) } else { 0.0 };

    // Total missing pool after Slam #1 vs net active recovery rate
    let missing_total = (full.es - p1.es) + (full.mana - p1.mana) + (full.life - p1.life) + (full.ward - p1.ward);
    let total_rec_rate = inp.es_regen
        + inp.es_leech
        + (es_recharge_window / t_slam)
        + inp.life_regen
        + inp.life_leech
        + inp.ward_regen
        + (inp.life_recoup_frac + inp.es_recoup_frac) * chip_dps
        + lambda_chip * b * (inp.life_on_block + inp.ward_on_block)
        + cfg.boss_flask_recovery_per_sec
        + if inp.mom_share > 0.0 { inp.mana_regen } else { 0.0 };
    let net_rate = total_rec_rate - ongoing_dps;
    let recovery_time = if missing_total <= 1e-9 {
        Some(0.0)
    } else if net_rate > 1e-6 {
        Some(missing_total / net_rate)
    } else {
        None
    };

    // Count exact survivable slams in a row (capped at 10)
    let mut slams_survived = 1u32;
    let mut cur = p2;
    let mut survived_slam2 = false;
    for step in 2..=10u32 {
        if cur.life <= 0.0 || cur.overkill > 0.0 {
            break;
        }
        let after = deplete_hit_pools(cur, slam_dmg_idx, slam_post, inp);
        if after.life <= 0.0 || after.overkill > 0.0 {
            break;
        }
        slams_survived = step;
        if step == 2 {
            survived_slam2 = true;
        }
        cur = recover_step(after);
    }

    let stable = survived_slam2 && recovery_time.is_some_and(|t| t <= t_slam);

    PinnacleBossCycleReport {
        slam_interval_s: t_slam,
        slam_raw_damage: slam_raw,
        boss_cycle_stable: stable,
        slam_recovery_time_s: recovery_time,
        survivable_slams_in_row: slams_survived,
        life_before_slam2_pct: life_pct,
        es_before_slam2_pct: es_pct,
        ward_before_slam2_pct: ward_pct,
        es_recharge_interrupted_by_boss: es_interrupted,
    }
}
