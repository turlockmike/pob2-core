//! Numbers of the Squire that this module sets by hand.
//!
//! None of these is read from the game data. Each has its source and how far to trust it:
//!
//! - **measured**: read off a live 1.0 client for one Squire (level 72, gem level 20, Irongrasp).
//! - **database**: a level table of a public game database for patch 1.0.0.
//! - **assumed**: an average or an uptime somebody chose. Treat results as an estimate.

/// Attributes ahead of gems and gear, `[Str, Dex, Int]`. Measured.
pub const BASE_ATTRIBUTES: [f64; 3] = [5.0, 0.0, 0.0];
/// All attributes per level of Summon Squire. Measured.
pub const ATTRIBUTES_PER_GEM_LEVEL: u32 = 6;
/// Squire level at Summon Squire level 0. Assumed: fits the one measured Squire.
pub const LEVEL_OFFSET: i32 = 52;
/// Life per point of the Squire's Strength. Measured.
pub const LIFE_PER_STR: f64 = 2.0;
/// Attribute a socketed gem of one attribute grants. Measured.
pub const GEM_ATTRIBUTE: i32 = 50;
/// The same of a gem of two attributes, to each. Measured.
pub const HYBRID_GEM_ATTRIBUTE: i32 = 25;
/// The same of a gem of all three, `[Str, Dex, Int]`. Assumed.
pub const TRIPLE_GEM_ATTRIBUTES: [i32; 3] = [17, 17, 16];
/// Native `More` to damage taken, in percent. Measured.
pub const DAMAGE_TAKEN_MORE: f64 = -80.0;
/// Native Life regeneration per second, in percent. Measured.
pub const LIFE_REGEN_PCT: f64 = 20.0;
/// Native elemental resistances. Measured.
pub const ELEMENTAL_RESIST: f64 = 30.0;

/// Base Life at Squire `level`. Measured at level 72 (501, which gives 962 with 92% increased Life);
/// the growth of 3% per level is assumed.
pub fn base_life(level: f64) -> f64 {
    501.0 * libm::pow(1.03, level - 72.0)
}

/// Armour that halves the physical hit the EHP is worked out against. Assumed.
pub const ARMOUR_REFERENCE: f64 = 15_000.0;
/// Share of the Guard of Duality's Finality that counts as pool. Assumed uptime.
pub const GUARD_UPTIME: f64 = 0.65;

/// `More` damage per different skill used in the past 8 seconds, all socketed attacks counted as
/// used. Skill text.
pub const MORE_PER_SKILL: f64 = 0.20;
pub const MORE_PER_SKILL_LIMIT: usize = 5;
/// Maximum Rage of a Squire that gains Rage; 1% more attack damage each, held at the maximum.
/// Assumed.
pub const MAX_RAGE: f64 = 30.0;

/// What a socketed support is worth. Support texts, with an assumed uptime or average where the
/// effect is conditional.
pub mod support {
    /// Heft: more maximum Physical Damage, averaged over the hit range.
    pub const HEFT_PHYS: f64 = 1.15;
    /// The four Breachlord supports: percent of one damage type gained as Chaos.
    pub const GAIN_AS_CHAOS_PCT: f64 = 40.0;
    pub const FIRE_ATTUNEMENT_PCT: f64 = 25.0;
    pub const ELEMENTAL_ARMAMENT_2: f64 = 1.35;
    pub const ELEMENTAL_ARMAMENT: f64 = 1.25;
    pub const FEEDING_FRENZY_2: f64 = 1.35;
    pub const FEEDING_FRENZY: f64 = 1.20;
    /// Against a boss only, which counts as isolated.
    pub const VORANAS_SIEGE: f64 = 1.25;
    pub const CLOSE_COMBAT_2: f64 = 1.25;
    pub const CLOSE_COMBAT: f64 = 1.20;
    pub const CONCENTRATED_AREA: f64 = 1.30;
    pub const MOMENTUM: f64 = 1.25;
    /// Ancestral Boosts, spread over all hits.
    pub const ANCESTRAL_CALL: f64 = 1.20;
    pub const RAPID_ATTACKS_2: f64 = 1.20;
    pub const RAPID_ATTACKS: f64 = 1.15;
    pub const SUPERCRITICAL_CHANCE: f64 = 0.80;
    pub const SUPERCRITICAL_BONUS_PCT: f64 = 75.0;
}

/// Debuffs the build applies that the enemy's own modifiers do not hold yet. Assumed full uptime.
pub mod debuff {
    /// Physical damage taken from Uruk's Smelting on a boss: Armour Break plus its stacks.
    pub const URUKS_SMELTING: f64 = 1.45;
    pub const ARMOUR_BREAK: f64 = 1.25;
    /// Vulnerability on a boss.
    pub const VULNERABILITY: f64 = 1.12;
    pub const WITHER_BOSS: f64 = 1.30;
    pub const WITHER: f64 = 1.15;
    /// `More` damage taken while Parried, scaled by the Parry debuff magnitude.
    pub const PARRIED: f64 = 0.50;
    /// Base critical hit chance of Critical Weakness (Malice).
    pub const MALICE_CRIT: f64 = 10.0;
}

/// Damage per hit and hits per second of the attacks the Squire can use.
pub mod attack {
    /// Damage of Whirling Assault per hit. Database (levels 11 to 35, about 7.7% per level).
    pub fn whirling_assault(gem_level: i32) -> f64 {
        const TABLE: [f64; 25] = [
            0.87, 0.93, 1.00, 1.06, 1.14, // 11..=15
            1.22, 1.31, 1.41, 1.52, 1.63, // 16..=20
            1.76, 1.90, 2.04, 2.20, 2.37, // 21..=25
            2.55, 2.75, 2.96, 3.19, 3.44, // 26..=30
            3.70, 3.99, 4.30, 4.63, 4.99, // 31..=35
        ];
        if gem_level < 11 {
            0.87 * libm::pow(1.077, (gem_level.max(1) - 11) as f64)
        } else if gem_level <= 35 {
            TABLE[(gem_level - 11) as usize]
        } else {
            4.99 * libm::pow(1.077, (gem_level.min(40) - 35) as f64)
        }
    }
    /// Whirling Assault adds this many seconds to the weapon's attack time. Database.
    pub const WHIRLING_ASSAULT_ADDED_TIME: f64 = 1.5;
    /// Hits of one Whirling Assault on one enemy. Assumed.
    pub const WHIRLING_ASSAULT_HITS: f64 = 6.5;

    /// Damage of a Tempest Bell shockwave. Database (levels 3 to 35).
    pub fn tempest_bell(gem_level: i32, quality: u32) -> f64 {
        const TABLE: [f64; 33] = [
            0.54, 0.59, 0.63, 0.68, 0.72, 0.76, 0.79, 0.83, // 3..=10
            0.86, 0.89, 0.93, 0.96, 1.00, 1.04, 1.07, 1.11, // 11..=18
            1.15, 1.19, 1.23, 1.27, 1.31, 1.35, 1.40, 1.44, // 19..=26
            1.49, 1.54, 1.59, 1.64, 1.70, 1.76, 1.81, 1.87, // 27..=34
            1.94,                                           // 35
        ];
        let base = if gem_level < 3 {
            0.54 * libm::pow(1.034, (gem_level.max(1) - 3) as f64)
        } else if gem_level <= 35 {
            TABLE[(gem_level - 3) as usize]
        } else {
            1.94 * libm::pow(1.034, (gem_level.min(40) - 35) as f64)
        };
        base * (1.0 + 0.00275 * quality as f64)
    }
    /// Shockwaves of one bell per second. Database (one per 0.3 s), with assumed full use.
    pub const BELL_SHOCKWAVES_PER_S: f64 = 3.33;
    /// Physical damage a bell gains as elemental, from two ailments on it. Assumed.
    pub const BELL_PHYS_AS_ELEMENTAL: f64 = 0.60;
    /// Seconds a bell is hit before Finality stops the combo, and the combo it spends. Assumed.
    pub const BELL_ACTIVE_S: f64 = 4.2;
    pub const BELL_COMBO: f64 = 4.0;
    /// Uptime of a second bell under Finality. Assumed.
    pub const SECOND_BELL_UPTIME: f64 = 0.25;

    /// Damage of the attacks below at level 20, and its growth per level. Assumed.
    pub fn per_level(at_20: f64, gem_level: i32) -> f64 {
        at_20 * libm::pow(1.035, (gem_level.clamp(1, 30) - 20) as f64)
    }
    /// Both strikes of Eviscerate, and its attack speed multiplier.
    pub const EVISCERATE: f64 = 3.16;
    pub const EVISCERATE_SPEED: f64 = 1.45;
    pub const SUNDER: f64 = 4.75;
    pub const SUNDER_SPEED: f64 = 0.55;
    pub const MOLTEN_FORGE: f64 = 2.40;
    /// Hits per second of Molten Forge next to Sunder, and alone (6 s cooldown, three hits).
    pub const MOLTEN_FORGE_HITS_WITH_SUNDER: f64 = 0.35;
    pub const MOLTEN_FORGE_HITS: f64 = 0.167 * 3.0;
}

/// Culling Strike threshold on a boss and on other enemies, in percent (as `offence/damage.rs`).
pub const CULL_BOSS: f64 = 5.0;
pub const CULL: f64 = 10.0;

#[cfg(test)]
mod tests {
    use super::attack::{tempest_bell, whirling_assault};
    use super::base_life;
    use pob2_mods::round::round0;

    #[test]
    fn calibrated_base_life_and_skill_eff() {
        assert_eq!(round0(base_life(72.0) * 1.92), 962.0);
        assert!((whirling_assault(20) - 1.63).abs() < 1e-9);
        assert!((whirling_assault(21) - 1.76).abs() < 1e-9);
        assert!((whirling_assault(25) - 2.37).abs() < 1e-9);
        assert!((tempest_bell(21, 20) - 1.23 * 1.055).abs() < 1e-9);
    }
}
