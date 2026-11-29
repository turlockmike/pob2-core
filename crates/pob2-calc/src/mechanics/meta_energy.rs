//! Meta skill Energy (PoE2 0.5.5, CAP-06 §6.5). Meta gems (Cast on Critical, Cast on Dodge,
//! Cast on Elemental Ailment, the Invocations, Spellslinger, …) gain Energy and trigger their
//! socketed Spells at maximum Energy: "Has 10 maximum Energy per X seconds of base cast time of
//! Socketed Spells". The stat sits on the Meta gem's support half
//! (`SupportMetaCastOnCritPlayer`, …), so it reaches each socketed Spell. PoB2 leaves it and
//! `energy_generated_+%` unmapped. Rust stores the stat as skill data and, when a socketed Spell
//! is the main skill, publishes:
//!
//! - `MetaEnergyMax`: the Spell's contribution to the Meta skill's maximum Energy,
//!   `10 x base cast time (s) / (X / 100)` (one socketed Spell = the whole maximum). The stat
//!   name says "ms", but the 0.5.5 description divides X by 100 to get seconds
//!   (`divide_by_one_hundred_2dp_if_required`: Cast on Critical's X = 10 reads "per 0.1
//!   seconds"), and the game text is what is implemented;
//! - `MetaEnergyGainPct`: total increased Energy on the skill (`energy_generated_+%` from Meta
//!   gems / Boundless Energy plus `MetaEnergyGain` INC lines).
//!
//! The trigger rate (Energy gained per crit / dodge / ailment) depends on runtime events and is
//! not modelled.

use pob2_mods::{Mod, ModKind};

use super::supports::{acknowledged, skill_data, NativeStat};
use crate::offence::{OCfg, Off};

/// Skill data key: the raw stat X (X / 100 seconds of socketed base cast time per 10 Energy).
pub const ENERGY_MS_KEY: &str = "metaEnergyPerXmsCastTime";
/// Energy granted per [`ENERGY_MS_KEY`] block.
pub const ENERGY_PER_BLOCK: f64 = 10.0;

/// Meta Energy stats.
pub const STATS: &[NativeStat] = &[
    NativeStat {
        stat: "generic_ongoing_trigger_1_maximum_energy_per_Xms_total_cast_time",
        gems: &["Cast on Critical", "Cast on Dodge", "Cast on Elemental Ailment", "Cast on Block", "Barrier Invocation", "Elemental Invocation", "Spellslinger"],
        map: |v| vec![skill_data(ENERGY_MS_KEY, v)],
    },
    // "Supported Skills gain 30% increased Energy".
    NativeStat { stat: "energy_generated_+%", gems: &["Boundless Energy I", "Boundless Energy II", "Cast on Critical", "Spellslinger"], map: |v| vec![Mod::num("MetaEnergyGain", ModKind::Inc, v)] },
    NativeStat { stat: "generic_ongoing_trigger_triggers_at_maximum_energy", gems: &["Cast on Critical", "Cast on Dodge", "Cast on Elemental Ailment", "Cast on Block"], map: acknowledged },
    NativeStat { stat: "generic_ongoing_trigger_maximum_energy_is_total_of_socketed_skills", gems: &["Cast on Critical"], map: acknowledged },
];

/// Maximum Energy a socketed Spell of `cast_time` seconds contributes.
// @spec CAP-06#6.5
pub fn max_energy(ms_per_block: f64, cast_time: f64) -> f64 {
    if ms_per_block > 0.0 {
        ENERGY_PER_BLOCK * cast_time * 100.0 / ms_per_block
    } else {
        0.0
    }
}

/// Publishes the Meta outputs when the main skill carries the Energy stat (only then, so other
/// builds' outputs are unchanged).
// @spec CAP-06#6.5
pub fn outputs(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let Some(ms) = off.sd(ENERGY_MS_KEY) else { return };
    let cast = off.sd("castTimeOverride").or(off.skill.effect.cast_time).unwrap_or(1.0);
    off.o[0].set("MetaEnergyMax", max_energy(ms, cast));
    off.o[0].set("MetaEnergyGainPct", off.sum(ModKind::Inc, scfg, &["MetaEnergyGain"]));
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-06#6.5
    #[test]
    fn max_energy_is_ten_per_block_of_cast_time() {
        assert_eq!(max_energy(10.0, 0.75), 75.0, "Cast on Critical: 10 Energy per 0.1 s");
        assert_eq!(max_energy(0.0, 1.0), 0.0);
    }
}
