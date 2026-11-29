//! Maximum hit taken per damage type (with conversion smoothing) and DoT EHP.

use pob2_mods::round::round0;

use super::mitigation::{armour_reduction_f, HitMitigationState};
use super::pools::{reduce_pools_by_damage, PoolCtx, PoolLayerState};
use super::{is_ele, Misc};
use crate::perform::Env;

const DMG_TOTAL_HIT_POOL: [&str; 5] = ["PhysicalTotalHitPool", "LightningTotalHitPool", "ColdTotalHitPool", "FireTotalHitPool", "ChaosTotalHitPool"];
const DMG_TOTAL_POOL: [&str; 5] = ["PhysicalTotalPool", "LightningTotalPool", "ColdTotalPool", "FireTotalPool", "ChaosTotalPool"];
const DMG_AEGIS: [&str; 5] = ["PhysicalAegis", "LightningAegis", "ColdAegis", "FireAegis", "ChaosAegis"];
const DMG_AEGIS_DISPLAY: [&str; 5] = ["PhysicalAegisDisplay", "LightningAegisDisplay", "ColdAegisDisplay", "FireAegisDisplay", "ChaosAegisDisplay"];
const DMG_TAKEN_FLAT: [&str; 5] = ["PhysicaltakenFlat", "LightningtakenFlat", "ColdtakenFlat", "FiretakenFlat", "ChaostakenFlat"];
const DMG_EFF_APPLIED_ARMOUR: [&str; 5] = ["PhysicalEffectiveAppliedArmour", "LightningEffectiveAppliedArmour", "ColdEffectiveAppliedArmour", "FireEffectiveAppliedArmour", "ChaosEffectiveAppliedArmour"];
const DMG_AFTER_REDUCT_MULT: [&str; 5] = ["PhysicalAfterReductionTakenHitMulti", "LightningAfterReductionTakenHitMulti", "ColdAfterReductionTakenHitMulti", "FireAfterReductionTakenHitMulti", "ChaosAfterReductionTakenHitMulti"];
const DMG_RESIST_TAKEN_MULT: [&str; 5] = ["PhysicalResistTakenHitMulti", "LightningResistTakenHitMulti", "ColdResistTakenHitMulti", "FireResistTakenHitMulti", "ChaosResistTakenHitMulti"];
const DMG_DR: [&str; 5] = ["PhysicalDamageReduction", "LightningDamageReduction", "ColdDamageReduction", "FireDamageReduction", "ChaosDamageReduction"];
const DMG_DR_MAX: [&str; 5] = ["PhysicalDamageReductionMax", "LightningDamageReductionMax", "ColdDamageReductionMax", "FireDamageReductionMax", "ChaosDamageReductionMax"];
const DMG_BASE_DR: [&str; 5] = ["BasePhysicalDamageReduction", "BaseLightningDamageReduction", "BaseColdDamageReduction", "BaseFireDamageReduction", "BaseChaosDamageReduction"];
const DMG_BASE_DR_WHEN_HIT: [&str; 5] = ["BasePhysicalDamageReductionWhenHit", "BaseLightningDamageReductionWhenHit", "BaseColdDamageReductionWhenHit", "BaseFireDamageReductionWhenHit", "BaseChaosDamageReductionWhenHit"];
const DMG_SELF_IGN_BASE_DR: [&str; 5] = ["SelfIgnoreBasePhysicalDamageReduction", "SelfIgnoreBaseLightningDamageReduction", "SelfIgnoreBaseColdDamageReduction", "SelfIgnoreBaseFireDamageReduction", "SelfIgnoreBaseChaosDamageReduction"];
const DMG_SELF_IGN_DR: [&str; 5] = ["SelfIgnorePhysicalDamageReduction", "SelfIgnoreLightningDamageReduction", "SelfIgnoreColdDamageReduction", "SelfIgnoreFireDamageReduction", "SelfIgnoreChaosDamageReduction"];
const DMG_ENEMY_OVERWHELM: [&str; 5] = ["PhysicalEnemyOverwhelm", "LightningEnemyOverwhelm", "ColdEnemyOverwhelm", "FireEnemyOverwhelm", "ChaosEnemyOverwhelm"];
const DMG_MAX_HIT: [&str; 5] = ["PhysicalMaximumHitTaken", "LightningMaximumHitTaken", "ColdMaximumHitTaken", "FireMaximumHitTaken", "ChaosMaximumHitTaken"];
const DMG_DOT_EHP: [&str; 5] = ["PhysicalDotEHP", "LightningDotEHP", "ColdDotEHP", "FireDotEHP", "ChaosDotEHP"];

/// Per-type facts `calcs.takenHitFromDamage` reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct TakenCtx {
    /// `actor.damageShiftTable[from][to]` (percent).
    pub(super) shift: [[f64; 5]; 5],
    pub(super) taken_flat: [f64; 5],
    pub(super) effective_applied_armour: [f64; 5],
    pub(super) flat_dr: [f64; 5],
    pub(super) overwhelm: [f64; 5],
    pub(super) dr_max: [f64; 5],
    pub(super) resist_mult: [f64; 5],
    pub(super) after_reduction: [f64; 5],
    pub(super) vaal_arctic: f64,
    pub(super) armour_ratio: f64,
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

/// Maximum hit taken per damage type (with multi-type conversion smoothing) and DoT EHP.
// @spec CAP-08#6.5
#[allow(clippy::manual_clamp)]
pub(super) fn compute_max_hit_taken(
    env: &mut Env<'_>,
    misc: &Misc,
    ctx: &PoolCtx,
    hit: &mut HitMitigationState,
    layers: &PoolLayerState,
) {
    let o = |env: &Env<'_>, k: &str| env.output.num(k);
    let ward_bypass_zero = layers.ward_bypass_zero;
    let shared_aegis = layers.shared_aegis;
    let shared_guard_rate = layers.shared_guard_rate;
    let shift = hit.shift;
    let enemy_damage_mult = hit.enemy_damage_mult;
    let taken_dot_mult = hit.taken_dot_mult;
    let tc = &mut hit.tc;

    // Maximum hit taken.
    for i in 0..5 {
        let key = DMG_TOTAL_HIT_POOL[i];
        let mut pool = o(env, key);
        if ward_bypass_zero {
            pool += o(env, "Ward");
        }
        pool += f64::max(f64::max(o(env, DMG_AEGIS[i]), shared_aegis), if is_ele(i) { o(env, DMG_AEGIS_DISPLAY[i]) } else { 0.0 });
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
        env.out(key, pool);
    }
    tc.vaal_arctic = o(env, "VaalArcticArmourMitigation");
    let mut max_hits = [0.0f64; 5];
    for i in 0..5 {
        let mut part_min = f64::INFINITY;
        let mut smoothing = false;
        for j in 0..5 {
            let convert = shift[i][j];
            let flat = o(env, DMG_TAKEN_FLAT[j]);
            if !(convert > 0.0 || flat != 0.0) {
                continue;
            }
            let applied = o(env, DMG_EFF_APPLIED_ARMOUR[j]);
            let dcm = convert / 100.0;
            let total_hit_pool = o(env, DMG_TOTAL_HIT_POOL[j]);
            let total_taken_multi = o(env, DMG_AFTER_REDUCT_MULT[j]) * (1.0 - tc.vaal_arctic);
            let hit_taken = if dcm <= 0.0 {
                let without = f64::max(flat, 0.0) * total_taken_multi;
                if without >= total_hit_pool {
                    0.0
                } else {
                    f64::INFINITY
                }
            } else if applied == 0.0 && convert == 100.0 {
                let dr_multi = o(env, DMG_RESIST_TAKEN_MULT[j]) * (1.0 - o(env, DMG_DR[j]) / 100.0);
                f64::max(total_hit_pool / dcm / dr_multi - flat, 0.0) / total_taken_multi
            } else {
                let trm = o(env, DMG_RESIST_TAKEN_MULT[j]);
                let reduction = if env.flag(&[DMG_SELF_IGN_BASE_DR[j]]) {
                    0.0
                } else {
                    env.output.get(DMG_BASE_DR_WHEN_HIT[j]).unwrap_or_else(|| o(env, DMG_BASE_DR[j]))
                };
                let overwhelm = if env.flag(&[DMG_SELF_IGN_DR[j]]) { 0.0 } else { o(env, DMG_ENEMY_OVERWHELM[j]) };
                let flat_dr = reduction / 100.0;
                let omf = 1.0 - flat_dr + overwhelm / 100.0;
                let hp = (total_hit_pool / total_taken_multi - flat) / (dcm * trm);
                let a = misc.armour_ratio * dcm * omf;
                let b = applied * omf - applied - hp * misc.armour_ratio * dcm;
                let c = -hp * applied;
                let raw = if a != 0.0 { (f64::sqrt(f64::max(b * b - 4.0 * a * c, 0.0)) - b) / (2.0 * a) } else { f64::INFINITY };
                let no_dr = total_hit_pool / dcm / trm / total_taken_multi * (1.0 - flat * total_taken_multi / total_hit_pool);
                let max_dr = no_dr / (1.0 - (o(env, DMG_DR_MAX[i]) - overwhelm) / 100.0);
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
                let (_, parts) = taken_hit_from_damage(tc, incoming, i);
                let pools = reduce_pools_by_damage(ctx, None, &parts);
                let overkill = pools.overkill - pools.hit_pool_remaining;
                let mut ratio: f64 = 0.0;
                for (k, p) in parts.iter().enumerate() {
                    if p.is_some() {
                        let part_pool = o(env, DMG_TOTAL_HIT_POOL[k]);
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
        env.out(DMG_MAX_HIT[i], final_max_hit);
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
    for i in 0..5 {
        let v = o(env, DMG_TOTAL_POOL[i]) / taken_dot_mult[i];
        env.out(DMG_DOT_EHP[i], v);
    }
}
