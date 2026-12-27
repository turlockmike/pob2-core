//! PoE2-Native `TargetScenario`, `HitGeometry`, Cumulative Flammability, Light Stun, Poise
//! Escalation Cycles & Bleed `TimeToStripES` (`CAP-08 §6.11`, Phase 10).
//!
//! 100% deterministic analytical math (`< 0.2 ms`, zero RNG). Never mutates Static PoB2 parity outputs.

use pob2_model::BuildDoc;
use serde::{Deserialize, Serialize};

use crate::constants::{CombatData, GameData};
use crate::phase2::Phase2Evaluation;

/// Explicit combat target topology replacing single-target-only PoB1 assumptions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetScenario {
    /// Isolated pinnacle boss (e.g. Arbiter, Xesht, Olroth).
    SingleBoss {
        boss_radius_m: f64,
        arena_wall_factor: f64,
        boss_has_es: bool,
        boss_es_pool: f64,
        kills_per_sec: f64,
    },
    /// Boss with periodic adds / totems / Tempest Bell anchor.
    BossPlusAdds {
        add_count: u32,
        avg_spacing_m: f64,
        arena_wall_factor: f64,
        kills_per_sec: f64,
    },
    /// Mapping pack clear (e.g. Tier 15 Breach / Delirium pack).
    PackClear {
        pack_size: u32,
        density_m: f64,
        kills_per_sec: f64,
    },
}

/// Radius of the target explosions are aimed at. ESTIMATE: the client gives monsters no such value
/// in the tables this pack reads.
pub const TARGET_RADIUS_M: f64 = 1.2;

/// How far from the target a volley's explosions (grenades, Fireball, Gas Arrow, ...) scatter.
/// ESTIMATE: grenades bounce and land by physics, which no game table describes.
pub const EXPLOSION_SCATTER_M: f64 = 2.8;

/// ESTIMATE of the chance that one more explosion of a volley also reaches the target: the share of
/// the scatter disc from which an explosion of `aoe_radius_m` touches it.
pub fn overlap_chance(aoe_radius_m: f64, target_radius_m: f64, scatter_m: f64) -> f64 {
    ((aoe_radius_m + target_radius_m) / scatter_m.max(0.1)).powi(2).clamp(0.0, 1.0)
}

impl TargetScenario {
    pub fn single_boss() -> Self {
        Self::SingleBoss {
            boss_radius_m: TARGET_RADIUS_M,
            arena_wall_factor: 0.25,
            boss_has_es: false,
            boss_es_pool: 0.0,
            kills_per_sec: 0.0,
        }
    }

    pub fn boss_plus_adds() -> Self {
        Self::BossPlusAdds {
            add_count: 3,
            avg_spacing_m: 2.5,
            arena_wall_factor: 0.25,
            kills_per_sec: 0.5,
        }
    }

    pub fn pack_clear(pack_size: u32) -> Self {
        Self::PackClear {
            pack_size: pack_size.max(1),
            density_m: 1.5,
            kills_per_sec: 4.0,
        }
    }

    /// Parse canonical CLI / RPC scenario string (`single-boss` | `boss-adds` | `pack-clear`).
    pub fn parse_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "single-boss" | "single_boss" | "boss" => Some(Self::single_boss()),
            "boss-adds" | "boss_adds" | "boss_plus_adds" => Some(Self::boss_plus_adds()),
            "pack-clear" | "pack_clear" | "pack" | "mapping" => Some(Self::pack_clear(12)),
            _ => None,
        }
    }

    pub fn kills_per_sec(self) -> f64 {
        match self {
            Self::SingleBoss { kills_per_sec, .. }
            | Self::BossPlusAdds { kills_per_sec, .. }
            | Self::PackClear { kills_per_sec, .. } => kills_per_sec,
        }
    }

    pub fn boss_es_pool(self) -> f64 {
        match self {
            Self::SingleBoss { boss_has_es: true, boss_es_pool, .. } => boss_es_pool.max(0.0),
            _ => 0.0,
        }
    }
}

impl Default for TargetScenario {
    fn default() -> Self {
        Self::single_boss()
    }
}

/// How multiple projectiles / secondary AoEs from ONE skill use interact with a single target.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ShotgunMode {
    /// PoE2 default for standard projectiles: at most 1 primary projectile per cast hits a target.
    NoPrimaryShotgun,
    /// Secondary AoE explosions CAN overlap on the same target (Grenades, Explosive Shot, Gas Arrow,
    /// Fireball secondary blasts, Spell Cascade).
    SecondaryAoEOverlap {
        base_spread_m: f64,
        max_overlap_cap: u32,
    },
    /// Sequential barrage / volley (each projectile fires in sequence and can hit the same target).
    SequentialBarrage,
    /// Re-hit gated by per-cast internal cooldown (e.g. Spark: `0.66 s` re-hit CD).
    RehitCooldown {
        rehit_cd_s: f64,
        proj_duration_s: f64,
    },
}

/// Per-skill geometric hit-resolution profile populated from active skill, supports, and build context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitGeometry {
    pub shotgun_mode: ShotgunMode,
    pub proj_count: f64,
    pub split_count: f64,
    pub fork_count: f64,
    pub fork_dmg_mult: f64,
    pub chain_count: f64,
    pub terrain_ricochet_chance: f64,
    pub payload_double_chance: f64,
    pub aoe_radius_m: f64,
    pub cascade_count: u32,
    pub bell_echo_active: bool,
    pub flame_wall_pass_through: bool,
}

impl Default for HitGeometry {
    fn default() -> Self {
        Self {
            shotgun_mode: ShotgunMode::NoPrimaryShotgun,
            proj_count: 1.0,
            split_count: 0.0,
            fork_count: 0.0,
            fork_dmg_mult: 0.70,
            chain_count: 0.0,
            terrain_ricochet_chance: 0.0,
            payload_double_chance: 0.0,
            aoe_radius_m: 1.5,
            cascade_count: 1,
            bell_echo_active: false,
            flame_wall_pass_through: false,
        }
    }
}

impl HitGeometry {
    /// Infer [`HitGeometry`] directly from the resolved [`Phase2Evaluation`] and [`BuildDoc`].
    pub fn from_eval(eval: &Phase2Evaluation, doc: &BuildDoc) -> Self {
        let mut geom = Self::default();
        let proj = eval.output("ProjectileCount").unwrap_or(1.0).max(1.0);
        geom.proj_count = proj;
        let aoe = eval.output("AreaOfEffectRadiusMetres").unwrap_or(1.5).max(0.5);
        geom.aoe_radius_m = aoe;

        let main_id = eval
            .main_skill
            .as_ref()
            .map(|m| m.effect_id.to_ascii_lowercase())
            .unwrap_or_default();

        // Skill-inherent shotgun / rehit topology
        if main_id.contains("spark") {
            let dur = eval.output("Duration").unwrap_or(2.0).max(0.66);
            geom.shotgun_mode = ShotgunMode::RehitCooldown {
                rehit_cd_s: 0.66,
                proj_duration_s: dur,
            };
        } else if main_id.contains("grenade")
            || main_id.contains("explosiveshot")
            || main_id.contains("gasarrow")
            || main_id.contains("fireball")
            || main_id.contains("poisonburst")
        {
            geom.shotgun_mode = ShotgunMode::SecondaryAoEOverlap {
                base_spread_m: EXPLOSION_SCATTER_M,
                max_overlap_cap: 12,
            };
        } else if main_id.contains("barrage") || main_id.contains("spiralvolley") {
            geom.shotgun_mode = ShotgunMode::SequentialBarrage;
        }

        // Inspect applied supports on the main skill
        if let Some(ms) = &eval.main_skill {
            for sup in &ms.supports {
                let s = sup.to_ascii_lowercase();
                if s.contains("multishot") || s.contains("multipleprojectiles") {
                    geom.proj_count = geom.proj_count.max(3.0);
                }
                if s.contains("novaprojectiles") {
                    geom.proj_count = geom.proj_count.max(7.0);
                }
                if s.contains("split") {
                    geom.split_count += 1.0;
                }
                if s.contains("fork") {
                    geom.fork_count += 1.0;
                    geom.fork_dmg_mult = 0.70;
                }
                if s.contains("chainthree") || s.contains("chain3") {
                    geom.chain_count += 2.0;
                } else if s.contains("chain") {
                    geom.chain_count += 1.0;
                }
                if s.contains("ricochettwo") || s.contains("ricochet2") {
                    geom.terrain_ricochet_chance = geom.terrain_ricochet_chance.max(0.50);
                } else if s.contains("ricochet") {
                    geom.terrain_ricochet_chance = geom.terrain_ricochet_chance.max(0.40);
                }
                if s.contains("payload") {
                    geom.payload_double_chance = geom.payload_double_chance.max(0.50);
                }
                if s.contains("cascade") {
                    geom.cascade_count = geom.cascade_count.max(3);
                    if matches!(geom.shotgun_mode, ShotgunMode::NoPrimaryShotgun) {
                        geom.shotgun_mode = ShotgunMode::SecondaryAoEOverlap {
                            base_spread_m: 2.5,
                            max_overlap_cap: 3,
                        };
                    }
                }
            }
        }

        // Detect build-wide Tempest Bell / Flame Wall combo partners
        for grp in doc.groups().iter().filter(|g| g.enabled) {
            for gem in grp.gems.iter().filter(|g| g.enabled) {
                let nm = gem.name_spec.to_ascii_lowercase();
                if nm.contains("tempest bell") {
                    geom.bell_echo_active = true;
                }
                if nm.contains("flame wall") {
                    geom.flame_wall_pass_through = true;
                }
            }
        }
        geom
    }
}

/// Deterministic effective hit multiplier per skill use under `scenario`.
pub fn effective_hits_per_use(scenario: TargetScenario, geom: &HitGeometry) -> f64 {
    let payload_mult = 1.0 + geom.payload_double_chance.clamp(0.0, 1.0);
    let proj = geom.proj_count.max(1.0);
    let cascade = f64::from(geom.cascade_count.max(1));

    match scenario {
        TargetScenario::SingleBoss {
            boss_radius_m,
            arena_wall_factor,
            ..
        } => {
            let wall = arena_wall_factor.clamp(0.0, 1.0);
            let base_hits = match geom.shotgun_mode {
                ShotgunMode::NoPrimaryShotgun => {
                    let ricochet_extra =
                        geom.terrain_ricochet_chance * wall * (geom.chain_count + 1.0).min(1.0);
                    let bell_extra = if geom.bell_echo_active { 1.0 } else { 0.0 };
                    1.0 + ricochet_extra + bell_extra
                }
                ShotgunMode::SecondaryAoEOverlap {
                    base_spread_m,
                    max_overlap_cap,
                } => {
                    let p_ov = overlap_chance(geom.aoe_radius_m, boss_radius_m, base_spread_m);
                    let n_eff = (proj * cascade).min(f64::from(max_overlap_cap.max(1)));
                    1.0 + (n_eff - 1.0).max(0.0) * p_ov
                }
                ShotgunMode::SequentialBarrage => proj,
                ShotgunMode::RehitCooldown {
                    rehit_cd_s,
                    proj_duration_s,
                } => {
                    let max_ticks = (proj_duration_s / rehit_cd_s.max(0.05)).max(1.0);
                    proj.min(max_ticks) * (1.0 + geom.terrain_ricochet_chance * wall)
                }
            };
            base_hits * payload_mult
        }
        TargetScenario::BossPlusAdds {
            add_count,
            arena_wall_factor,
            ..
        } => {
            let st = effective_hits_per_use(
                TargetScenario::SingleBoss {
                    boss_radius_m: TARGET_RADIUS_M,
                    arena_wall_factor,
                    boss_has_es: false,
                    boss_es_pool: 0.0,
                    kills_per_sec: 0.0,
                },
                geom,
            );
            let add_f = f64::from(add_count);
            // Chains & forks can bounce off adds onto the boss + clear surrounding adds
            let add_bounce = (geom.chain_count.min(add_f) * 0.5)
                + (geom.fork_count * geom.fork_dmg_mult * add_f.min(2.0) * 0.5)
                + (geom.split_count.min(add_f) * 0.5);
            let total_targets = 1.0 + add_f;
            (st + add_bounce).min(total_targets * payload_mult)
        }
        TargetScenario::PackClear { pack_size, .. } => {
            let n = f64::from(pack_size.max(1));
            let branch_mult = 1.0
                + geom.split_count.max(0.0)
                + geom.fork_count.max(0.0) * 2.0 * geom.fork_dmg_mult.clamp(0.0, 2.0)
                + geom.chain_count.max(0.0);
            let raw_hits = proj * branch_mult * cascade;
            raw_hits.min(n) * payload_mult
        }
    }
}

/// Cumulative PoE2 Flammability & Ignite ramp report (`POE2-BEYOND-POB-AUDIT.md §1.1.A`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlammabilityReport {
    pub per_hit_flammability_pct: f64,
    pub rolling_window_s: f64,
    pub hits_in_window: u32,
    pub steady_state_flammability_pct: f64,
    /// Exact deterministic expected hits to first Ignite (`None` if `f_hit == 0`).
    pub expected_hits_to_ignite: Option<f64>,
    /// Seconds to first Ignite (`E[N_ign] / hit_rate`).
    pub time_to_ignite_s: Option<f64>,
    /// Effective Ignite uptime over a `30 s` fight window accounting for ramp delay.
    pub fight_window_ignite_uptime: f64,
    /// Deterministic non-hit 50% Flammability trigger time (when non-hit fire rate > 0).
    pub nonhit_ignite_time_s: Option<f64>,
}

/// Compute exact cumulative Flammability (`8 s` rolling window, zero RNG).
pub fn evaluate_flammability(
    per_hit_flam_pct: f64,
    hit_rate: f64,
    ignite_duration_s: f64,
    flam_window_s: f64,
    fight_window_s: f64,
    external_flam_pct: f64,
    nonhit_flam_per_sec: f64,
) -> FlammabilityReport {
    let f_hit = per_hit_flam_pct.clamp(0.0, 100.0);
    let w = flam_window_s.max(0.1);
    let n_w = (hit_rate.max(0.0) * w).floor().clamp(1.0, 1000.0) as u32;
    let f_ss = (external_flam_pct + f64::from(n_w) * f_hit).clamp(0.0, 100.0);

    let nonhit_time = if nonhit_flam_per_sec > 1e-9 {
        let needed = (50.0 - external_flam_pct).max(0.0);
        Some(needed / (0.8 * nonhit_flam_per_sec))
    } else {
        None
    };

    if f_ss <= 1e-9 || hit_rate <= 1e-9 {
        return FlammabilityReport {
            per_hit_flammability_pct: f_hit,
            rolling_window_s: w,
            hits_in_window: n_w,
            steady_state_flammability_pct: f_ss,
            expected_hits_to_ignite: None,
            time_to_ignite_s: None,
            fight_window_ignite_uptime: 0.0,
            nonhit_ignite_time_s: nonhit_time,
        };
    }

    // Exact E[N_ign] = sum_{k=0}^{K_max-1} prod_{j=1..k}(1 - F(j)/100) + prod_{j=1..K_max}(1 - F(j)/100) / (F_ss/100)
    let k_cap = if f_hit > 1e-9 {
        ((100.0 - external_flam_pct).max(0.0) / f_hit).ceil() as u32
    } else {
        1
    };
    let k_max = n_w.min(k_cap.max(1));

    let mut surv = 1.0_f64;
    let mut e_n = 0.0_f64;
    for k in 0..k_max {
        e_n += surv;
        let f_next = (external_flam_pct + f64::from(k + 1) * f_hit).min(f_ss);
        surv *= (1.0 - f_next / 100.0).clamp(0.0, 1.0);
        if surv <= 1e-12 {
            break;
        }
    }
    if surv > 1e-12 && f_ss > 1e-9 {
        e_n += surv / (f_ss / 100.0);
    }

    let t_ign = e_n / hit_rate;
    let t_fight = fight_window_s.max(1.0);
    let ramp_frac = ((t_fight - t_ign) / t_fight).clamp(0.0, 1.0);
    let sustain_frac = (hit_rate * ignite_duration_s.max(0.0) * (f_ss / 100.0)).clamp(0.0, 1.0);
    let uptime = ramp_frac * sustain_frac;

    FlammabilityReport {
        per_hit_flammability_pct: f_hit,
        rolling_window_s: w,
        hits_in_window: n_w,
        steady_state_flammability_pct: f_ss,
        expected_hits_to_ignite: Some(e_n),
        time_to_ignite_s: Some(t_ign),
        fight_window_ignite_uptime: uptime,
        nonhit_ignite_time_s: nonhit_time,
    }
}

/// PoE2 Light Stun interrupt chance (`min 15%`, `ratioScale 58`, `+50%` melee/phys).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightStunReport {
    pub raw_chance_pct: f64,
    pub effective_chance_pct: f64,
    pub melee_bonus_applied: bool,
    pub physical_bonus_applied: bool,
    pub duration_ms: f64,
}

/// Compute PoE2 Light Stun probability (`POE2-BEYOND-POB-AUDIT.md §1.1.B`).
pub fn evaluate_light_stun(
    hit_damage: f64,
    stun_threshold: f64,
    is_melee: bool,
    is_physical: bool,
    stun_chance_mod: f64,
) -> LightStunReport {
    let m_melee = if is_melee { 1.5 } else { 1.0 };
    let m_phys = if is_physical { 1.5 } else { 1.0 };
    let raw = if stun_threshold > 0.0 && hit_damage > 0.0 {
        (hit_damage * m_melee * m_phys / stun_threshold) * 58.0 * stun_chance_mod.max(0.0)
    } else {
        0.0
    };
    let eff = if raw < 15.0 { 0.0 } else { raw.min(100.0) };
    LightStunReport {
        raw_chance_pct: raw,
        effective_chance_pct: eff,
        melee_bonus_applied: is_melee,
        physical_bonus_applied: is_physical,
        duration_ms: 500.0,
    }
}

/// Escalation cycle report for one PoE2 poise buildup ailment (Freeze / Electrocute / Pin / Heavy Stun).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoiseCycleReport {
    pub per_hit_buildup_pct: f64,
    pub base_duration_s: f64,
    pub escalation_window_s: f64,
    pub first_proc_hits: Option<u32>,
    pub first_proc_time_s: Option<f64>,
    pub repeat_cycle_time_s: Option<f64>,
    /// Steady-state CC uptime `D_proc / (D_proc + T_repeat)` accounting for `+500%` (6x) escalation.
    pub steady_state_uptime: f64,
}

/// Evaluate one poise buildup ailment with `8 s` decay delay (`5%/s`) and `+500%` (6x) escalation.
pub fn evaluate_poise_cycle(
    per_hit_buildup_pct: f64,
    hit_rate: f64,
    proc_duration_s: f64,
    escalation_window_s: f64,
) -> PoiseCycleReport {
    let b_hit = per_hit_buildup_pct.max(0.0);
    if b_hit <= 1e-9 || hit_rate <= 1e-9 {
        return PoiseCycleReport {
            per_hit_buildup_pct: b_hit,
            base_duration_s: proc_duration_s,
            escalation_window_s,
            first_proc_hits: None,
            first_proc_time_s: None,
            repeat_cycle_time_s: None,
            steady_state_uptime: 0.0,
        };
    }

    let dt = 1.0 / hit_rate;
    let decay_between = 5.0 * (dt - 8.0).max(0.0);
    let net_per_hit = b_hit - decay_between;
    if net_per_hit <= 1e-9 {
        return PoiseCycleReport {
            per_hit_buildup_pct: b_hit,
            base_duration_s: proc_duration_s,
            escalation_window_s,
            first_proc_hits: None,
            first_proc_time_s: None,
            repeat_cycle_time_s: None,
            steady_state_uptime: 0.0,
        };
    }

    let n1 = (100.0 / net_per_hit).ceil().clamp(1.0, 1_000_000.0) as u32;
    let t1 = f64::from(n1) / hit_rate;

    // During `escalation_window_s`, threshold is +500% (6x) -> effective buildup per hit = net_per_hit / 6
    let hits_in_esc = (hit_rate * escalation_window_s).floor().max(0.0);
    let p_esc = (hits_in_esc * (net_per_hit / 6.0)).min(100.0);
    let t_repeat = if p_esc >= 100.0 {
        (600.0 / net_per_hit).ceil() / hit_rate
    } else {
        let rem_hits = ((100.0 - p_esc) / net_per_hit).ceil().max(1.0);
        escalation_window_s + rem_hits / hit_rate
    };
    let uptime = (proc_duration_s / (proc_duration_s + t_repeat)).clamp(0.0, 1.0);

    PoiseCycleReport {
        per_hit_buildup_pct: b_hit,
        base_duration_s: proc_duration_s,
        escalation_window_s,
        first_proc_hits: Some(n1),
        first_proc_time_s: Some(t1),
        repeat_cycle_time_s: Some(t_repeat),
        steady_state_uptime: uptime,
    }
}

/// Complete Hit Geometry & True Ailment Buildup report (`CAP-08 §6.11`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeometryAilmentsReport {
    pub scenario: TargetScenario,
    pub geometry: HitGeometry,
    pub hits_per_use_single_boss: f64,
    pub hits_per_use_pack_clear: f64,
    pub hits_per_use_scenario: f64,
    pub base_combined_dps: f64,
    pub single_boss_dps: f64,
    pub pack_clear_dps: f64,
    pub scenario_dps: f64,
    pub flammability: FlammabilityReport,
    pub light_stun: LightStunReport,
    pub freeze_cycle: PoiseCycleReport,
    pub electrocute_cycle: PoiseCycleReport,
    pub pin_cycle: PoiseCycleReport,
    pub heavy_stun_cycle: PoiseCycleReport,
    pub applied_chill_slow_pct: f64,
    pub shock_magnitude_pct: f64,
    pub shock_steady_uptime: f64,
    pub poison_time_to_max_stacks_s: Option<f64>,
    pub bleed_time_to_strip_es_s: Option<f64>,
}

/// Evaluate `HitGeometry`, scenario DPS scaling, cumulative Flammability, Light Stun, Poise
/// escalation cycles, Chill/Shock/Poison, and Bleed `TimeToStripES` for a [`Phase2Evaluation`].
pub fn evaluate_geometry_and_ailments(
    eval: &Phase2Evaluation,
    doc: &BuildDoc,
    game: &GameData,
    scenario: TargetScenario,
    geometry_override: Option<HitGeometry>,
) -> GeometryAilmentsReport {
    let g = |k: &str| eval.output(k).unwrap_or(0.0);
    let geom = geometry_override.unwrap_or_else(|| HitGeometry::from_eval(eval, doc));

    let hits_st = effective_hits_per_use(TargetScenario::single_boss(), &geom);
    let hits_pack = effective_hits_per_use(TargetScenario::pack_clear(12), &geom);
    let hits_scen = effective_hits_per_use(scenario, &geom);

    let base_hit_dps = g("TotalDPS").max(0.0);
    let base_dot_dps = g("TotalDotDPS").max(0.0);
    let base_combined = g("CombinedDPS").max(base_hit_dps + base_dot_dps);

    let single_boss_dps = base_hit_dps * hits_st + base_dot_dps;
    let pack_clear_dps = base_hit_dps * hits_pack + base_dot_dps;
    let scenario_dps = base_hit_dps * hits_scen + base_dot_dps;

    let speed = g("Speed").max(0.0);
    let hit_chance = (g("HitChance") / 100.0).clamp(0.0, 1.0);
    let base_hit_rate = eval.output("HitSpeed").unwrap_or(speed) * if hit_chance > 0.0 { hit_chance } else { 1.0 };
    let eff_hit_rate = base_hit_rate * hits_st.max(1.0);

    let enemy_level = eval.config.enemy_level.max(1.0);
    let ailment_thresh = eval
        .output("EnemyAilmentThreshold")
        .filter(|v| *v > 0.0)
        .unwrap_or_else(|| CombatData::at(&game.combat.monster_ailment_threshold, enemy_level).max(100.0));
    let poise_thresh = CombatData::at(&game.combat.monster_poise_threshold, enemy_level).max(100.0);

    // 1. Cumulative Flammability (8s window)
    let ignite_chance_single = g("IgniteChance").max(0.0);
    let ignite_dur = eval.output("IgniteDuration").filter(|v| *v > 0.0).unwrap_or_else(|| game.misc("IgniteDurationBase"));
    let flammability = evaluate_flammability(
        ignite_chance_single,
        eff_hit_rate,
        ignite_dur,
        8.0,
        30.0,
        0.0,
        0.0,
    );

    // 2. PoE2 Light Stun (`min 15%`, `ratioScale 58`, `+50%` melee / `+50%` phys)
    let hit_avg = g("AverageHit").max(g("AverageDamage")).max(0.0);
    let phys_avg = g("PhysicalAverage").max(0.0);
    let is_melee = eval
        .main_skill
        .as_ref()
        .is_some_and(|m| m.skill_flags.contains("melee"));
    let is_physical = hit_avg > 0.0 && phys_avg >= hit_avg * 0.5;
    let stun_thresh_mod = eval.output("EnemyStunThresholdMod").filter(|v| *v > 0.0).unwrap_or(1.0);
    let light_stun = evaluate_light_stun(
        hit_avg,
        poise_thresh * stun_thresh_mod,
        is_melee,
        is_physical,
        1.0,
    );

    // 3. Poise Escalation Cycles (Freeze 4s/14s, Electrocute 5s/15s, Pin 3s/13s, Heavy Stun 3s/16.5s)
    let freeze_dur = 4.0 * eval.output("FreezeDurationMod").filter(|v| *v > 0.0).unwrap_or(1.0);
    let elec_dur = 5.0 * eval.output("ElectrocuteDurationMod").filter(|v| *v > 0.0).unwrap_or(1.0);
    let pin_dur = 3.0 * eval.output("PinDurationMod").filter(|v| *v > 0.0).unwrap_or(1.0);
    let stun_dur = 3.0;

    let freeze_b = g("FreezeBuildupAvg").max(0.0);
    let elec_b = g("ElectrocuteBuildupAvg").max(0.0);
    let pin_b = g("PinBuildupAvg").max(0.0);
    let heavy_stun_b = {
        let b = g("HeavyStunBuildupAvg").max(0.0);
        if b > 0.0 {
            b
        } else if hit_avg > 0.0 {
            let m_melee = if is_melee { 1.5 } else { 1.0 };
            let m_phys = if is_physical { 1.5 } else { 1.0 };
            (hit_avg * 0.58 * m_melee * m_phys / poise_thresh) * 100.0
        } else {
            0.0
        }
    };

    let freeze_cycle = evaluate_poise_cycle(freeze_b, eff_hit_rate, freeze_dur, 14.0);
    let electrocute_cycle = evaluate_poise_cycle(elec_b, eff_hit_rate, elec_dur, 15.0);
    let pin_cycle = evaluate_poise_cycle(pin_b, eff_hit_rate, pin_dur, 13.0);
    let heavy_stun_cycle = evaluate_poise_cycle(heavy_stun_b, eff_hit_rate, stun_dur, 16.5);

    // 4. Chill / Shock / Poison / Bleed TimeToStripES
    let cold_avg = g("ColdAverage").max(0.0);
    let chill_mag = eval.output("ChillEffectMod").filter(|v| *v > 0.0).unwrap_or(1.0);
    let applied_chill_slow_pct = ((100.0 * cold_avg / ailment_thresh) * chill_mag).clamp(0.0, 50.0);

    let shock_p = (g("ShockChance") / 100.0).clamp(0.0, 1.0);
    let shock_dur = eval.output("ShockDuration").filter(|v| *v > 0.0).unwrap_or(8.0);
    let shock_mag = eval
        .output("ShockEffect")
        .filter(|v| *v > 0.0)
        .unwrap_or(if shock_p > 0.0 { 20.0 } else { 0.0 });
    let shock_steady_uptime = if shock_p > 0.0 && eff_hit_rate > 0.0 {
        (1.0 - (1.0 - shock_p).powf(eff_hit_rate * shock_dur)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let poison_p = (g("PoisonChance") / 100.0).clamp(0.0, 1.0);
    let poison_max = eval.output("PoisonStacksMax").filter(|v| *v > 0.0).unwrap_or(1.0);
    let poison_time_to_max_stacks_s = if poison_p > 0.0 && eff_hit_rate > 0.0 {
        Some(poison_max / (eff_hit_rate * poison_p))
    } else {
        None
    };

    let boss_es = scenario.boss_es_pool();
    let bleed_time_to_strip_es_s = if g("BleedChance") <= 0.0 {
        None
    } else if boss_es <= 0.0 {
        Some(0.0)
    } else if single_boss_dps > 1e-6 {
        Some(boss_es / single_boss_dps)
    } else {
        None
    };

    GeometryAilmentsReport {
        scenario,
        geometry: geom,
        hits_per_use_single_boss: hits_st,
        hits_per_use_pack_clear: hits_pack,
        hits_per_use_scenario: hits_scen,
        base_combined_dps: base_combined,
        single_boss_dps,
        pack_clear_dps,
        scenario_dps,
        flammability,
        light_stun,
        freeze_cycle,
        electrocute_cycle,
        pin_cycle,
        heavy_stun_cycle,
        applied_chill_slow_pct,
        shock_magnitude_pct: shock_mag,
        shock_steady_uptime,
        poison_time_to_max_stacks_s,
        bleed_time_to_strip_es_s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_geometry_scales_multishot_split_chain_fork_payload_across_scenarios() {
        let geom = HitGeometry {
            proj_count: 3.0, // Multishot (+2 proj)
            split_count: 1.0,
            chain_count: 2.0,
            fork_count: 1.0,
            fork_dmg_mult: 0.70,
            terrain_ricochet_chance: 0.50,
            ..Default::default()
        };

        let st = effective_hits_per_use(TargetScenario::single_boss(), &geom);
        let adds = effective_hits_per_use(TargetScenario::boss_plus_adds(), &geom);
        let pack = effective_hits_per_use(TargetScenario::pack_clear(12), &geom);

        // SingleBoss NoPrimaryShotgun: 1 + 0.50 * 0.25 * 1 = 1.125 (no shotgunning!)
        assert!((st - 1.125).abs() < 1e-6);
        // BossPlusAdds: bounces off adds increase effective hits over isolated boss
        assert!(adds > st);
        // PackClear(12): 3 * (1 + 1 + 1.4 + 2) = 16.2 capped at 12 targets!
        assert!((pack - 12.0).abs() < 1e-6);

        // SecondaryAoEOverlap + Payload (Grenades): shotguns on SingleBoss AND doubles 50% -> 1.5x!
        let grenade = HitGeometry {
            shotgun_mode: ShotgunMode::SecondaryAoEOverlap {
                base_spread_m: 2.0,
                max_overlap_cap: 5,
            },
            proj_count: 3.0,
            aoe_radius_m: 1.5,
            payload_double_chance: 0.50,
            ..Default::default()
        };
        let g_st = effective_hits_per_use(TargetScenario::single_boss(), &grenade);
        // (1.5 + 1.2)/2.0 = 1.35 -> p_ov = 1.0 -> 3.0 * 1.5 = 4.5 hits/use!
        assert!((g_st - 4.5).abs() < 1e-6);
    }

    #[test]
    fn cumulative_flammability_distinguishes_slow_slam_vs_fast_multi_hit() {
        // Slow slam: 10% per hit @ 0.8 APS -> 6 hits in 8s -> F_ss = 60%, E[N_ign] ~ 4.16 -> ~5.20s
        let slow = evaluate_flammability(10.0, 0.8, 4.0, 8.0, 30.0, 0.0, 0.0);
        assert!((slow.steady_state_flammability_pct - 60.0).abs() < 1e-6);
        let t_slow = slow.time_to_ignite_s.unwrap();
        assert!(t_slow > 4.5 && t_slow < 6.0, "expected ~5.2s, got {t_slow}");

        // Fast multi-hit: 5% per hit @ 6.0 APS -> 48 hits in 8s -> F_ss = 100%, fast ignite!
        let fast = evaluate_flammability(5.0, 6.0, 4.0, 8.0, 30.0, 0.0, 0.0);
        assert!((fast.steady_state_flammability_pct - 100.0).abs() < 1e-6);
        assert!(fast.time_to_ignite_s.unwrap() < 1.5);
        assert!(fast.fight_window_ignite_uptime > slow.fight_window_ignite_uptime);

        // Non-hit 50% trigger threshold: 25%/s * 0.8 = 20%/s -> 2.5s
        let nh = evaluate_flammability(0.0, 0.0, 4.0, 8.0, 30.0, 0.0, 25.0);
        assert!((nh.nonhit_ignite_time_s.unwrap() - 2.5).abs() < 1e-6);
    }

    #[test]
    fn light_stun_threshold_and_poise_escalation_cycles_match_client_constants() {
        // Below 15% raw -> clamped to 0%
        let low = evaluate_light_stun(100.0, 1000.0, false, false, 1.0);
        assert_eq!(low.effective_chance_pct, 0.0);

        // Melee + Physical: +50% * +50% = 2.25x -> 100*2.25/1000 * 58 = 13.05% (<15% -> 0%);
        // at 200 hit -> 26.1% effective!
        let hi = evaluate_light_stun(200.0, 1000.0, true, true, 1.0);
        assert!((hi.effective_chance_pct - 26.1).abs() < 1e-6);

        // Freeze escalation: 25% per hit @ 2.0 APS -> first proc = 4 hits = 2.0s;
        // during 14s escalation: 28 hits * (25/6)% = 116.67% >= 100% -> 24 hits / 2.0 = 12.0s repeat!
        let frz = evaluate_poise_cycle(25.0, 2.0, 4.0, 14.0);
        assert_eq!(frz.first_proc_hits, Some(4));
        assert!((frz.first_proc_time_s.unwrap() - 2.0).abs() < 1e-6);
        assert!((frz.repeat_cycle_time_s.unwrap() - 12.0).abs() < 1e-6);
        assert!((frz.steady_state_uptime - 0.25).abs() < 1e-6);
    }
}
