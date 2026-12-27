//! Native PoE2 0.5.5 mechanics registry (Phase 11 Track 2, CAP-08 §6.3, CAP-06 §6.5): the
//! "zero-trust" layer for mechanics PoB2 leaves unmodelled. Each module owns one responsibility,
//! carries the 0.5.5 description it implements and its own tests:
//!
//! - [`chains_and_area`]: `ChainMax` / `ChainRemaining` and `AreaOfEffectRadius`;
//! - [`conditions`]: PoE2 `Condition:` / `Multiplier:` vars no PoB2 module sets;
//! - [`poe2_stats`]: Layer-C math for parsed PoE2 stats (recoup speed, aggravation, aftershocks,
//!   lucky spell crits, overflow caps, Remnants, Meta energy);
//! - [`supports`]: native stat-map entries for gem stats PoB2 has no `statMap` entry for (supports
//!   and skills such as Shield Charge's distance bonus), consulted by
//!   [`crate::gem::translate_stats`] through [`native_stat_mods`];
//! - [`infusions`]: Elemental Infusion bonuses (Firestorm, Frost Bomb, Comet / Spark / Ice Nova);
//! - [`banners_glory`]: unmapped Banner Aura stats and the Glory cost (`GloryRequired`);
//! - [`parry_offerings`]: Parry (already PoB2, documented) and Bone Offering's minion buff;
//! - [`meta_energy`]: Meta gem Energy (`MetaEnergyMax`, `MetaEnergyGainPct`);
//! - [`active_skills`]: flagship skill stats (High Velocity Rounds, Cluster Grenade, Rolling Magma,
//!   Volcano, Spell Totem, Flame Breath, Arctic Howl, Toxic Growth, Blood Hunt);
//! - [`supports_stateful`]: batch 4 support gems (Gambleshot, Elemental Armament III, Frostfire,
//!   Varashta's Blessing, Crazed Minions, Tecrod's Revenge, Practical Magic, Steadfast, Brittle
//!   Armour, Rending Apex, Uruk's Smelting, Abiding Hex, Thrill of the Kill, Cirel's Cultivation area,
//!   Vruun's Inevitability, Encroaching Ground; Daresso's Passion is in [`banners_glory`]).
//!
//! Anything here that changes a number PoB2 also computes is registered in
//! `docs/divergences.json` (`beyond_pob.*`).

pub mod active_skills;
pub mod banners_glory;
pub mod chains_and_area;
pub mod conditions;
pub mod infusions;
pub mod meta_energy;
pub mod parry_offerings;
pub mod poe2_stats;
pub mod supports;
pub mod supports_stateful;

use pob2_mods::Mod;

use crate::config::ConfigContext;
use crate::offence::{OCfg, Off};
use supports::NativeStat;

/// Every native stat table, consulted in this order (stats are unique across tables).
pub const NATIVE_TABLES: &[&[NativeStat]] =
    &[supports::NATIVE_STATS, infusions::STATS, banners_glory::STATS, parry_offerings::STATS, meta_energy::STATS, active_skills::STATS, supports_stateful::STATS];

/// Native mapping of a gem stat PoB2 has no `statMap` entry for (`None` = still unmapped).
pub fn native_stat_mods(stat: &str, value: f64) -> Option<Vec<Mod>> {
    NATIVE_TABLES.iter().flat_map(|t| t.iter()).find(|n| n.stat == stat).map(|n| (n.map)(value))
}

/// Number of gem stats the native tables consume (the Layer-C regression floor counts these).
pub fn native_stat_count() -> usize {
    NATIVE_TABLES.iter().map(|t| t.len()).sum()
}

/// PoE2-native config vars (not in PoB2's config schema) the mechanics modules read.
pub fn is_native_config_var(var: &str) -> bool {
    [conditions::NATIVE_CONFIG_VARS, infusions::CONFIG_VARS, active_skills::CONFIG_VARS, supports_stateful::CONFIG_VARS].iter().any(|l| l.contains(&var))
}

/// Player mods from the PoE2-native config vars (`V0_5` default).
pub fn config_mods(config: &ConfigContext) -> Vec<Mod> {
    config_mods_for(config, crate::constants::RulesVersion::V0_5)
}

/// Player mods from the PoE2-native config vars under an explicit [`RulesVersion`].
pub fn config_mods_for(config: &ConfigContext, rules: crate::constants::RulesVersion) -> Vec<Mod> {
    let mut out = conditions::config_mods_for(config, rules);
    out.extend(infusions::config_mods(config));
    out.extend(active_skills::config_mods(config));
    out.extend(supports_stateful::config_mods(config));
    out
}

/// Main-skill pre-damage hooks and outputs of the native modules.
pub fn skill_pre_damage(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.skip_display {
        // `calcs.defence`: 50% of the Life you have without Chaos Inoculation plus the added share
        // of Energy Shield, scaled (Dread Banner's Aura and Steadfast II feed the MORE part).
        let base = off.env.sum(pob2_mods::ModKind::Base, &["AilmentThreshold"]) + crate::ehp::threshold_from_energy_shield(off.env, "AilmentThresholdFromEnergyShield");
        off.o[0].set("AilmentThreshold", base * off.env.calc_mod(&["AilmentThreshold"]));
    }
    active_skills::pre_damage(off, scfg);
    if !off.skip_display {
        banners_glory::outputs(off);
        meta_energy::outputs(off, scfg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_stats_are_unique_across_tables() {
        let mut seen = std::collections::BTreeSet::new();
        for n in NATIVE_TABLES.iter().flat_map(|t| t.iter()) {
            assert!(seen.insert(n.stat), "stat {} is in two native tables", n.stat);
            assert!(!n.gems.is_empty(), "{}", n.stat);
        }
        assert_eq!(seen.len(), native_stat_count());
    }
}
