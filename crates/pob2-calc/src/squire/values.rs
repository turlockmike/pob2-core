//! Numbers of the Squire that this module sets by hand.
//!
//! What the game data states (skill damage by level, support values, the Squire's level) is read from
//! it instead, in [`super::setup`]. Each number here has its source and how far to trust it:
//!
//! - **measured**: read off a live 1.0 client for one Squire (level 72, gem level 20, Irongrasp).
//! - **assumed**: an average or an uptime somebody chose. Treat results as an estimate.

/// Attributes ahead of gems and gear, `[Str, Dex, Int]`. Measured.
pub const BASE_ATTRIBUTES: [f64; 3] = [5.0, 0.0, 0.0];
/// All attributes per level of Summon Squire. Measured.
pub const ATTRIBUTES_PER_GEM_LEVEL: u32 = 6;
/// Life per point of the Squire's Strength. Measured.
pub const LIFE_PER_STR: f64 = 2.0;
/// Attribute a socketed gem of one attribute grants. Measured.
pub const GEM_ATTRIBUTE: i32 = 50;
/// The same of a gem of two attributes, to each. Measured.
pub const HYBRID_GEM_ATTRIBUTE: i32 = 25;
/// The same of a gem of all three, `[Str, Dex, Int]`. Assumed.
pub const TRIPLE_GEM_ATTRIBUTES: [i32; 3] = [17, 17, 16];
/// Native Life regeneration per second, in percent. Measured.
pub const LIFE_REGEN_PCT: f64 = 20.0;
/// Native elemental resistances. Measured.
pub const ELEMENTAL_RESIST: f64 = 30.0;

/// Base Life at Squire `level`. Measured at level 72 (501, which gives 962 with 92% increased Life);
/// that it grows like the Life of other allies (`ally_life`, by level from 1) is assumed.
pub fn base_life(ally_life: &[f64], level: f64) -> f64 {
    let at = |level: f64| ally_life.get((level as usize).saturating_sub(1)).or(ally_life.last()).copied().unwrap_or(1.0);
    501.0 * (at(level) / at(72.0))
}

/// Armour that halves the physical hit the EHP is worked out against. Assumed.
pub const ARMOUR_REFERENCE: f64 = 15_000.0;
/// Share of the Guard of Duality's Finality that counts as pool. Assumed uptime.
pub const GUARD_UPTIME: f64 = 0.65;

/// Different skills that count for the more damage per skill used in the past 8 seconds. Skill text;
/// that the Squire keeps using every socketed attack is assumed.
pub const MORE_PER_SKILL_LIMIT: usize = 5;
/// Maximum Rage of a Squire that gains Rage; 1% more attack damage each, held at the maximum.
/// Assumed.
pub const MAX_RAGE: f64 = 30.0;

/// Part of the time the Squire has Momentum (Momentum support: after moving 2 metres). Assumed.
pub const MOMENTUM_UPTIME: f64 = 0.625;
/// More damage of the Ancestral Boosts of Ancestral Call, spread over all hits. Assumed: the data
/// has their interval, not their effect.
pub const ANCESTRAL_CALL: f64 = 1.20;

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

/// How often the attacks the Squire can use hit. Their damage per hit is game data.
pub mod attack {
    /// Hits of one Whirling Assault on one enemy. Assumed.
    pub const WHIRLING_ASSAULT_HITS: f64 = 6.5;
    /// Hits per second of Molten Forge next to Sunder, and alone (6 s cooldown, three hits). Assumed.
    pub const MOLTEN_FORGE_HITS_WITH_SUNDER: f64 = 0.35;
    pub const MOLTEN_FORGE_HITS: f64 = 0.5;
    /// Ailments on a Tempest Bell, each of which adds elemental damage to its shockwaves. Assumed.
    pub const BELL_AILMENTS: f64 = 2.0;
    /// More damage of a bell per percent of its quality, over the hits it takes. Assumed.
    pub const BELL_MORE_PER_QUALITY: f64 = 0.00275;
    /// Seconds a bell is hit before Finality stops the combo, and the combo it spends. Assumed.
    pub const BELL_ACTIVE_S: f64 = 4.2;
    pub const BELL_COMBO: f64 = 4.0;
    /// Uptime of a second bell under Finality. Assumed.
    pub const SECOND_BELL_UPTIME: f64 = 0.25;
}

/// Milliseconds between two shockwaves of a Tempest Bell; only its shockwave stat set has it.
pub const BELL_COOLDOWN_STAT: &str = "bell_shockwave_cooldown_ms";

/// Culling Strike threshold on a boss and on other enemies, in percent (as `offence/damage.rs`).
pub const CULL_BOSS: f64 = 5.0;
pub const CULL: f64 = 10.0;

/// Goes with every Squire result.
pub const ESTIMATE_NOTE: &str = "Squire damage, Life and EHP are estimates: hit rates, uptimes and Life by level are assumed, because the game data does not state them";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_life_is_the_measured_one_at_level_72_and_grows_like_an_allys() {
        let ally: Vec<f64> = (1..=100).map(|l| 100.0 + l as f64).collect();
        assert_eq!(base_life(&ally, 72.0), 501.0);
        assert_eq!(base_life(&ally, 100.0), 501.0 * (200.0 / 172.0));
        assert_eq!(base_life(&ally, 1.0), 501.0 * (101.0 / 172.0));
    }
}
