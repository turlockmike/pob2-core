//! Layer-C math for PoE2 stats the parser extensions (`pob2_mods::poe2_ext*`) produce
//! but no PoB2 calc module reads (CAP-08 §6.3, §6.5, §6.11). Each function is a pure formula
//! plus a thin wiring point; every one is the identity when its stat is absent, so builds that do
//! not carry these lines are unchanged (divergence `beyond_pob.poe2_stat_math`).
//!
//! | stat (parser name) | game text | wired in |
//! |---|---|---|
//! | `RecoupSpeed` INC | "N% increased speed of Recoup Effects" | `ehp.rs` recoup duration |
//! | `AggravateBleedChance` BASE | "N% chance to Aggravate Bleeding on targets you Hit" | `ailments.rs` Bleed magnitude |
//! | `AftershockChance` BASE | "N% chance for Slam Skills you use yourself to cause an additional Aftershock" | `offence.rs` dpsMultiplier |
//! | `LuckySpellCritDamageChance` BASE (spell) | "N% chance for Spell Damage with Critical Hits to be Lucky" | `offence.rs` crit-pass luck |
//! | `CanOverflow<Pool>` + `<Pool>OverflowCap` | "Can Overflow maximum <Pool> up to N%" | `resources.rs` overflow caps |
//! | `RemnantEffect` INC, `AdditionalRemnantChance` BASE | "Remnants you create have N% increased effect", "N% chance to create an additional Remnant" | `resources.rs` Remnant recovery |
//! | `EnergyGenerated` INC / MORE | "Meta Skills gain N% increased Energy" | player output `MetaEnergyGainMod` |

use pob2_mods::{ModKind, QueryConfig};

use crate::offence::{OCfg, Off};
use crate::perform::Env;

/// PoB2 `SkillType.Meta` (Data/Global.lua; pinned by a phase11 test against the catalog).
pub const SKILL_TYPE_META: u32 = 122;
/// Recoup pools whose overflow caps are read.
pub const OVERFLOW_POOLS: [&str; 4] = ["Life", "Mana", "EnergyShield", "Ward"];

/// Recoup duration under `inc`% increased speed of Recoup effects: `base / (1 + inc/100)`.
pub fn recoup_time(base: f64, inc: f64) -> f64 {
    let speed = 1.0 + inc / 100.0;
    if speed > 0.0 {
        base / speed
    } else {
        base
    }
}

/// Expected Bleed magnitude multiplier from a chance to Aggravate: Aggravated Bleeding deals the
/// extra 100% damage of a moving target, so `1 + min(chance, 100)/100` (×2 at ≥ 100%).
pub fn aggravation_mult(chance: f64) -> f64 {
    1.0 + chance.clamp(0.0, 100.0) / 100.0
}

/// Expected Slam damage per use relative to the Slam alone: `1 + (chance/100 + count) x per`,
/// where `count` is Tectonic Slams' guaranteed Aftershocks and `per` the MORE multiplier those
/// Aftershocks deal. PathOfBuilding only counts the chance (`AftershockEffect`).
pub fn aftershock_effect(chance: f64, count: f64, per: f64) -> f64 {
    1.0 + (chance / 100.0 + count) * per
}

/// `RecoupSpeed` (INC) on the player.
pub fn recoup_speed_inc(env: &Env<'_>) -> f64 {
    env.sum(ModKind::Inc, &["RecoupSpeed"])
}

/// Bleed: the expected aggravation multiplier unless the enemy is already moving / aggravated
/// (PoB2's `AilmentMagnitude` MORE 100 already covers that).
pub fn bleed_aggravation(off: &Off<'_, '_>, scfg: &OCfg) -> f64 {
    if off.eflag(None, &["Condition:Moving", "Condition:BleedAggravated"]) {
        return 1.0;
    }
    if off.sd("aggravateBleedingOnHitChance").is_some_and(|c| c >= 100.0) {
        return 2.0;
    }
    aggravation_mult(off.sum(ModKind::Base, scfg, &["AggravateBleedChance"]))
}

/// Crit-pass luck from `LuckySpellCritDamageChance` (0..1).
pub fn lucky_spell_crit_chance(off: &Off<'_, '_>, scfg: &OCfg) -> f64 {
    off.sum(ModKind::Base, scfg, &["LuckySpellCritDamageChance"]).clamp(0.0, 100.0) / 100.0
}

/// Player outputs of the resource-side stats (only when present, so other builds' outputs are
/// unchanged): `<Pool>OverflowCap` (% of maximum, when `CanOverflow<Pool>`), `RemnantEffectMod`,
/// `AdditionalRemnantChance`, `RecoupSpeedMod`, `MetaEnergyGainMod`.
pub fn player_outputs(env: &mut Env<'_>) {
    const OVERFLOW_KEYS: [(&str, &str); 3] = [
        ("CanOverflowLife", "LifeOverflowCap"),
        ("CanOverflowMana", "ManaOverflowCap"),
        ("CanOverflowEnergyShield", "EnergyShieldOverflowCap"),
    ];
    for (flag_key, cap_key) in OVERFLOW_KEYS {
        if env.flag(&[flag_key]) {
            let cap = env.sum(ModKind::Base, &[cap_key]);
            env.out(cap_key, if cap > 0.0 { cap } else { 100.0 });
        }
    }
    let remnant = env.sum(ModKind::Inc, &["RemnantEffect"]);
    if remnant != 0.0 {
        env.out("RemnantEffectMod", 1.0 + remnant / 100.0);
    }
    let extra = env.sum(ModKind::Base, &["AdditionalRemnantChance"]);
    if extra != 0.0 {
        env.out("AdditionalRemnantChance", extra.min(100.0));
    }
    let recoup = recoup_speed_inc(env);
    if recoup != 0.0 {
        env.out("RecoupSpeedMod", 1.0 + recoup / 100.0);
    }
    // The lines apply to Meta skills only (`SkillType.Meta` tag), so ask as a Meta skill.
    let gain = {
        let q = QueryConfig { skill_types: &[SKILL_TYPE_META], ..env.q() };
        (1.0 + env.player.sum(ModKind::Inc, &q, &["EnergyGenerated"]) / 100.0) * env.player.more(&q, &["EnergyGenerated"])
    };
    if gain != 1.0 {
        env.out("MetaEnergyGainMod", gain);
    }
}

/// Remnant recovery multiplier: `(1 + effect) × (1 + additional chance)`.
pub fn remnant_mult(effect_mod: f64, additional_chance: f64) -> f64 {
    effect_mod.max(0.0) * (1.0 + additional_chance.clamp(0.0, 100.0) / 100.0)
}

/// An overflow cap: the configured `% of maximum` when present, else the skill default.
pub fn overflow_cap(max: f64, default_mult: f64, cap_percent: Option<f64>) -> f64 {
    match cap_percent {
        Some(p) => max * (p / 100.0).max(default_mult),
        None => max * default_mult,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poe2_stat_formulas() {
        assert_eq!(recoup_time(4.0, 0.0), 4.0);
        assert_eq!(recoup_time(4.0, 100.0), 2.0);
        assert_eq!(aggravation_mult(0.0), 1.0);
        assert_eq!(aggravation_mult(25.0), 1.25);
        assert_eq!(aggravation_mult(250.0), 2.0);
        
        assert_eq!(aftershock_effect(40.0, 0.0, 1.0), 1.4);
        assert!((aftershock_effect(0.0, 1.0, 0.55) - 1.55).abs() < 1e-12, "Tectonic Slams: one Aftershock at 45% less");
        assert_eq!(remnant_mult(1.5, 10.0), 1.5 * 1.1);
        assert_eq!(overflow_cap(1000.0, 1.0, Some(200.0)), 2000.0);
        assert_eq!(overflow_cap(1000.0, 2.0, Some(150.0)), 2000.0, "never below the skill's own overflow");
        assert_eq!(overflow_cap(1000.0, 1.5, None), 1500.0);
    }
}
