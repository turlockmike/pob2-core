//! Phase 3 wire additions (CAP-11 §6.4 Rust additions; CAP-06 §6.6 / §6.8, CAP-08 §6.2): the
//! reservation, regeneration recovery, charge and curse / mark limit members of `summary.player`.
//! Field names match `PlayerSummary` in `sdk/ts/src/index.d.ts`.

/// Phase 3 `player` keys of a summary (after the v0 keys and the offence keys; keys already in
/// [`crate::SUMMARY_PLAYER_KEYS`] keep their v0 position). Keys the engine does not produce for a
/// build are omitted, exactly as PoB leaves them unset.
pub const SUMMARY_PHASE3_KEYS: [&str; 17] = [
    "SpiritReserved",
    "SpiritUnreserved",
    "ManaReserved",
    "ManaUnreserved",
    "LifeReserved",
    "LifeUnreserved",
    "LifeRegenRecovery",
    "ManaRegenRecovery",
    "EnergyShieldRegenRecovery",
    "PowerCharges",
    "PowerChargesMax",
    "FrenzyCharges",
    "FrenzyChargesMax",
    "EnduranceCharges",
    "EnduranceChargesMax",
    "EnemyCurseLimit",
    "EnemyMarkLimit",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SUMMARY_OFFENCE_KEYS, SUMMARY_PLAYER_KEYS};

    // @spec CAP-11#6.4, CAP-06#6.6, CAP-08#6.2
    #[test]
    fn phase3_keys_are_distinct_and_extend_the_v0_regen_and_unreserved_keys() {
        assert_eq!(SUMMARY_PHASE3_KEYS.iter().collect::<std::collections::BTreeSet<_>>().len(), SUMMARY_PHASE3_KEYS.len());
        // The v0 keys of CAP-11 §6.4 that are Phase 3 outputs stay in the v0 list.
        for k in ["LifeUnreserved", "ManaUnreserved", "LifeRegenRecovery", "ManaRegenRecovery", "EnergyShieldRegenRecovery"] {
            assert!(SUMMARY_PLAYER_KEYS.contains(&k) && SUMMARY_PHASE3_KEYS.contains(&k), "{k}");
        }
        for k in ["SpiritReserved", "SpiritUnreserved", "ManaReserved", "LifeReserved", "PowerCharges", "EnemyCurseLimit"] {
            assert!(!SUMMARY_PLAYER_KEYS.contains(&k) && !SUMMARY_OFFENCE_KEYS.contains(&k), "{k} is a Phase 3 addition");
        }
    }
}
