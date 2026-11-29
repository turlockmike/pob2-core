//! Native stat map (CAP-06 §6.5): PoE2 0.5.5 gem stats PoB2 has no `statMap` entry for, so
//! [`crate::gem::translate_stats`] would otherwise drop them into `skill.unmapped_stat` and the
//! gem would do nothing. Every entry quotes the 0.5.5 gem text it implements and states the
//! assumption it makes where the game effect depends on runtime state the calculator does not
//! simulate (stacks, charge, direction).
//!
//! PoB2's own `statMap` always wins: this table is only consulted for stats without one.
//! Registered in `docs/divergences.json` as `beyond_pob.native_support_stat_map` and
//! `beyond_pob.distance_more_damage`.

use pob2_mods::{Mod, ModFlags, ModKind, Tag, TagKind};

/// Cadence's maximum Measured Speed stacks at 0.5.5 (`support_measured_speed_max_stacks`).
pub const CADENCE_MAX_STACKS: f64 = 6.0;
/// Volt's maximum Static Charge at 0.5.5 (`support_static_charge_maximum_charge`).
pub const VOLT_MAX_CHARGE: f64 = 30.0;
/// Profanity II's corpse cap at 0.5.5 ("up to 10 Corpses").
pub const PROFANITY_MAX_CORPSES: f64 = 10.0;

/// One native entry: the stat id, the 0.5.5 gem(s) carrying it, and its mapping.
pub struct NativeStat {
    /// The gem stat id.
    pub stat: &'static str,
    /// The 0.5.5 gems (display names) carrying the stat.
    pub gems: &'static [&'static str],
    /// The stat value → mods mapping.
    pub map: fn(f64) -> Vec<Mod>,
}

// @spec CAP-06#6.5
fn damage_more(v: f64) -> Vec<Mod> {
    vec![Mod::num("Damage", ModKind::More, v)]
}

/// The native stat table, in gem order.
pub const NATIVE_STATS: &[NativeStat] = &[
    // Shield Charge / Rake 0.5.5: "Deals up to 100% more damage based on distance travelled."
    // Assumes the full charge distance.
    NativeStat { stat: "base_additional_damage_from_distance_+%_final", gems: &["Shield Charge", "Rake"], map: damage_more },
    // Mark for Death II 0.5.5: "Enemies affected by Supported Marks will have their Armour Broken
    // by Physical Damage they take." Same mapping as Mark for Death I (sibling bug: II was blank).
    NativeStat {
        stat: "marked_target_%_physical_damage_taken_as_armour_break",
        gems: &["Mark for Death II"],
        map: |_| vec![Mod::flag("Condition:CanArmourBreak").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "ArmourBreak"))],
    },
    // Uruk's Smelting 0.5.5: "Supported Skills Break 70% more Armour."
    NativeStat {
        stat: "support_increased_armour_break_armour_break_amount_+%_final",
        gems: &["Uruk's Smelting"],
        map: |v| vec![Mod::num("ArmourBreakPerHit", ModKind::More, v)],
    },
    // Ratha's Assault 0.5.5: "Supported Skills load 3 additional bolts."
    NativeStat {
        stat: "support_double_barrel_number_of_crossbow_bolts_+",
        gems: &["Ratha's Assault"],
        map: |v| vec![Mod::num("CrossbowBoltCount", ModKind::Base, v)],
    },
    // Combo Finisher I/II 0.5.5: "Supported Skills deal 25%/40% more damage, but require Combo
    // stacks to use." Modelled on the finishing hit (the only hit the skill makes).
    NativeStat { stat: "support_combo_finisher_damage_+%_final", gems: &["Combo Finisher I", "Combo Finisher II"], map: damage_more },
    // Profanity I 0.5.5: "Supported Skills deal 30% more Chaos damage if a Corpse was Consumed
    // on use." Gated on the "Consumed a corpse Recently" configuration.
    NativeStat {
        stat: "support_chaos_damage_+%_final_if_corpse_consumed_on_use",
        gems: &["Profanity I"],
        map: |v| vec![Mod::num("ChaosDamage", ModKind::More, v).tag(Tag::new(TagKind::Condition).with("var", "ConsumedCorpseRecently"))],
    },
    // Profanity II 0.5.5: "Supported Skills deal 5% more Chaos damage per Corpse Consumed on use,
    // up to 10 Corpses." Scales with the "# of corpses consumed Recently" configuration.
    NativeStat {
        stat: "support_chaos_damage_+%_final_per_corpse_consumed_on_use",
        gems: &["Profanity II"],
        map: |v| vec![Mod::num("ChaosDamage", ModKind::More, v).tag(Tag::new(TagKind::Multiplier).with("var", "CorpseConsumedRecently").with("limit", PROFANITY_MAX_CORPSES))],
    },
    // Cadence 0.5.5: "Supported Attacks gain 8% more Attack speed per stack of Measured Speed,
    // up to 6." Assumes maximum stacks during sustained use.
    NativeStat {
        stat: "support_measured_speed_attack_speed_+%_final_per_stack",
        gems: &["Cadence"],
        map: |v| vec![Mod::num("Speed", ModKind::More, v * CADENCE_MAX_STACKS).with_flags(ModFlags::ATTACK)],
    },
    // Volt 0.5.5: "Supported Skills gain 10% of damage as Lightning per 10 Static Charge,
    // up to 30 Static Charge." Assumes full charge.
    NativeStat {
        stat: "support_static_charge_%_damage_gained_as_lightning_per_10_charge",
        gems: &["Volt"],
        map: |v| vec![Mod::num("DamageGainAsLightning", ModKind::Base, v * VOLT_MAX_CHARGE / 10.0)],
    },
    // Alignment I/II 0.5.5: "Supported Projectiles deal 30%/40% more damage when fired in the
    // indicated direction." Assumes aligned shots.
    NativeStat {
        stat: "support_called_shots_projectile_damage_+%_final_when_matching_direction",
        gems: &["Alignment I", "Alignment II"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::PROJECTILE)],
    },
    // Alignment III 0.5.5: "Supported Skills fire 4 additional Projectiles when fired in the
    // indicated direction." Assumes aligned shots.
    NativeStat {
        stat: "support_called_shots_additional_projectiles_when_matching_indicated_direction",
        gems: &["Alignment III"],
        map: |v| vec![Mod::num("ProjectileCount", ModKind::Base, v)],
    },
    // Tectonic Slams 0.5.5: "Supported Slams have 15% less Attack speed" (the extra Aftershock's
    // damage is not modelled).
    NativeStat {
        stat: "support_dual_cascade_aftershocks_attack_speed_+%_final",
        gems: &["Tectonic Slams"],
        map: |v| vec![Mod::num("Speed", ModKind::More, v).with_flags(ModFlags::ATTACK)],
    },
    // Fist of Kalguur 0.5.5: "Runic-boosted Attacks gain 20% of damage as extra Physical damage."
    NativeStat {
        stat: "runic_boosted_attack_damage_%_gained_as_physical",
        gems: &["Fist of Kalguur"],
        map: |v| vec![Mod::num("DamageGainAsPhysical", ModKind::Base, v).with_flags(ModFlags::ATTACK)],
    },
    // Cirel's Cultivation 0.5.5: "Supported Skills deal 10% more damage per Totem in range, up
    // to 5." Scales with the "# of Summoned Totems" configuration.
    NativeStat {
        stat: "damage_+%_final_per_totem_in_radius_from_support_greatwood",
        gems: &["Cirel's Cultivation"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(Tag::new(TagKind::PerStat).with("stat", "TotemsSummoned").with("limit", 5.0))],
    },
];

/// The native mapping of `stat` at `value`, when PoB2 has none.
// @spec CAP-06#6.5
pub fn native_stat_mods(stat: &str, value: f64) -> Option<Vec<Mod>> {
    NATIVE_STATS.iter().find(|n| n.stat == stat).map(|n| (n.map)(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-06#6.5
    #[test]
    fn native_table_has_unique_stats_and_maps_values() {
        let mut seen = std::collections::BTreeSet::new();
        for n in NATIVE_STATS {
            assert!(seen.insert(n.stat), "duplicate native stat {}", n.stat);
            assert!(!n.gems.is_empty());
            assert!(!(n.map)(10.0).is_empty());
        }
        assert!(native_stat_mods("not_a_stat", 1.0).is_none());
        let cadence = native_stat_mods("support_measured_speed_attack_speed_+%_final_per_stack", 8.0).unwrap();
        assert_eq!(&*cadence[0].name, "Speed");
    }
}
