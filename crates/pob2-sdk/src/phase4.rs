//! Phase 4 wire additions (CAP-11 §6.4; CAP-07 §10): the `summary.minion` members of the main
//! skill's minion / spectre actor and the separate `infernalLegionIgniteDPS`. Field names match
//! `MinionSummary` in `sdk/ts/src/index.d.ts`.

/// Identity members of `summary.minion`: the minion id or spectre monster path (`MinionType`),
/// its display name and its level.
pub const SUMMARY_MINION_ID_KEYS: [&str; 3] = ["MinionType", "MinionName", "MinionLevel"];

/// Numeric members of `summary.minion` (`output.Minion[key]`), in emission order. A key the
/// engine does not produce for the minion is omitted, exactly as PoB leaves it unset; a
/// non-finite value is `null` with `output.non_finite`.
pub const SUMMARY_MINION_KEYS: [&str; 35] = [
    "Life",
    "EnergyShield",
    "Armour",
    "Evasion",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "PhysicalResist",
    "LifeInc",
    "LifeMore",
    "LifeNetScaling",
    "LifeRegenRecovery",
    "LifeRegen",
    "EnergyShieldRegenRecovery",
    "Str",
    "Dex",
    "Int",
    "TotalEHP",
    "WorstEleEHP",
    "EffectiveMovementSpeedMod",
    "Speed",
    "AverageHit",
    "TotalDPS",
    "TotalDotDPS",
    "CombinedDPS",
    "WhirlingAssaultDPS",
    "TempestBell1DPS",
    "TempestBell2DPS",
    "CritChance",
    "CritMultiplier",
    "HitChance",
    "IgniteDPS",
    "BleedDPS",
    "PoisonDPS",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minion_keys_are_distinct_and_cover_the_v0_minion_keys() {
        let all: std::collections::BTreeSet<&str> = SUMMARY_MINION_ID_KEYS.iter().chain(SUMMARY_MINION_KEYS.iter()).copied().collect();
        assert_eq!(all.len(), SUMMARY_MINION_ID_KEYS.len() + SUMMARY_MINION_KEYS.len());
        // CAP-11 §6.4 v0 minion keys.
        for k in ["Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "Speed", "AverageHit", "TotalDPS", "TotalDotDPS", "CombinedDPS", "CritChance", "CritMultiplier", "HitChance", "LifeRegenRecovery"] {
            assert!(SUMMARY_MINION_KEYS.contains(&k), "{k}");
        }
    }
}
