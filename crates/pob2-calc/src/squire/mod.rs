//! `Summon Squire` (`SquireCompanionPlayer`), the Knight's companion of PoE2 1.0.
//!
//! No reference calculator models it, so the engine works out the companion on its own instead of
//! running the minion pipeline of [`crate::minions`]:
//!
//! - [`gear`]: what the five equipment slots of the Squire's item set give.
//! - [`setup`]: pass 1. The socketed gems, the gear and the actor ([`build_squire_setup`]).
//! - [`eval`]: pass 2. Attributes, Life, defences and damage ([`evaluate_squire`]).
//! - [`values`]: every number the game data does not state, with where it comes from.

use std::collections::BTreeMap;

mod eval;
mod gear;
mod setup;
mod values;

pub use eval::evaluate_squire;
pub use gear::{default_squire_gear, extract_squire_gear, parse_squire_item, SquireGear, SquireSlotStats};
pub use setup::build_squire_setup;

/// Granted effect ID for `Summon Squire` in PoE2 1.0.
pub const SQUIRE_SKILL_ID: &str = "SquireCompanionPlayer";
/// Synthesized minion template ID for `Summon Squire`.
pub const SQUIRE_MINION_ID: &str = "SquireCompanion";
/// Display name of the synthesized `Summon Squire` companion actor.
pub const SQUIRE_MINION_NAME: &str = "Summon Squire";
/// Slot prefix used by `OverlayEdit::ReplaceItem` / `ReplaceRune` for Squire gear slots.
pub const SQUIRE_SLOT_PREFIX: &str = "Squire:";
/// Canonical 5 equipment slots of a Squire companion.
pub const SQUIRE_SLOTS: [&str; 6] = ["Weapon 1", "Weapon 2", "Body Armour", "Helmet", "Gloves", "Boots"];

/// `true` when `effect_id` is a `Summon Squire` granted effect.
pub fn is_squire_skill_id(effect_id: &str) -> bool {
    effect_id.eq_ignore_ascii_case(SQUIRE_SKILL_ID) || effect_id.eq_ignore_ascii_case("SummonSquirePlayer")
}

/// Strip `"Squire:"` prefix and canonicalize to one of [`SQUIRE_SLOTS`], if applicable.
pub fn strip_squire_slot(slot: &str) -> Option<&'static str> {
    let trimmed = slot.trim();
    if trimmed.len() < SQUIRE_SLOT_PREFIX.len() || !trimmed[..SQUIRE_SLOT_PREFIX.len()].eq_ignore_ascii_case(SQUIRE_SLOT_PREFIX) {
        return None;
    }
    let rest = trimmed[SQUIRE_SLOT_PREFIX.len()..].trim();
    canonical_squire_slot(rest)
}

/// Map a bare slot name (or alias) to one of [`SQUIRE_SLOTS`].
pub fn canonical_squire_slot(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "weapon 1" | "weapon" => Some("Weapon 1"),
        "weapon 2" | "weapon2" | "offhand" | "off-hand" => Some("Weapon 2"),
        "body armour" | "body" | "chest" => Some("Body Armour"),
        "helmet" | "helm" => Some("Helmet"),
        "gloves" => Some("Gloves"),
        "boots" => Some("Boots"),
        _ => None,
    }
}

/// `true` if `slot` targets a Squire slot (`Squire:*`), regardless of whether the slot name is valid.
pub fn is_squire_slot_prefix(slot: &str) -> bool {
    let trimmed = slot.trim();
    trimmed.len() >= SQUIRE_SLOT_PREFIX.len() && trimmed[..SQUIRE_SLOT_PREFIX.len()].eq_ignore_ascii_case(SQUIRE_SLOT_PREFIX)
}

/// One enabled non-Squire gem socketed in the same socket group as `Summon Squire`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquireSocketedGem {
    pub name: String,
    pub effect_id: Option<String>,
    pub is_support: bool,
    /// The constant stats of the gem's skill, by game stat id.
    pub stats: BTreeMap<String, f64>,
    /// Damage and speed of an attack at the level the Squire uses it at.
    pub attack: Option<SquireAttack>,
    pub eff_level: u32,
    pub quality: u32,
    /// Attributes the gem grants the Squire, `[Str, Dex, Int]`.
    pub attr_bonus: [i32; 3],
    /// Gem level & attribute requirements checked against Squire's own stats (PoE2 1.0.1).
    pub req_level: f64,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
}

/// What the game data says of a socketed attack at one level.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SquireAttack {
    /// Damage of a hit, as a multiple of weapon damage.
    pub damage: f64,
    /// Attack speed multiplier.
    pub speed: f64,
    /// Seconds added to the weapon's attack time.
    pub added_time: f64,
}

/// Pass-1 extracted facts for a `Summon Squire` socket group.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquireSetup {
    pub eff_gem_level: u32,
    pub gem_quality: u32,
    /// The constant stats of Summon Squire, by game stat id.
    pub stats: BTreeMap<String, f64>,
    pub socketed_gems: Vec<SquireSocketedGem>,
    pub gear: SquireGear,
    pub debuffs: SquireDebuffs,
}

/// Debuffs on the enemy that some enabled skill or support of the build applies. Each counts only
/// while the enemy's own modifiers do not hold it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SquireDebuffs {
    pub malice: bool,
    pub uruks_smelting: bool,
    pub armour_break: bool,
    pub vulnerability: bool,
    /// Minions inflict Wither (e.g. Right Hand of Darkness).
    pub minion_wither: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squire_slot_prefix_and_aliases() {
        assert_eq!(strip_squire_slot("Squire:Weapon 1"), Some("Weapon 1"));
        assert_eq!(strip_squire_slot("Squire:Body Armour"), Some("Body Armour"));
        assert_eq!(strip_squire_slot("Squire:Helmet"), Some("Helmet"));
        assert_eq!(strip_squire_slot("Squire:Gloves"), Some("Gloves"));
        assert_eq!(strip_squire_slot("Squire:Boots"), Some("Boots"));
        assert_eq!(strip_squire_slot("squire:weapon"), Some("Weapon 1"));
        assert_eq!(strip_squire_slot("squire:helm"), Some("Helmet"));
        assert_eq!(strip_squire_slot("Helmet"), None);
        assert_eq!(strip_squire_slot("Squire:Ring 1"), None);
    }
}
