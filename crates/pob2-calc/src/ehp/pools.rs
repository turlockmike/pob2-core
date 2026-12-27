//! Life/ES/Mana/Ward/Guard/Aegis/Ally pool layers and `reduce_pools_by_damage`.

use pob2_mods::ModKind;

use super::{is_ele, out_bool, EhpResult, CHAOS};
use crate::perform::Env;

const DMG_ES_BYPASS: [&str; 5] = ["PhysicalEnergyShieldBypass", "LightningEnergyShieldBypass", "ColdEnergyShieldBypass", "FireEnergyShieldBypass", "ChaosEnergyShieldBypass"];
const DMG_MOM: [&str; 5] = ["PhysicalMindOverMatter", "LightningMindOverMatter", "ColdMindOverMatter", "FireMindOverMatter", "ChaosMindOverMatter"];
const DMG_MOM_MOD: [&str; 5] = ["PhysicalDamageTakenFromManaBeforeLife", "LightningDamageTakenFromManaBeforeLife", "ColdDamageTakenFromManaBeforeLife", "FireDamageTakenFromManaBeforeLife", "ChaosDamageTakenFromManaBeforeLife"];
const DMG_MANA_EFF_LIFE: [&str; 5] = ["PhysicalManaEffectiveLife", "LightningManaEffectiveLife", "ColdManaEffectiveLife", "FireManaEffectiveLife", "ChaosManaEffectiveLife"];
const DMG_MOM_HIT_POOL: [&str; 5] = ["PhysicalMoMHitPool", "LightningMoMHitPool", "ColdMoMHitPool", "FireMoMHitPool", "ChaosMoMHitPool"];
const DMG_GUARD_RATE: [&str; 5] = ["PhysicalGuardAbsorbRate", "LightningGuardAbsorbRate", "ColdGuardAbsorbRate", "FireGuardAbsorbRate", "ChaosGuardAbsorbRate"];
const DMG_GUARD_LIMIT: [&str; 5] = ["PhysicalGuardAbsorbLimit", "LightningGuardAbsorbLimit", "ColdGuardAbsorbLimit", "FireGuardAbsorbLimit", "ChaosGuardAbsorbLimit"];
const DMG_GUARD_ABSORB: [&str; 5] = ["PhysicalGuardAbsorb", "LightningGuardAbsorb", "ColdGuardAbsorb", "FireGuardAbsorb", "ChaosGuardAbsorb"];
const DMG_AEGIS_VALUE: [&str; 5] = ["PhysicalAegisValue", "LightningAegisValue", "ColdAegisValue", "FireAegisValue", "ChaosAegisValue"];
const DMG_AEGIS: [&str; 5] = ["PhysicalAegis", "LightningAegis", "ColdAegis", "FireAegis", "ChaosAegis"];
const DMG_AEGIS_DISPLAY: [&str; 5] = ["PhysicalAegisDisplay", "LightningAegisDisplay", "ColdAegisDisplay", "FireAegisDisplay", "ChaosAegisDisplay"];
const DMG_TOTAL_POOL: [&str; 5] = ["PhysicalTotalPool", "LightningTotalPool", "ColdTotalPool", "FireTotalPool", "ChaosTotalPool"];
const DMG_TOTAL_HIT_POOL: [&str; 5] = ["PhysicalTotalHitPool", "LightningTotalHitPool", "ColdTotalHitPool", "FireTotalHitPool", "ChaosTotalHitPool"];

/// `calcLifeHitPoolWithLossPrevention(life, maxLife, lifeLossPrevented, lifeLossBelowHalfPrevented)`.
pub fn life_hit_pool_with_loss_prevention(life: f64, max_life: f64, prevented: f64, below_half_prevented: f64) -> f64 {
    let half = max_life * 0.5;
    let above_low = f64::max(life - half, 0.0);
    above_low / (1.0 - prevented / 100.0) + f64::min(life, half) / (1.0 - below_half_prevented / 100.0) / (1.0 - prevented / 100.0)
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
    /// `Harmony Within`: Hit damage is taken from Mana before Life while current Mana > current Life (hits only, never DoT).
    pub mana_before_life_if_mana_exceeds_life: bool,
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
    pub(super) fn of(env: &Env<'_>, dot: bool) -> PoolCtx {
        let o = &env.output;
        let per = |keys: &[&str; 5]| -> [f64; 5] { std::array::from_fn(|i| o.num(keys[i])) };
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
            es_bypass: per(&DMG_ES_BYPASS),
            mind_over_matter: per(&DMG_MOM),
            shared_mind_over_matter: o.num("sharedMindOverMatter"),
            mana_before_life_if_mana_exceeds_life: !dot && env.flag(&["ManaBeforeLifeIfManaExceedsLife"]),
            guard_rate: per(&DMG_GUARD_RATE),
            shared_guard_rate: o.num("sharedGuardAbsorbRate"),
            guard_absorb: per(&DMG_GUARD_ABSORB),
            shared_guard_absorb: o.num("sharedGuardAbsorb"),
            aegis: per(&DMG_AEGIS),
            shared_aegis: o.num("sharedAegis"),
            shared_elemental_aegis: o.num("sharedElementalAegis"),
            allies,
            vaal_arctic_life: o.num("VaalArcticArmourLife"),
            vaal_arctic_mitigation: o.num("VaalArcticArmourMitigation"),
        }
    }

    /// The default pool table (`poolTable = nil`).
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
    // Harmony Within: checked at the start of the hit; applies only to hits (`!dot`) while current Mana > current Life.
    let harmony_hit = ctx.mana_before_life_if_mana_exceeds_life && p.mana > p.life;
    for i in (0..5).rev() {
        let Some(mut rem) = before_es[i] else { continue };
        let es_mult = if i == CHAOS && !ctx.chaos_not_double_es { 2.0 } else { 1.0 };
        let es_bypass = ctx.es_bypass[i] / 100.0;
        let life_hit_pool = life_hit_pool_with_loss_prevention(p.life, ctx.life, ctx.prevented_life_loss, lbh);
        let mom_effect = if harmony_hit {
            1.0
        } else {
            f64::min(ctx.shared_mind_over_matter + ctx.mind_over_matter[i], 100.0) / 100.0
        };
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

/// Pool-layer flags and shared amounts reused by max-hit and degen passes.
pub(super) struct PoolLayerState {
    pub(super) ward_bypass_zero: bool,
    pub(super) shared_aegis: f64,
    pub(super) shared_guard_rate: f64,
    pub(super) shared_mom: f64,
    pub(super) es_protects_mana: bool,
}

/// Recoverable life, life loss prevention, ES bypass, Mind over Matter, guard, aegis, frost
/// shield / allies / soul link, and per-type total pools.
#[allow(clippy::manual_clamp)]
pub(super) fn compute_pool_layers(env: &mut Env<'_>, res: &mut EhpResult) -> PoolLayerState {
    let o = |env: &Env<'_>, k: &str| env.output.num(k);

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
    for k in DMG_ES_BYPASS {
        let mut v = if unblocked_bypass {
            res.any_bypass = true;
            100.0
        } else {
            let v = env.override_num(&[k]).unwrap_or_else(|| env.sum(ModKind::Base, &[k]));
            if v != 0.0 {
                res.any_bypass = true;
            }
            v
        };
        v = f64::max(f64::min(v, 100.0), 0.0);
        env.out(k, v);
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
    // Harmony Within (PoE2 1.0): "Hit damage is taken from Mana before Life if your current Mana
    // is higher than your current Life" — strictly hit-gated (never alters DoT `mel` pools).
    let harmony_hit = env.flag(&["ManaBeforeLifeIfManaExceedsLife"]) && mana_unreserved > life_hit_pool;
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
    let (shared_mel, mut shared_hit) = if shared_mom > 0.0 {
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
    if harmony_hit {
        let mut hit_pool = mana_unreserved;
        let es_bypass = minimum_bypass / 100.0;
        if es_protects_mana && es_bypass < 1.0 {
            if es_bypass > 0.0 {
                let mana_protected = f64::min(hit_pool / es_bypass - hit_pool, es_cap);
                hit_pool = f64::max(hit_pool - mana_protected, -life_hit_pool) + f64::min(hit_pool + life_hit_pool, mana_protected) / es_bypass;
            } else {
                hit_pool += es_cap;
            }
        }
        shared_hit = shared_hit.max(mom_pools(100.0, hit_pool, hit_pool).1);
    }
    env.out("sharedManaEffectiveLife", shared_mel);
    env.out("sharedMoMHitPool", shared_hit);
    for i in 0..5 {
        let own = f64::min(env.sum(ModKind::Base, &[DMG_MOM_MOD[i]]), 100.0 - shared_mom);
        env.out(DMG_MOM[i], own);
        let bypass = o(env, DMG_ES_BYPASS[i]);
        let (mel, mut hit) = if own > 0.0 || (bypass > minimum_bypass && shared_mom > 0.0) {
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
        if harmony_hit {
            let mut hit_pool = mana_unreserved;
            if es_protects_mana && bypass < 100.0 {
                if bypass > 0.0 {
                    let mana_protected = es_cap / (1.0 - bypass / 100.0) * (bypass / 100.0);
                    hit_pool = f64::max(hit_pool - mana_protected, -life_hit_pool) + f64::min(hit_pool + life_hit_pool, mana_protected) / (bypass / 100.0);
                } else {
                    hit_pool += es_cap;
                }
            }
            hit = hit.max(mom_pools(100.0, hit_pool, hit_pool).1);
        }
        env.out(DMG_MANA_EFF_LIFE[i], mel);
        env.out(DMG_MOM_HIT_POOL[i], hit);
    }
    out_bool(env, "OnlySharedMindOverMatter", res.only_shared_mind_over_matter);
    out_bool(env, "AnySpecificMindOverMatter", res.any_specific_mind_over_matter);

    // Guard.
    let mut shared_guard_rate = f64::min(env.sum(ModKind::Base, &["GuardAbsorbRate"]), 100.0);
    // Guard is capped at twice maximum Life (or maximum Energy Shield).
    let guard_cap = 2.0 * o(env, if env.flag(&["GuardMaximumBasedOnEnergyShield"]) { "EnergyShield" } else { "Life" });
    let mut shared_guard_absorb = if shared_guard_rate > 0.0 {
        f64::min(env.max(&["GuardAbsorbLimit"]).unwrap_or(0.0), guard_cap)
    } else {
        0.0
    };
    // Righteous Bastion (PoE2 1.0 Knight Ascendancy): "Gain Guard for N seconds equal to P% of
    // Damage Blocked". Grants deterministic Guard EHP credit ONLY when BlockChance > 0.
    let guard_on_block_pct = env.sum(ModKind::Base, &["GuardOnBlockPercent"]);
    if guard_on_block_pct > 0.0 {
        let dur = env.sum(ModKind::Base, &["GuardOnBlockDuration"]).max(1.0);
        let block_chance = (o(env, "EffectiveBlockChance").max(o(env, "BlockChance")) / 100.0).clamp(0.0, 0.75);
        env.out("GuardOnBlockPercent", guard_on_block_pct);
        env.out("GuardOnBlockDuration", dur);
        let rb_guard = if block_chance > 0.0 {
            let blocked_dmg = o(env, "totalEnemyDamage").max(o(env, "totalEnemyDamageIn"));
            let dur_factor = (dur / 4.0).clamp(0.25, 2.0);
            blocked_dmg * (guard_on_block_pct / 100.0) * block_chance * dur_factor
        } else {
            0.0
        };
        env.out("RighteousBastionGuard", rb_guard);
        if rb_guard > 0.0 {
            shared_guard_absorb = f64::min(shared_guard_absorb + rb_guard, guard_cap);
            shared_guard_rate = f64::max(shared_guard_rate, 100.0);
            res.any_guard = true;
            env.diagnostics.push(pob2_data::Diagnostic::info(
                "calc.guard_on_block_estimate",
                "CAP-08",
                "Righteous Bastion",
                format!("the Guard gained when Blocking is an estimate: an average of {rb_guard:.0} Guard is assumed from the block chance and duration"),
            ));
        }
    }
    env.out("sharedGuardAbsorbRate", shared_guard_rate);
    if shared_guard_rate > 0.0 {
        env.out("sharedGuardAbsorb", shared_guard_absorb);
    }
    for i in 0..5 {
        let rate = f64::min(env.sum(ModKind::Base, &[DMG_GUARD_RATE[i]]), 100.0);
        env.out(DMG_GUARD_RATE[i], rate);
        if rate > 0.0 {
            res.section_any_specific_types = true;
            res.any_guard = true;
            let v = env.val(DMG_GUARD_LIMIT[i]);
            env.out(DMG_GUARD_ABSORB[i], v);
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
    for i in 0..5 {
        let a = env.max(&[DMG_AEGIS_VALUE[i]]).unwrap_or(0.0);
        if a > 0.0 {
            res.section_any_specific_types = true;
            res.any_aegis = true;
        }
        let a = if a > 0.0 { a } else { 0.0 };
        env.out(DMG_AEGIS[i], a);
        if is_ele(i) {
            env.out(DMG_AEGIS_DISPLAY[i], a + shared_ele_aegis);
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
    for i in 0..5 {
        let mut pool = o(env, DMG_MANA_EFF_LIFE[i]);
        let mut hit_pool = o(env, DMG_MOM_HIT_POOL[i]);
        let es_bypass = o(env, DMG_ES_BYPASS[i]) / 100.0;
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
        env.out(DMG_TOTAL_POOL[i], pool + ward);
        env.out(DMG_TOTAL_HIT_POOL[i], hit_pool);
    }

    PoolLayerState {
        ward_bypass_zero,
        shared_aegis,
        shared_guard_rate,
        shared_mom,
        es_protects_mana,
    }
}
