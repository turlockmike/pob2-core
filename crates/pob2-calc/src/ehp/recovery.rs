//! Hit-count survival simulation (`number_of_hits_to_die`), recoup, life-loss-over-time, PvP scaling, and build/enemy degens.

use pob2_data::Diagnostic;
use pob2_model::ConfigValue;
use pob2_mods::ModKind;

use super::mitigation::{action_speed_of, enemy_damage_placeholder, enemy_input, HitMitigationState};
use super::pools::{reduce_pools_by_damage, PoolCtx, PoolLayerState};
use super::{is_ele, tonum, EhpResult, Misc, CHAOS, FIRE, PHYSICAL};
use crate::config::ConfigContext;
use crate::perform::Env;
use crate::stat_keys::with_concat;
use crate::CAP08;

const DMG_AVOID: [&str; 5] = ["AvoidPhysicalDamageChance", "AvoidLightningDamageChance", "AvoidColdDamageChance", "AvoidFireDamageChance", "AvoidChaosDamageChance"];
const DMG_RECOUPABLE: [&str; 5] = ["PhysicalRecoupableDamageTaken", "LightningRecoupableDamageTaken", "ColdRecoupableDamageTaken", "FireRecoupableDamageTaken", "ChaosRecoupableDamageTaken"];
const DMG_DEGEN: [&str; 5] = ["PhysicalDegen", "LightningDegen", "ColdDegen", "FireDegen", "ChaosDegen"];
const DMG_BUILD_DEGEN: [&str; 5] = ["PhysicalBuildDegen", "LightningBuildDegen", "ColdBuildDegen", "FireBuildDegen", "ChaosBuildDegen"];
const DMG_ENEMY_DEGEN: [&str; 5] = ["PhysicalEnemyDegen", "LightningEnemyDegen", "ColdEnemyDegen", "FireEnemyDegen", "ChaosEnemyDegen"];
const DMG_ENEMY_DMG_VAR: [&str; 5] = ["enemyPhysicalDamage", "enemyLightningDamage", "enemyColdDamage", "enemyFireDamage", "enemyChaosDamage"];
const DMG_TAKEN_DAMAGE: [&str; 5] = ["PhysicalTakenDamage", "LightningTakenDamage", "ColdTakenDamage", "FireTakenDamage", "ChaosTakenDamage"];
const DMG_MOM: [&str; 5] = ["PhysicalMindOverMatter", "LightningMindOverMatter", "ColdMindOverMatter", "FireMindOverMatter", "ChaosMindOverMatter"];
const DMG_ES_BYPASS: [&str; 5] = ["PhysicalEnergyShieldBypass", "LightningEnergyShieldBypass", "ColdEnergyShieldBypass", "FireEnergyShieldBypass", "ChaosEnergyShieldBypass"];

const RECOUP_TYPES: [&str; 3] = ["Life", "Mana", "EnergyShield"];
const RECOUP_4S: [&str; 3] = ["4SecondLifeRecoup", "4SecondManaRecoup", "4SecondEnergyShieldRecoup"];
const RECOUP_BASE: [&str; 3] = ["LifeRecoup", "ManaRecoup", "EnergyShieldRecoup"];
const RECOUP_ELE: [&str; 3] = ["ElementalLifeRecoup", "ElementalManaRecoup", "ElementalEnergyShieldRecoup"];
const RECOUP_DMG: [[&str; 5]; 3] = [
    ["PhysicalLifeRecoup", "LightningLifeRecoup", "ColdLifeRecoup", "FireLifeRecoup", "ChaosLifeRecoup"],
    ["PhysicalManaRecoup", "LightningManaRecoup", "ColdManaRecoup", "FireManaRecoup", "ChaosManaRecoup"],
    ["PhysicalEnergyShieldRecoup", "LightningEnergyShieldRecoup", "ColdEnergyShieldRecoup", "FireEnergyShieldRecoup", "ChaosEnergyShieldRecoup"],
];
const RECOUP_TOTAL: [&str; 3] = ["TotalLifeRecoupRecovery", "TotalManaRecoupRecovery", "TotalEnergyShieldRecoupRecovery"];
const RECOUP_PSEUDO: [&str; 3] = ["PhysicalDamageMitigatedLifePseudoRecoup", "PhysicalDamageMitigatedManaPseudoRecoup", "PhysicalDamageMitigatedEnergyShieldPseudoRecoup"];
const RECOUP_PSEUDO_DUR: [&str; 3] = ["PhysicalDamageMitigatedLifePseudoRecoupDuration", "PhysicalDamageMitigatedManaPseudoRecoupDuration", "PhysicalDamageMitigatedEnergyShieldPseudoRecoupDuration"];
const RECOUP_UNAFFECTED: [&str; 3] = ["UnaffectedByLifeRegen", "UnaffectedByManaRegen", "UnaffectedByEnergyShieldRegen"];
const RECOUP_NO_REGEN: [&str; 3] = ["NoLifeRegen", "NoManaRegen", "NoEnergyShieldRegen"];
const RECOUP_CANNOT_GAIN: [&str; 3] = ["CannotGainLife", "CannotGainMana", "CannotGainEnergyShield"];
const RECOUP_RATE_MOD: [&str; 3] = ["LifeRecoveryRateMod", "ManaRecoveryRateMod", "EnergyShieldRecoveryRateMod"];
const RECOUP_TOTAL_PSEUDO: [&str; 3] = ["TotalLifePseudoRecoup", "TotalManaPseudoRecoup", "TotalEnergyShieldPseudoRecoup"];
const RECOUP_MAX: [&str; 3] = ["LifeRecoupRecoveryMax", "ManaRecoupRecoveryMax", "EnergyShieldRecoupRecoveryMax"];
const RECOUP_AVG: [&str; 3] = ["LifeRecoupRecoveryAvg", "ManaRecoupRecoveryAvg", "EnergyShieldRecoupRecoveryAvg"];

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GainWhenHit {
    pub life: f64,
    pub mana: f64,
    pub energy_shield: f64,
    pub ward: f64,
    /// Defiance of Destiny: percent of missing Life recovered before each hit lands (`0..=100`).
    pub missing_life_before_hit_pct: f64,
}

/// The `DamageIn` table of `numberOfHitsToDie`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DamageIn {
    pub damage: [f64; 5],
    pub cycles: f64,
    pub iterations: u32,
    pub track_recoupable: bool,
    pub track_life_loss: bool,
    pub limit_speedup: bool,
    pub gain: Option<GainWhenHit>,
    pub cycles_ran: bool,
}

impl DamageIn {
    /// A fresh top-level damage table (`cycles = 1`, `iterations = 0`).
    pub fn new(damage: [f64; 5]) -> DamageIn {
        DamageIn { damage, cycles: 1.0, ..Default::default() }
    }
}

/// Side effects of `numberOfHitsToDie` on `actor.output` (recoupable damage, life loss lost over
/// time) and whether the iteration cap stopped a calculation with the actor still alive.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HitsTracking {
    pub recoupable: [f64; 5],
    pub life_loss_lost_over_time: f64,
    pub life_below_half_loss_lost_over_time: f64,
    pub iteration_limit_hit: bool,
}

/// `numberOfHitsToDie(output, actor, DamageIn)`: hits of `din.damage` until life reaches 0,
/// accelerated by a recursive pass at `ehpCalcSpeedUp` (4 with `LimitEHPSpeedup`) times the
/// damage, capped at `ehpCalcMaxIterationsToCalc` iterations shared across the recursion;
/// `INFINITY` once a surviving hit reaches `ehpCalcMaxDamage`.
pub fn number_of_hits_to_die(ctx: &PoolCtx, din: &mut DamageIn, misc_speed_up: f64, max_damage: f64, max_iterations: u32, track: &mut HitsTracking) -> f64 {
    let mut num_hits: f64 = din.damage.iter().sum();
    if num_hits == 0.0 {
        return f64::INFINITY;
    }
    num_hits = 0.0;
    // PoB2 (`CalcDefence.lua` numberOfHitsToDie, inherited from PoE1 breaking Ward) zeroes Ward
    // for the accelerated multi-hit passes (`DamageIn.cycles > 1`). PoE2 Runic Ward never
    // breaks on hit: it stays a pool consumed by damage in every pass. Registered divergence
    // `oracle_bug.runic_ward_multihit` (docs/divergences.json); continuous 5%/s Ward regen is
    // Phase 10 (CAP-08 §6.11 survival matrix).
    let mut pools = ctx.fresh_pools();
    if din.cycles == 1.0 {
        // TrackRecoupable / TrackLifeLossOverTime keep their values.
    } else {
        din.track_recoupable = false;
        din.track_life_loss = false;
    }
    let mut vaal_hits_left = if din.cycles > 1.0 { 0.0 } else { ctx.vaal_arctic_life };
    let mut iteration_multiplier = 1.0;
    let mut damage_total = 0.0;
    while pools.life > 0.0 && din.iterations < max_iterations {
        din.iterations += 1;
        damage_total = 0.0;
        let vaal_mult = if vaal_hits_left > 0.0 { 1.0 - ctx.vaal_arctic_mitigation * f64::min(vaal_hits_left / iteration_multiplier, 1.0) } else { 1.0 };
        vaal_hits_left -= iteration_multiplier;
        let mut damage: [Option<f64>; 5] = [None; 5];
        for (slot, &d) in damage.iter_mut().zip(din.damage.iter()) {
            *slot = (d > 0.0).then_some(d * iteration_multiplier * vaal_mult);
            damage_total += d;
        }
        if let Some(g) = din.gain {
            if g.missing_life_before_hit_pct > 0.0 && pools.life > 0.0 {
                let p = (g.missing_life_before_hit_pct / 100.0).clamp(0.0, 1.0);
                let gm = iteration_multiplier * din.cycles;
                let missing = f64::max(0.0, ctx.life_recoverable - pools.life);
                if gm <= 1.0 {
                    // Single hit: exact pre-hit recovery of `p * missing` before damage is applied.
                    pools.life = f64::min(pools.life + missing * p, ctx.life_recoverable);
                } else {
                    // Accelerated k-hit step: exact geometric recurrence for `k = gm` identical hits
                    // of `d_one = (damage_total * iteration_multiplier * vaal_mult) / gm` with pre-hit
                    // missing-life recovery fraction `p`, yielding `L_k` after subtracting `k * d_one`.
                    let d_one = (damage_total * iteration_multiplier * vaal_mult) / gm;
                    let decay = libm::pow(1.0 - p, gm);
                    let recovered = missing * (1.0 - decay) + d_one * (gm - (1.0 - decay) / p);
                    pools.life = f64::min(pools.life + f64::max(0.0, recovered), gm * ctx.life_recoverable);
                }
            }
            if iteration_multiplier > 1.0 || din.cycles > 1.0 {
                let gm = iteration_multiplier * din.cycles;
                pools.life = f64::min(pools.life + g.life * (gm - 1.0), gm * ctx.life_recoverable);
                pools.mana = f64::min(pools.mana + g.mana * (gm - 1.0), gm * ctx.mana_unreserved);
                pools.energy_shield = f64::min(pools.energy_shield + g.energy_shield * (gm - 1.0), gm * ctx.es_recovery_cap);
                pools.ward = f64::min(pools.ward + g.ward * (gm - 1.0), gm * ctx.ward);
            }
        }
        pools = reduce_pools_by_damage(ctx, Some(pools), &damage);
        if pools.life > 0.0 && damage_total >= max_damage {
            return f64::INFINITY;
        }
        if let Some(g) = din.gain {
            if pools.life > 0.0 {
                pools.life = f64::min(pools.life + g.life, ctx.life_recoverable);
                pools.mana = f64::min(pools.mana + g.mana, ctx.mana_unreserved);
                pools.energy_shield = f64::min(pools.energy_shield + g.energy_shield, ctx.es_recovery_cap);
                pools.ward = f64::min(pools.ward + g.ward, ctx.ward);
            }
        }
        iteration_multiplier = 1.0;
        let speed_up = if din.limit_speedup { 4.0 } else { misc_speed_up };
        if !din.cycles_ran && pools.life > 0.0 && din.iterations < max_iterations {
            let mut sub = DamageIn {
                damage: din.damage.map(|d| d * speed_up),
                cycles: din.cycles * speed_up,
                iterations: din.iterations,
                track_recoupable: false,
                track_life_loss: false,
                limit_speedup: din.limit_speedup,
                gain: din.gain,
                cycles_ran: false,
            };
            iteration_multiplier = f64::max((number_of_hits_to_die(ctx, &mut sub, misc_speed_up, max_damage, max_iterations, track) - 1.0) * speed_up - 1.0, 1.0);
            if iteration_multiplier == f64::INFINITY {
                return f64::INFINITY;
            }
            din.iterations = sub.iterations;
            din.cycles_ran = true;
        }
        num_hits += iteration_multiplier;
    }
    if pools.life > 0.0 && din.iterations >= max_iterations {
        track.iteration_limit_hit = true;
    }
    if din.track_recoupable {
        for i in 0..5 {
            track.recoupable[i] += pools.recoupable[i];
        }
    }
    if din.track_life_loss {
        track.life_loss_lost_over_time += pools.life_loss_lost_over_time;
        track.life_below_half_loss_lost_over_time += pools.life_below_half_loss_lost_over_time;
    }
    if pools.life == 0.0 && din.cycles == 1.0 {
        num_hits -= pools.overkill / damage_total;
    }
    let damage_total: f64 = din.damage.iter().map(|d| d * num_hits).sum();
    if pools.life >= 0.0 && damage_total >= max_damage {
        return f64::INFINITY;
    }
    if num_hits.is_nan() {
        return 0.0;
    }
    f64::max(num_hits, 0.0)
}

/// Damaging-hit simulation, Total EHP, survival time, recoup, life loss over time, and PvP scaling.
#[allow(clippy::too_many_arguments, clippy::manual_clamp)]
pub(super) fn compute_ehp_and_recoup(
    env: &mut Env<'_>,
    config: &ConfigContext,
    misc: &Misc,
    ctx: &PoolCtx,
    hit: &HitMitigationState,
    cat: &str,
    dot: bool,
    specific_avoid: bool,
    res: &mut EhpResult,
) {
    let gm = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let o = |env: &Env<'_>, k: &str| env.output.num(k);
    let taken_hit = hit.taken_hit;
    let total_enemy_damage_in = hit.total_enemy_damage_in;

    let mut track = HitsTracking::default();
    if !dot {
        {
            let mut din = DamageIn::new(taken_hit);
            din.limit_speedup = o(env, "preventedLifeLossTotal") > 0.0;
            let n = number_of_hits_to_die(ctx, &mut din, misc.speed_up, misc.max_damage, misc.max_iterations, &mut track);
            env.out("NumberOfDamagingHits", n);
        }
        {
            let mut block = o(env, "EffectiveBlockChance") / 100.0;
            if cat != "Melee" && cat != "Untyped" {
                block = with_concat(&["Effective", cat, "BlockChance"], |k| o(env, k)) / 100.0;
            }
            let block_effect = 1.0 - block * o(env, "BlockEffect") / 100.0;
            let mut suppress_chance = 0.0;
            let mut suppression_effect = 1.0;
            let mut extra_avoid = 0.0;
            let mut average_avoid = 0.0;
            let disable_gain = matches!(config.input.get("DisableEHPGainOnBlock"), Some(ConfigValue::Bool(true)));
            let mut gain = GainWhenHit::default();
            if !disable_gain {
                gain.life = o(env, "LifeOnBlock") * block;
                gain.mana = o(env, "ManaOnBlock") * block;
                gain.energy_shield = o(env, "EnergyShieldOnBlock") * block;
                gain.ward = o(env, "WardOnBlock") * block;
                if cat == "Spell" || cat == "SpellProjectile" {
                    gain.energy_shield += o(env, "EnergyShieldOnSpellBlock") * block;
                } else if cat == "Average" {
                    gain.energy_shield += o(env, "EnergyShieldOnSpellBlock") / 2.0 * block;
                }
            }
            if matches!(cat, "Spell" | "SpellProjectile" | "Average") {
                suppress_chance = o(env, "EffectiveSpellSuppressionChance") / 100.0;
            }
            if suppress_chance < 1.0 {
                if cat == "Average" {
                    suppress_chance /= 2.0;
                }
                gain.energy_shield += o(env, "EnergyShieldOnSuppress") * suppress_chance;
                gain.life += o(env, "LifeOnSuppress") * suppress_chance;
                suppression_effect = 1.0 - suppress_chance * o(env, "SpellSuppressionEffect") / 100.0;
            } else {
                let h = if cat == "Average" { 0.5 } else { 1.0 };
                gain.energy_shield += o(env, "EnergyShieldOnSuppress") * h;
                gain.life += o(env, "LifeOnSuppress") * h;
            }
            let deflect = o(env, "DeflectChance");
            let deflect_multi = if deflect < 100.0 { 1.0 - deflect * o(env, "DeflectEffect") / 10000.0 } else { 1.0 };
            if cat == "Projectile" || cat == "SpellProjectile" {
                extra_avoid += o(env, "AvoidProjectilesChance");
            } else if cat == "Average" {
                extra_avoid += o(env, "AvoidProjectilesChance") / 2.0;
            }
            let missing_life_before_hit_pct = if env.flag(&["CannotRecoverLifeOutsideLeech"]) {
                0.0
            } else {
                env.sum(ModKind::Base, &["MissingLifePercentRecoveredBeforeHit"]).clamp(0.0, 100.0)
            };
            gain.missing_life_before_hit_pct = missing_life_before_hit_pct;
            let gain_when_hit = if !disable_gain {
                gain.life != 0.0 || gain.mana != 0.0 || gain.energy_shield != 0.0 || gain.ward != 0.0 || gain.missing_life_before_hit_pct > 0.0
            } else if gain.missing_life_before_hit_pct > 0.0 {
                gain = GainWhenHit { missing_life_before_hit_pct, ..Default::default() };
                true
            } else {
                gain = GainWhenHit::default();
                false
            };
            let avoid_cap = gm(env, "AvoidChanceCap", 75.0);
            let mut damage = [0.0f64; 5];
            for i in 0..5 {
                let mut avoid = 0.0;
                if specific_avoid {
                    avoid = f64::min(o(env, DMG_AVOID[i]) + extra_avoid, avoid_cap);
                    let worst_of = env.unlucky_worst_of;
                    if worst_of > 1.0 {
                        avoid = avoid / 100.0 * avoid;
                        if worst_of == 4.0 {
                            avoid = avoid / 100.0 * avoid;
                        }
                    }
                    average_avoid += avoid;
                }
                damage[i] = taken_hit[i] * (block_effect * suppression_effect * deflect_multi * (1.0 - avoid / 100.0));
            }
            let mut din = DamageIn::new(damage);
            if o(env, "anyRecoup") > 0.0 {
                din.track_recoupable = true;
            }
            if o(env, "preventedLifeLossTotal") > 0.0 {
                din.track_life_loss = true;
            }
            din.gain = gain_when_hit.then_some(gain);
            din.limit_speedup = din.track_recoupable || din.track_life_loss || gain_when_hit;
            average_avoid /= 5.0;
            let damage_chance = 100.0 * (block_effect * suppression_effect * deflect_multi * (1.0 - average_avoid / 100.0));
            env.out("ConfiguredDamageChance", damage_chance);
            let mitigated = if damage_chance != 100.0 || din.track_recoupable || din.track_life_loss || gain_when_hit {
                let tracked = (din.track_recoupable, din.track_life_loss);
                let mut t2 = HitsTracking::default();
                let n = number_of_hits_to_die(ctx, &mut din, misc.speed_up, misc.max_damage, misc.max_iterations, &mut t2);
                track.iteration_limit_hit |= t2.iteration_limit_hit;
                if tracked.0 {
                    for (&key, &val) in DMG_RECOUPABLE.iter().zip(t2.recoupable.iter()) {
                        env.out(key, val);
                    }
                }
                if tracked.1 {
                    env.out("LifeLossLostOverTime", t2.life_loss_lost_over_time);
                    env.out("LifeBelowHalfLossLostOverTime", t2.life_below_half_loss_lost_over_time);
                }
                n
            } else {
                o(env, "NumberOfDamagingHits")
            };
            env.out("NumberOfMitigatedDamagingHits", mitigated);
        }
        let total_hits = o(env, "NumberOfMitigatedDamagingHits") / (1.0 - o(env, "ConfiguredNotHitChance") / 100.0);
        env.out("TotalNumberOfHits", total_hits);
        env.out("TotalEHP", total_hits * total_enemy_damage_in);
        let qe = env.qe();
        let speed = tonum(config.input.get("enemySpeed")).or_else(|| enemy_damage_placeholder(env, config, "enemySpeed")).unwrap_or(700.0);
        let mut skill_time = speed / (1.0 + env.enemy.sum(ModKind::Inc, &qe, &["Speed"]) / 100.0);
        let enemy_action_speed = action_speed_of(&env.enemy, &qe, env.game.misc("TemporalChainsEffectCap"));
        skill_time = skill_time / 1000.0 / enemy_action_speed;
        env.out("enemySkillTime", skill_time);
        env.out("EHPSurvivalTime", total_hits * skill_time);
    }
    if track.iteration_limit_hit {
        res.iteration_limit_hit = true;
        env.diagnostics.push(Diagnostic::warning(
            "calc.ehp_iteration_limit",
            CAP08,
            "TotalEHP",
            format!("numberOfHitsToDie reached {} iterations with the actor alive; the hit count is a lower bound", misc.max_iterations),
        ));
    }

    // Recoup.
    if o(env, "anyRecoup") > 0.0 && !dot {
        recoup(env, res);
    }
    if o(env, "preventedLifeLossTotal") > 0.0 && env.output.get("LifeLossLostOverTime").is_some() && env.output.get("LifeBelowHalfLossLostOverTime").is_some() {
        let below = env.sum(ModKind::Base, &["LifeLossBelowHalfLost"]) / 100.0;
        let lost = env.sum(ModKind::Base, &["LifeLossLost"]) / 100.0;
        let total = o(env, "LifeLossLostOverTime") * lost + o(env, "LifeBelowHalfLossLostOverTime") * below;
        env.out("LifeLossLostMax", total / 4.0);
        env.out("LifeLossLostAvg", total / (o(env, "EHPSurvivalTime") + 4.0));
    }
    if o(env, "LifeRecoupRecoveryAvg") > 0.0 || o(env, "preventedLifeLossTotal") > 0.0 {
        let max = o(env, "LifeRecoupRecoveryMax") - o(env, "LifeLossLostMax");
        let avg = o(env, "LifeRecoupRecoveryAvg") - o(env, "LifeLossLostAvg");
        env.out("netLifeRecoupAndLossLostOverTimeMax", max);
        env.out("netLifeRecoupAndLossLostOverTimeAvg", avg);
    }
    if matches!(config.input.get("PvpScaling"), Some(ConfigValue::Bool(true))) {
        let t = o(env, "enemySkillTime");
        let mult = tonum(config.input.get("enemyMultiplierPvpDamage")).unwrap_or(100.0) / 100.0;
        let (ne1, ne2, e1, e2) = (gm(env, "PvpNonElemental1", 0.0), gm(env, "PvpNonElemental2", 1.0), gm(env, "PvpElemental1", 0.0), gm(env, "PvpElemental2", 1.0));
        let tth = o(env, "totalTakenHit");
        let pct_ne = (o(env, "PhysicalTakenHit") + o(env, "ChaosTakenHit")) / tth;
        let pct_e = 1.0 - pct_ne;
        let portion_ne = (tth / t / ne2).powf(ne1) * t * ne2 * pct_ne;
        let portion_e = (tth / t / e2).powf(e1) * t * e2 * pct_e;
        env.out("PvPTotalTakenHit", (portion_ne + portion_e) * mult);
    }
}

/// Build self-degens, net regen, and enemy ailment/DoT degens.
pub(super) fn compute_degens(
    env: &mut Env<'_>,
    config: &ConfigContext,
    hit: &HitMitigationState,
    layers: &PoolLayerState,
    dot: bool,
) {
    let o = |env: &Env<'_>, k: &str| env.output.num(k);
    let dot_shift = hit.dot_shift;
    let taken_dot_mult = hit.taken_dot_mult;
    let shared_mom = layers.shared_mom;
    let es_protects_mana = layers.es_protects_mana;

    // Build degens.
    let mut total_degen = 0.0;
    let mut build_degen: [Option<f64>; 5] = [None; 5];
    for i in 0..5 {
        let base = env.sum(ModKind::Base, &[DMG_DEGEN[i]]);
        if base > 0.0 {
            for j in 0..5 {
                let convert = dot_shift[i][j];
                if convert > 0.0 {
                    let t = base * (convert / 100.0) * taken_dot_mult[j];
                    build_degen[j] = Some(build_degen[j].unwrap_or(0.0) + t);
                    total_degen += t;
                }
            }
        }
    }
    for (j, bd) in build_degen.iter().enumerate() {
        if let Some(v) = bd {
            env.out(DMG_BUILD_DEGEN[j], *v);
        }
    }
    if total_degen == 0.0 {
        env.output.remove("TotalBuildDegen");
    } else {
        env.out("TotalBuildDegen", total_degen);
        let (mut life_d, mut mana_d, mut es_d) = (0.0, 0.0, 0.0);
        let es_regen = o(env, "EnergyShieldRegenRecovery");
        for (j, bd) in build_degen.iter().enumerate() {
            let Some(bd) = bd else { continue };
            let from_mana = o(env, DMG_MOM[j]) + shared_mom;
            let bypass = o(env, DMG_ES_BYPASS[j]);
            if es_regen > 0.0 {
                if es_protects_mana {
                    life_d += bd * (1.0 - from_mana / 100.0);
                    es_d += bd * (1.0 - bypass / 100.0) * (from_mana / 100.0);
                } else {
                    life_d += bd * (bypass / 100.0) * (1.0 - from_mana / 100.0);
                    es_d += bd * (1.0 - bypass / 100.0);
                }
                mana_d += bd * (bypass / 100.0) * (from_mana / 100.0);
            } else {
                life_d += bd * (1.0 - from_mana / 100.0);
                mana_d += bd * (from_mana / 100.0);
            }
        }
        let nl = o(env, "LifeRegenRecovery") - life_d;
        let nm = o(env, "ManaRegenRecovery") - mana_d;
        let ne = es_regen - es_d;
        let nw = o(env, "WardRegenRecovery");
        env.out("NetLifeRegen", nl);
        env.out("NetManaRegen", nm);
        env.out("NetEnergyShieldRegen", ne);
        env.out("NetWardRegen", nw);
        env.out("TotalNetRegen", nl + nm + ne + nw);
    }

    enemy_degen(env, config, &EnemyDegenCtx { dot, total_build_degen: total_degen, build_degen, dot_shift, taken_dot_mult, shared_mom, es_protects_mana });
}

/// Inputs the enemy-ailment degen tail reuses from the estimation pass.
struct EnemyDegenCtx {
    dot: bool,
    total_build_degen: f64,
    build_degen: [Option<f64>; 5],
    dot_shift: [[f64; 5]; 5],
    taken_dot_mult: [f64; 5],
    shared_mom: f64,
    es_protects_mana: bool,
}

/// `output.Self<Ailment>Effect`, `<Ailment>AvoidChance` and `Self<Ailment>Duration`
/// (CalcDefence.lua 1999–2061) for Ignite (elemental) or Poison (non-elemental).
fn self_ailment_stats(env: &Env<'_>, ailment: &str) -> (f64, f64, f64) {
    let elemental = ailment != "Poison";
    let (immune_k, avoid_k, dur_k, exp_k, mag_k, self_cond_k, eff_k) = match ailment {
        "Ignite" => ("IgniteImmune", "AvoidIgnite", "SelfIgniteDuration", "SelfIgniteDebuffExpirationRate", "EnemyIgniteMagnitude", "Condition:IgniteedSelf", "SelfIgniteEffect"),
        _ => ("PoisonImmune", "AvoidPoison", "SelfPoisonDuration", "SelfPoisonDebuffExpirationRate", "EnemyPoisonMagnitude", "Condition:PoisonedSelf", "SelfPoisonEffect"),
    };
    let avoid = if elemental {
        let shock_all = env.flag(&["ShockAvoidAppliesToElementalAilments"]) && ailment != "Shock";
        if env.flag(&[immune_k, "ElementalAilmentImmune"]) {
            100.0
        } else {
            libm::floor(f64::min(env.sum(ModKind::Base, &[avoid_k, "AvoidAilments", "AvoidElementalAilments"]) + if shock_all { env.sum(ModKind::Base, &["AvoidShock"]) } else { 0.0 }, 100.0))
        }
    } else if env.flag(&[immune_k]) {
        100.0
    } else {
        libm::floor(f64::min(env.sum(ModKind::Base, &[avoid_k, "AvoidAilments"]), 100.0))
    };
    let expiration = env.sum(ModKind::Base, &["SelfDebuffExpirationRate"]);
    let duration = if elemental {
        let ignite_all = env.flag(&["IgniteDurationAppliesToElementalAilments"]) && ailment != "Ignite";
        let names = [dur_k, "SelfAilmentDuration", "SelfElementalAilmentDuration"];
        let more = env.more(&names) * if ignite_all { env.more(&["SelfIgniteDuration"]) } else { 1.0 };
        let inc = (100.0 + env.sum(ModKind::Inc, &names) + if ignite_all { env.sum(ModKind::Inc, &["SelfIgniteDuration"]) } else { 0.0 }) * 100.0;
        more * inc / (100.0 + expiration + env.sum(ModKind::Base, &[exp_k]))
    } else {
        let names = [dur_k, "SelfAilmentDuration"];
        let more = env.more(&names);
        let inc = (100.0 + env.sum(ModKind::Inc, &names)) * 100.0;
        inc * more / (100.0 + expiration + env.sum(ModKind::Base, &[exp_k]))
    };
    let mag_names = [mag_k, "AilmentMagnitude"];
    let magnitude = if env.flag(&[self_cond_k]) {
        env.calc_mod(&mag_names)
    } else {
        let qe = env.qe();
        (1.0 + env.enemy.sum(ModKind::Inc, &qe, &mag_names) / 100.0) * env.enemy.more(&qe, &mag_names)
    };
    let effect = env.calc_mod(&[eff_k]) * magnitude * 100.0;
    (effect, avoid, duration)
}

/// Enemy ailment / DoT degen and the comprehensive net regen (CalcDefence.lua 4025–4282):
/// `<Type>EnemyDegen`, `TotalDegen`, `ComprehensiveNet{Life,Mana,EnergyShield,Ward}Regen`
/// and `ComprehensiveTotalNetRegen`.
fn enemy_degen(env: &mut Env<'_>, config: &ConfigContext, c: &EnemyDegenCtx) {
    let o = |env: &Env<'_>, k: &str| env.output.num(k);
    let enemy_crit = o(env, "EnemyCritChance");
    let crit_ailment_effect = 1.0 + enemy_crit / 100.0 * 0.5 * (1.0 - o(env, "CritExtraDamageReduction") / 100.0);
    // Keeps ailments from showing when a low enemy crit chance is their only source.
    let crit_threshold = 10.1;
    let qe = env.qe();
    let enemy_bleed_chance = 0.0;
    let mut enemy_ignite_chance = 0.0;
    let (ignite_effect, ignite_avoid, ignite_duration) = self_ailment_stats(env, "Ignite");
    if ignite_effect != 0.0 && ignite_avoid < 100.0 && ignite_duration != 0.0 && !c.dot {
        enemy_ignite_chance = env.enemy.sum(ModKind::Base, &qe, &["IgniteChance", "ElementalAilmentChance", "AilmentChance"]);
        let crit_ailment_chance = if env.flag(&["CritsOnYouDontAlwaysApplyElementalAilments"]) {
            0.0
        } else if enemy_crit > crit_threshold || enemy_ignite_chance > 0.0 {
            enemy_crit
        } else {
            0.0
        };
        enemy_ignite_chance = (crit_ailment_chance + (1.0 - crit_ailment_chance / 100.0) * enemy_ignite_chance) * (1.0 - ignite_avoid / 100.0);
    }
    let mut enemy_poison_chance = 0.0;
    let (poison_effect, poison_avoid, poison_duration) = self_ailment_stats(env, "Poison");
    if poison_effect != 0.0 && poison_avoid < 100.0 && poison_duration != 0.0 && !c.dot {
        enemy_poison_chance = env.enemy.sum(ModKind::Base, &qe, &["PoisonChance"]) * (1.0 - poison_avoid / 100.0);
    }
    if !(c.dot || enemy_ignite_chance + enemy_poison_chance + enemy_bleed_chance > 0.0) {
        return;
    }
    let mut total = c.total_build_degen;
    let mut enemy_degen: [Option<f64>; 5] = [None; 5];
    let mut add = |from: usize, base: f64, enemy_degen: &mut [Option<f64>; 5]| {
        for (j, slot) in enemy_degen.iter_mut().enumerate() {
            let convert = c.dot_shift[from][j];
            if convert > 0.0 {
                let t = base * (convert / 100.0) * c.taken_dot_mult[j];
                *slot = Some(slot.unwrap_or(0.0) + t);
                total += t;
            }
        }
    };
    if c.dot {
        for (i, &var) in DMG_ENEMY_DMG_VAR.iter().enumerate() {
            let base = enemy_input(env, config, var).unwrap_or(0.0);
            if base > 0.0 {
                add(i, base, &mut enemy_degen);
            }
        }
    } else {
        struct EnemyAilmentSpec {
            pct_key: &'static str,
            damage_type: usize,
            self_effect: f64,
            sources: &'static [usize],
        }
        let all_ignites = env.enemy.flag(&qe, &["AllDamageIgnites"]);
        let mut ailments: [Option<EnemyAilmentSpec>; 3] = [None, None, None];
        let mut n_ail = 0;
        if enemy_bleed_chance > 0.0 {
            ailments[n_ail] = Some(EnemyAilmentSpec { pct_key: "BleedPercentBase", damage_type: PHYSICAL, self_effect: 0.0, sources: &[PHYSICAL] });
            n_ail += 1;
        }
        if enemy_ignite_chance > 0.0 {
            let srcs: &[usize] = if all_ignites { &[0, 1, 2, 3, 4] } else { &[FIRE] };
            ailments[n_ail] = Some(EnemyAilmentSpec { pct_key: "IgnitePercentBase", damage_type: FIRE, self_effect: ignite_effect, sources: srcs });
            n_ail += 1;
        }
        if enemy_poison_chance > 0.0 {
            ailments[n_ail] = Some(EnemyAilmentSpec { pct_key: "PoisonPercentBase", damage_type: CHAOS, self_effect: poison_effect, sources: &[PHYSICAL, CHAOS] });
            n_ail += 1;
        }
        let crit_effect = o(env, "EnemyCritEffect");
        for spec in ailments[..n_ail].iter().flatten() {
            let mut base: f64 = spec.sources.iter().map(|&s| o(env, DMG_TAKEN_DAMAGE[s])).sum();
            base = base * env.game.misc(spec.pct_key) * (crit_ailment_effect / crit_effect) * spec.self_effect / 100.0;
            if base > 0.0 {
                add(spec.damage_type, base, &mut enemy_degen);
            }
        }
    }
    for (j, ed) in enemy_degen.iter().enumerate() {
        if let Some(v) = ed {
            env.out(DMG_ENEMY_DEGEN[j], *v);
        }
    }
    if total == c.total_build_degen {
        env.output.remove("TotalDegen");
        return;
    }
    env.out("TotalDegen", total);
    let es_regen = o(env, "EnergyShieldRegenRecovery");
    let (mut life_d, mut mana_d, mut es_d) = (0.0, 0.0, 0.0);
    for j in 0..5 {
        let type_degen = c.build_degen[j].unwrap_or(0.0) + enemy_degen[j].unwrap_or(0.0);
        if type_degen == 0.0 {
            continue;
        }
        let from_mana = o(env, DMG_MOM[j]) + c.shared_mom;
        let bypass = o(env, DMG_ES_BYPASS[j]);
        if es_regen > 0.0 {
            if c.es_protects_mana {
                life_d += type_degen * (1.0 - from_mana / 100.0);
                es_d += type_degen * (1.0 - bypass / 100.0) * (from_mana / 100.0);
            } else {
                life_d += type_degen * (bypass / 100.0) * (1.0 - from_mana / 100.0);
                es_d += type_degen * (1.0 - bypass / 100.0);
            }
            mana_d += type_degen * (bypass / 100.0) * (from_mana / 100.0);
        } else {
            life_d += type_degen * (1.0 - from_mana / 100.0);
            mana_d += type_degen * (from_mana / 100.0);
        }
    }
    let nl = o(env, "LifeRegenRecovery") + o(env, "LifeRecoupRecoveryAvg") - life_d - o(env, "LifeLossLostAvg");
    let nm = o(env, "ManaRegenRecovery") + o(env, "ManaRecoupRecoveryAvg") - mana_d;
    let ne = es_regen + o(env, "EnergyShieldRecoupRecoveryAvg") - es_d;
    let nw = o(env, "WardRegenRecovery");
    env.out("ComprehensiveNetLifeRegen", nl);
    env.out("ComprehensiveNetManaRegen", nm);
    env.out("ComprehensiveNetWardRegen", nw);
    env.out("ComprehensiveNetEnergyShieldRegen", ne);
    env.out("ComprehensiveTotalNetRegen", nl + nm + nw + ne);
}

/// Recoup and pseudo recoup recovery over the survival time (CalcDefence.lua 3440–3510).
fn recoup(env: &mut Env<'_>, _res: &EhpResult) {
    let o = |env: &Env<'_>, k: &str| env.output.num(k);
    let mut total = 0.0;
    let mut total_ele = 0.0;
    let phys_mitigated = o(env, "NumberOfMitigatedDamagingHits") * (o(env, "PhysicalTakenDamage") - o(env, "PhysicalTakenHit"));
    for (i, &key) in DMG_RECOUPABLE.iter().enumerate() {
        let v = o(env, key);
        total += v;
        if is_ele(i) {
            total_ele += v;
        }
    }
    let mut extra: [Option<(f64, f64)>; 3] = [None; 3];
    let survival = o(env, "EHPSurvivalTime");
    for i in 0..3 {
        let base_time = if env.flag(&[RECOUP_4S[i]]) || env.flag(&["4SecondRecoup"]) { 4.0 } else { 8.0 };
        // Phase 11: "increased speed of Recoup effects" shortens the duration (mechanics::poe2_stats).
        let time = crate::mechanics::poe2_stats::recoup_time(base_time, crate::mechanics::poe2_stats::recoup_speed_inc(env));
        let mut rec = o(env, RECOUP_BASE[i]) / 100.0 * total;
        let ele = o(env, RECOUP_ELE[i]);
        if ele > 0.0 && total_ele > 0.0 {
            rec += ele / 100.0 * total_ele;
        }
        for d in 0..5 {
            let r = o(env, RECOUP_DMG[i][d]);
            let taken = o(env, DMG_RECOUPABLE[d]);
            if r > 0.0 && taken > 0.0 {
                rec += r / 100.0 * taken;
            }
        }
        env.out(RECOUP_TOTAL[i], rec);
        let mut pseudo = o(env, RECOUP_PSEUDO[i]) / 100.0 * phys_mitigated;
        let duration = env.output.get(RECOUP_PSEUDO_DUR[i]).unwrap_or(4.0);
        if pseudo != 0.0 {
            for j in (i + 1)..3 {
                if with_concat(&[RECOUP_TYPES[i], "RegenerationRecovers", RECOUP_TYPES[j]], |k| env.flag(&[k]))
                    && !env.flag(&[RECOUP_UNAFFECTED[j]])
                    && !env.flag(&[RECOUP_NO_REGEN[j]])
                    && !env.flag(&[RECOUP_CANNOT_GAIN[j]])
                {
                    extra[j] = Some((pseudo * o(env, RECOUP_RATE_MOD[j]) / o(env, RECOUP_RATE_MOD[i]), duration));
                }
            }
        }
        if env.flag(&[RECOUP_UNAFFECTED[i]]) {
            pseudo = 0.0;
        }
        env.out(RECOUP_TOTAL_PSEUDO[i], pseudo);
        let ex_max = extra[i].map(|(v, d)| v / d).unwrap_or(0.0);
        let ex_avg = extra[i].map(|(v, d)| v / (survival + d)).unwrap_or(0.0);
        env.out(RECOUP_MAX[i], rec / time + pseudo / duration + ex_max);
        env.out(RECOUP_AVG[i], rec / (survival + time) + pseudo / (survival + duration) + ex_avg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defiance_of_destiny_missing_life_before_hit_matches_exact_recurrence() {
        let ctx = PoolCtx { life: 2800.0, life_recoverable: 2800.0, ..Default::default() };

        // Baseline: 900 dmg hits kill 2800 life in 2800/900 = 3.111 hits.
        let mut base = DamageIn::new([900.0, 0.0, 0.0, 0.0, 0.0]);
        let mut tr = HitsTracking::default();
        let n_base = number_of_hits_to_die(&ctx, &mut base, 10.0, 1e9, 200, &mut tr);
        assert!((n_base - (2800.0 / 900.0)).abs() < 1e-6, "got {n_base}");

        // Defiance of Destiny (28% missing life before hit): survives 6 full hits and dies on hit 7 (~6.898).
        let mut def = DamageIn::new([900.0, 0.0, 0.0, 0.0, 0.0]);
        def.gain = Some(GainWhenHit { missing_life_before_hit_pct: 28.0, ..Default::default() });
        def.limit_speedup = true;
        let mut tr2 = HitsTracking::default();
        let n_def = number_of_hits_to_die(&ctx, &mut def, 10.0, 1e9, 200, &mut tr2);
        assert!(n_def > 6.85 && n_def < 6.95, "expected ~6.898 hits with 28% Defiance, got {n_def}");

        // One-shot from full life (3000 > 2800): missing life is 0 before hit 1, so still dies in < 1 hit.
        let mut oneshot = DamageIn::new([3000.0, 0.0, 0.0, 0.0, 0.0]);
        oneshot.gain = Some(GainWhenHit { missing_life_before_hit_pct: 28.0, ..Default::default() });
        oneshot.limit_speedup = true;
        let mut tr3 = HitsTracking::default();
        let n_one = number_of_hits_to_die(&ctx, &mut oneshot, 10.0, 1e9, 200, &mut tr3);
        assert!(n_one < 1.0, "Defiance must not prevent a one-shot from full life, got {n_one}");

        // Sub-threshold hits (700 < 0.28 * 2800 = 784): infinite survival (steady state > 0 life).
        let mut small = DamageIn::new([700.0, 0.0, 0.0, 0.0, 0.0]);
        small.gain = Some(GainWhenHit { missing_life_before_hit_pct: 28.0, ..Default::default() });
        small.limit_speedup = true;
        let mut tr4 = HitsTracking::default();
        let n_small = number_of_hits_to_die(&ctx, &mut small, 10.0, 1e9, 200, &mut tr4);
        assert!(n_small.is_infinite(), "expected INFINITY for 700-dmg hits vs 28% Defiance, got {n_small}");
    }
}
