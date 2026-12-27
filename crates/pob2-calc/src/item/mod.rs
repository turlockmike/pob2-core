//! One item's modifiers and local math (docs/specs/CAP-05 §4.4, §6.2–6.6), a port of PoB2
//! `Classes/Item.lua` `UpdateRunes` / `BuildModList` / `GetActiveModListForSlotNum` /
//! `BuildModListForSlotNum` with `calcLocal` semantics:
//!
//! - item lines are parsed through the CAP-03 parser cache; rune lines are rebuilt from the
//!   pack's augment table by slot category (no cross-category fallback), identical stat orders
//!   are combined by summing the line's numbers (PoB's display/parse rule), and socketed
//!   augment effect adds a scaled copy;
//! - `Bonded:` augment lines apply only in the bonded state (`all` from the tree's
//!   `CanUseBonded`, `idol` from `SocketedIdolsUseBondedModifiers`);
//! - local mods are consumed exactly as `calcLocal` does (name, type, exact flags, no keyword
//!   flags, no tag other than `InSlot`) and feed weapon / armour / flask / charm / Spirit /
//!   charm-slot / requirement math with PoB2's rounding at the same points.

mod parse;
mod runes;
#[cfg(test)]
mod tests;
mod weapon;

pub use parse::{edit_item, parse_item, resolve_item, resolve_rolls, ItemEdit};
pub use runes::{augment_categories, combine_rune_numbers, infer_runes};
pub use weapon::{calc_local, calc_local_flag, calc_local_more, has_local_flag, scale_mod, scale_mods};

use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_model::Rarity;
use pob2_mods::round::round0;
use pob2_mods::{Mod, ModValue, ParseResult};

use crate::constants::BaseInfo;

/// `true` when `t` is any shield base item class.
#[inline]
pub fn is_shield_type(t: &str) -> bool {
    matches!(t, "Shield" | "Tower Shield" | "Targe" | "Crest Shield" | "Buckler")
}

/// Damage types in PoB order (`dmgTypeList`).
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];
/// `<Type>Min` / `<Type>Max` / `Local<Type>Damage` per [`DMG_TYPES`] entry.
const DMG_MIN: [&str; 5] = ["PhysicalMin", "LightningMin", "ColdMin", "FireMin", "ChaosMin"];
const DMG_MAX: [&str; 5] = ["PhysicalMax", "LightningMax", "ColdMax", "FireMax", "ChaosMax"];
const DMG_LOCAL: [&str; 5] = ["LocalPhysicalDamage", "LocalLightningDamage", "LocalColdDamage", "LocalFireDamage", "LocalChaosDamage"];

/// Bonded-line activation state (`GetActiveModListForSlotNum`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BondedState {
    /// The tree grants `CanUseBonded`: every bonded augment line applies.
    All,
    /// The item has `SocketedIdolsUseBondedModifiers`: bonded lines of Idols apply.
    Idol,
    None,
}

/// Per-slot weapon numbers (`item.weaponData[slotNum]`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeaponData {
    pub weapon_type: String,
    pub name: String,
    pub attack_speed_inc: f64,
    pub attack_rate: f64,
    pub range_bonus: f64,
    pub range: f64,
    pub reload_speed_inc: Option<f64>,
    pub reload_time: Option<f64>,
    /// `<Type>Min` / `<Type>Max` for damage types with both > 0.
    pub damage: BTreeMap<String, f64>,
    /// `<Type>DPS`.
    pub dps: BTreeMap<String, f64>,
    pub elemental_dps: Option<f64>,
    pub crit_chance: f64,
    pub total_dps: f64,
    /// Raw `WeaponData` LIST overrides (`key → value`).
    pub extra: BTreeMap<String, ModValue>,
}

impl WeaponData {
    /// `weaponData[<Type>Min|Max]`.
    pub fn get(&self, key: &str) -> Option<f64> {
        self.damage.get(key).copied()
    }
}

/// Armour numbers (`item.armourData`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ArmourData {
    pub armour: f64,
    pub armour_base: f64,
    pub evasion: f64,
    pub evasion_base: f64,
    pub energy_shield: f64,
    pub energy_shield_base: f64,
    pub ward: f64,
    pub ward_base: f64,
    pub evasion_per_level: f64,
    pub energy_shield_per_level: f64,
    pub ward_per_level: f64,
    pub block_chance: Option<f64>,
}

impl ArmourData {
    /// `item:GetArmourDataValue(name, level)`: value + `round(perLevel × level)`.
    pub fn value(&self, name: &str, level: f64) -> f64 {
        let (v, per) = match name {
            "Armour" => (self.armour, 0.0),
            "Evasion" => (self.evasion, self.evasion_per_level),
            "EnergyShield" => (self.energy_shield, self.energy_shield_per_level),
            "Ward" => (self.ward, self.ward_per_level),
            _ => (0.0, 0.0),
        };
        v + round0(per * level)
    }

    /// Apply an `ArmourData` LIST override (`{key, value}`).
    fn set(&mut self, key: &str, v: f64) {
        match key {
            "Armour" => self.armour = v,
            "Evasion" => self.evasion = v,
            "EnergyShield" => self.energy_shield = v,
            "Ward" => self.ward = v,
            "BlockChance" => self.block_chance = Some(v),
            _ => {}
        }
    }
}

/// Flask numbers (`item.flaskData`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlaskData {
    pub duration: f64,
    pub instant_perc: f64,
    pub life_base: Option<f64>,
    pub life_instant: f64,
    pub life_gradual: f64,
    pub life_total: f64,
    pub life_additional: f64,
    pub life_effect_not_removed: bool,
    pub mana_base: Option<f64>,
    pub mana_instant: f64,
    pub mana_gradual: f64,
    pub mana_total: f64,
    pub mana_effect_not_removed: bool,
    pub charges_max: f64,
    pub charges_used: f64,
    pub gain_base: f64,
    pub gain_inc: f64,
    pub gain_mod: f64,
    pub effect_inc: f64,
}

/// Charm numbers (`item.charmData`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CharmData {
    pub duration: f64,
    pub charges_max: f64,
    pub charges_used: f64,
    pub gain_base: f64,
    pub gain_inc: f64,
    pub gain_mod: f64,
    pub effect_inc: f64,
}

/// Attribute / level requirements (`item.requirements`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Requirements {
    /// Base requirements (`base.req`).
    pub str_base: f64,
    pub dex_base: f64,
    pub int_base: f64,
    /// After local requirement mods (`strMod` / `dexMod` / `intMod`).
    pub str: f64,
    pub dex: f64,
    pub int: f64,
    pub level: f64,
    pub rune_level: f64,
}

/// A skill granted by the item (`item.grantedSkills`).
#[derive(Debug, Clone, PartialEq)]
pub struct GrantedSkill {
    pub skill_id: String,
    pub level: f64,
    /// The item line names a skill level. "Grants Skill: Raise Shield" does not, and such default
    /// attacks grow with the character.
    pub states_level: bool,
    pub source: String,
}

/// Section of a parsed item line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSection {
    Enchant,
    Rune,
    Implicit,
    Explicit,
    Buff,
}

/// One parsed item line.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemLine {
    pub section: LineSection,
    /// The parser's (cached, shared) result for the line; `result.line` is the line text.
    pub result: Arc<ParseResult>,
    /// PoB applies a line only when it parsed fully (`not modLine.extra`).
    pub applied: bool,
    pub bonded: bool,
    /// Augment type of a rune line (`Rune`, `SoulCore`, `Idol`, …).
    pub augment_type: Option<String>,
    pub order: f64,
}

impl ItemLine {
    /// Line of `section` from a parse result (`applied` when it parsed fully).
    pub fn new(section: LineSection, result: Arc<ParseResult>) -> ItemLine {
        let applied = result.is_parsed() && result.extra.is_none();
        ItemLine { section, result, applied, bonded: false, augment_type: None, order: 0.0 }
    }

    /// The line text.
    pub fn text(&self) -> &str {
        &self.result.line
    }

    /// The line's parsed mods (untagged, unsourced).
    pub fn mods(&self) -> &[Mod] {
        &self.result.mods
    }
}

/// Slot-independent result of `ParseRaw` + `BuildModList` for one item.
#[derive(Debug, Clone)]
pub struct ParsedItem {
    pub id: u32,
    pub name: String,
    pub title: Option<String>,
    pub base_name: String,
    pub base: Arc<BaseInfo>,
    pub rarity: Rarity,
    pub corrupted: bool,
    pub quality: Option<f64>,
    pub runes: Vec<String>,
    pub socket_count: usize,
    pub jewel_socket_count: u32,
    pub limit: Option<u32>,
    pub class_restriction: Option<String>,
    pub lines: Vec<ItemLine>,
    /// Modifier tags of the implicit and explicit lines (their `{tags:…}` prefixes).
    pub modifier_tags: std::collections::BTreeSet<String>,
    /// `item.baseModList` after the item-level `calcLocal` calls.
    pub base_list: Vec<Mod>,
    /// Bonded mod lists of rune lines, in line order, with their augment type.
    pub bonded: Vec<(String, Vec<Mod>)>,
    pub socketed_idols_use_bonded: bool,
    pub socketed_jewel_effect_modifier: f64,
    pub requirements: Requirements,
    pub buff_mods: Vec<Mod>,
    pub granted_skills: Vec<GrantedSkill>,
    pub mod_source: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Slot-specific resolved item (CAP-05 §4.4 `ResolvedItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedItem {
    pub id: u32,
    pub name: String,
    pub title: Option<String>,
    pub base_name: String,
    pub item_type: String,
    pub sub_type: Option<String>,
    pub rarity: Rarity,
    pub corrupted: bool,
    pub quality: Option<f64>,
    /// Slot number the list was built for (`nil` → `None`).
    pub slot_num: Option<u32>,
    /// `{SlotName}` used for templates (`GetPrimarySlot`, number swapped for slot 2).
    pub template_slot: String,
    pub runes: Vec<String>,
    pub socket_count: usize,
    pub jewel_socket_count: u32,
    pub socketed_jewel_effect_modifier: f64,
    pub limit: Option<u32>,
    pub class_restriction: Option<String>,
    pub weapon_data: Option<WeaponData>,
    pub armour_data: Option<ArmourData>,
    pub flask_data: Option<FlaskData>,
    pub charm_data: Option<CharmData>,
    pub spirit_value: Option<f64>,
    pub charm_limit: Option<f64>,
    pub requirements: Requirements,
    /// Global mods of the item for this slot (local mods consumed), source-tagged.
    pub mods: Vec<Mod>,
    /// Flask / charm buff mods (`item.buffModList`).
    pub buff_mods: Vec<Mod>,
    pub granted_skills: Vec<GrantedSkill>,
    pub mod_source: String,
    pub diagnostics: Vec<Diagnostic>,
}

impl ResolvedItem {
    /// `base.weapon` present (martial weapon).
    pub fn is_weapon(&self) -> bool {
        self.weapon_data.is_some()
    }

    /// `item:GetArmourDataValue(name, level)` (0 without armour data).
    pub fn armour_value(&self, name: &str, level: f64) -> f64 {
        self.armour_data.as_ref().map_or(0.0, |a| a.value(name, level))
    }
}
