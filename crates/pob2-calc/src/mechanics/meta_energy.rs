//! Meta skill Energy. Meta gems (Cast on Critical, Cast on Dodge, the Invocations, …) gain Energy
//! and trigger their socketed Spells at maximum Energy: "Has 10 maximum Energy per X seconds of base
//! cast time of Socketed Spells". The stat sits on the Meta gem's support half
//! (`SupportMetaCastOnCritPlayer`, …), so it reaches each socketed Spell as skill data. When such a
//! Spell is the main skill, Rust publishes `MetaEnergyMax`: that Spell's contribution to the Meta
//! skill's maximum Energy, `10 x base cast time (s) / (X / 100)`. The stat name says "ms", but the
//! game's description divides X by 100 to get seconds (Cast on Critical's X = 10 reads "per 0.1
//! seconds"), and the game text is what is implemented.
//!
//! The trigger rate (Energy gained per crit / dodge / ailment) is not modelled.

use crate::offence::Off;

/// Skill data key of PoB2's stat map: the raw stat X (X / 100 seconds of base cast time per 10 Energy).
pub const ENERGY_MS_KEY: &str = "energyPerCastTimeMs";
/// Energy granted per [`ENERGY_MS_KEY`] block.
pub const ENERGY_PER_BLOCK: f64 = 10.0;

/// Maximum Energy a socketed Spell of `cast_time` seconds contributes.
pub fn max_energy(ms_per_block: f64, cast_time: f64) -> f64 {
    if ms_per_block > 0.0 {
        ENERGY_PER_BLOCK * cast_time * 100.0 / ms_per_block
    } else {
        0.0
    }
}

/// Publishes `MetaEnergyMax` when the main skill is socketed in a Meta gem.
pub fn outputs(off: &mut Off<'_, '_>) {
    let Some(ms) = off.sd(ENERGY_MS_KEY) else { return };
    let cast = off.sd("castTimeOverride").or(off.skill.effect.cast_time).unwrap_or(1.0);
    off.o[0].set("MetaEnergyMax", max_energy(ms, cast));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_energy_is_ten_per_block_of_cast_time() {
        assert_eq!(max_energy(10.0, 0.75), 75.0, "Cast on Critical: 10 Energy per 0.1 s");
        assert_eq!(max_energy(0.0, 1.0), 0.0);
    }
}
