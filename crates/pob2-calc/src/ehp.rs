//! CAP-08 §6.5 defence estimations (Phase 5): a port of PoB2 `calcs.buildDefenceEstimations`
//! with its helpers `calcs.reducePoolsByDamage`, `numberOfHitsToDie` and
//! `calcs.takenHitFromDamage` (`Modules/CalcDefence.lua`).
//!
//! Inputs are the player outputs of `calcs.defence` plus the enemy configuration (boss preset
//! placeholders for enemy damage, penetration, crit and speed from `ConfigOptions.lua`
//! `enemyIsBoss`). Outputs: chance to not be hit, enemy damage / crit, damage-taken-as shifts,
//! per-type taken multipliers, stun, life loss prevention, Mind over Matter / ES bypass / guard /
//! aegis / ally pools, `TotalEHP` (number of hits to die × incoming damage), survival time,
//! recoup, `<Type>MaximumHitTaken` with conversion smoothing, `SecondMinimalMaximumHitTaken`,
//! `<Type>DotEHP` and build degens. Breakdown text is not produced (CAP-13 owns breakdowns).
//!
//! A non-finite maximum hit (e.g. Chaos under Chaos Inoculation) is stored as `f64::INFINITY`,
//! PoB's `math.huge`; the oracle serialises it as absent / null.

use pob2_data::Diagnostic;
use pob2_mods::round::round0;
use pob2_mods::{KeywordFlags, ModDB, ModFlags, ModKind, QueryConfig};
use pob2_model::ConfigValue;

use crate::config::ConfigContext;
use crate::perform::Env;
use crate::CAP08;

/// `dmgTypeList` in PoB's order.
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];
const PHYSICAL: usize = 0;
const CHAOS: usize = 4;
const FIRE: usize = 3;

/// `data.misc.ehpCalcSpeedUp`.
pub const EHP_CALC_SPEED_UP: f64 = 8.0;
/// `data.misc.ehpCalcMaxDamage`.
pub const EHP_CALC_MAX_DAMAGE: f64 = 100_000_000.0;
/// `data.misc.ehpCalcMaxIterationsToCalc`.
pub const EHP_CALC_MAX_ITERATIONS: u32 = 50;
/// `data.misc.maxHitSmoothingPasses`.
pub const MAX_HIT_SMOOTHING_PASSES: u32 = 8;

/// `isElemental[dmgTypeList[i]]`.
// @spec CAP-08#6.5
fn is_ele(i: usize) -> bool {
    (1..=3).contains(&i)
}

/// A Lua boolean output (`output.AnyBypass = true`) as 1 / 0, like `ChaosInoculation`.
// @spec CAP-08#6.5
fn out_bool(env: &mut Env<'_>, key: &str, v: bool) {
    env.out(key, if v { 1.0 } else { 0.0 });
}

/// `tonumber(v)` of a config value.
// @spec CAP-10#5
fn tonum(v: Option<&ConfigValue>) -> Option<f64> {
    match v? {
        ConfigValue::Number(n) => Some(*n),
        ConfigValue::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `data.misc` magic numbers the estimation reads, with Data.lua defaults when the pack omits
/// them.
#[derive(Debug, Clone, Copy)]
struct Misc {
    armour_ratio: f64,
    speed_up: f64,
    max_damage: f64,
    max_iterations: u32,
    smoothing_passes: u32,
}

impl Misc {
    // @spec CAP-08#6.5
    fn of(env: &Env<'_>) -> Misc {
        let m = |k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
        Misc {
            armour_ratio: m("ArmourRatio", 10.0),
            speed_up: m("ehpCalcSpeedUp", EHP_CALC_SPEED_UP),
            max_damage: m("ehpCalcMaxDamage", EHP_CALC_MAX_DAMAGE),
            max_iterations: m("ehpCalcMaxIterationsToCalc", EHP_CALC_MAX_ITERATIONS as f64) as u32,
            smoothing_passes: m("maxHitSmoothingPasses", MAX_HIT_SMOOTHING_PASSES as f64) as u32,
        }
    }
}

/// `calcs.armourReductionF(armour, raw)`.
// @spec CAP-08#6.5
pub fn armour_reduction_f(armour: f64, raw: f64, ratio: f64) -> f64 {
    if armour == 0.0 && raw == 0.0 {
        0.0
    } else if armour < 0.0 {
        let a = -armour;
        -(a / (a + raw * ratio) * 100.0)
    } else {
        armour / (armour + raw * ratio) * 100.0
    }
}

/// `calcs.armourReduction(armour, raw)` (rounded).
// @spec CAP-08#6.5
pub fn armour_reduction(armour: f64, raw: f64, ratio: f64) -> f64 {
    round0(armour_reduction_f(armour, raw, ratio))
}

/// `calcLifeHitPoolWithLossPrevention(life, maxLife, lifeLossPrevented, lifeLossBelowHalfPrevented)`.
// @spec CAP-08#6.5
pub fn life_hit_pool_with_loss_prevention(life: f64, max_life: f64, prevented: f64, below_half_prevented: f64) -> f64 {
    let half = max_life * 0.5;
    let above_low = f64::max(life - half, 0.0);
    above_low / (1.0 - prevented / 100.0) + f64::min(life, half) / (1.0 - below_half_prevented / 100.0) / (1.0 - prevented / 100.0)
}

/// `calcs.actionSpeedMod(actor)` over any actor's ModDB.
// @spec CAP-08#6.5
fn action_speed_of(db: &ModDB<'_>, q: &QueryConfig<'_>, chains_cap: f64) -> f64 {
    let minimum = db.max_val(q, &["MinimumActionSpeed"]).unwrap_or(0.0);
    let max_reduction = db.max_val(q, &["MaximumActionSpeedReduction"]);
    let positive = |name: &str| db.tabulate(Some(ModKind::Inc), q, &[name]).iter().filter_map(|r| r.value.as_f64()).filter(|v| *v > 0.0).sum::<f64>();
    let (action, chains) = if db.flag(q, &["UnaffectedBySlows"]) {
        (positive("ActionSpeed"), positive("TemporalChainsActionSpeed"))
    } else {
        (db.sum(ModKind::Inc, q, &["ActionSpeed"]), db.sum(ModKind::Inc, q, &["TemporalChainsActionSpeed"]))
    };
    let mut m = 1.0 + (f64::max(-chains_cap, chains) + action) / 100.0;
    m = f64::max(minimum / 100.0, m);
    if let Some(r) = max_reduction {
        m = f64::min((100.0 - r) / 100.0, m);
    }
    m
}

/// Enemy damage / pen / crit / speed placeholders the `enemyIsBoss` closure sets
/// (`ConfigOptions.lua`): `round(monsterDamageTable[level] × 1.5 × <preset>DPSMult)` per
/// non-chaos type, chaos `round(damage / 2.5)` (`/ 4` for Uber), elemental pen
/// `pinnacleBossPen` / `uberBossPen`, crit 5 / `base_critical_hit_damage_bonus`, speed 700.
// @spec CAP-10#6.4, CAP-08#6.5
pub fn enemy_damage_placeholder(env: &Env<'_>, config: &ConfigContext, var: &str) -> Option<f64> {
    let misc = |k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let boss = config.boss.as_str();
    match var {
        "enemySpeed" => return Some(700.0),
        "enemyCritChance" => return Some(5.0),
        "enemyCritDamage" => return Some(env.game.minion.monster_constants.get("base_critical_hit_damage_bonus").copied().unwrap_or(30.0)),
        _ => {}
    }
    let level = match boss {
        "Pinnacle" | "Uber" => f64::max(config.enemy_level, 82.0),
        _ => config.enemy_level,
    };
    let table = &env.game.minion.monster_damage;
    let base = crate::constants::CombatData::at(table, level);
    let mult = match boss {
        "Boss" => misc("stdBossDPSMult", 4.0 / 4.40),
        "Pinnacle" => misc("pinnacleBossDPSMult", 8.0 / 4.40),
        "Uber" => misc("uberBossDPSMult", 10.0 / 4.25),
        _ => misc("normalEnemyDPSMult", 1.0 / 4.40),
    };
    let damage = round0(base * 1.5 * mult);
    let pen = match boss {
        "Pinnacle" => Some(misc("pinnacleBossPen", 15.0 / 5.0)),
        "Uber" => Some(misc("uberBossPen", 40.0 / 5.0)),
        _ => None,
    };
    match var {
        "enemyPhysicalDamage" | "enemyLightningDamage" | "enemyColdDamage" | "enemyFireDamage" => Some(damage),
        "enemyChaosDamage" => Some(round0(damage / if boss == "Uber" { 4.0 } else { 2.5 })),
        "enemyLightningPen" | "enemyColdPen" | "enemyFirePen" => pen,
        "enemyPhysicalOverwhelm" => None,
        _ => tonum(config.placeholder.get(var)),
    }
}

/// `env.configInput[var] or env.configPlaceholder[var]` for the enemy options, the placeholder
/// coming from the boss preset.
// @spec CAP-10#6.4, CAP-08#6.5
fn enemy_input(env: &Env<'_>, config: &ConfigContext, var: &str) -> Option<f64> {
    tonum(config.input.get(var)).or_else(|| enemy_damage_placeholder(env, config, var))
}

/// One ally that takes a share of each hit before the actor (`alliesTakenBeforeYou`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ally {
    pub remaining: f64,
    pub percent: f64,
}

/// The pool state `calcs.reducePoolsByDamage` threads through hits (`poolTable`).
#[derive(Debug, Clone, PartialEq)]
pub struct Pools {
    pub allies: Vec<Ally>,
    pub aegis: [f64; 5],
    pub shared_aegis: f64,
    pub shared_elemental_aegis: f64,
    pub guard: [f64; 5],
    pub shared_guard: f64,
    pub ward: f64,
    pub energy_shield: f64,
    pub mana: f64,
    pub life: f64,
    pub recoupable: [f64; 5],
    pub life_loss_lost_over_time: f64,
    pub life_below_half_loss_lost_over_time: f64,
    pub overkill: f64,
    pub hit_pool_remaining: f64,
}

/// Actor facts the pool reduction reads (`actor.output` / `actor.modDB`), frozen once the
/// pool section of the estimation has run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PoolCtx {
    pub life: f64,
    pub life_recoverable: f64,
    pub mana_unreserved: f64,
    pub es_recovery_cap: f64,
    pub ward: f64,
    pub ward_applies: bool,
    pub prevented_life_loss: f64,
    pub prevented_life_loss_below_half: f64,
    pub prevented_life_loss_total: f64,
    pub life_loss_below_half_prevented: f64,
    pub chaos_not_double_es: bool,
    pub eternal_life: bool,
    pub es_bypass: [f64; 5],
    pub mind_over_matter: [f64; 5],
    pub shared_mind_over_matter: f64,
    pub guard_rate: [f64; 5],
    pub shared_guard_rate: f64,
    pub guard_absorb: [f64; 5],
    pub shared_guard_absorb: f64,
    pub aegis: [f64; 5],
    pub shared_aegis: f64,
    pub shared_elemental_aegis: f64,
    pub allies: Vec<Ally>,
    pub vaal_arctic_life: f64,
    pub vaal_arctic_mitigation: f64,
}

impl PoolCtx {
    /// Read the facts from the actor's outputs and ModDB.
    // @spec CAP-08#6.5
    fn of(env: &Env<'_>) -> PoolCtx {
        let o = &env.output;
        let per = |suffix: &str| -> [f64; 5] { std::array::from_fn(|i| o.num(&format!("{}{suffix}", DMG_TYPES[i]))) };
        let mut allies = Vec::new();
        for (life, pct) in [
            ("FrostShieldLife", "FrostShieldDamageMitigation"),
            ("TotalSpectreLife", "SpectreAllyDamageMitigation"),
            ("TotalTotemLife", "TotemAllyDamageMitigation"),
            ("TotalVaalRejuvenationTotemLife", "VaalRejuvenationTotemAllyDamageMitigation"),
            ("TotalRadianceSentinelLife", "RadianceSentinelAllyDamageMitigation"),
            ("TotalCompanionLife", "CompanionAllyDamageMitigation"),
            ("AlliedEnergyShield", "SoulLinkMitigation"),
        ] {
            if let Some(remaining) = o.get(life) {
                allies.push(Ally { remaining, percent: o.num(pct) / 100.0 });
            }
        }
        PoolCtx {
            life: o.num("Life"),
            life_recoverable: o.num("LifeRecoverable"),
            mana_unreserved: o.num("ManaUnreserved"),
            es_recovery_cap: o.num("EnergyShieldRecoveryCap"),
            ward: o.num("Ward"),
            ward_applies: env.sum(ModKind::Base, &["WardBypass"]) == 0.0,
            prevented_life_loss: o.num("preventedLifeLoss"),
            prevented_life_loss_below_half: o.num("preventedLifeLossBelowHalf"),
            prevented_life_loss_total: o.num("preventedLifeLossTotal"),
            life_loss_below_half_prevented: env.sum(ModKind::Base, &["LifeLossBelowHalfPrevented"]),
            chaos_not_double_es: env.flag(&["ChaosNotDoubleESDamage"]),
            eternal_life: env.flag(&["EternalLife"]),
            es_bypass: per("EnergyShieldBypass"),
            mind_over_matter: per("MindOverMatter"),
            shared_mind_over_matter: o.num("sharedMindOverMatter"),
            guard_rate: per("GuardAbsorbRate"),
            shared_guard_rate: o.num("sharedGuardAbsorbRate"),
            guard_absorb: per("GuardAbsorb"),
            shared_guard_absorb: o.num("sharedGuardAbsorb"),
            aegis: per("Aegis"),
            shared_aegis: o.num("sharedAegis"),
            shared_elemental_aegis: o.num("sharedElementalAegis"),
            allies,
            vaal_arctic_life: o.num("VaalArcticArmourLife"),
            vaal_arctic_mitigation: o.num("VaalArcticArmourMitigation"),
        }
    }

    /// The default pool table (`poolTable = nil`).
    // @spec CAP-08#6.5
    pub fn fresh_pools(&self) -> Pools {
        Pools {
            allies: self.allies.clone(),
            aegis: self.aegis,
            shared_aegis: self.shared_aegis,
            shared_elemental_aegis: self.shared_elemental_aegis,
            guard: self.guard_absorb,
            shared_guard: self.shared_guard_absorb,
            ward: self.ward,
            energy_shield: self.es_recovery_cap,
            mana: self.mana_unreserved,
            life: self.life_recoverable,
            recoupable: [0.0; 5],
            life_loss_lost_over_time: 0.0,
            life_below_half_loss_lost_over_time: 0.0,
            overkill: 0.0,
            hit_pool_remaining: 0.0,
        }
    }
}

/// `calcs.reducePoolsByDamage(poolTable, damageTable, actor)`: allies, aegis, guard, then (from
/// Chaos back to Physical) Energy Shield (bypass, chaos double damage, Eternal Life, MoM / ES
/// interplay), Mind over Matter, life loss prevention, life, Runic Ward and overkill.
/// `damage[i] = None` is a type absent from the damage table.
// @spec CAP-08#6.5
pub fn reduce_pools_by_damage(ctx: &PoolCtx, pools: Option<Pools>, damage: &[Option<f64>; 5]) -> Pools {
    let mut p = pools.unwrap_or_else(|| ctx.fresh_pools());
    let mut overkill = 0.0;
    let mut mom_remaining = f64::INFINITY;
    let mut es_remaining = f64::INFINITY;
    let mut before_es: [Option<f64>; 5] = [None; 5];
    for i in 0..5 {
        let Some(mut rem) = damage[i] else { continue };
        for ally in p.allies.iter_mut() {
            if ally.remaining > 0.0 {
                let t = f64::min(rem * ally.percent, ally.remaining);
                ally.remaining -= t;
                rem -= t;
            }
        }
        p.recoupable[i] += rem;
        if p.aegis[i] > 0.0 {
            let t = f64::min(rem, p.aegis[i]);
            p.aegis[i] -= t;
            rem -= t;
        }
        if is_ele(i) && p.shared_elemental_aegis > 0.0 {
            let t = f64::min(rem, p.shared_elemental_aegis);
            p.shared_elemental_aegis -= t;
            rem -= t;
        }
        if p.shared_aegis > 0.0 {
            let t = f64::min(rem, p.shared_aegis);
            p.shared_aegis -= t;
            rem -= t;
        }
        if p.guard[i] > 0.0 {
            let t = f64::min(rem * ctx.guard_rate[i] / 100.0, p.guard[i]);
            p.guard[i] -= t;
            rem -= t;
        }
        if p.shared_guard > 0.0 {
            let t = f64::min(rem * ctx.shared_guard_rate / 100.0, p.shared_guard);
            p.shared_guard -= t;
            rem -= t;
        }
        before_es[i] = (rem > 0.0).then_some(rem);
    }
    let lbh = ctx.life_loss_below_half_prevented;
    for i in (0..5).rev() {
        let Some(mut rem) = before_es[i] else { continue };
        let es_mult = if i == CHAOS && !ctx.chaos_not_double_es { 2.0 } else { 1.0 };
        let es_bypass = ctx.es_bypass[i] / 100.0;
        let life_hit_pool = life_hit_pool_with_loss_prevention(p.life, ctx.life, ctx.prevented_life_loss, lbh);
        let mom_effect = f64::min(ctx.shared_mind_over_matter + ctx.mind_over_matter[i], 100.0) / 100.0;
        let mom_pool = if mom_effect < 1.0 { f64::min(life_hit_pool / (1.0 - mom_effect) - life_hit_pool, p.mana) } else { p.mana };
        if p.energy_shield > 0.0 && ctx.eternal_life {
            let t = f64::min(rem, p.energy_shield / (1.0 - es_bypass) / es_mult);
            p.energy_shield -= t * (1.0 - es_bypass) * es_mult;
            es_remaining = f64::min(es_remaining, p.energy_shield);
            rem -= t;
        } else if p.energy_shield > 0.0 && es_bypass < 1.0 {
            let mom_eb_pool = if es_bypass > 0.0 { f64::min((mom_pool + life_hit_pool) / es_bypass * es_mult - (mom_pool + life_hit_pool), p.energy_shield) } else { p.energy_shield };
            let t = f64::min(rem * (1.0 - es_bypass), mom_eb_pool / es_mult);
            es_remaining = f64::min(es_remaining, mom_eb_pool - t * es_mult);
            p.energy_shield -= t * es_mult;
            rem -= t;
        }
        if mom_effect > 0.0 && p.mana > 0.0 {
            let t = f64::min(rem * mom_effect, mom_pool);
            mom_remaining = f64::min(mom_remaining, mom_pool - t);
            p.mana -= t;
            rem -= t;
        } else {
            mom_remaining = 0.0;
        }
        if ctx.prevented_life_loss_total > 0.0 {
            let half = ctx.life * 0.5;
            let over_half = f64::max(p.life - half, 0.0);
            let prevent = ctx.prevented_life_loss / 100.0;
            let pool_above_low = over_half / (1.0 - prevent);
            let prevent_below = lbh / 100.0;
            let can_take = pool_above_low + f64::max(f64::min(p.life, half), 0.0) / (1.0 - prevent_below) / (1.0 - ctx.prevented_life_loss / 100.0);
            if can_take < rem {
                overkill += rem - can_take;
                rem = can_take;
            }
            if ctx.prevented_life_loss_below_half != 0.0 {
                let split = f64::min(rem, pool_above_low);
                let lost = split * (1.0 - prevent);
                let prevented = split * prevent;
                rem -= split;
                p.life_loss_lost_over_time += prevented;
                p.life -= lost;
                if p.life <= half {
                    let unspecific = rem * prevent;
                    p.life_loss_lost_over_time += unspecific;
                    rem -= unspecific;
                    let specific = rem * prevent_below;
                    p.life_below_half_loss_lost_over_time += specific;
                    rem -= specific;
                }
            } else {
                let t = rem * ctx.prevented_life_loss / 100.0;
                p.life_loss_lost_over_time += t;
                rem -= t;
            }
        }
        if p.life > 0.0 {
            let t = f64::min(rem, p.life - 1.0);
            p.life -= t;
            rem -= t;
            if p.ward > 0.0 && ctx.ward_applies {
                let t = f64::min(rem, p.ward);
                p.ward -= t;
                rem -= t;
            }
            if rem > 0.0 {
                let t = f64::min(rem, p.life);
                p.life -= t;
                rem -= t;
            }
        }
        overkill += rem;
    }
    let hit_pool = life_hit_pool_with_loss_prevention(p.life, ctx.life, ctx.prevented_life_loss, lbh)
        + if mom_remaining != f64::INFINITY { mom_remaining } else { 0.0 }
        + if es_remaining != f64::INFINITY { es_remaining } else { 0.0 }
        + if ctx.ward_applies { p.ward } else { 0.0 };
    p.overkill = overkill;
    p.hit_pool_remaining = libm::floor(hit_pool);
    p
}

/// Recovery gained on each (mitigated) hit (`DamageIn.GainWhenHit` and its amounts).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GainWhenHit {
    pub life: f64,
    pub mana: f64,
    pub energy_shield: f64,
    pub ward: f64,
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
    // @spec CAP-08#6.5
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
// @spec CAP-08#6.5
pub fn number_of_hits_to_die(ctx: &PoolCtx, din: &mut DamageIn, misc_speed_up: f64, max_damage: f64, max_iterations: u32, track: &mut HitsTracking) -> f64 {
    let mut num_hits: f64 = din.damage.iter().sum();
    if num_hits == 0.0 {
        return f64::INFINITY;
    }
    num_hits = 0.0;
    // PoB2 (`CalcDefence.lua` numberOfHitsToDie, inherited from PoE1 breaking Ward) zeroes Ward
    // for the accelerated multi-hit passes (`DamageIn.cycles > 1`). PoE2 0.5 Runic Ward never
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

/// Per-type facts `calcs.takenHitFromDamage` reads.
#[derive(Debug, Clone, PartialEq, Default)]
struct TakenCtx {
    /// `actor.damageShiftTable[from][to]` (percent).
    shift: [[f64; 5]; 5],
    taken_flat: [f64; 5],
    effective_applied_armour: [f64; 5],
    flat_dr: [f64; 5],
    overwhelm: [f64; 5],
    dr_max: [f64; 5],
    resist_mult: [f64; 5],
    after_reduction: [f64; 5],
    vaal_arctic: f64,
    armour_ratio: f64,
}

/// `calcs.takenHitFromDamage(rawDamage, damageType, actor)`: the taken parts after taken-as
/// conversion, armour / flat DR / overwhelm, resistance, flat taken and the after-reduction
/// multiplier (each part rounded).
// @spec CAP-08#6.5
fn taken_hit_from_damage(t: &TakenCtx, raw: f64, from: usize) -> (f64, [Option<f64>; 5]) {
    let mut sum = 0.0;
    let mut parts: [Option<f64>; 5] = [None; 5];
    for (to, part) in parts.iter_mut().enumerate() {
        let convert = t.shift[from][to];
        let flat = t.taken_flat[to];
        if convert > 0.0 || flat != 0.0 {
            let converted = raw * convert / 100.0;
            let armour_dr = armour_reduction_f(t.effective_applied_armour[to], converted, t.armour_ratio);
            let total_dr = f64::min(t.dr_max[from], armour_dr + t.flat_dr[to]);
            let dr_multi = 1.0 - f64::max(f64::min(t.dr_max[from], total_dr - t.overwhelm[to]), 0.0) / 100.0;
            let mitigation = t.resist_mult[to] * dr_multi;
            let reduced = round0(f64::max(converted * mitigation + flat, 0.0) * t.after_reduction[to]) * (1.0 - t.vaal_arctic);
            sum += reduced;
            *part = (reduced > 0.0 || convert > 0.0).then_some(reduced);
        }
    }
    (sum, parts)
}

/// Result facts of one estimation beyond the output keys.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EhpResult {
    /// `env.configInput.enemyDamageType or "Average"`.
    pub damage_category: String,
    pub any_bypass: bool,
    pub any_guard: bool,
    pub any_aegis: bool,
    pub only_shared_mind_over_matter: bool,
    pub any_specific_mind_over_matter: bool,
    pub section_any_specific_types: bool,
    pub specific_type_avoidance: bool,
    pub iteration_limit_hit: bool,
}

/// Outputs of the tail of `calcs.defence` the estimation reads and the Phase 1 port has not
/// produced yet (spell suppression, dodge, recoup, damage reduction caps, recovery on block /
/// suppress, avoidances, crit damage reduction). Keys already present are kept.
// @spec CAP-08#6.5
fn defence_prerequisites(env: &mut Env<'_>) -> bool {
    let misc = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let set_missing = |env: &mut Env<'_>, k: &str, v: f64| {
        if env.output.get(k).is_none() {
            env.out(k, v);
        }
    };
    let qe = env.qe();
    let enemy_cannot_suppress = env.enemy.flag(&qe, &["CannotBeSuppressed"]);
    let enemy_cannot_dodge = env.enemy.flag(&qe, &["CannotBeDodged"]);
    let enemy_reduce_dodge = env.enemy.sum(ModKind::Base, &qe, &["reduceEnemyDodge"]);

    // Spell suppression.
    let supp = env.override_num(&["SpellSuppressionChance"]).unwrap_or_else(|| env.sum(ModKind::Base, &["SpellSuppressionChance"]));
    let supp_cap = misc(env, "SuppressionChanceCap", 100.0);
    set_missing(env, "SpellSuppressionChance", f64::min(supp, supp_cap));
    let supp_effect = f64::max(misc(env, "SuppressionEffect", 40.0) + env.sum(ModKind::Base, &["SpellSuppressionEffect"]), 0.0);
    set_missing(env, "SpellSuppressionEffect", supp_effect);
    if env.output.get("EffectiveSpellSuppressionChance").is_none() {
        let mut eff = if enemy_cannot_suppress { 0.0 } else { env.output.num("SpellSuppressionChance") };
        let mut luck = 1.0;
        if env.mode_effective {
            luck = luck * (if env.flag(&["SpellSuppressionChanceIsLucky"]) { 2.0 } else { 1.0 }) / (if env.flag(&["SpellSuppressionChanceIsUnlucky"]) { 2.0 } else { 1.0 });
        }
        luck /= env.unlucky_worst_of;
        let mut guard = 0;
        while luck != 1.0 && guard < 64 {
            guard += 1;
            if luck > 1.0 {
                luck /= 2.0;
                eff = (1.0 - (1.0 - eff / 100.0).powi(2)) * 100.0;
            } else {
                luck *= 2.0;
                eff = eff / 100.0 * eff;
            }
        }
        env.out("EffectiveSpellSuppressionChance", eff);
    }

    // Dodge.
    if env.output.get("EffectiveAttackDodgeChance").is_none() {
        let attack = env.sum(ModKind::Base, &["AttackDodgeChance"]);
        let spell = env.sum(ModKind::Base, &["SpellDodgeChance"]);
        let attack_max = misc(env, "DodgeChanceCap", 75.0);
        let spell_max = env.override_num(&["SpellDodgeChanceMax"]).unwrap_or_else(|| env.sum(ModKind::Base, &["SpellDodgeChanceMax"]));
        env.out("AttackDodgeChance", f64::min(attack, attack_max));
        let mut ea = if enemy_cannot_dodge { 0.0 } else { f64::min(f64::max(attack - enemy_reduce_dodge, 0.0), attack_max) };
        env.out("SpellDodgeChance", f64::min(spell, spell_max));
        let mut es = if enemy_cannot_dodge { 0.0 } else { f64::min(f64::max(spell - enemy_reduce_dodge, 0.0), spell_max) };
        if env.mode_effective && env.flag(&["DodgeChanceIsUnlucky"]) {
            ea = ea / 100.0 * ea;
            es = es / 100.0 * es;
        }
        env.out("EffectiveAttackDodgeChance", ea);
        env.out("EffectiveSpellDodgeChance", es);
    }

    // Recoup.
    if env.output.get("anyRecoup").is_none() {
        let mut any = 0.0;
        for rt in ["Life", "Mana", "EnergyShield"] {
            let rate = env.output.get(&format!("{rt}RecoveryRateMod")).unwrap_or(1.0);
            for dt in std::iter::once("").chain(DMG_TYPES) {
                let recoup = env.sum(ModKind::Base, &[&format!("{dt}{rt}Recoup")]);
                let v = recoup * rate;
                env.out(&format!("{dt}{rt}Recoup"), v);
                any += v;
            }
        }
        for rt in ["Life", "Mana", "EnergyShield"] {
            if env.flag(&[&format!("No{rt}Regen")]) || env.flag(&[&format!("CannotGain{rt}")]) {
                continue;
            }
            let base = env.sum(ModKind::Base, &[&format!("PhysicalDamageMitigated{rt}PseudoRecoup")]);
            if base > 0.0 {
                let mut dur = env.sum(ModKind::Base, &[&format!("PhysicalDamageMitigated{rt}PseudoRecoupDuration")]);
                if dur == 0.0 {
                    dur = 4.0;
                }
                env.out(&format!("PhysicalDamageMitigated{rt}PseudoRecoupDuration"), dur);
                let regen = format!("{rt}Regen");
                let v = base * (1.0 + env.sum(ModKind::Inc, &[&regen]) / 100.0) * env.more(&[&regen]) * env.output.get(&format!("{rt}RecoveryRateMod")).unwrap_or(1.0);
                env.out(&format!("PhysicalDamageMitigated{rt}PseudoRecoup"), v);
                any += v;
            }
        }
        env.out("anyRecoup", any);
    }

    // Damage reduction caps and base reductions.
    let cap = misc(env, "DamageReductionCap", 90.0);
    let global_max = env.max(&["DamageReductionMax"]).unwrap_or(cap);
    set_missing(env, "DamageReductionMax", global_max);
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let key_max = format!("{dt}DamageReductionMax");
        if env.output.get(&key_max).is_none() {
            let type_max = f64::min(env.max(&[&key_max]).unwrap_or(cap), global_max);
            env.out(&key_max, type_max);
        }
        let type_max = env.output.num(&key_max);
        let key_base = format!("Base{dt}DamageReduction");
        if env.output.get(&key_base).is_none() {
            let own = format!("{dt}DamageReduction");
            let base = if is_ele(i) { env.sum(ModKind::Base, &[&own, "ElementalDamageReduction"]) } else { env.sum(ModKind::Base, &[&own]) };
            let g = f64::min(f64::min(f64::max(0.0, base), type_max), type_max);
            env.out(&key_base, g);
            let when_hit = g + env.sum(ModKind::Base, &[&format!("{dt}DamageReductionWhenHit")]);
            env.out(&format!("Base{dt}DamageReductionWhenHit"), f64::min(f64::min(when_hit, type_max), type_max));
        }
    }

    // Recovery on block / suppress.
    if env.output.get("LifeOnBlock").is_none() {
        let cannot = env.flag(&["CannotRecoverLifeOutsideLeech"]);
        let lob = if cannot { 0.0 } else { env.sum(ModKind::Base, &["LifeOnBlock"]) };
        let los = if cannot { 0.0 } else { env.sum(ModKind::Base, &["LifeOnSuppress"]) };
        env.out("LifeOnBlock", lob);
        env.out("LifeOnSuppress", los);
        for k in ["ManaOnBlock", "WardOnBlock", "EnergyShieldOnBlock", "EnergyShieldOnSpellBlock", "EnergyShieldOnSuppress"] {
            let v = env.sum(ModKind::Base, &[k]);
            env.out(k, v);
        }
    }

    // Avoidances.
    let avoid_cap = misc(env, "AvoidChanceCap", 75.0);
    let mut specific = false;
    for dt in DMG_TYPES {
        let k = format!("Avoid{dt}DamageChance");
        if env.output.get(&k).is_none() {
            let v = f64::min(env.sum(ModKind::Base, &[&k]), avoid_cap);
            env.out(&k, v);
        }
        if env.output.num(&k) > 0.0 {
            specific = true;
        }
    }
    if env.output.get("AvoidProjectilesChance").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["AvoidProjectilesChance"]), avoid_cap);
        env.out("AvoidProjectilesChance", v);
    }
    if env.output.get("AvoidAllDamageFromHitsChance").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["AvoidAllDamageFromHitsChance"]), avoid_cap);
        env.out("AvoidAllDamageFromHitsChance", v);
    }
    if env.output.get("ImpaleAvoidChance").is_none() {
        let v = if env.flag(&["ImpaleImmune"]) { 100.0 } else { f64::min(env.sum(ModKind::Base, &["AvoidImpale"]), 100.0) };
        env.out("ImpaleAvoidChance", v);
    }
    if env.output.get("CritExtraDamageReduction").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["ReduceCritExtraDamage"]), 100.0);
        env.out("CritExtraDamageReduction", v);
    }
    specific
}

/// `calcs.buildDefenceEstimations(env, env.player)` (CalcDefence.lua 2222–3990): writes the EHP
/// / maximum hit outputs into `env.output`. Emits `calc.ehp_iteration_limit` when
/// `numberOfHitsToDie` stops at its iteration cap with the actor alive.
// @spec CAP-08#6.5, CAP-08#8
// PoB's `m_max(m_min(x, hi), lo)` is kept verbatim: `clamp` differs on NaN.
#[allow(clippy::manual_clamp)]
pub fn build_defence_estimations(env: &mut Env<'_>, config: &ConfigContext) -> EhpResult {
    let mut res = EhpResult::default();
    let specific_avoid = defence_prerequisites(env);
    res.specific_type_avoidance = specific_avoid;
    let misc = Misc::of(env);
    let gm = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let cat: String = match config.input.get("enemyDamageType") {
        Some(ConfigValue::String(s)) if !s.is_empty() => s.clone(),
        _ => "Average".into(),
    };
    res.damage_category = cat.clone();
    let cat = cat.as_str();
    let dot = cat == "DamageOverTime";
    let o = |env: &Env<'_>, k: &str| env.output.num(k);

    // Chance to not be hit.
    if !dot {
        let worst_of = env.unlucky_worst_of;
        let avoid_all = 1.0 - o(env, "AvoidAllDamageFromHitsChance") / 100.0;
        let avoid_proj = 1.0 - (if specific_avoid { 0.0 } else { o(env, "AvoidProjectilesChance") }) / 100.0;
        let attack_dodge = 1.0 - o(env, "EffectiveAttackDodgeChance") / 100.0;
        let spell_dodge = 1.0 - o(env, "EffectiveSpellDodgeChance") / 100.0;
        let melee = 100.0 - (1.0 - o(env, "MeleeEvadeChance") / 100.0) * attack_dodge * avoid_all * 100.0;
        let proj = 100.0 - (1.0 - o(env, "ProjectileEvadeChance") / 100.0) * attack_dodge * avoid_all * avoid_proj * 100.0;
        let spell = 100.0 - (1.0 - o(env, "SpellEvadeChance") / 100.0) * spell_dodge * avoid_all * 100.0;
        let spell_proj = 100.0 - (1.0 - o(env, "SpellProjectileEvadeChance") / 100.0) * spell_dodge * avoid_all * avoid_proj * 100.0;
        let untyped = 100.0 - avoid_all * 100.0;
        env.out("MeleeNotHitChance", melee);
        env.out("ProjectileNotHitChance", proj);
        env.out("SpellNotHitChance", spell);
        env.out("SpellProjectileNotHitChance", spell_proj);
        env.out("UntypedNotHitChance", untyped);
        env.out("AverageNotHitChance", (melee + proj + spell + spell_proj) / 4.0);
        let avg_evade = (o(env, "MeleeEvadeChance") + o(env, "ProjectileEvadeChance") + spell + spell_proj) / 4.0;
        env.out("AverageEvadeChance", avg_evade);
        let mut not_hit = o(env, &format!("{cat}NotHitChance"));
        let mut evade = env.output.get(&format!("{cat}EvadeChance")).unwrap_or(0.0);
        if worst_of > 1.0 {
            not_hit = not_hit / 100.0 * not_hit;
            evade = evade / 100.0 * evade;
            if worst_of == 4.0 {
                not_hit = not_hit / 100.0 * not_hit;
                evade = evade / 100.0 * evade;
            }
        }
        env.out("ConfiguredNotHitChance", not_hit);
        env.out("ConfiguredEvadeChance", evade);
    }

    // Enemy damage input and modifications.
    let q = env.q();
    let qe = env.qe();
    let enemy_mod = |names: &[&str]| -> f64 { (1.0 + env.enemy.sum(ModKind::Inc, &qe, names) / 100.0) * env.enemy.more(&qe, names) };
    let mut enemy_damage = [0.0f64; 5];
    let mut enemy_pen = [0.0f64; 5];
    let mut enemy_overwhelm = [0.0f64; 5];
    let mut enemy_damage_mult = [0.0f64; 5];
    let mut total_enemy_damage = 0.0;
    let mut total_enemy_damage_in = 0.0;
    let mut crit_chance_out = None;
    let mut crit_effect_out = None;
    if dot {
        for (i, dt) in DMG_TYPES.iter().enumerate() {
            let own = format!("{dt}Damage");
            enemy_damage_mult[i] = if is_ele(i) { enemy_mod(&["Damage", &own, "ElementalDamage"]) } else { enemy_mod(&["Damage", &own]) };
        }
    } else {
        let never = env.enemy.flag(&qe, &["NeverCrit"]);
        let always = env.enemy.flag(&qe, &["AlwaysCrit"]);
        let mut crit = if never {
            0.0
        } else if always {
            100.0
        } else {
            let base = env.player.override_val(&q, &["enemyCritChance"]).and_then(|v| v.as_f64()).or_else(|| enemy_input(env, config, "enemyCritChance")).unwrap_or(0.0);
            let inc = 1.0 + env.player.sum(ModKind::Inc, &q, &["EnemyCritChance"]) / 100.0 + env.enemy.sum(ModKind::Inc, &qe, &["CritChance"]) / 100.0;
            f64::max(f64::min(base * inc * (1.0 - env.output.num("ConfiguredEvadeChance") / 100.0), 100.0), 0.0)
        };
        if env.player.flag(&q, &["EnemyUnluckyCrit"]) {
            crit = crit / 100.0 * crit;
        }
        let crit_base = enemy_input(env, config, "enemyCritDamage").unwrap_or(0.0);
        let hit_q = QueryConfig { flags: ModFlags::HIT, ..qe };
        let crit_damage = f64::max((crit_base + env.enemy.sum(ModKind::Base, &qe, &["CritMultiplier"])) * (1.0 + env.enemy.sum(ModKind::Inc, &hit_q, &["CritMultiplier"]) / 100.0), 0.0);
        let crit_effect = 1.0 + crit / 100.0 * (crit_damage / 100.0) * (1.0 - env.output.num("CritExtraDamageReduction") / 100.0);
        crit_chance_out = Some(crit);
        crit_effect_out = Some(crit_effect);
        let enemy_cfg = QueryConfig { keyword_flags: KeywordFlags(!KeywordFlags::MATCH_ALL.0), ..qe };
        let mut conversion: [[Option<f64>; 5]; 5] = [[None; 5]; 5]; // [to][from]
        for (i, dt) in DMG_TYPES.iter().enumerate() {
            let own = format!("{dt}Damage");
            let mult = if is_ele(i) { enemy_mod(&["Damage", &own, "ElementalDamage"]) } else { enemy_mod(&["Damage", &own]) };
            let var_d = format!("enemy{dt}Damage");
            let var_p = format!("enemy{dt}Pen");
            let var_o = format!("enemy{dt}Overwhelm");
            let mut damage = tonum(config.input.get(&var_d)).or_else(|| enemy_damage_placeholder(env, config, &var_d)).unwrap_or(0.0);
            let pen = tonum(config.input.get(&var_p)).or_else(|| enemy_damage_placeholder(env, config, &var_p)).unwrap_or(0.0);
            // PoB reads the placeholder under the misspelt key `enemy<Type>enemyOverwhelm`.
            let mut overwhelm = tonum(config.input.get(&var_o)).or_else(|| tonum(config.placeholder.get(&format!("enemy{dt}enemyOverwhelm")))).unwrap_or(0.0);
            damage += (env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}Min")]) + env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}Max")])) / 2.0;
            let mut conversion_total = 0.0;
            if i == PHYSICAL {
                let mut skill = [0.0f64; 5];
                let mut conv = [0.0f64; 5];
                let (mut total, mut total_skill) = (0.0, 0.0);
                for (j, to) in DMG_TYPES.iter().enumerate() {
                    skill[j] = env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}DamageSkillConvertTo{to}")]);
                    conv[j] = env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}DamageConvertTo{to}")]);
                    total_skill += skill[j];
                    total += conv[j];
                }
                if total_skill > 100.0 {
                    let m = 100.0 / total_skill;
                    total_skill *= m;
                    total = 0.0;
                    for j in 0..5 {
                        skill[j] *= m;
                        conv[j] = 0.0;
                    }
                } else if total + total_skill > 100.0 {
                    let m = (100.0 - total_skill) / total;
                    total *= m;
                    for c in conv.iter_mut() {
                        *c *= m;
                    }
                }
                conversion_total = total + total_skill;
                for (j, to) in DMG_TYPES.iter().enumerate() {
                    let gain = (env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}DamageGainAs{to}"), &format!("DamageGainAs{to}")]) + skill[j] + conv[j]) / 100.0;
                    if gain > 0.0 {
                        conversion[j][i] = Some(damage * gain);
                    }
                }
            }
            overwhelm += env.enemy.sum(ModKind::Base, &qe, &["PhysicalOverwhelm"]) + env.player.sum(ModKind::Base, &q, &["EnemyPhysicalOverwhelm"]);
            enemy_pen[i] = pen;
            enemy_damage_mult[i] = mult;
            enemy_overwhelm[i] = overwhelm;
            total_enemy_damage_in += damage;
            let mut out = damage * (1.0 - conversion_total / 100.0) * mult * crit_effect;
            for (from, d) in conversion[i].iter().enumerate() {
                if let Some(d) = d {
                    let from_dt = DMG_TYPES[from];
                    let mut names: Vec<String> = vec!["Damage".into(), own.clone(), format!("{from_dt}Damage")];
                    if is_ele(i) {
                        names.push("ElementalDamage".into());
                    }
                    if is_ele(from) {
                        names.push("ElementalDamage".into());
                    }
                    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                    out += d * enemy_mod(&refs) * crit_effect;
                }
            }
            enemy_damage[i] = out;
            total_enemy_damage += out;
        }
    }
    if let (Some(c), Some(e)) = (crit_chance_out, crit_effect_out) {
        env.out("EnemyCritChance", c);
        env.out("EnemyCritEffect", e);
    }
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        env.out(&format!("{dt}EnemyPen"), enemy_pen[i]);
        env.out(&format!("{dt}EnemyDamageMult"), enemy_damage_mult[i]);
        env.out(&format!("{dt}EnemyOverwhelm"), enemy_overwhelm[i]);
        env.out(&format!("{dt}EnemyDamage"), enemy_damage[i]);
    }
    env.out("totalEnemyDamage", total_enemy_damage);
    env.out("totalEnemyDamageIn", total_enemy_damage_in);

    // Damage taken as.
    let mut shift = [[0.0f64; 5]; 5];
    let mut dot_shift = [[0.0f64; 5]; 5];
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let (mut dest_total, mut dot_total) = (0.0, 0.0);
        for (j, dest) in DMG_TYPES.iter().enumerate() {
            if j == i {
                continue;
            }
            let own = format!("{dt}DamageTakenAs{dest}");
            let d = if is_ele(i) { env.sum(ModKind::Base, &[&own, &format!("ElementalDamageTakenAs{dest}")]) } else { env.sum(ModKind::Base, &[&own]) };
            dot_shift[i][j] = d;
            dot_total += d;
            let own_hit = format!("{dt}DamageFromHitsTakenAs{dest}");
            let h = if is_ele(i) { env.sum(ModKind::Base, &[&own_hit, &format!("ElementalDamageFromHitsTakenAs{dest}")]) } else { env.sum(ModKind::Base, &[&own_hit]) };
            shift[i][j] = d + h;
            dest_total += shift[i][j];
        }
        dot_shift[i][i] = f64::max(100.0 - dot_total, 0.0);
        shift[i][i] = f64::max(100.0 - dest_total, 0.0);
    }
    let mut taken_damage = [0.0f64; 5];
    for i in 0..5 {
        taken_damage[i] = enemy_damage[i] * shift[i][i] / 100.0;
    }
    for i in 0..5 {
        for j in 0..5 {
            if i != j {
                taken_damage[j] += enemy_damage[i] * shift[i][j] / 100.0;
            }
        }
    }
    let mut total_taken = 0.0;
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        env.out(&format!("{dt}TakenDamage"), taken_damage[i]);
        total_taken += taken_damage[i];
    }
    env.out("totalTakenDamage", total_taken);

    // Taken multipliers (hit, per hit source, reflect, DoT). PoB pins `AnyTakenReflect` to
    // false ("needs a rework").
    out_bool(env, "AnyTakenReflect", false);
    let mut taken_reflect = [0.0f64; 5];
    let mut taken_dot_mult = [0.0f64; 5];
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let dmg_taken = format!("{dt}DamageTaken");
        let mut base_inc = env.sum(ModKind::Inc, &["DamageTaken", &dmg_taken]);
        let mut base_more = env.more(&["DamageTaken", &dmg_taken]);
        if is_ele(i) {
            base_inc += env.sum(ModKind::Inc, &["ElementalDamageTaken"]);
            base_more *= env.more(&["ElementalDamageTaken"]);
        }
        {
            let wh = format!("{dt}DamageTakenWhenHit");
            let mut inc = base_inc + env.sum(ModKind::Inc, &["DamageTakenWhenHit", &wh]);
            let mut more = base_more * env.more(&["DamageTakenWhenHit", &wh]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalDamageTakenWhenHit"]);
                more *= env.more(&["ElementalDamageTakenWhenHit"]);
            }
            env.out(&format!("{dt}TakenHitMult"), f64::max((1.0 + inc / 100.0) * more, 0.0));
            for hit in ["Attack", "Spell"] {
                let k = format!("{hit}DamageTaken");
                let ti = inc + env.sum(ModKind::Inc, &[&k]);
                let tm = more * env.more(&[&k]);
                let v = f64::max((1.0 + ti / 100.0) * tm, 0.0);
                env.out(&format!("{hit}TakenHitMult"), v);
                env.out(&format!("{dt}{hit}TakenHitMult"), v);
            }
            let rk = format!("{dt}ReflectedDamageTaken");
            inc += env.sum(ModKind::Inc, &["ReflectedDamageTaken", &rk]);
            more *= env.more(&["ReflectedDamageTaken", &rk]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalReflectedDamageTaken"]);
                more *= env.more(&["ElementalReflectedDamageTaken"]);
            }
            taken_reflect[i] = f64::max((1.0 + inc / 100.0) * more, 0.0);
            env.out(&format!("{dt}TakenReflect"), taken_reflect[i]);
        }
        {
            let ot = format!("{dt}DamageTakenOverTime");
            let mut inc = base_inc + env.sum(ModKind::Inc, &["DamageTakenOverTime", &ot]);
            let mut more = base_more * env.more(&["DamageTakenOverTime", &ot]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalDamageTakenOverTime"]);
                more *= env.more(&["ElementalDamageTakenOverTime"]);
            }
            let resist = if env.flag(&[&format!("SelfIgnore{dt}Resistance")]) { 0.0 } else { env.output.get(&format!("{dt}ResistOverTime")).unwrap_or_else(|| env.output.num(&format!("{dt}Resist"))) };
            let reduction = if env.flag(&[&format!("SelfIgnoreBase{dt}DamageReduction")]) { 0.0 } else { env.output.num(&format!("Base{dt}DamageReduction")) };
            taken_dot_mult[i] = f64::max((1.0 - resist / 100.0) * (1.0 - reduction / 100.0) * (1.0 + inc / 100.0) * more, 0.0);
            env.out(&format!("{dt}TakenDotMult"), taken_dot_mult[i]);
        }
    }

    // Hit mitigation per type.
    let enemy_impale_chance = {
        let qe = env.qe();
        let flags = if matches!(cat, "Melee" | "Projectile" | "Average") { ModFlags::ATTACK } else { ModFlags::NONE };
        let qi = QueryConfig { flags, keyword_flags: KeywordFlags::NONE, ..qe };
        env.enemy.sum(ModKind::Base, &qi, &["ImpaleChance"]) * (if cat == "Average" { 0.5 } else { 1.0 }) * (1.0 - env.output.num("ImpaleAvoidChance"))
    };
    let mut tc = TakenCtx { shift, armour_ratio: misc.armour_ratio, ..Default::default() };
    let mut total_taken_hit = 0.0;
    let mut taken_hit = [0.0f64; 5];
    let armour = o(env, "Armour");
    let armour_defense = o(env, "ArmourDefense");
    let evasion = o(env, "Evasion");
    let energy_shield = o(env, "EnergyShield");
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let resist = if env.flag(&[&format!("SelfIgnore{dt}Resistance")]) { 0.0 } else { env.output.get(&format!("{dt}ResistWhenHit")).unwrap_or_else(|| env.output.num(&format!("{dt}Resist"))) };
        let reduction = if env.flag(&[&format!("SelfIgnoreBase{dt}DamageReduction")]) {
            0.0
        } else {
            env.output.get(&format!("Base{dt}DamageReductionWhenHit")).unwrap_or_else(|| env.output.num(&format!("Base{dt}DamageReduction")))
        };
        let pen = if env.flag(&[&format!("SelfIgnore{dt}Resistance"), &format!("EnemyCannotPen{dt}Resistance")]) { 0.0 } else { enemy_pen[i] };
        let overwhelm = if env.flag(&[&format!("SelfIgnore{dt}DamageReduction")]) { 0.0 } else { enemy_overwhelm[i] };
        let damage = taken_damage[i];
        let mut impale = if enemy_impale_chance > 0.0 && i == PHYSICAL { damage * gm(env, "ImpaleStoredDamageBase", 0.1) } else { 0.0 };
        let mut armour_reduct = 0.0;
        let mut impale_armour_reduct = 0.0;
        let mut pct_armour = 0.0;
        if !env.flag(&[&format!("ArmourDoesNotApplyTo{dt}DamageTaken")]) {
            // `calcs.defence` adds `ArmourAppliesToPhysicalDamageTaken BASE 100`.
            pct_armour = env.sum(ModKind::Base, &[&format!("ArmourAppliesTo{dt}DamageTaken")]) + if i == PHYSICAL { 100.0 } else { 0.0 };
        }
        if is_ele(i) && !env.flag(&["ArmourDoesNotApplyToElementalDamageTaken"]) {
            pct_armour += env.sum(ModKind::Base, &["ArmourAppliesToElementalDamageTaken"]);
        }
        let mut applied = (armour * pct_armour / 100.0) * (1.0 + armour_defense);
        let pct_evasion = if !env.flag(&[&format!("EvasionDoesNotApplyTo{dt}DamageTaken")]) { env.sum(ModKind::Base, &[&format!("EvasionAppliesTo{dt}DamageTaken")]) } else { 0.0 };
        let pct_es = if !env.flag(&[&format!("EnergyShieldDoesNotApplyTo{dt}DamageTaken")]) { env.sum(ModKind::Base, &[&format!("EnergyShieldAppliesTo{dt}DamageTaken")]) } else { 0.0 };
        if pct_evasion > 0.0 {
            applied += f64::max(evasion * pct_evasion / 100.0, 0.0);
        }
        if pct_es > 0.0 {
            applied += f64::max(energy_shield * pct_es / 100.0, 0.0);
        }
        let res_mult = 1.0 - (if resist > 0.0 { f64::max(resist - pen, 0.0) } else { resist }) / 100.0;
        let mut flat = env.sum(ModKind::Base, &["DamageTaken", &format!("{dt}DamageTaken"), "DamageTakenWhenHit", &format!("{dt}DamageTakenWhenHit")]);
        match cat {
            "Melee" | "Projectile" => flat += env.sum(ModKind::Base, &["DamageTakenFromAttacks", &format!("{dt}DamageTakenFromAttacks"), &format!("{dt}DamageTakenFrom{cat}Attacks")]),
            "Spell" | "SpellProjectile" => flat += env.sum(ModKind::Base, &["DamageTakenFromSpells", &format!("{dt}DamageTakenFromSpells"), &format!("{dt}DamageTakenFromSpellProjectiles")]),
            "Average" => {
                flat += env.sum(ModKind::Base, &["DamageTakenFromAttacks", &format!("{dt}DamageTakenFromAttacks")]) / 2.0
                    + env.sum(ModKind::Base, &[&format!("{dt}DamageTakenFromProjectileAttacks")]) / 4.0
                    + env.sum(ModKind::Base, &["DamageTakenFromSpells", &format!("{dt}DamageTakenFromSpells")]) / 2.0
                    + env.sum(ModKind::Base, &["DamageTakenFromSpellProjectiles", &format!("{dt}DamageTakenFromSpellProjectiles")]) / 4.0
            }
            _ => {}
        }
        env.out(&format!("{dt}takenFlat"), flat);
        let dr_max = o(env, &format!("{dt}DamageReductionMax"));
        if applied > 0.0 {
            armour_reduct = f64::min(dr_max, armour_reduction(applied, damage, misc.armour_ratio));
            if impale > 0.0 {
                impale_armour_reduct = f64::min(dr_max, armour_reduction(applied, impale, misc.armour_ratio));
            }
        }
        let total_reduct = f64::min(dr_max, armour_reduct + reduction);
        let reduct_mult = 1.0 - f64::max(f64::min(dr_max, total_reduct - overwhelm), 0.0) / 100.0;
        env.out(&format!("{dt}DamageReduction"), 100.0 - reduct_mult * 100.0);
        if impale > 0.0 {
            impale = impale * res_mult * (1.0 - f64::max(f64::min(dr_max, f64::min(dr_max, impale_armour_reduct + reduction) - overwhelm), 0.0) / 100.0);
            impale = impale * enemy_impale_chance / 100.0 * 5.0 * taken_reflect[i];
        }
        let supp_chance = o(env, "EffectiveSpellSuppressionChance");
        let supp_effect = o(env, "SpellSuppressionEffect");
        let (taken_mult, supp_mult) = match cat {
            "Melee" | "Projectile" => (o(env, &format!("{dt}AttackTakenHitMult")), 1.0),
            "Spell" | "SpellProjectile" => (o(env, &format!("{dt}SpellTakenHitMult")), if supp_chance == 100.0 { 1.0 - supp_effect / 100.0 } else { 1.0 }),
            "Average" => ((o(env, &format!("{dt}SpellTakenHitMult")) + o(env, &format!("{dt}AttackTakenHitMult"))) / 2.0, if supp_chance == 100.0 { 1.0 - supp_effect / 100.0 / 2.0 } else { 1.0 }),
            _ => (o(env, &format!("{dt}TakenHitMult")), 1.0),
        };
        let deflect_multi = if o(env, "DeflectChance") == 100.0 { 1.0 - o(env, "DeflectEffect") / 100.0 } else { 1.0 };
        env.out(&format!("{dt}EffectiveAppliedArmour"), applied);
        env.out(&format!("{dt}ResistTakenHitMulti"), res_mult);
        let after = taken_mult * supp_mult * deflect_multi;
        env.out(&format!("{dt}AfterReductionTakenHitMulti"), after);
        let base_mult = res_mult * reduct_mult;
        env.out(&format!("{dt}BaseTakenHitMult"), base_mult * after);
        taken_hit[i] = f64::max(damage * base_mult + flat, 0.0) * after + impale;
        env.out(&format!("{dt}TakenHit"), taken_hit[i]);
        env.out(&format!("{dt}TakenHitMult"), if damage > 0.0 { taken_hit[i] / damage } else { 0.0 });
        total_taken_hit += taken_hit[i];
        tc.taken_flat[i] = flat;
        tc.effective_applied_armour[i] = applied;
        tc.flat_dr[i] = reduction;
        tc.overwhelm[i] = overwhelm;
        tc.dr_max[i] = dr_max;
        tc.resist_mult[i] = res_mult;
        tc.after_reduction[i] = after;
    }
    env.out("totalTakenHit", total_taken_hit);

    // Stun.
    {
        let mut base = if env.flag(&["StunThresholdBasedOnEnergyShieldInsteadOfLife"]) {
            o(env, "EnergyShield") * env.sum(ModKind::Base, &["StunThresholdEnergyShieldPercent"]) / 100.0
        } else if env.flag(&["StunThresholdBasedOnManaInsteadOfLife"]) {
            o(env, "Mana") * env.sum(ModKind::Base, &["StunThresholdManaPercent"]) / 100.0
        } else if env.flag(&["ChaosInoculation"]) {
            env.sum(ModKind::Base, &["Life"])
        } else {
            o(env, "Life")
        };
        if env.flag(&["AddESToStunThreshold"]) {
            base += o(env, "EnergyShield") * env.sum(ModKind::Base, &["ESToStunThresholdPercent"]) / 100.0;
        }
        let inc = 1.0 + env.sum(ModKind::Inc, &["StunThreshold"]) / 100.0;
        let more = env.more(&["StunThreshold"]);
        let threshold = (base + env.sum(ModKind::Base, &["StunThreshold"])) * inc * more;
        env.out("StunThreshold", threshold);
        let mut not_avoid = if env.flag(&["StunImmune"]) { 0.0 } else { 100.0 - f64::min(env.sum(ModKind::Base, &["AvoidStun"]), 100.0) };
        if o(env, "EnergyShield") > total_taken_hit && !env.flag(&["EnergyShieldProtectsMana"]) {
            not_avoid *= 0.5;
        }
        env.out("StunAvoidChance", 100.0 - not_avoid);
        if 100.0 - not_avoid >= 100.0 {
            env.out("StunDuration", 0.0);
            env.out("BlockDuration", 0.0);
        } else {
            let dur = 1.0 + env.sum(ModKind::Inc, &["StunDuration"]) / 100.0;
            let base_dur = gm(env, "StunBaseDuration", 0.35);
            let rec = 1.0 + env.sum(ModKind::Inc, &["StunRecovery"]) / 100.0;
            let rec_block = 1.0 + env.sum(ModKind::Inc, &["StunRecovery", "BlockRecovery"]) / 100.0;
            let tick = gm(env, "ServerTickRate", 1.0 / 0.033);
            env.out("StunDuration", libm::ceil(base_dur * dur / rec * tick) / tick);
            env.out("BlockDuration", libm::ceil(base_dur * dur / rec_block * tick) / tick);
        }
        let v = f64::min(env.sum(ModKind::Base, &["AvoidInterruptStun"]), 100.0);
        env.out("InterruptStunAvoidChance", v);
        let mut eff = total_taken_hit + taken_hit[PHYSICAL] * 0.25;
        if cat != "Average" {
            eff = eff * gm(env, "PhysicalStunMult", 1.0) * (1.0 + gm(env, "MeleeStunMult", 0.0) * 3.0) / 4.0;
        } else if cat != "Melee" {
            eff *= gm(env, "PhysicalStunMult", 1.0);
        }
        let base_chance = f64::min(gm(env, "StunBaseMult", 1.0) * eff / threshold, 100.0);
        let min_needed = gm(env, "MinStunChanceNeeded", 0.0);
        env.out("SelfStunChance", (if base_chance > min_needed { base_chance } else { 0.0 }) * not_avoid / 100.0);
    }

    // Recoverable life and life loss prevention.
    let mut recoverable = o(env, "LifeUnreserved");
    if env.config_low_life {
        let pct = env.output.get("LowLifePercentage").unwrap_or_else(|| env.game.misc("LowPoolThreshold"));
        recoverable = f64::min(o(env, "Life") * pct / 100.0, o(env, "LifeUnreserved"));
    }
    if env.flag(&["DamageInsteadReservesLife"]) {
        recoverable = (o(env, "LifeCancellableReservation") / 100.0) * o(env, "Life");
    }
    recoverable = f64::max(recoverable, 1.0);
    env.out("LifeRecoverable", recoverable);
    {
        let prevented = f64::min(env.sum(ModKind::Base, &["LifeLossPrevented"]), 100.0);
        env.out("preventedLifeLoss", prevented);
        let below_half = env.sum(ModKind::Base, &["LifeLossBelowHalfPrevented"]);
        let pbh = (1.0 - prevented / 100.0) * below_half;
        env.out("preventedLifeLossBelowHalf", pbh);
        let total = if !env.config_low_life {
            let portion = f64::min(o(env, "Life") * 0.5 / recoverable, 1.0);
            prevented + pbh * portion
        } else {
            prevented + pbh
        };
        env.out("preventedLifeLossTotal", total);
        let hp = life_hit_pool_with_loss_prevention(recoverable, o(env, "Life"), prevented, below_half);
        env.out("LifeHitPool", hp);
    }

    // Energy Shield bypass.
    res.any_bypass = false;
    let mut minimum_bypass: f64 = 100.0;
    let unblocked_bypass = env.flag(&["UnblockedDamageDoesBypassES"]);
    for dt in DMG_TYPES {
        let k = format!("{dt}EnergyShieldBypass");
        let mut v = if unblocked_bypass {
            res.any_bypass = true;
            100.0
        } else {
            let v = env.override_num(&[&k]).unwrap_or_else(|| env.sum(ModKind::Base, &[&k]));
            if v != 0.0 {
                res.any_bypass = true;
            }
            v
        };
        v = f64::max(f64::min(v, 100.0), 0.0);
        env.out(&k, v);
        minimum_bypass = f64::min(minimum_bypass, v);
    }
    env.out("MinimumBypass", minimum_bypass);
    out_bool(env, "AnyBypass", res.any_bypass);

    // Mind over Matter.
    let es_protects_mana = env.flag(&["EnergyShieldProtectsMana"]);
    let life_recoverable = recoverable;
    let life_hit_pool = o(env, "LifeHitPool");
    let es_cap = o(env, "EnergyShieldRecoveryCap");
    let mana_unreserved = f64::max(env.output.get("ManaUnreserved").unwrap_or(0.0), 0.0);
    let shared_mom = f64::min(env.sum(ModKind::Base, &["DamageTakenFromManaBeforeLife"]), 100.0);
    env.out("sharedMindOverMatter", shared_mom);
    let mom_pools = |mom: f64, mut pool: f64, mut hit_pool: f64| -> (f64, f64) {
        let protected = pool / (mom / 100.0) * (1.0 - mom / 100.0);
        let hit_protected = hit_pool / (mom / 100.0) * (1.0 - mom / 100.0);
        if mom >= 100.0 {
            pool += life_recoverable;
            hit_pool += life_hit_pool;
            (pool, hit_pool)
        } else {
            (
                f64::max(life_recoverable - protected, 0.0) + f64::min(life_recoverable, protected) / (1.0 - mom / 100.0),
                f64::max(life_hit_pool - hit_protected, 0.0) + f64::min(life_hit_pool, hit_protected) / (1.0 - mom / 100.0),
            )
        }
    };
    let (shared_mel, shared_hit) = if shared_mom > 0.0 {
        res.only_shared_mind_over_matter = true;
        let mut pool = mana_unreserved;
        let mut hit_pool = pool;
        let es_bypass = minimum_bypass / 100.0;
        if es_protects_mana && es_bypass < 1.0 {
            if es_bypass > 0.0 {
                let mana_protected = f64::min(pool / es_bypass - pool, es_cap);
                pool = f64::max(pool - mana_protected, -life_recoverable) + f64::min(pool + life_recoverable, mana_protected) / es_bypass;
                hit_pool = f64::max(hit_pool - mana_protected, -life_hit_pool) + f64::min(hit_pool + life_hit_pool, mana_protected) / es_bypass;
            } else {
                pool += es_cap;
                hit_pool = pool;
            }
        }
        mom_pools(shared_mom, pool, hit_pool)
    } else {
        (life_recoverable, life_hit_pool)
    };
    env.out("sharedManaEffectiveLife", shared_mel);
    env.out("sharedMoMHitPool", shared_hit);
    for dt in DMG_TYPES {
        let own = f64::min(env.sum(ModKind::Base, &[&format!("{dt}DamageTakenFromManaBeforeLife")]), 100.0 - shared_mom);
        env.out(&format!("{dt}MindOverMatter"), own);
        let bypass = o(env, &format!("{dt}EnergyShieldBypass"));
        let (mel, hit) = if own > 0.0 || (bypass > minimum_bypass && shared_mom > 0.0) {
            let mom = own + shared_mom;
            res.section_any_specific_types = true;
            res.any_specific_mind_over_matter = true;
            res.only_shared_mind_over_matter = false;
            let mut pool = mana_unreserved;
            let mut hit_pool = pool;
            if es_protects_mana && bypass < 100.0 {
                if bypass > 0.0 {
                    let mana_protected = es_cap / (1.0 - bypass / 100.0) * (bypass / 100.0);
                    pool = f64::max(pool - mana_protected, -life_recoverable) + f64::min(pool + life_recoverable, mana_protected) / (bypass / 100.0);
                    hit_pool = f64::max(hit_pool - mana_protected, -life_hit_pool) + f64::min(hit_pool + life_hit_pool, mana_protected) / (bypass / 100.0);
                } else {
                    pool += es_cap;
                    hit_pool = pool;
                }
            }
            mom_pools(mom, pool, hit_pool)
        } else {
            (shared_mel, shared_hit)
        };
        env.out(&format!("{dt}ManaEffectiveLife"), mel);
        env.out(&format!("{dt}MoMHitPool"), hit);
    }
    out_bool(env, "OnlySharedMindOverMatter", res.only_shared_mind_over_matter);
    out_bool(env, "AnySpecificMindOverMatter", res.any_specific_mind_over_matter);

    // Guard.
    let shared_guard_rate = f64::min(env.sum(ModKind::Base, &["GuardAbsorbRate"]), 100.0);
    env.out("sharedGuardAbsorbRate", shared_guard_rate);
    if shared_guard_rate > 0.0 {
        let v = env.val("GuardAbsorbLimit");
        env.out("sharedGuardAbsorb", v);
    }
    for dt in DMG_TYPES {
        let rate = f64::min(env.sum(ModKind::Base, &[&format!("{dt}GuardAbsorbRate")]), 100.0);
        env.out(&format!("{dt}GuardAbsorbRate"), rate);
        if rate > 0.0 {
            res.section_any_specific_types = true;
            res.any_guard = true;
            let v = env.val(&format!("{dt}GuardAbsorbLimit"));
            env.out(&format!("{dt}GuardAbsorb"), v);
        }
    }
    out_bool(env, "AnyGuard", res.any_guard);

    // Aegis.
    let shared_aegis = env.max(&["AegisValue"]).unwrap_or(0.0);
    let shared_ele_aegis = env.max(&["ElementalAegisValue"]).unwrap_or(0.0);
    env.out("sharedAegis", shared_aegis);
    env.out("sharedElementalAegis", shared_ele_aegis);
    res.any_aegis = shared_aegis > 0.0 || shared_ele_aegis > 0.0;
    if shared_ele_aegis > 0.0 {
        res.section_any_specific_types = true;
    }
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let a = env.max(&[&format!("{dt}AegisValue")]).unwrap_or(0.0);
        if a > 0.0 {
            res.section_any_specific_types = true;
            res.any_aegis = true;
        }
        let a = if a > 0.0 { a } else { 0.0 };
        env.out(&format!("{dt}Aegis"), a);
        if is_ele(i) {
            env.out(&format!("{dt}AegisDisplay"), a + shared_ele_aegis);
        }
    }
    out_bool(env, "AnyAegis", res.any_aegis);
    out_bool(env, "ehpSectionAnySpecificTypes", res.section_any_specific_types);

    // Frost shield, allies taken before you, soul link.
    let v = env.sum(ModKind::Base, &["FrostGlobeHealth"]);
    env.out("FrostShieldLife", v);
    let v = env.sum(ModKind::Base, &["FrostGlobeDamageMitigation"]);
    env.out("FrostShieldDamageMitigation", v);
    crate::defence::allies_taken_before_you(env);
    let soul = env.sum(ModKind::Base, &["TakenFromParentESBeforeYou"]);
    if soul != 0.0 {
        env.out("SoulLinkMitigation", soul);
        let v = env.parent.map(|_| 0.0).unwrap_or(0.0);
        env.out("AlliedEnergyShield", v);
    } else {
        let party = env.sum(ModKind::Base, &["TakenFromPartyMemberESBeforeYou"]);
        env.out("SoulLinkMitigation", party);
        if party != 0.0 {
            // Party members are not modelled: their Energy Shield is 0.
            env.out("AlliedEnergyShield", 0.0);
        }
    }
    let v = env.sum(ModKind::Base, &["VaalArcticArmourMaxHits"]);
    env.out("VaalArcticArmourLife", v);
    let v = f64::min(-env.sum(ModKind::More, &["VaalArcticArmourMitigation"]) / 100.0, 1.0);
    env.out("VaalArcticArmourMitigation", v);

    // Total pools.
    let ward_bypass_zero = env.sum(ModKind::Base, &["WardBypass"]) == 0.0;
    let ward = if ward_bypass_zero { o(env, "Ward") } else { 0.0 };
    let chaos_not_double = env.flag(&["ChaosNotDoubleESDamage"]);
    let eternal = env.flag(&["EternalLife"]);
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let mut pool = o(env, &format!("{dt}ManaEffectiveLife"));
        let mut hit_pool = o(env, &format!("{dt}MoMHitPool"));
        let es_bypass = o(env, &format!("{dt}EnergyShieldBypass")) / 100.0;
        let mult = if i == CHAOS && !chaos_not_double { 2.0 } else { 1.0 };
        if eternal {
            pool += es_cap / (1.0 - es_bypass) / mult;
            hit_pool += es_cap / (1.0 - es_bypass) / mult;
        } else if es_bypass < 1.0 {
            if es_bypass > 0.0 {
                let protected = es_cap / (1.0 - es_bypass) * es_bypass / mult;
                pool = f64::max(pool - protected, 0.0) + f64::min(pool, protected) / es_bypass;
                hit_pool = f64::max(hit_pool - protected, 0.0) + f64::min(hit_pool, protected) / es_bypass;
            } else {
                pool += es_cap / mult;
                hit_pool += es_cap / mult;
            }
        }
        env.out(&format!("{dt}TotalPool"), pool + ward);
        env.out(&format!("{dt}TotalHitPool"), hit_pool);
    }

    let ctx = PoolCtx::of(env);
    let mut track = HitsTracking::default();
    if !dot {
        {
            let mut din = DamageIn::new(taken_hit);
            din.limit_speedup = o(env, "preventedLifeLossTotal") > 0.0;
            let n = number_of_hits_to_die(&ctx, &mut din, misc.speed_up, misc.max_damage, misc.max_iterations, &mut track);
            env.out("NumberOfDamagingHits", n);
        }
        {
            let mut block = o(env, "EffectiveBlockChance") / 100.0;
            if cat != "Melee" && cat != "Untyped" {
                block = o(env, &format!("Effective{cat}BlockChance")) / 100.0;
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
            let gain_when_hit = if !disable_gain { gain.life != 0.0 || gain.mana != 0.0 || gain.energy_shield != 0.0 || gain.ward != 0.0 } else {
                gain = GainWhenHit::default();
                false
            };
            let avoid_cap = gm(env, "AvoidChanceCap", 75.0);
            let mut damage = [0.0f64; 5];
            for (i, dt) in DMG_TYPES.iter().enumerate() {
                let mut avoid = 0.0;
                if specific_avoid {
                    avoid = f64::min(o(env, &format!("Avoid{dt}DamageChance")) + extra_avoid, avoid_cap);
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
                let n = number_of_hits_to_die(&ctx, &mut din, misc.speed_up, misc.max_damage, misc.max_iterations, &mut t2);
                track.iteration_limit_hit |= t2.iteration_limit_hit;
                if tracked.0 {
                    for (i, dt) in DMG_TYPES.iter().enumerate() {
                        env.out(&format!("{dt}RecoupableDamageTaken"), t2.recoupable[i]);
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
        recoup(env, &res);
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

    // Maximum hit taken.
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let key = format!("{dt}TotalHitPool");
        let mut pool = o(env, &key);
        if ward_bypass_zero {
            pool += o(env, "Ward");
        }
        pool += f64::max(f64::max(o(env, &format!("{dt}Aegis")), shared_aegis), if is_ele(i) { o(env, &format!("{dt}AegisDisplay")) } else { 0.0 });
        // `output.sharedGuardAbsorbRate or 0 + …` parses as `sharedGuardAbsorbRate or (…)`.
        let guard_rate = shared_guard_rate;
        if guard_rate > 0.0 {
            let guard_absorb = o(env, "sharedGuardAbsorb");
            if guard_rate >= 100.0 {
                pool += guard_absorb;
            } else {
                let protected = guard_absorb / (guard_rate / 100.0) * (1.0 - guard_rate / 100.0);
                pool = f64::max(pool - protected, 0.0) + f64::min(pool, protected) / (1.0 - guard_rate / 100.0);
            }
        }
        let share = |pool: f64, life: f64, pct: f64| -> f64 {
            let protected = life / (pct / 100.0) * (1.0 - pct / 100.0);
            f64::max(pool - protected, 0.0) + f64::min(pool, protected) / (1.0 - pct / 100.0)
        };
        if o(env, "FrostShieldLife") > 0.0 {
            pool = share(pool, o(env, "FrostShieldLife"), o(env, "FrostShieldDamageMitigation"));
        }
        for (life, pct) in [
            ("TotalSpectreLife", "SpectreAllyDamageMitigation"),
            ("TotalTotemLife", "TotemAllyDamageMitigation"),
            ("TotalVaalRejuvenationTotemLife", "VaalRejuvenationTotemAllyDamageMitigation"),
            ("TotalRadianceSentinelLife", "RadianceSentinelAllyDamageMitigation"),
        ] {
            if env.output.get(life).is_some_and(|v| v > 0.0) {
                pool = share(pool, o(env, life), o(env, pct));
            }
        }
        if env.output.get("TotalCompanionLife").is_some_and(|v| v > 0.0) {
            if o(env, "CompanionAllyDamageMitigation") >= 100.0 {
                pool += o(env, "TotalCompanionLife");
            } else {
                pool = share(pool, o(env, "TotalCompanionLife"), o(env, "CompanionAllyDamageMitigation"));
            }
        }
        if env.output.get("AlliedEnergyShield").is_some_and(|v| v > 0.0) {
            pool = share(pool, o(env, "AlliedEnergyShield"), o(env, "SoulLinkMitigation"));
        }
        env.out(&key, pool);
    }
    tc.vaal_arctic = o(env, "VaalArcticArmourMitigation");
    let mut max_hits = [0.0f64; 5];
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let mut part_min = f64::INFINITY;
        let mut smoothing = false;
        for (j, cdt) in DMG_TYPES.iter().enumerate() {
            let convert = shift[i][j];
            let flat = o(env, &format!("{cdt}takenFlat"));
            if !(convert > 0.0 || flat != 0.0) {
                continue;
            }
            let applied = o(env, &format!("{cdt}EffectiveAppliedArmour"));
            let dcm = convert / 100.0;
            let total_hit_pool = o(env, &format!("{cdt}TotalHitPool"));
            let total_taken_multi = o(env, &format!("{cdt}AfterReductionTakenHitMulti")) * (1.0 - o(env, "VaalArcticArmourMitigation"));
            let hit_taken = if dcm <= 0.0 {
                let without = f64::max(flat, 0.0) * total_taken_multi;
                if without >= total_hit_pool {
                    0.0
                } else {
                    f64::INFINITY
                }
            } else if applied == 0.0 && convert == 100.0 {
                let dr_multi = o(env, &format!("{cdt}ResistTakenHitMulti")) * (1.0 - o(env, &format!("{cdt}DamageReduction")) / 100.0);
                f64::max(total_hit_pool / dcm / dr_multi - flat, 0.0) / total_taken_multi
            } else {
                let trm = o(env, &format!("{cdt}ResistTakenHitMulti"));
                let reduction = if env.flag(&[&format!("SelfIgnoreBase{cdt}DamageReduction")]) {
                    0.0
                } else {
                    env.output.get(&format!("Base{cdt}DamageReductionWhenHit")).unwrap_or_else(|| o(env, &format!("Base{cdt}DamageReduction")))
                };
                let overwhelm = if env.flag(&[&format!("SelfIgnore{cdt}DamageReduction")]) { 0.0 } else { o(env, &format!("{cdt}EnemyOverwhelm")) };
                let flat_dr = reduction / 100.0;
                let omf = 1.0 - flat_dr + overwhelm / 100.0;
                let hp = (total_hit_pool / total_taken_multi - flat) / (dcm * trm);
                let a = misc.armour_ratio * dcm * omf;
                let b = applied * omf - applied - hp * misc.armour_ratio * dcm;
                let c = -hp * applied;
                let raw = if a != 0.0 { (f64::sqrt(f64::max(b * b - 4.0 * a * c, 0.0)) - b) / (2.0 * a) } else { f64::INFINITY };
                let no_dr = total_hit_pool / dcm / trm / total_taken_multi * (1.0 - flat * total_taken_multi / total_hit_pool);
                let max_dr = no_dr / (1.0 - (o(env, &format!("{dt}DamageReductionMax")) - overwhelm) / 100.0);
                smoothing = smoothing || convert != 100.0;
                libm::floor(f64::max(f64::min(raw, max_dr), no_dr))
            };
            part_min = f64::min(part_min, hit_taken);
        }
        let enemy_mult = enemy_damage_mult[i];
        let final_max_hit = if part_min == f64::INFINITY {
            f64::INFINITY
        } else if smoothing {
            let mut incoming = part_min;
            let mut previous: Option<f64> = None;
            for n in 1..=misc.smoothing_passes {
                let (_, parts) = taken_hit_from_damage(&tc, incoming, i);
                let pools = reduce_pools_by_damage(&ctx, None, &parts);
                let overkill = pools.overkill - pools.hit_pool_remaining;
                let mut ratio: f64 = 0.0;
                for (k, p) in parts.iter().enumerate() {
                    if p.is_some() {
                        let part_pool = o(env, &format!("{}TotalHitPool", DMG_TYPES[k]));
                        if part_pool > 0.0 {
                            ratio = f64::max(ratio, (overkill + part_pool) / part_pool);
                        }
                    }
                }
                if ratio <= 0.0 {
                    ratio = 1.0;
                }
                let mut step = 1.0;
                if let Some(prev) = previous {
                    if n > 1 && prev != 0.0 && !prev.is_nan() {
                        step = f64::min(f64::abs((overkill - prev) / prev), 2.0);
                    }
                }
                let adjust = if step > 1.0 {
                    -overkill / step
                } else if n > 1 {
                    -overkill * step
                } else {
                    0.0
                };
                previous = Some(overkill);
                incoming = (incoming + adjust) / f64::sqrt(ratio);
                if overkill < 1.0 && overkill > -1.0 {
                    break;
                }
            }
            round0(incoming / enemy_mult)
        } else {
            round0(part_min / enemy_mult)
        };
        max_hits[i] = final_max_hit;
        env.out(&format!("{dt}MaximumHitTaken"), final_max_hit);
    }
    let (mut minimum, mut second) = (f64::INFINITY, f64::INFINITY);
    for v in max_hits {
        if v < minimum {
            second = minimum;
            minimum = v;
        } else if v < second {
            second = v;
        }
    }
    env.out("SecondMinimalMaximumHitTaken", second);

    // Effective health pool vs DoTs.
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let v = o(env, &format!("{dt}TotalPool")) / taken_dot_mult[i];
        env.out(&format!("{dt}DotEHP"), v);
    }

    // Build degens.
    let mut total_degen = 0.0;
    let mut build_degen: [Option<f64>; 5] = [None; 5];
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let base = env.sum(ModKind::Base, &[&format!("{dt}Degen")]);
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
    for (j, dt) in DMG_TYPES.iter().enumerate() {
        if let Some(v) = build_degen[j] {
            env.out(&format!("{dt}BuildDegen"), v);
        }
    }
    if total_degen == 0.0 {
        env.output.remove("TotalBuildDegen");
    } else {
        env.out("TotalBuildDegen", total_degen);
        let (mut life_d, mut mana_d, mut es_d) = (0.0, 0.0, 0.0);
        let es_regen = o(env, "EnergyShieldRegenRecovery");
        for (j, dt) in DMG_TYPES.iter().enumerate() {
            let Some(bd) = build_degen[j] else { continue };
            let from_mana = o(env, &format!("{dt}MindOverMatter")) + shared_mom;
            let bypass = o(env, &format!("{dt}EnergyShieldBypass"));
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
    res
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
// @spec CAP-08#6.5
fn self_ailment_stats(env: &Env<'_>, ailment: &str) -> (f64, f64, f64) {
    let elemental = ailment != "Poison";
    let avoid = if elemental {
        let shock_all = env.flag(&["ShockAvoidAppliesToElementalAilments"]) && ailment != "Shock";
        if env.flag(&[&format!("{ailment}Immune"), "ElementalAilmentImmune"]) {
            100.0
        } else {
            libm::floor(f64::min(env.sum(ModKind::Base, &[&format!("Avoid{ailment}"), "AvoidAilments", "AvoidElementalAilments"]) + if shock_all { env.sum(ModKind::Base, &["AvoidShock"]) } else { 0.0 }, 100.0))
        }
    } else if env.flag(&[&format!("{ailment}Immune")]) {
        100.0
    } else {
        libm::floor(f64::min(env.sum(ModKind::Base, &[&format!("Avoid{ailment}"), "AvoidAilments"]), 100.0))
    };
    let expiration = env.sum(ModKind::Base, &["SelfDebuffExpirationRate"]);
    let dur_name = format!("Self{ailment}Duration");
    let duration = if elemental {
        let ignite_all = env.flag(&["IgniteDurationAppliesToElementalAilments"]) && ailment != "Ignite";
        let names = [dur_name.as_str(), "SelfAilmentDuration", "SelfElementalAilmentDuration"];
        let more = env.more(&names) * if ignite_all { env.more(&["SelfIgniteDuration"]) } else { 1.0 };
        let inc = (100.0 + env.sum(ModKind::Inc, &names) + if ignite_all { env.sum(ModKind::Inc, &["SelfIgniteDuration"]) } else { 0.0 }) * 100.0;
        more * inc / (100.0 + expiration + env.sum(ModKind::Base, &[&format!("Self{ailment}DebuffExpirationRate")]))
    } else {
        let names = [dur_name.as_str(), "SelfAilmentDuration"];
        let more = env.more(&names);
        let inc = (100.0 + env.sum(ModKind::Inc, &names)) * 100.0;
        inc * more / (100.0 + expiration + env.sum(ModKind::Base, &[&format!("Self{ailment}DebuffExpirationRate")]))
    };
    let mag = format!("Enemy{ailment}Magnitude");
    let mag_names = [mag.as_str(), "AilmentMagnitude"];
    let magnitude = if env.flag(&[&format!("Condition:{ailment}edSelf")]) {
        env.calc_mod(&mag_names)
    } else {
        let qe = env.qe();
        (1.0 + env.enemy.sum(ModKind::Inc, &qe, &mag_names) / 100.0) * env.enemy.more(&qe, &mag_names)
    };
    let effect = env.calc_mod(&[&format!("Self{ailment}Effect")]) * magnitude * 100.0;
    (effect, avoid, duration)
}

/// Enemy ailment / DoT degen and the comprehensive net regen (CalcDefence.lua 4025–4282):
/// `<Type>EnemyDegen`, `TotalDegen`, `ComprehensiveNet{Life,Mana,EnergyShield,Ward}Regen`
/// and `ComprehensiveTotalNetRegen`.
// @spec CAP-08#6.5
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
        for (i, dt) in DMG_TYPES.iter().enumerate() {
            let base = enemy_input(env, config, &format!("enemy{dt}Damage")).unwrap_or(0.0);
            if base > 0.0 {
                add(i, base, &mut enemy_degen);
            }
        }
    } else {
        // (ailment, final damage type, source damage types)
        let all_ignites = env.enemy.flag(&qe, &["AllDamageIgnites"]);
        let mut ailments: Vec<(&str, usize, Vec<usize>)> = Vec::new();
        if enemy_bleed_chance > 0.0 {
            ailments.push(("Bleed", PHYSICAL, vec![PHYSICAL]));
        }
        if enemy_ignite_chance > 0.0 {
            ailments.push(("Ignite", FIRE, if all_ignites { (0..5).collect() } else { vec![FIRE] }));
        }
        if enemy_poison_chance > 0.0 {
            ailments.push(("Poison", CHAOS, vec![PHYSICAL, CHAOS]));
        }
        let crit_effect = o(env, "EnemyCritEffect");
        for (source, damage_type, sources) in ailments {
            let mut base: f64 = sources.iter().map(|&s| o(env, &format!("{}TakenDamage", DMG_TYPES[s]))).sum();
            let self_effect = if source == "Ignite" { ignite_effect } else if source == "Poison" { poison_effect } else { 0.0 };
            base = base * env.game.misc(&format!("{source}PercentBase")) * (crit_ailment_effect / crit_effect) * self_effect / 100.0;
            if base > 0.0 {
                add(damage_type, base, &mut enemy_degen);
            }
        }
    }
    for (j, dt) in DMG_TYPES.iter().enumerate() {
        if let Some(v) = enemy_degen[j] {
            env.out(&format!("{dt}EnemyDegen"), v);
        }
    }
    if total == c.total_build_degen {
        env.output.remove("TotalDegen");
        return;
    }
    env.out("TotalDegen", total);
    let es_regen = o(env, "EnergyShieldRegenRecovery");
    let (mut life_d, mut mana_d, mut es_d) = (0.0, 0.0, 0.0);
    for (j, dt) in DMG_TYPES.iter().enumerate() {
        let type_degen = c.build_degen[j].unwrap_or(0.0) + enemy_degen[j].unwrap_or(0.0);
        if type_degen == 0.0 {
            continue;
        }
        let from_mana = o(env, &format!("{dt}MindOverMatter")) + c.shared_mom;
        let bypass = o(env, &format!("{dt}EnergyShieldBypass"));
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
// @spec CAP-08#6.5
fn recoup(env: &mut Env<'_>, _res: &EhpResult) {
    let o = |env: &Env<'_>, k: &str| env.output.num(k);
    let mut total = 0.0;
    let mut total_ele = 0.0;
    let phys_mitigated = o(env, "NumberOfMitigatedDamagingHits") * (o(env, "PhysicalTakenDamage") - o(env, "PhysicalTakenHit"));
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let v = o(env, &format!("{dt}RecoupableDamageTaken"));
        total += v;
        if is_ele(i) {
            total_ele += v;
        }
    }
    let types = ["Life", "Mana", "EnergyShield"];
    let mut extra: [Option<(f64, f64)>; 3] = [None; 3];
    let survival = o(env, "EHPSurvivalTime");
    for (i, rt) in types.iter().enumerate() {
        let base_time = if env.flag(&[&format!("4Second{rt}Recoup")]) || env.flag(&["4SecondRecoup"]) { 4.0 } else { 8.0 };
        // Phase 11: "increased speed of Recoup effects" shortens the duration (mechanics::poe2_stats).
        let time = crate::mechanics::poe2_stats::recoup_time(base_time, crate::mechanics::poe2_stats::recoup_speed_inc(env));
        let mut rec = o(env, &format!("{rt}Recoup")) / 100.0 * total;
        let ele = o(env, &format!("Elemental{rt}Recoup"));
        if ele > 0.0 && total_ele > 0.0 {
            rec += ele / 100.0 * total_ele;
        }
        for dt in DMG_TYPES {
            let r = o(env, &format!("{dt}{rt}Recoup"));
            let taken = o(env, &format!("{dt}RecoupableDamageTaken"));
            if r > 0.0 && taken > 0.0 {
                rec += r / 100.0 * taken;
            }
        }
        env.out(&format!("Total{rt}RecoupRecovery"), rec);
        let mut pseudo = o(env, &format!("PhysicalDamageMitigated{rt}PseudoRecoup")) / 100.0 * phys_mitigated;
        let duration = env.output.get(&format!("PhysicalDamageMitigated{rt}PseudoRecoupDuration")).unwrap_or(4.0);
        if pseudo != 0.0 {
            for (j, other) in types.iter().enumerate().skip(i + 1) {
                if env.flag(&[&format!("{rt}RegenerationRecovers{other}")]) && !env.flag(&[&format!("UnaffectedBy{other}Regen")]) && !env.flag(&[&format!("No{other}Regen")]) && !env.flag(&[&format!("CannotGain{other}")]) {
                    extra[j] = Some((pseudo * o(env, &format!("{other}RecoveryRateMod")) / o(env, &format!("{rt}RecoveryRateMod")), duration));
                }
            }
        }
        if env.flag(&[&format!("UnaffectedBy{rt}Regen")]) {
            pseudo = 0.0;
        }
        env.out(&format!("Total{rt}PseudoRecoup"), pseudo);
        let ex_max = extra[i].map(|(v, d)| v / d).unwrap_or(0.0);
        let ex_avg = extra[i].map(|(v, d)| v / (survival + d)).unwrap_or(0.0);
        env.out(&format!("{rt}RecoupRecoveryMax"), rec / time + pseudo / duration + ex_max);
        env.out(&format!("{rt}RecoupRecoveryAvg"), rec / (survival + time) + pseudo / (survival + duration) + ex_avg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pool context with only life (and optional ES / MoM).
    // @spec CAP-08#6.5
    fn ctx(life: f64, es: f64) -> PoolCtx {
        PoolCtx { life, life_recoverable: life, es_recovery_cap: es, ward_applies: true, ..Default::default() }
    }

    // @spec CAP-08#6.5, CAP-12#8
    #[test]
    fn runic_ward_persists_through_accelerated_multi_hit_passes() {
        // 1000 Life + 600 Ward: Ward absorbs damage once Life is down to 1.
        let warded = PoolCtx { ward: 600.0, ..ctx(1000.0, 0.0) };
        // An accelerated pass (cycles 8, 500 damage per merged hit): 1000 -> 500 -> 1 (Ward 599)
        // -> Ward 99 -> dead on the 4th. PoB2's breaking Ward (zeroed when cycles > 1) dies on
        // the 2nd, which is what `oracle_bug.runic_ward_multihit` registers.
        let mut din = DamageIn { damage: [500.0, 0.0, 0.0, 0.0, 0.0], cycles: 8.0, cycles_ran: true, ..DamageIn::new([0.0; 5]) };
        let n = number_of_hits_to_die(&warded, &mut din, 8.0, 1e8, 50, &mut HitsTracking::default());
        assert_eq!(n, 4.0);
        let bare = ctx(1000.0, 0.0);
        let mut din = DamageIn { damage: [500.0, 0.0, 0.0, 0.0, 0.0], cycles: 8.0, cycles_ran: true, ..DamageIn::new([0.0; 5]) };
        assert_eq!(number_of_hits_to_die(&bare, &mut din, 8.0, 1e8, 50, &mut HitsTracking::default()), 2.0);
        // Top level (cycles 1, with the accelerated sub-pass): 999 Life + 600 Ward + the last
        // point of Life = 1600 effective pool at 100 per hit.
        let n = number_of_hits_to_die(&warded, &mut DamageIn::new([100.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e8, 50, &mut HitsTracking::default());
        assert!((n - 16.0).abs() < 1e-9, "{n}");
        let n = number_of_hits_to_die(&bare, &mut DamageIn::new([100.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e8, 50, &mut HitsTracking::default());
        assert!((n - 10.0).abs() < 1e-9, "{n}");
    }

    // @spec CAP-08#6.5
    #[test]
    fn armour_reduction_matches_pob() {
        assert_eq!(armour_reduction_f(0.0, 0.0, 10.0), 0.0);
        assert_eq!(armour_reduction(1000.0, 100.0, 10.0), 50.0);
        assert!(armour_reduction_f(-1000.0, 100.0, 10.0) < 0.0);
        assert_eq!(life_hit_pool_with_loss_prevention(1000.0, 1000.0, 0.0, 0.0), 1000.0);
        assert_eq!(life_hit_pool_with_loss_prevention(1000.0, 1000.0, 50.0, 0.0), 2000.0);
    }

    // @spec CAP-08#6.5
    #[test]
    fn pools_drain_es_before_life_and_chaos_doubles_es_damage() {
        let c = ctx(1000.0, 500.0);
        let p = reduce_pools_by_damage(&c, None, &[Some(700.0), None, None, None, None]);
        assert_eq!(p.energy_shield, 0.0);
        assert_eq!(p.life, 800.0);
        assert_eq!(p.overkill, 0.0);
        let p = reduce_pools_by_damage(&c, None, &[None, None, None, None, Some(200.0)]);
        assert_eq!(p.energy_shield, 100.0);
        assert_eq!(p.life, 1000.0);
        let p = reduce_pools_by_damage(&c, None, &[Some(2000.0), None, None, None, None]);
        assert_eq!(p.life, 0.0);
        assert_eq!(p.overkill, 500.0);
    }

    // @spec CAP-08#6.5
    #[test]
    fn number_of_hits_counts_overkill_fraction() {
        let c = ctx(1000.0, 0.0);
        let mut t = HitsTracking::default();
        let n = number_of_hits_to_die(&c, &mut DamageIn::new([300.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e8, 50, &mut t);
        assert!((n - 1000.0 / 300.0).abs() < 1e-9, "{n}");
        assert!(!t.iteration_limit_hit);
        let n = number_of_hits_to_die(&c, &mut DamageIn::new([0.0; 5]), 8.0, 1e8, 50, &mut t);
        assert_eq!(n, f64::INFINITY);
    }

    // @spec CAP-08#6.5, CAP-08#8
    #[test]
    fn iteration_cap_is_reported() {
        let c = ctx(1e7, 0.0);
        let mut t = HitsTracking::default();
        // One damage per hit against 10M life with a single iteration allowed.
        let n = number_of_hits_to_die(&c, &mut DamageIn::new([1.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e12, 1, &mut t);
        assert!(t.iteration_limit_hit);
        assert!(n >= 1.0);
    }
}
