//! Elemental Infusions (PoE2 0.5.5, CAP-06 §6.5): skills that Consume a Fire / Cold / Lightning
//! Infusion gain a bonus. Whether an Infusion was available is runtime state the calculator does
//! not simulate, so it is a PoE2-native config option per element (default off, so a build is
//! never credited with an Infusion it did not configure):
//!
//! - `conditionConsumedFireInfusion` ⇒ `Condition:ConsumedFireInfusion`;
//! - `conditionConsumedColdInfusion` ⇒ `Condition:ConsumedColdInfusion`;
//! - `conditionConsumedLightningInfusion` ⇒ `Condition:ConsumedLightningInfusion`.
//!
//! PoB2 has no `statMap` entry for any stat below (registered as
//! `beyond_pob.infusion_and_skill_stats` in `docs/divergences.json`).

use pob2_mods::{Mod, ModKind, Tag};

use super::supports::{acknowledged, NativeStat};
use crate::config::ConfigContext;

/// Config var: "Consumed a Fire Infusion?".
pub const CFG_FIRE: &str = "conditionConsumedFireInfusion";
/// Config var: "Consumed a Cold Infusion?".
pub const CFG_COLD: &str = "conditionConsumedColdInfusion";
/// Config var: "Consumed a Lightning Infusion?".
pub const CFG_LIGHTNING: &str = "conditionConsumedLightningInfusion";
/// Condition set by [`CFG_FIRE`].
pub const FIRE: &str = "ConsumedFireInfusion";
/// Condition set by [`CFG_COLD`].
pub const COLD: &str = "ConsumedColdInfusion";
/// Condition set by [`CFG_LIGHTNING`].
pub const LIGHTNING: &str = "ConsumedLightningInfusion";

/// The config vars this module reads.
pub const CONFIG_VARS: &[&str] = &[CFG_FIRE, CFG_COLD, CFG_LIGHTNING];

/// Infusion stats.
pub const STATS: &[NativeStat] = &[
    // Firestorm 0.5.5: "Fire Infusion grants 100% increased Damage".
    NativeStat {
        stat: "firestorm_damage_+%_if_consumed_fire_infusion",
        gems: &["Firestorm"],
        map: |v| vec![Mod::num("Damage", ModKind::Inc, v).tag(Tag::condition(FIRE))],
    },
    // Firestorm 0.5.5: "Fire Infusion grants 100% increased bolt frequency". Firestorm's damage is
    // its bolts, so twice the bolts per second is twice the DPS (per-bolt damage unchanged).
    NativeStat {
        stat: "firestorm_bolt_frequency_+%_if_consumed_fire_infusion",
        gems: &["Firestorm"],
        map: |v| vec![Mod::num("DPS", ModKind::More, v).tag(Tag::condition(FIRE))],
    },
    // Firestorm 0.5.5: "Fire Infusion grants +1.5 metres to storm radius". The 0.5 pack carries no
    // base storm radius, so there is no radius output to change.
    NativeStat { stat: "firestorm_secondary_radius_+_if_consumed_fire_infusion", gems: &["Firestorm"], map: acknowledged },
    // Frost Bomb 0.5.5: each pulse compounds its Elemental Exposure (cap 50). PoB2 does not model
    // Frost Bomb's base Exposure either, so the compounding has nothing to scale: acknowledged.
    NativeStat { stat: "active_skill_all_elemental_exposure_compounding_magnitude", gems: &["Frost Bomb"], map: acknowledged },
    NativeStat { stat: "active_skill_all_elemental_exposure_compounding_magnitude_cap", gems: &["Frost Bomb"], map: acknowledged },
    // Comet / Firestorm / Spark / Ice Nova: "Consumes a <Element> Infusion if possible". The flags
    // carry no number; the consuming effect is the stats above (Comet's and Ice Nova's infused
    // blast / Chilled Ground have no stat in the 0.5 pack).
    NativeStat { stat: "active_skill_consumes_a_fire_infusion", gems: &["Comet", "Firestorm"], map: acknowledged },
    NativeStat { stat: "active_skill_consumes_a_cold_infusion", gems: &["Firestorm", "Ice Nova", "Spark"], map: acknowledged },
    NativeStat { stat: "active_skill_consumes_a_lightning_infusion", gems: &["Firestorm"], map: acknowledged },
];

/// `Condition:ConsumedXInfusion` flags from the config.
// @spec CAP-06#6.5
pub fn config_mods(config: &ConfigContext) -> Vec<Mod> {
    [(CFG_FIRE, FIRE), (CFG_COLD, COLD), (CFG_LIGHTNING, LIGHTNING)]
        .into_iter()
        .filter(|(var, _)| config.flag(var))
        .map(|(_, cond)| crate::perform::sourced(Mod::flag(&format!("Condition:{cond}")), "PoE2 0.5.5 Infusion"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-06#6.5
    #[test]
    fn infusion_bonuses_are_gated_on_the_consumed_infusion() {
        let dmg = (STATS[0].map)(100.0);
        assert_eq!(dmg[0].tags[0].str("var"), Some("ConsumedFireInfusion"));
        let mut cx = ConfigContext::default();
        assert!(config_mods(&cx).is_empty());
        cx.input.insert(CFG_COLD.into(), pob2_model::ConfigValue::Bool(true));
        let m = config_mods(&cx);
        assert_eq!(m.len(), 1);
        assert_eq!(&*m[0].name, "Condition:ConsumedColdInfusion");
    }
}
