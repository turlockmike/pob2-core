//! Character-specific marginal stat weight calculator & Flux-aware PoE2 1.0 Trade2 link builder.
//!
//! Perturbs real, slot-legal candidate modifiers through `pob2-calc`'s cached [`BaseSnapshot`]
//! overlay (subtracting a zero-mod baseline probe so unequipped slots never leak phantom base
//! item defences). Automatically captures:
//! - Infernalist `Beidat's Will` + `Beidat's Hand` Life → Spirit + base ES double-dip
//! - `Enfolding Dawn` `"Gain no inherent bonus from Intelligence"` (drops Int weight to 0)
//! - Chaos Inoculation / Chaos-capped resistance suppression
//! - Minion / Spectre Spirit breakpoint value (scaled down when large unreserved Spirit remains)
//! - PoE2 1.0 **Flux arbitrage** (`Blazing`/`Crackling`/`Chilling`/`Void Flux`): collapses
//!   Fire/Cold/Lightning Resistance into `pseudo.pseudo_total_elemental_resistance`, values
//!   uncapped Chaos Resistance at `>= 1.8×` Ele Res (`Void Flux` tier conversion), and enforces
//!   `corrupted: false` so every returned listing can be Fluxed/anointed/socketed.

use crate::calc;
use crate::engine::{BuildRef, Engine, Target};
use crate::server::CancelToken;
use pob2_calc::overlay::{self, OverlayEdit, WhatifOptions};
use pob2_sdk::{ErrorObject, SummaryParams, SCHEMA};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Default PoE2 1.0 live Flux prices in Chaos Orbs (`Conquerors of Wraeclast`).
pub const DEFAULT_FLUX_BLAZING_C: f64 = 1.8;
pub const DEFAULT_FLUX_CRACKLING_C: f64 = 1.9;
pub const DEFAULT_FLUX_CHILLING_C: f64 = 2.4;
pub const DEFAULT_FLUX_VOID_C: f64 = 3.0;

#[derive(Debug, Clone, Deserialize)]
pub struct FluxPrices {
    #[serde(default = "default_blazing")]
    pub blazing: f64,
    #[serde(default = "default_crackling")]
    pub crackling: f64,
    #[serde(default = "default_chilling")]
    pub chilling: f64,
    #[serde(default = "default_void")]
    pub void: f64,
}

fn default_blazing() -> f64 { DEFAULT_FLUX_BLAZING_C }
fn default_crackling() -> f64 { DEFAULT_FLUX_CRACKLING_C }
fn default_chilling() -> f64 { DEFAULT_FLUX_CHILLING_C }
fn default_void() -> f64 { DEFAULT_FLUX_VOID_C }

impl Default for FluxPrices {
    fn default() -> Self {
        Self {
            blazing: DEFAULT_FLUX_BLAZING_C,
            crackling: DEFAULT_FLUX_CRACKLING_C,
            chilling: DEFAULT_FLUX_CHILLING_C,
            void: DEFAULT_FLUX_VOID_C,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct WeightsParams {
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub slot: Option<String>,
    /// `"balanced"` (default) | `"damage"` | `"survival"`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub league: Option<String>,
    #[serde(default, alias = "maxPrice")]
    pub max_price: Option<f64>,
    #[serde(default)]
    pub currency: Option<String>,
    /// Collapse elemental resists into Fluxable Total Ele Res + enforce `corrupted: false` (default `true`).
    #[serde(default)]
    pub flux: Option<bool>,
    #[serde(default, alias = "fluxPrices")]
    pub flux_prices: Option<FluxPrices>,
    #[serde(default, alias = "minEs")]
    pub min_es: Option<u32>,
    #[serde(default, alias = "minMinion")]
    pub min_minion: Option<u32>,
    #[serde(default, alias = "minWeight")]
    pub min_weight: Option<f64>,
    #[serde(default, alias = "minSockets")]
    pub min_sockets: Option<u32>,
    /// `--unique <Name>`: perturb only variable/rollable lines between `roll=0` and `roll=1`
    /// to emit a build-specific Unique roll-spread weighted Trade2 URL.
    #[serde(default)]
    pub unique: Option<String>,
    #[serde(default)]
    pub main: Option<Value>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
    #[serde(default, alias = "fulldps")]
    pub fulldps_groups: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WeightEntry {
    pub id: String,
    pub label: String,
    pub weight: f64,
    pub expected_roll: f64,
    pub typical_score: f64,
    pub reason: String,
}

impl WeightEntry {
    fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        weight: f64,
        expected_roll: f64,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            weight,
            expected_roll,
            typical_score: round_clean(weight * expected_roll),
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeEntry {
    pub stat_key: String,
    pub mod_line: String,
    pub unit: f64,
    pub dps_pct: f64,
    pub ehp_pct: f64,
    pub life_delta: f64,
    pub es_delta: f64,
    pub mana_delta: f64,
    pub spirit_delta: f64,
    pub per_unit_score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotArchetype {
    Armour,
    Jewellery,
    Jewel,
    Quiver,
    Sceptre,
    CasterWeapon,
    AttackWeapon,
    SquireWeapon,
    SquireGloves,
    SquireArmour,
}

#[derive(Debug, Clone, Copy)]
pub struct SlotMeta {
    pub pob_slot: &'static str,
    pub trade_category: &'static str,
    /// Optional Trade2 `"type"` base filter (e.g. `"Sapphire"`, `"Ruby"`, `"Emerald"` for jewels).
    pub trade_type: Option<&'static str>,
    pub fallback_base: &'static str,
    pub archetype: SlotArchetype,
    pub is_generic_weapon: bool,
    pub is_squire: bool,
    pub can_roll_flat_spirit: bool,
    pub can_roll_minion_levels: bool,
    pub can_roll_spell_levels: bool,
    pub can_roll_ms: bool,
    pub can_roll_cast_speed: bool,
    pub can_roll_global_inc_es: bool,
}

/// Map a PoE2 `BaseItemType::item_type` (e.g. `"Two Handed Mace"`, `"Sceptre"`, `"Wand"`)
/// to its PoE2 Trade2 category & affix archetype.
fn weapon_category_from_item_type(item_type: &str) -> Option<(&'static str, &'static str, SlotArchetype)> {
    let t = item_type.trim().to_ascii_lowercase();
    match t.as_str() {
        "sceptre" => Some(("weapon.sceptre", "Rattling Sceptre", SlotArchetype::Sceptre)),
        "wand" => Some(("weapon.wand", "Siphoning Wand", SlotArchetype::CasterWeapon)),
        "staff" => Some(("weapon.staff", "Voltaic Staff", SlotArchetype::CasterWeapon)),
        "bow" => Some(("weapon.bow", "Dualstring Bow", SlotArchetype::AttackWeapon)),
        "crossbow" => Some(("weapon.crossbow", "Dyad Crossbow", SlotArchetype::AttackWeapon)),
        "quarterstaff" | "warstaff" => Some(("weapon.warstaff", "Gothic Quarterstaff", SlotArchetype::AttackWeapon)),
        "spear" => Some(("weapon.spear", "Seaglass Spear", SlotArchetype::AttackWeapon)),
        "one handed mace" | "one hand mace" => Some(("weapon.onemace", "Brigand Mace", SlotArchetype::AttackWeapon)),
        "two handed mace" | "two hand mace" => Some(("weapon.twomace", "Cultist Greathammer", SlotArchetype::AttackWeapon)),
        "one handed sword" | "one hand sword" | "thrusting one hand sword" => Some(("weapon.onesword", "Sanctuary Sword", SlotArchetype::AttackWeapon)),
        "two handed sword" | "two hand sword" => Some(("weapon.twosword", "Greatsword", SlotArchetype::AttackWeapon)),
        "one handed axe" | "one hand axe" => Some(("weapon.oneaxe", "Battle Axe", SlotArchetype::AttackWeapon)),
        "two handed axe" | "two hand axe" => Some(("weapon.twoaxe", "Arched Greataxe", SlotArchetype::AttackWeapon)),
        "dagger" => Some(("weapon.dagger", "Bloodletting Dagger", SlotArchetype::AttackWeapon)),
        "claw" => Some(("weapon.claw", "Arced Claw", SlotArchetype::AttackWeapon)),
        "flail" => Some(("weapon.flail", "Abyssal Flail", SlotArchetype::AttackWeapon)),
        "talisman" => Some(("weapon.talisman", "Wildwood Talisman", SlotArchetype::AttackWeapon)),
        "trap" => Some(("weapon.trap", "Masterwork Trap", SlotArchetype::AttackWeapon)),
        "focus" => Some(("armour.focus", "Tasalian Focus", SlotArchetype::Armour)),
        "shield" | "tower shield" | "crest shield" | "targe" => Some(("armour.shield", "Omen Crest Shield", SlotArchetype::Armour)),
        "buckler" => Some(("armour.buckler", "Painted Buckler", SlotArchetype::Armour)),
        "quiver" => Some(("armour.quiver", "Penetrating Quiver", SlotArchetype::Quiver)),
        _ => None,
    }
}

/// Normalize user-facing slot aliases (`"helm"`, `"chest"`, `"ring"`, `"focus"`, etc.) to
/// canonical PoB2 slot names and PoE2 Trade2 equipment categories.
pub fn resolve_slot(raw: &str) -> Result<SlotMeta, ErrorObject> {
    let key = raw.trim().to_ascii_lowercase();
    let base_meta = |pob_slot: &'static str,
                     trade_category: &'static str,
                     fallback_base: &'static str,
                     archetype: SlotArchetype| SlotMeta {
        pob_slot,
        trade_category,
        trade_type: None,
        fallback_base,
        archetype,
        is_generic_weapon: false,
        is_squire: false,
        can_roll_flat_spirit: false,
        can_roll_minion_levels: false,
        can_roll_spell_levels: false,
        can_roll_ms: false,
        can_roll_cast_speed: false,
        can_roll_global_inc_es: false,
    };
    let meta = match key.as_str() {
        "amulet" | "neck" => SlotMeta {
            can_roll_flat_spirit: true,
            can_roll_minion_levels: true,
            can_roll_spell_levels: true,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: true,
            ..base_meta("Amulet", "accessory.amulet", "Solar Amulet", SlotArchetype::Jewellery)
        },
        "helmet" | "helm" | "head" => SlotMeta {
            can_roll_minion_levels: true,
            ..base_meta("Helmet", "armour.helmet", "Ancestral Tiara", SlotArchetype::Armour)
        },
        "gloves" | "glove" | "hands" => {
            base_meta("Gloves", "armour.gloves", "Sirenscale Gloves", SlotArchetype::Armour)
        }
        "boots" | "boot" | "feet" => SlotMeta {
            can_roll_ms: true,
            ..base_meta("Boots", "armour.boots", "Lattice Sandals", SlotArchetype::Armour)
        },
        "body" | "body armour" | "chest" | "armour" | "armor" => SlotMeta {
            can_roll_flat_spirit: true,
            ..base_meta("Body Armour", "armour.chest", "Vile Robe", SlotArchetype::Armour)
        },
        "belt" | "waist" => {
            base_meta("Belt", "accessory.belt", "Heavy Belt", SlotArchetype::Jewellery)
        }
        "ring" | "ring 1" | "ring1" => SlotMeta {
            can_roll_cast_speed: true,
            ..base_meta("Ring 1", "accessory.ring", "Prismatic Ring", SlotArchetype::Jewellery)
        },
        "ring 2" | "ring2" => SlotMeta {
            can_roll_cast_speed: true,
            ..base_meta("Ring 2", "accessory.ring", "Prismatic Ring", SlotArchetype::Jewellery)
        },
        "jewel" => {
            base_meta("Jewel", "jewel", "Sapphire", SlotArchetype::Jewel)
        }
        "sapphire" | "sapphire jewel" | "jewel:sapphire" => SlotMeta {
            trade_type: Some("Sapphire"),
            ..base_meta("Jewel (Sapphire)", "jewel", "Sapphire", SlotArchetype::Jewel)
        },
        "ruby" | "ruby jewel" | "jewel:ruby" => SlotMeta {
            trade_type: Some("Ruby"),
            ..base_meta("Jewel (Ruby)", "jewel", "Ruby", SlotArchetype::Jewel)
        },
        "emerald" | "emerald jewel" | "jewel:emerald" => SlotMeta {
            trade_type: Some("Emerald"),
            ..base_meta("Jewel (Emerald)", "jewel", "Emerald", SlotArchetype::Jewel)
        },
        "focus" => SlotMeta {
            can_roll_spell_levels: true,
            can_roll_cast_speed: true,
            ..base_meta("Weapon 2", "armour.focus", "Tasalian Focus", SlotArchetype::Armour)
        },
        "weapon 2" | "offhand" | "off-hand" => SlotMeta {
            is_generic_weapon: true,
            can_roll_spell_levels: true,
            can_roll_cast_speed: true,
            ..base_meta("Weapon 2", "armour.focus", "Tasalian Focus", SlotArchetype::Armour)
        },
        "shield" => {
            base_meta("Weapon 2", "armour.shield", "Omen Crest Shield", SlotArchetype::Armour)
        }
        "buckler" => {
            base_meta("Weapon 2", "armour.buckler", "Painted Buckler", SlotArchetype::Armour)
        }
        "quiver" => {
            base_meta("Weapon 2", "armour.quiver", "Penetrating Quiver", SlotArchetype::Quiver)
        }
        "sceptre" | "scepter" => SlotMeta {
            can_roll_minion_levels: true,
            ..base_meta("Weapon 1", "weapon.sceptre", "Rattling Sceptre", SlotArchetype::Sceptre)
        },
        "wand" => SlotMeta {
            can_roll_spell_levels: true,
            can_roll_cast_speed: true,
            ..base_meta("Weapon 1", "weapon.wand", "Siphoning Wand", SlotArchetype::CasterWeapon)
        },
        "staff" => SlotMeta {
            can_roll_spell_levels: true,
            can_roll_cast_speed: true,
            ..base_meta("Weapon 1", "weapon.staff", "Voltaic Staff", SlotArchetype::CasterWeapon)
        },
        "bow" => base_meta("Weapon 1", "weapon.bow", "Dualstring Bow", SlotArchetype::AttackWeapon),
        "crossbow" => base_meta("Weapon 1", "weapon.crossbow", "Dyad Crossbow", SlotArchetype::AttackWeapon),
        "quarterstaff" | "warstaff" => base_meta("Weapon 1", "weapon.warstaff", "Gothic Quarterstaff", SlotArchetype::AttackWeapon),
        "spear" => base_meta("Weapon 1", "weapon.spear", "Seaglass Spear", SlotArchetype::AttackWeapon),
        "mace" | "one-hand mace" | "one hand mace" | "onemace" => base_meta("Weapon 1", "weapon.onemace", "Brigand Mace", SlotArchetype::AttackWeapon),
        "two-hand mace" | "two hand mace" | "twomace" => base_meta("Weapon 1", "weapon.twomace", "Cultist Greathammer", SlotArchetype::AttackWeapon),
        "sword" | "one-hand sword" | "one hand sword" | "onesword" => base_meta("Weapon 1", "weapon.onesword", "Sanctuary Sword", SlotArchetype::AttackWeapon),
        "two-hand sword" | "two hand sword" | "twosword" => base_meta("Weapon 1", "weapon.twosword", "Greatsword", SlotArchetype::AttackWeapon),
        "axe" | "one-hand axe" | "one hand axe" | "oneaxe" => base_meta("Weapon 1", "weapon.oneaxe", "Battle Axe", SlotArchetype::AttackWeapon),
        "two-hand axe" | "two hand axe" | "twoaxe" => base_meta("Weapon 1", "weapon.twoaxe", "Arched Greataxe", SlotArchetype::AttackWeapon),
        "dagger" => base_meta("Weapon 1", "weapon.dagger", "Bloodletting Dagger", SlotArchetype::AttackWeapon),
        "claw" => base_meta("Weapon 1", "weapon.claw", "Arced Claw", SlotArchetype::AttackWeapon),
        "flail" => base_meta("Weapon 1", "weapon.flail", "Abyssal Flail", SlotArchetype::AttackWeapon),
        "talisman" => base_meta("Weapon 1", "weapon.talisman", "Wildwood Talisman", SlotArchetype::AttackWeapon),
        "trap" => base_meta("Weapon 1", "weapon.trap", "Masterwork Trap", SlotArchetype::AttackWeapon),
        "weapon" | "weapon 1" | "mainhand" | "main-hand" => SlotMeta {
            is_generic_weapon: true,
            ..base_meta("Weapon 1", "weapon", "Cultist Greathammer", SlotArchetype::AttackWeapon)
        },
        "squire-weapon" | "squire weapon" | "squire:weapon 1" | "squire:weapon" => SlotMeta {
            is_generic_weapon: true,
            is_squire: true,
            ..base_meta("Squire:Weapon 1", "weapon", "Gothic Quarterstaff", SlotArchetype::SquireWeapon)
        },
        "squire-gloves" | "squire gloves" | "squire:gloves" => SlotMeta {
            is_squire: true,
            ..base_meta("Squire:Gloves", "armour.gloves", "Ancient Gauntlets", SlotArchetype::SquireGloves)
        },
        "squire-boots" | "squire boots" | "squire:boots" => SlotMeta {
            is_squire: true,
            can_roll_ms: true,
            ..base_meta("Squire:Boots", "armour.boots", "Iron Greaves", SlotArchetype::SquireArmour)
        },
        "squire-helmet" | "squire helmet" | "squire-helm" | "squire helm" | "squire:helmet" => SlotMeta {
            is_squire: true,
            ..base_meta("Squire:Helmet", "armour.helmet", "Commander Greathelm", SlotArchetype::SquireArmour)
        },
        "squire-body" | "squire body" | "squire-chest" | "squire chest" | "squire:body armour" | "squire:body" => SlotMeta {
            is_squire: true,
            ..base_meta("Squire:Body Armour", "armour.chest", "Knight Armour", SlotArchetype::SquireArmour)
        },
        "squire-shield" | "squire shield" | "squire-offhand" | "squire:weapon 2" => SlotMeta {
            is_squire: true,
            ..base_meta("Squire:Weapon 2", "armour.shield", "Omen Crest Shield", SlotArchetype::SquireArmour)
        },
        _ => {
            return Err(ErrorObject::bad_args(format!(
                "unsupported slot {raw:?}; expected one of all, gear, jewels, squire, amulet, helmet, gloves, boots, body, belt, ring, ring 2, jewel, sapphire, ruby, emerald, focus, shield, buckler, quiver, sceptre, wand, staff, bow, crossbow, quarterstaff, spear, mace, sword, axe, dagger, claw, flail, talisman, trap, weapon, weapon 2, squire-weapon, squire-gloves, squire-boots, squire-helmet, squire-body, squire-shield"
            )));
        }
    };
    Ok(meta)
}

/// Percent-encode a string for URL path segments / query values (RFC 3986 unreserved set).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn round_clean(v: f64) -> f64 {
    if v >= 10.0 {
        (v * 2.0).round() / 2.0
    } else if v >= 1.0 {
        (v * 10.0).round() / 10.0
    } else {
        (v * 100.0).round() / 100.0
    }
}

fn has_squire_gem(doc: &pob2_model::BuildDoc) -> bool {
    doc.skill_sets
        .iter()
        .flat_map(|s| s.groups.iter())
        .filter(|g| g.enabled)
        .flat_map(|g| g.gems.iter())
        .filter(|gm| gm.enabled)
        .any(|gm| {
            gm.name_spec.to_ascii_lowercase().contains("squire")
                || gm
                    .skill_id
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("squire"))
                || gm
                    .resolved_gem
                    .as_deref()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("squire"))
        })
}

/// Expand a batch `--slot` scope (`"all"`, `"gear"`, `"jewels"`, `"squire"`) into the ordered
/// list of concrete slot aliases evaluated against a single shared [`BaseSnapshot`].
pub fn expand_batch_slots(raw: &str, uses_squire: bool) -> Option<(&'static str, Vec<&'static str>)> {
    let key = raw.trim().to_ascii_lowercase();
    let player_gear = [
        "weapon 1", "weapon 2", "helmet", "body armour", "gloves",
        "boots", "amulet", "ring 1", "ring 2", "belt",
    ];
    let jewels = ["sapphire", "ruby", "emerald"];
    let squire = [
        "squire-weapon", "squire-helmet", "squire-body", "squire-gloves", "squire-boots",
    ];
    match key.as_str() {
        "all" => {
            let mut out = Vec::with_capacity(player_gear.len() + jewels.len() + if uses_squire { squire.len() } else { 0 });
            out.extend_from_slice(&player_gear);
            out.extend_from_slice(&jewels);
            if uses_squire {
                out.extend_from_slice(&squire);
            }
            Some(("all", out))
        }
        "gear" | "player" => {
            let mut out = Vec::with_capacity(player_gear.len() + if uses_squire { squire.len() } else { 0 });
            out.extend_from_slice(&player_gear);
            if uses_squire {
                out.extend_from_slice(&squire);
            }
            Some(("gear", out))
        }
        "jewels" | "all-jewels" => Some(("jewels", jewels.to_vec())),
        "squire" | "all-squire" => Some(("squire", squire.to_vec())),
        _ => None,
    }
}

fn is_relative_currency(currency: &str) -> bool {
    matches!(
        currency.trim().to_ascii_lowercase().as_str(),
        "" | "any" | "relative" | "ex_eq"
    )
}

/// Resolve a batch `--slot` argument: either a named scope (`"all"`, `"gear"`, `"jewels"`,
/// `"squire"`) or a comma-separated list of slot aliases/scopes (`"helmet,gloves,boots"`,
/// `"sapphire,ruby,emerald"`). Returns `Ok(None)` for a single concrete slot.
pub fn resolve_batch_slots(raw: &str, uses_squire: bool) -> Result<Option<(&'static str, Vec<String>)>, ErrorObject> {
    if let Some((scope, list)) = expand_batch_slots(raw, uses_squire) {
        return Ok(Some((scope, list.into_iter().map(str::to_owned).collect())));
    }
    if !raw.contains(',') {
        return Ok(None);
    }
    let mut expanded = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if let Some((_, sub)) = expand_batch_slots(part, uses_squire) {
            expanded.extend(sub.into_iter().map(str::to_owned));
        } else {
            let _ = resolve_slot(part)?;
            expanded.push(part.to_owned());
        }
    }
    if expanded.is_empty() {
        return Err(ErrorObject::bad_args(format!(
            "empty slot list {raw:?}; expected one or more comma-separated slots"
        )));
    }
    Ok(Some(("custom", expanded)))
}

struct ProbeDef {
    stat_key: &'static str,
    label: &'static str,
    mod_line: &'static str,
    unit: f64,
    trade_id: &'static str,
    max_weight: f64,
}

struct RawScore {
    per_unit: f64,
    reason: String,
    label: &'static str,
    trade_id: &'static str,
    max_weight: f64,
    unit: f64,
}

/// What the probes of one slot measured.
struct ProbeRun {
    probes: Vec<ProbeEntry>,
    raw_scores: BTreeMap<&'static str, RawScore>,
    /// Raw numeric `(stat_key, mod_line, score_total)` for `linearity_check` synthetic pairs.
    totals: Vec<(&'static str, &'static str, f64)>,
}

/// Exchange rates for gains the calculator has no DPS or EHP for, in score points (1 point = 1% DPS
/// or EHP before the mode's weights).
///
/// None of them is in the game data. They are hand-set judgements with low confidence, and every
/// score that uses one is an estimate; the response names them in `estimates`.
mod estimate {
    /// DPS% per point of Spirit, by how much Spirit is still free: `(free at most, minions, no
    /// minions)`. Rule behind it: Spirit does nothing until it is reserved, so a point is worth
    /// most when little is free and little when much is. As a check, 300 Spirit of minions that
    /// deal all the damage earn 100% / 300 = 0.33% per point.
    pub const SPIRIT_DPS_PCT: [(f64, f64, f64); 3] = [(40.0, 0.35, 0.12), (100.0, 0.20, 0.0), (f64::INFINITY, 0.08, 0.0)];
    /// Score per 1% more maximum Mana (longer casting before running dry).
    pub const MANA_PER_PCT: f64 = 0.14;
    /// Mana below which 1% stops getting cheaper, so that a small pool does not inflate the score.
    pub const MANA_FLOOR: f64 = 400.0;
    /// Share of the EHP weight that 1% more Squire Life gets: the Squire's death costs its damage,
    /// not the character.
    pub const SQUIRE_LIFE_PER_PCT: f64 = 0.65;
    pub const SQUIRE_LIFE_FLOOR: f64 = 1000.0;
    /// What the response calls them. Slot probes also have [`super::with_score_floors`], and on a
    /// Squire build every DPS gain rests on `pob2_calc::squire`'s assumed numbers.
    const IN_SLOTS: [&str; 4] = ["spirit", "mana_sustain", "squire_life", "score_floors"];
    const IN_UNIQUES: [&str; 2] = ["spirit", "mana_sustain"];

    pub fn in_slots(uses_squire: bool) -> Vec<&'static str> {
        IN_SLOTS.into_iter().chain(uses_squire.then_some("squire_combat")).collect()
    }

    pub fn in_uniques(uses_squire: bool) -> Vec<&'static str> {
        IN_UNIQUES.into_iter().chain(uses_squire.then_some("squire_combat")).collect()
    }
}

struct WeightsCtx<'a> {
    pack: &'a pob2_data::Pack,
    pack_hash: String,
    game: &'a pob2_calc::GameData,
    doc: &'a pob2_model::BuildDoc,
    snap: &'a pob2_calc::snapshot::BaseSnapshot,
    eng: pob2_calc::Engine<'a>,
    params: &'a WeightsParams,
    mode: &'static str,
    w_dps: f64,
    w_ehp: f64,
    league: &'a str,
    currency: &'a str,
    flux_enabled: bool,
    flux_prices: FluxPrices,
    use_fulldps: bool,
    dps_stat: &'static str,
    base: Baseline,
    traits: BuildTraits,
}

/// What the build runs, as far as it changes which mods are worth probing.
struct BuildTraits {
    is_ci: bool,
    uses_squire: bool,
    uses_minions: bool,
    has_banner_gem: bool,
    has_blasphemy_gem: bool,
}

/// Stats of the build before any probe, shared by every slot of a request.
struct Baseline {
    life: f64,
    es: f64,
    mana: f64,
    spirit: f64,
    spirit_res: f64,
    spirit_unres: f64,
    fire: f64,
    cold: f64,
    light: f64,
    chaos: f64,
    fire_over: f64,
    cold_over: f64,
    light_over: f64,
    minion_life: f64,
    minion_fire: f64,
    minion_cold: f64,
    minion_light: f64,
}

impl Baseline {
    fn read(snap: &pob2_calc::snapshot::BaseSnapshot) -> Self {
        let player = |k: &str| snap.base_eval.output(k).unwrap_or(0.0);
        let minion_out = snap.base_eval.minion.as_ref();
        let minion = |k: &str| minion_out.and_then(|m| m.output.get(k)).unwrap_or(0.0);
        Baseline {
            life: player("Life"),
            es: player("EnergyShield"),
            mana: player("Mana"),
            spirit: player("Spirit"),
            spirit_res: player("SpiritReserved"),
            spirit_unres: player("SpiritUnreserved"),
            fire: player("FireResist"),
            cold: player("ColdResist"),
            light: player("LightningResist"),
            chaos: player("ChaosResist"),
            fire_over: player("FireResistOverCap"),
            cold_over: player("ColdResistOverCap"),
            light_over: player("LightningResistOverCap"),
            minion_life: minion("Life"),
            minion_fire: minion("FireResist"),
            minion_cold: minion("ColdResist"),
            minion_light: minion("LightningResist"),
        }
    }
}

impl BuildTraits {
    fn read(doc: &pob2_model::BuildDoc, snap: &pob2_calc::snapshot::BaseSnapshot) -> Self {
        let player = |k: &str| snap.base_eval.output(k).unwrap_or(0.0);
        let minion_dps = snap
            .base_eval
            .minion
            .as_ref()
            .and_then(|m| m.output.get("CombinedDPS").or_else(|| m.output.get("TotalDPS")))
            .unwrap_or(0.0);
        let uses_squire = has_squire_gem(doc);
        BuildTraits {
            is_ci: player("Life") <= 1.5 || player("ChaosResist") >= 100.0,
            uses_squire,
            uses_minions: uses_squire
                || minion_dps > 0.0
                || has_gem_named(
                    doc,
                    &["spectre", "skeletal", "minion", "zombie", "raging spirits", "squire", "companion"],
                ),
            has_banner_gem: has_gem_named(doc, &["banner", "standard"]),
            has_blasphemy_gem: has_gem_named(doc, &["blasphemy"]),
        }
    }
}

/// Whether an enabled gem's name contains one of `parts` (lowercase).
fn has_gem_named(doc: &pob2_model::BuildDoc, parts: &[&str]) -> bool {
    doc.skill_sets
        .iter()
        .flat_map(|s| s.groups.iter())
        .filter(|g| g.enabled)
        .flat_map(|g| g.gems.iter())
        .filter(|gm| gm.enabled)
        .any(|gm| {
            let n = gm.name_spec.to_ascii_lowercase();
            parts.iter().any(|p| n.contains(p))
        })
}

impl Engine {
    /// Compute character-specific marginal stat weights + a Flux-aware PoE2 1.0 Trade2
    /// Weighted Sum search link for `params.slot` (single slot, a batch scope `"all"`,
    /// `"gear"`, `"jewels"`, `"squire"`, or a comma-separated slot list evaluated against
    /// one shared [`BaseSnapshot`]).
    pub fn weights(&self, params: &WeightsParams, token: &CancelToken) -> Result<Value, ErrorObject> {
        token.check("weights")?;
        let unique_req = params.unique.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let slot_in = params.slot.as_deref().unwrap_or("Amulet");
        // Validate slot/scope/comma-list upfront before building snapshot (skipped in --unique mode).
        let is_batch_scope = if unique_req.is_some() {
            false
        } else {
            resolve_batch_slots(slot_in, false)?.is_some()
        };
        let single_meta = if unique_req.is_some() || is_batch_scope {
            None
        } else {
            Some(resolve_slot(slot_in)?)
        };
        let (mode, w_dps, w_ehp) = parse_mode(params.mode.as_deref())?;
        let league = params.league.as_deref().unwrap_or("Conquerors of Wraeclast");
        let currency = params.currency.as_deref().unwrap_or("divine");
        let flux_enabled = params.flux.unwrap_or(true);
        let flux_prices = params.flux_prices.clone().unwrap_or_default();

        let b: BuildRef = self.target(params.build.as_deref(), &Target::default())?;
        let sp = SummaryParams {
            build: params.build.clone(),
            main: params.main.clone(),
            preset: params.preset.clone(),
            config: params.config.clone(),
            weapon_set: params.weapon_set,
            fulldps: params.fulldps_groups.clone(),
            ..Default::default()
        };
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(pob2_calc::FullDpsSelection::Saved);

        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = &c.parser;
        let opts = pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: params.weapon_set,
                overrides,
                ..Default::default()
            },
            main_socket_group: Some(main),
            main_active_skill: None,
        };
        let snap = pob2_calc::snapshot::BaseSnapshot::build(
            &self.pack, &c.game, parser, &td, &cat, &b.doc, &opts, sel,
        );
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser, tree: &td, cat: &cat };

        let use_fulldps = snap
            .fulldps
            .as_ref()
            .is_some_and(|f| !f.skills.is_empty() && f.result.full_dps > 0.0);
        let dps_stat = if use_fulldps { "FullDPS" } else { "AllDPS" };

        let ctx = WeightsCtx {
            pack: &self.pack,
            pack_hash: self.pack.pack_hash().to_owned(),
            game: &c.game,
            doc: &b.doc,
            snap: &snap,
            eng,
            params,
            mode,
            w_dps,
            w_ehp,
            league,
            currency,
            flux_enabled,
            flux_prices,
            use_fulldps,
            dps_stat,
            base: Baseline::read(&snap),
            traits: BuildTraits::read(&b.doc, &snap),
        };

        if let Some(uniq_name) = unique_req {
            return compute_unique_weights(&ctx, uniq_name, token);
        }

        if let Some(meta) = single_meta {
            return compute_slot_weights(&ctx, meta, token);
        }

        compute_batch_weights(&ctx, slot_in, token)
    }
}

/// `--mode`: its canonical name with the weights of DPS and EHP.
fn parse_mode(mode: Option<&str>) -> Result<(&'static str, f64, f64), ErrorObject> {
    let mode_raw = mode.unwrap_or("balanced").trim().to_ascii_lowercase();
    match mode_raw.as_str() {
        "balanced" => Ok(("balanced", 1.00, 0.85)),
        "damage" | "dps" => Ok(("damage", 1.45, 0.25)),
        "survival" | "defence" | "defense" | "ehp" => Ok(("survival", 0.30, 1.45)),
        _ => Err(ErrorObject::bad_args(format!(
            "invalid --mode {mode_raw:?}; expected balanced, damage, or survival"
        ))),
    }
}

/// Every slot of a batch scope, evaluated against the one shared snapshot.
fn compute_batch_weights(ctx: &WeightsCtx<'_>, slot_in: &str, token: &CancelToken) -> Result<Value, ErrorObject> {
    let (scope, slot_list) = resolve_batch_slots(slot_in, ctx.traits.uses_squire)?
        .ok_or_else(|| ErrorObject::bad_args(format!("invalid batch slot {slot_in:?}")))?;
    let mut slots_map = serde_json::Map::new();
    for sl_alias in &slot_list {
        token.check("weights")?;
        let meta = resolve_slot(sl_alias)?;
        let slot_val = compute_slot_weights(ctx, meta, token)?;
        let key = slot_val
            .get("slot")
            .and_then(Value::as_str)
            .unwrap_or(meta.pob_slot)
            .to_owned();
        slots_map.insert(key, slot_val);
    }
    Ok(json!({
        "schema": SCHEMA,
        "pack_hash": ctx.pack_hash,
        "scope": scope,
        "league": ctx.league,
        "mode": ctx.mode,
        "dps_metric": ctx.dps_stat,
        "baseline": baseline_json(ctx, ctx.snapshot_dps(), ctx.snapshot_ehp()),
        "slot_count": slots_map.len(),
        "slots": Value::Object(slots_map),
    }))
}

/// One slot's marginal stat weights, Trade2 search and checks.
fn compute_slot_weights(ctx: &WeightsCtx<'_>, meta: SlotMeta, token: &CancelToken) -> Result<Value, ErrorObject> {
    let target = SlotTarget::resolve(ctx, meta)?;
    let meta = &target.meta;
    let defs = probe_defs(meta, &ctx.traits);
    let run = run_probes(ctx, &target, &defs, token)?;
    let scale = weight_scale(meta, &run.raw_scores);
    let minion_min = minion_level_filter(ctx, meta);
    let scores = SlotScores { raw: &run.raw_scores, scale };
    let weights = weight_entries(ctx, meta, &defs, &scores, minion_min.is_some());
    let trade = TradeSearch::build(ctx, meta, &weights, minion_min);
    let sum_to_beat = sum_to_beat(ctx, &target, scale);
    let linearity_check = linearity_check(ctx, &target, run.totals, token)?;
    let other_bases = other_bases(ctx, &target, scale, token)?;

    let mut out = json!({
        "schema": SCHEMA,
        "pack_hash": ctx.pack_hash,
        "slot": meta.pob_slot,
        "category": meta.trade_category,
        "league": ctx.league,
        "mode": ctx.mode,
        "dps_metric": ctx.dps_stat,
        "flux_enabled": ctx.flux_enabled && meta.has_resist_probes(),
        "flux_prices_c": {
            "blazing": ctx.flux_prices.blazing,
            "crackling": ctx.flux_prices.crackling,
            "chilling": ctx.flux_prices.chilling,
            "void": ctx.flux_prices.void,
        },
        "baseline": baseline_json(ctx, target.zero.base_dps, target.zero.base_ehp),
        "hard_filters": trade.hard_filter_desc,
        "min_weight": trade.min_weight,
        "sum_to_beat": sum_to_beat,
        "linearity_check": linearity_check,
        "estimates": estimate::in_slots(ctx.traits.uses_squire),
        "weights": weights,
        "probes": run.probes,
        "trade_query": trade.query,
        "trade_url": trade.url,
    });
    if let Some(ob) = other_bases {
        out["other_bases"] = Value::Array(ob);
    }
    Ok(out)
}

/// The `baseline` block. A slot reports the DPS and EHP of its zero-mod probe, a batch those of
/// the build as it is.
fn baseline_json(ctx: &WeightsCtx<'_>, dps: f64, ehp: f64) -> Value {
    let base = &ctx.base;
    json!({
        "dps": dps,
        "ehp": ehp,
        "life": base.life,
        "es": base.es,
        "mana": base.mana,
        "spirit": base.spirit,
        "spirit_reserved": base.spirit_res,
        "spirit_unreserved": base.spirit_unres,
        "fire_res": base.fire,
        "cold_res": base.cold,
        "lightning_res": base.light,
        "chaos_res": base.chaos,
        "is_ci": ctx.traits.is_ci,
        "uses_minions": ctx.traits.uses_minions,
        "uses_squire": ctx.traits.uses_squire,
    })
}

/// Slot-legal candidate probes, in the order they are evaluated and emitted.
fn probe_defs(meta: &SlotMeta, traits: &BuildTraits) -> Vec<ProbeDef> {
    match meta.archetype {
        SlotArchetype::Armour | SlotArchetype::Jewellery => defensive_probes(meta, traits),
        SlotArchetype::Sceptre => sceptre_probes(),
        SlotArchetype::CasterWeapon => caster_weapon_probes(),
        SlotArchetype::SquireWeapon => squire_weapon_probes(),
        SlotArchetype::SquireGloves => squire_gloves_probes(),
        SlotArchetype::SquireArmour => squire_armour_probes(meta),
        SlotArchetype::Jewel => jewel_probes(meta, traits),
        SlotArchetype::Quiver => quiver_probes(),
        SlotArchetype::AttackWeapon => attack_weapon_probes(meta),
    }
}

/// Player armour, off-hand armour and jewellery.
fn defensive_probes(meta: &SlotMeta, traits: &BuildTraits) -> Vec<ProbeDef> {
    let mut defs: Vec<ProbeDef> = Vec::new();
    if !traits.is_ci {
        defs.push(ProbeDef { stat_key: "life", label: "Maximum Life", mod_line: "+100 to maximum Life", unit: 100.0, trade_id: "pseudo.pseudo_total_life", max_weight: 6.0 });
    }
    defs.push(ProbeDef { stat_key: "mana", label: "Maximum Mana", mod_line: "+100 to maximum Mana", unit: 100.0, trade_id: "pseudo.pseudo_total_mana", max_weight: 3.0 });
    defs.push(ProbeDef { stat_key: "fire_res", label: "Fire Resistance", mod_line: "+35% to Fire Resistance", unit: 35.0, trade_id: "pseudo.pseudo_total_fire_resistance", max_weight: 6.0 });
    defs.push(ProbeDef { stat_key: "cold_res", label: "Cold Resistance", mod_line: "+35% to Cold Resistance", unit: 35.0, trade_id: "pseudo.pseudo_total_cold_resistance", max_weight: 6.0 });
    defs.push(ProbeDef { stat_key: "light_res", label: "Lightning Resistance", mod_line: "+35% to Lightning Resistance", unit: 35.0, trade_id: "pseudo.pseudo_total_lightning_resistance", max_weight: 6.0 });
    if !traits.is_ci {
        defs.push(ProbeDef { stat_key: "chaos_res", label: "Chaos Resistance", mod_line: "+20% to Chaos Resistance", unit: 20.0, trade_id: "pseudo.pseudo_total_chaos_resistance", max_weight: 8.0 });
    }
    defs.push(ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 6.0 });
    defs.push(ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 8.0 });
    defs.push(ProbeDef { stat_key: "dex", label: "Dexterity", mod_line: "+30 to Dexterity", unit: 30.0, trade_id: "pseudo.pseudo_total_dexterity", max_weight: 6.0 });
    if meta.can_roll_flat_spirit {
        defs.push(ProbeDef { stat_key: "spirit", label: "Spirit", mod_line: "+25 to Spirit", unit: 25.0, trade_id: "explicit.stat_3981240776", max_weight: 18.0 });
    }
    if meta.archetype == SlotArchetype::Armour {
        defs.push(ProbeDef { stat_key: "local_flat_es", label: "Local Flat ES", mod_line: "+50 to maximum Energy Shield", unit: 50.0, trade_id: "explicit.stat_4052037485", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "local_inc_es", label: "Local % ES", mod_line: "40% increased Energy Shield", unit: 40.0, trade_id: "explicit.stat_4015621042", max_weight: 4.5 });
        defs.push(ProbeDef { stat_key: "local_flat_armour", label: "Local Flat Armour", mod_line: "+200 to Armour", unit: 200.0, trade_id: "explicit.stat_3484657501", max_weight: 4.0 });
        defs.push(ProbeDef { stat_key: "local_inc_armour", label: "Local % Armour", mod_line: "80% increased Armour", unit: 80.0, trade_id: "explicit.stat_1062208444", max_weight: 4.5 });
        defs.push(ProbeDef { stat_key: "local_flat_evasion", label: "Local Flat Evasion", mod_line: "+200 to Evasion Rating", unit: 200.0, trade_id: "explicit.stat_53045048", max_weight: 4.0 });
        defs.push(ProbeDef { stat_key: "local_inc_evasion", label: "Local % Evasion", mod_line: "80% increased Evasion Rating", unit: 80.0, trade_id: "explicit.stat_124859000", max_weight: 4.5 });
        if meta.trade_category != "armour.focus" {
            defs.push(ProbeDef { stat_key: "armour_to_ele", label: "% Armour Applies to Elemental", mod_line: "+30% of Armour also applies to Elemental Damage", unit: 30.0, trade_id: "explicit.stat_3362812763", max_weight: 8.0 });
        }
        if matches!(meta.trade_category, "armour.shield" | "armour.buckler") {
            defs.push(ProbeDef { stat_key: "local_inc_block", label: "Increased Block Chance (Local)", mod_line: "15% increased Block chance", unit: 15.0, trade_id: "explicit.stat_2481353198", max_weight: 10.0 });
        }
    } else {
        defs.push(ProbeDef { stat_key: "global_flat_es", label: "Flat Energy Shield", mod_line: "+50 to maximum Energy Shield", unit: 50.0, trade_id: "pseudo.pseudo_total_energy_shield", max_weight: 6.0 });
    }
    if meta.can_roll_global_inc_es {
        defs.push(ProbeDef { stat_key: "global_inc_es", label: "% Increased Max ES", mod_line: "20% increased maximum Energy Shield", unit: 20.0, trade_id: "pseudo.pseudo_increased_energy_shield", max_weight: 10.0 });
    }
    if traits.uses_minions && matches!(meta.pob_slot, "Ring 1" | "Ring 2" | "Amulet") {
        defs.push(ProbeDef { stat_key: "minion_crit", label: "Minion Crit Chance", mod_line: "Minions have 30% increased Critical Hit Chance", unit: 30.0, trade_id: "explicit.stat_491450213", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "minion_crit_dmg", label: "Minion Crit Damage Bonus", mod_line: "Minions have 25% increased Critical Damage Bonus", unit: 25.0, trade_id: "explicit.stat_1854213750", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "minion_dmg", label: "Minion % Damage", mod_line: "Minions deal 25% increased Damage", unit: 25.0, trade_id: "explicit.stat_1589917703", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "minion_as", label: "Minion Attack & Cast Speed", mod_line: "Minions have 10% increased Attack and Cast Speed", unit: 10.0, trade_id: "explicit.stat_3091578504", max_weight: 8.0 });
    }
    if !traits.uses_minions && matches!(meta.pob_slot, "Ring 1" | "Ring 2") {
        // PoE2 1.0.1 buffed Ring % Elemental/Chaos Damage (6 tiers up to T1 35-40%, midpoint 37.5%).
        defs.push(ProbeDef { stat_key: "fire_dmg", label: "% Increased Fire Damage", mod_line: "37.5% increased Fire Damage", unit: 37.5, trade_id: "explicit.stat_3962278098", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "cold_dmg", label: "% Increased Cold Damage", mod_line: "37.5% increased Cold Damage", unit: 37.5, trade_id: "explicit.stat_3291658075", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "light_dmg", label: "% Increased Lightning Damage", mod_line: "37.5% increased Lightning Damage", unit: 37.5, trade_id: "explicit.stat_2231156303", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "chaos_dmg", label: "% Increased Chaos Damage", mod_line: "37.5% increased Chaos Damage", unit: 37.5, trade_id: "explicit.stat_736967255", max_weight: 6.0 });
    }
    if meta.pob_slot == "Amulet" {
        defs.push(ProbeDef { stat_key: "aura_mag", label: "Aura Magnitudes", mod_line: "Aura Skills have 10% increased Magnitudes", unit: 10.0, trade_id: "explicit.stat_315791320", max_weight: 10.0 });
        if !traits.uses_minions {
            // PoE2 1.0.1 buffed Amulet % Spell Damage (T1 Incanter's 42-48%, midpoint 45%).
            defs.push(ProbeDef { stat_key: "spell_dmg", label: "% Increased Spell Damage", mod_line: "45% increased Spell Damage", unit: 45.0, trade_id: "explicit.stat_2974417149", max_weight: 6.0 });
        }
    }
    if traits.uses_minions && meta.pob_slot == "Belt" {
        defs.push(ProbeDef { stat_key: "minion_aoe", label: "Minion Area of Effect", mod_line: "Minions have 15% increased Area of Effect", unit: 15.0, trade_id: "explicit.stat_3811191316", max_weight: 6.0 });
    }
    if meta.can_roll_minion_levels && traits.uses_minions {
        defs.push(ProbeDef { stat_key: "minion_lvl", label: "+Minion Skill Levels", mod_line: "+1 to Level of all Minion Skills", unit: 1.0, trade_id: "explicit.stat_2162097452", max_weight: 45.0 });
    }
    if meta.trade_category == "armour.focus" && traits.uses_minions {
        // PoE2 1.0 Focus rolls +1 to Level of all Minion Skills as an Amanamu Desecrated Prefix (`ilvl 65`).
        defs.push(ProbeDef { stat_key: "desec_minion_lvl", label: "+Minion Skill Levels (Desecrated)", mod_line: "+1 to Level of all Minion Skills", unit: 1.0, trade_id: "desecrated.stat_2162097452", max_weight: 45.0 });
    }
    if meta.can_roll_spell_levels && !traits.uses_minions {
        defs.push(ProbeDef { stat_key: "spell_lvl", label: "+Spell Skill Levels", mod_line: "+1 to Level of all Spell Skills", unit: 1.0, trade_id: "explicit.stat_124131830", max_weight: 45.0 });
    }
    if meta.can_roll_cast_speed && !traits.uses_minions {
        defs.push(ProbeDef { stat_key: "cast_speed", label: "Cast Speed", mod_line: "15% increased Cast Speed", unit: 15.0, trade_id: "explicit.stat_2891184298", max_weight: 8.0 });
    }
    if meta.can_roll_ms {
        defs.push(ProbeDef { stat_key: "ms", label: "Movement Speed", mod_line: "30% increased Movement Speed", unit: 30.0, trade_id: "pseudo.pseudo_increased_movement_speed", max_weight: 6.0 });
    }
    defs
}

/// Sceptres: minion levels, Spirit and the `Allies in your Presence` pool.
fn sceptre_probes() -> Vec<ProbeDef> {
    vec![
        ProbeDef { stat_key: "minion_lvl", label: "+Minion Skill Levels", mod_line: "+1 to Level of all Minion Skills", unit: 1.0, trade_id: "explicit.stat_2162097452", max_weight: 150.0 },
        ProbeDef { stat_key: "inc_spirit", label: "% Increased Spirit (Local)", mod_line: "30% increased Spirit", unit: 30.0, trade_id: "explicit.stat_3984865854", max_weight: 12.0 },
        ProbeDef { stat_key: "local_flat_spirit", label: "Flat Spirit (Local)", mod_line: "+30 to Spirit", unit: 30.0, trade_id: "explicit.stat_2704225257", max_weight: 12.0 },
        ProbeDef { stat_key: "ally_dmg", label: "Allies in Presence % Damage", mod_line: "Allies in your Presence deal 80% increased Damage", unit: 80.0, trade_id: "explicit.stat_1798257884", max_weight: 8.0 },
        ProbeDef { stat_key: "ally_as", label: "Allies in Presence Attack Speed", mod_line: "Allies in your Presence have 15% increased Attack Speed", unit: 15.0, trade_id: "explicit.stat_1998951374", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_cs", label: "Allies in Presence Cast Speed", mod_line: "Allies in your Presence have 15% increased Cast Speed", unit: 15.0, trade_id: "explicit.stat_289128254", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_add_phys", label: "Allies Added Attack Physical", mod_line: "Allies in your Presence deal 25 to 45 added Attack Physical Damage", unit: 35.0, trade_id: "explicit.stat_1574590649", max_weight: 12.0 },
        ProbeDef { stat_key: "ally_add_fire", label: "Allies Added Attack Fire", mod_line: "Allies in your Presence deal 20 to 35 added Attack Fire Damage", unit: 27.5, trade_id: "explicit.stat_849987426", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_add_cold", label: "Allies Added Attack Cold", mod_line: "Allies in your Presence deal 25 to 45 added Attack Cold Damage", unit: 35.0, trade_id: "explicit.stat_2347036682", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_add_light", label: "Allies Added Attack Lightning", mod_line: "Allies in your Presence deal 25 to 45 added Attack Lightning Damage", unit: 35.0, trade_id: "explicit.stat_2854751904", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_add_chaos", label: "Allies Added Attack Chaos", mod_line: "Allies in your Presence deal 25 to 45 added Attack Chaos Damage", unit: 35.0, trade_id: "explicit.stat_262946222", max_weight: 12.0 },
        ProbeDef { stat_key: "ally_extra_chaos", label: "Allies Gain % Extra Chaos", mod_line: "Allies in your Presence Gain 15% of Damage as Extra Chaos Damage", unit: 15.0, trade_id: "explicit.stat_4258251165", max_weight: 14.0 },
        ProbeDef { stat_key: "ally_extra_fire", label: "Allies Gain % Extra Fire", mod_line: "Allies in your Presence Gain 15% of Damage as Extra Fire Damage", unit: 15.0, trade_id: "explicit.stat_2173791158", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_cdr", label: "You & Allies Cooldown Recovery", mod_line: "You and Allies in your Presence have 15% increased Cooldown Recovery Rate", unit: 15.0, trade_id: "explicit.stat_36954843", max_weight: 10.0 },
        ProbeDef { stat_key: "ally_crit", label: "Allies Crit Chance", mod_line: "Allies in your Presence have 30% increased Critical Hit Chance", unit: 30.0, trade_id: "explicit.stat_1250712710", max_weight: 8.0 },
        ProbeDef { stat_key: "ally_crit_dmg", label: "Allies Crit Damage Bonus", mod_line: "Allies in your Presence have 30% increased Critical Damage Bonus", unit: 30.0, trade_id: "explicit.stat_3057012405", max_weight: 8.0 },
        ProbeDef { stat_key: "aura_mag", label: "Aura Magnitudes", mod_line: "Aura Skills have 15% increased Magnitudes", unit: 15.0, trade_id: "explicit.stat_315791320", max_weight: 10.0 },
        ProbeDef { stat_key: "minion_aoe", label: "Minion Area of Effect", mod_line: "Minions have 15% increased Area of Effect", unit: 15.0, trade_id: "explicit.stat_3811191316", max_weight: 6.0 },
        // PoE2 1.0.1 enabled `Puppet Master` chance in core Sceptre suffix pool (T1 of the Master 36-50%).
        ProbeDef { stat_key: "puppet_master_chance", label: "Puppet Master Chance on Command", mod_line: "43% Surpassing Chance to gain a Puppet Master stack whenever you use a Command Skill", unit: 43.0, trade_id: "explicit.stat_2840930496", max_weight: 6.0 },
        ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 4.0 },
        ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 6.0 },
        ProbeDef { stat_key: "mana", label: "Maximum Mana", mod_line: "+100 to maximum Mana", unit: 100.0, trade_id: "pseudo.pseudo_total_mana", max_weight: 2.0 },
    ]
}

/// Wands and staves.
fn caster_weapon_probes() -> Vec<ProbeDef> {
    vec![
        ProbeDef { stat_key: "spell_lvl", label: "+Spell Skill Levels", mod_line: "+1 to Level of all Spell Skills", unit: 1.0, trade_id: "explicit.stat_124131830", max_weight: 50.0 },
        ProbeDef { stat_key: "spell_dmg", label: "% Increased Spell Damage", mod_line: "60% increased Spell Damage", unit: 60.0, trade_id: "explicit.stat_2974417149", max_weight: 5.0 },
        ProbeDef { stat_key: "cast_speed", label: "Cast Speed", mod_line: "20% increased Cast Speed", unit: 20.0, trade_id: "explicit.stat_2891184298", max_weight: 8.0 },
        ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance", mod_line: "50% increased Critical Hit Chance", unit: 50.0, trade_id: "explicit.stat_587431675", max_weight: 5.0 },
        ProbeDef { stat_key: "mana", label: "Maximum Mana", mod_line: "+100 to maximum Mana", unit: 100.0, trade_id: "pseudo.pseudo_total_mana", max_weight: 2.0 },
        ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 4.0 },
    ]
}

/// The Squire's martial weapon.
fn squire_weapon_probes() -> Vec<ProbeDef> {
    vec![
        // Full PoE2 1.0 Martial Weapon pool (Quarterstaff / Mace / Sword / etc.):
        // includes both +Melee (`explicit.stat_9187492`) and +Attack Skills (`crafted.stat_3035140377`
        // from Perfect Essence of Battle + `explicit.stat_3035140377`), %Phys, all flat damage types,
        // WED, local weapon Crit (`explicit.stat_2375316951`), Base Crit Bonus, Local AS, and STR.
        ProbeDef { stat_key: "melee_lvl", label: "+Melee Skill Levels", mod_line: "+3 to Level of all Melee Skills", unit: 3.0, trade_id: "explicit.stat_9187492", max_weight: 60.0 },
        ProbeDef { stat_key: "attack_lvl_crafted", label: "+Attack Skill Levels (Essence)", mod_line: "+3 to Level of all Attack Skills", unit: 3.0, trade_id: "crafted.stat_3035140377", max_weight: 60.0 },
        ProbeDef { stat_key: "attack_lvl", label: "+Attack Skill Levels", mod_line: "+3 to Level of all Attack Skills", unit: 3.0, trade_id: "explicit.stat_3035140377", max_weight: 60.0 },
        ProbeDef { stat_key: "phys_pct", label: "% Increased Physical Damage", mod_line: "80% increased Physical Damage", unit: 80.0, trade_id: "explicit.stat_1509134228", max_weight: 8.0 },
        ProbeDef { stat_key: "add_phys", label: "Added Physical Damage", mod_line: "Adds 80 to 140 Physical Damage", unit: 110.0, trade_id: "explicit.stat_1940865751", max_weight: 8.0 },
        ProbeDef { stat_key: "add_fire", label: "Added Fire Damage", mod_line: "Adds 80 to 140 Fire Damage", unit: 110.0, trade_id: "explicit.stat_709508406", max_weight: 8.0 },
        ProbeDef { stat_key: "add_cold", label: "Added Cold Damage", mod_line: "Adds 80 to 140 Cold Damage", unit: 110.0, trade_id: "explicit.stat_1037193709", max_weight: 8.0 },
        ProbeDef { stat_key: "add_light", label: "Added Lightning Damage", mod_line: "Adds 80 to 140 Lightning Damage", unit: 110.0, trade_id: "explicit.stat_3336890334", max_weight: 8.0 },
        ProbeDef { stat_key: "wed", label: "% Elemental Damage with Attacks", mod_line: "80% increased Elemental Damage with Attacks", unit: 80.0, trade_id: "explicit.stat_387439868", max_weight: 8.0 },
        ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance (Local)", mod_line: "25% increased Critical Hit Chance", unit: 25.0, trade_id: "explicit.stat_2375316951", max_weight: 8.0 },
        ProbeDef { stat_key: "crit_dmg", label: "Critical Damage Bonus", mod_line: "+30% to Critical Damage Bonus", unit: 30.0, trade_id: "explicit.stat_2694482655", max_weight: 8.0 },
        ProbeDef { stat_key: "attack_speed", label: "Attack Speed (Local)", mod_line: "15% increased Attack Speed", unit: 15.0, trade_id: "explicit.stat_210067635", max_weight: 10.0 },
        ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 8.0 },
    ]
}

/// The Squire's gloves.
fn squire_gloves_probes() -> Vec<ProbeDef> {
    vec![
        // Verified PoE2 1.0 Gloves pool (`poe2db_1_0.json`): Gloves roll +Melee, Attack Speed,
        // Crit Chance, Flat Phys/Fire/Cold/Lightning to Attacks, Strength, `Ulaman's Gaze`,
        // `Essence of Hysteria` (`(25-29)% increased Critical Damage Bonus`), and
        // `Essence of Horror` (`60% increased effect of Socketed Augment Items`).
        ProbeDef { stat_key: "melee_lvl", label: "+Melee Skill Levels", mod_line: "+2 to Level of all Melee Skills", unit: 2.0, trade_id: "explicit.stat_9187492", max_weight: 60.0 },
        ProbeDef { stat_key: "attack_speed", label: "Attack Speed", mod_line: "14% increased Attack Speed", unit: 14.0, trade_id: "explicit.stat_681332047", max_weight: 10.0 },
        ProbeDef { stat_key: "add_phys_atk", label: "Added Attack Physical Damage", mod_line: "Adds 15 to 25 Physical Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_3032590688", max_weight: 10.0 },
        ProbeDef { stat_key: "add_fire_atk", label: "Added Attack Fire Damage", mod_line: "Adds 15 to 25 Fire Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_1573130764", max_weight: 10.0 },
        ProbeDef { stat_key: "add_cold_atk", label: "Added Attack Cold Damage", mod_line: "Adds 15 to 25 Cold Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_4067062424", max_weight: 10.0 },
        ProbeDef { stat_key: "add_light_atk", label: "Added Attack Lightning Damage", mod_line: "Adds 5 to 35 Lightning Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_1754445556", max_weight: 10.0 },
        ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance", mod_line: "25% increased Critical Hit Chance", unit: 25.0, trade_id: "explicit.stat_587431675", max_weight: 8.0 },
        ProbeDef { stat_key: "crit_dmg_crafted", label: "Critical Damage Bonus (Essence)", mod_line: "27% increased Critical Damage Bonus", unit: 27.0, trade_id: "explicit.stat_3556824919", max_weight: 8.0 },
        ProbeDef { stat_key: "augment_effect_crafted", label: "Socketed Augment Effect (Horror)", mod_line: "60% increased effect of Socketed Augment Items", unit: 60.0, trade_id: "explicit.stat_2081918629", max_weight: 10.0 },
        ProbeDef { stat_key: "str", label: "Strength", mod_line: "+25 to Strength", unit: 25.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 8.0 },
        ProbeDef { stat_key: "lucky_crit_parried", label: "Lucky Crit vs Parried", mod_line: "Critical Hit Chance is Lucky against Parried enemies", unit: 1.0, trade_id: "rune.stat_935518591", max_weight: 80.0 },
    ]
}

/// The Squire's helmet, body armour, boots and shield.
fn squire_armour_probes(meta: &SlotMeta) -> Vec<ProbeDef> {
    let mut defs = vec![
        ProbeDef { stat_key: "str", label: "Strength", mod_line: "+40 to Strength", unit: 40.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 8.0 },
        ProbeDef { stat_key: "fire_res", label: "Fire Resistance", mod_line: "+30% to Fire Resistance", unit: 30.0, trade_id: "pseudo.pseudo_total_fire_resistance", max_weight: 4.5 },
        ProbeDef { stat_key: "cold_res", label: "Cold Resistance", mod_line: "+30% to Cold Resistance", unit: 30.0, trade_id: "pseudo.pseudo_total_cold_resistance", max_weight: 4.5 },
        ProbeDef { stat_key: "light_res", label: "Lightning Resistance", mod_line: "+30% to Lightning Resistance", unit: 30.0, trade_id: "pseudo.pseudo_total_lightning_resistance", max_weight: 4.5 },
        ProbeDef { stat_key: "life", label: "Maximum Life", mod_line: "+100 to maximum Life", unit: 100.0, trade_id: "pseudo.pseudo_total_life", max_weight: 4.5 },
    ];
    if meta.can_roll_ms {
        defs.push(ProbeDef { stat_key: "ms", label: "Movement Speed", mod_line: "30% increased Movement Speed", unit: 30.0, trade_id: "pseudo.pseudo_increased_movement_speed", max_weight: 6.0 });
    }
    defs
}

/// Jewels: one colour's pool, or every pool when `trade_type` is `None`.
fn jewel_probes(meta: &SlotMeta, traits: &BuildTraits) -> Vec<ProbeDef> {
    let mut defs: Vec<ProbeDef> = Vec::new();
    let color = meta.trade_type; // None = Any, Some("Sapphire"|"Ruby"|"Emerald")
    let is_any = color.is_none();
    let is_sapphire = is_any || color == Some("Sapphire");
    let is_ruby = is_any || color == Some("Ruby");
    let is_emerald = is_any || color == Some("Emerald");
    if is_sapphire {
        if traits.uses_minions {
            defs.push(ProbeDef { stat_key: "minion_dmg", label: "Minion % Damage", mod_line: "Minions deal 12% increased Damage", unit: 12.0, trade_id: "explicit.stat_1589917703", max_weight: 8.0 });
            defs.push(ProbeDef { stat_key: "minion_crit_dmg", label: "Minion Crit Damage Bonus", mod_line: "Minions have 20% increased Critical Damage Bonus", unit: 20.0, trade_id: "explicit.stat_1854213750", max_weight: 8.0 });
            defs.push(ProbeDef { stat_key: "minion_as", label: "Minion Attack & Cast Speed", mod_line: "Minions have 4% increased Attack and Cast Speed", unit: 4.0, trade_id: "explicit.stat_3091578504", max_weight: 12.0 });
        } else {
            defs.push(ProbeDef { stat_key: "spell_dmg", label: "% Increased Spell Damage", mod_line: "15% increased Spell Damage", unit: 15.0, trade_id: "explicit.stat_2974417149", max_weight: 8.0 });
        }
        defs.push(ProbeDef { stat_key: "jewel_es", label: "% Increased Max ES", mod_line: "12% increased maximum Energy Shield", unit: 12.0, trade_id: "explicit.stat_2482852589", max_weight: 8.0 });
        defs.push(ProbeDef { stat_key: "max_cold_res", label: "+Maximum Cold Resistance", mod_line: "+2% to Maximum Cold Resistance", unit: 2.0, trade_id: "explicit.stat_3676141501", max_weight: 15.0 });
        defs.push(ProbeDef { stat_key: "curse_aoe", label: "Curse Area of Effect", mod_line: "12% increased Area of Effect of Curses", unit: 12.0, trade_id: "explicit.stat_153777645", max_weight: 5.0 });
    }
    if is_ruby {
        if traits.uses_minions {
            defs.push(ProbeDef { stat_key: "minion_aoe", label: "Minion Area of Effect", mod_line: "Minions have 8% increased Area of Effect", unit: 8.0, trade_id: "explicit.stat_3811191316", max_weight: 10.0 });
        }
        defs.push(ProbeDef { stat_key: "block", label: "% Increased Block Chance", mod_line: "6% increased Block chance", unit: 6.0, trade_id: "explicit.stat_4147897060", max_weight: 14.0 });
        defs.push(ProbeDef { stat_key: "armour", label: "% Increased Armour", mod_line: "15% increased Armour", unit: 15.0, trade_id: "explicit.stat_2866361420", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "max_fire_res", label: "+Maximum Fire Resistance", mod_line: "+2% to Maximum Fire Resistance", unit: 2.0, trade_id: "explicit.stat_4095671657", max_weight: 15.0 });
        defs.push(ProbeDef { stat_key: "banner_aoe", label: "Banner Area of Effect", mod_line: "Banner Skills have 12% increased Area of Effect", unit: 12.0, trade_id: "explicit.stat_429143663", max_weight: 6.0 });
    }
    if is_emerald {
        if traits.uses_squire || traits.uses_minions {
            defs.push(ProbeDef { stat_key: "companion_dmg", label: "Companion % Damage", mod_line: "Companions deal 18% increased Damage", unit: 18.0, trade_id: "explicit.stat_234296660", max_weight: 8.0 });
        }
        defs.push(ProbeDef { stat_key: "ms", label: "Movement Speed", mod_line: "2% increased Movement Speed", unit: 2.0, trade_id: "explicit.stat_2250533757", max_weight: 15.0 });
        defs.push(ProbeDef { stat_key: "parried_dur", label: "Parried Debuff Duration", mod_line: "15% increased Parried Debuff Duration", unit: 15.0, trade_id: "explicit.stat_3401186585", max_weight: 5.0 });
        defs.push(ProbeDef { stat_key: "evasion", label: "% Increased Evasion Rating", mod_line: "15% increased Evasion Rating", unit: 15.0, trade_id: "explicit.stat_2106365538", max_weight: 6.0 });
        defs.push(ProbeDef { stat_key: "max_light_res", label: "+Maximum Lightning Resistance", mod_line: "+2% to Maximum Lightning Resistance", unit: 2.0, trade_id: "explicit.stat_1011760251", max_weight: 15.0 });
        if !traits.uses_minions {
            defs.push(ProbeDef { stat_key: "attack_speed", label: "Attack Speed", mod_line: "6% increased Attack Speed", unit: 6.0, trade_id: "explicit.stat_681332047", max_weight: 10.0 });
        }
    }
    // Universal PoE2 1.0 Preserved Cranium Desecrated Prefix mods (rollable on Sapphire, Ruby & Emerald!):
    // - Aura Skills have (2-4)% increased Magnitudes + Presence AoE (`desecrated.stat_315791320`)
    // - Minions deal (4-8)% increased Damage + Armour/ES/EV (`desecrated.stat_1589917703`)
    // - Minions have (3-6)% increased Area of Effect + Life (`desecrated.stat_3811191316`)
    // - Companions deal (5-10)% increased Damage + Life (`desecrated.stat_234296660`)
    defs.push(ProbeDef { stat_key: "aura_mag", label: "Aura Magnitudes (Desecrated)", mod_line: "Aura Skills have 4% increased Magnitudes", unit: 4.0, trade_id: "desecrated.stat_315791320", max_weight: 12.0 });
    if traits.uses_minions && !is_sapphire {
        defs.push(ProbeDef { stat_key: "desec_minion_dmg", label: "Minion % Damage (Desecrated)", mod_line: "Minions deal 8% increased Damage", unit: 8.0, trade_id: "desecrated.stat_1589917703", max_weight: 8.0 });
    }
    if traits.uses_minions && !is_ruby {
        defs.push(ProbeDef { stat_key: "desec_minion_aoe", label: "Minion Area of Effect (Desecrated)", mod_line: "Minions have 6% increased Area of Effect", unit: 6.0, trade_id: "desecrated.stat_3811191316", max_weight: 10.0 });
    }
    if (traits.uses_squire || traits.uses_minions) && !is_emerald {
        defs.push(ProbeDef { stat_key: "desec_companion_dmg", label: "Companion % Damage (Desecrated)", mod_line: "Companions deal 10% increased Damage", unit: 10.0, trade_id: "desecrated.stat_234296660", max_weight: 8.0 });
    }
    if is_sapphire || is_ruby {
        defs.push(ProbeDef { stat_key: "presence_aoe", label: "Presence Area of Effect", mod_line: "20% increased Presence Area of Effect", unit: 20.0, trade_id: "explicit.stat_101878827", max_weight: 5.0 });
    }
    if !traits.uses_minions {
        if is_sapphire || is_emerald {
            defs.push(ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance", mod_line: "15% increased Critical Hit Chance", unit: 15.0, trade_id: "explicit.stat_587431675", max_weight: 8.0 });
        }
        if is_sapphire || is_ruby {
            defs.push(ProbeDef { stat_key: "crit_dmg", label: "Critical Damage Bonus", mod_line: "15% increased Critical Damage Bonus", unit: 15.0, trade_id: "explicit.stat_3556824919", max_weight: 8.0 });
            defs.push(ProbeDef { stat_key: "aoe", label: "Area of Effect", mod_line: "8% increased Area of Effect", unit: 8.0, trade_id: "explicit.stat_280731498", max_weight: 6.0 });
        }
    }
    defs
}

/// Quivers.
fn quiver_probes() -> Vec<ProbeDef> {
    vec![
        ProbeDef { stat_key: "proj_lvl", label: "+Projectile Skill Levels", mod_line: "+2 to Level of all Projectile Skills", unit: 2.0, trade_id: "explicit.stat_1202301673", max_weight: 50.0 },
        ProbeDef { stat_key: "bow_dmg", label: "% Increased Bow Damage", mod_line: "30% increased Damage with Bow Skills", unit: 30.0, trade_id: "explicit.stat_1241625305", max_weight: 6.0 },
        ProbeDef { stat_key: "proj_speed", label: "Projectile Speed", mod_line: "20% increased Projectile Speed", unit: 20.0, trade_id: "explicit.stat_3759663284", max_weight: 6.0 },
        ProbeDef { stat_key: "attack_speed", label: "Attack Speed", mod_line: "10% increased Attack Speed", unit: 10.0, trade_id: "explicit.stat_681332047", max_weight: 10.0 },
        ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance for Attacks", mod_line: "25% increased Critical Hit Chance for Attacks", unit: 25.0, trade_id: "explicit.stat_2194114101", max_weight: 6.0 },
        ProbeDef { stat_key: "crit_dmg", label: "Critical Damage Bonus for Attacks", mod_line: "25% increased Critical Damage Bonus for Attack Damage", unit: 25.0, trade_id: "explicit.stat_3714003708", max_weight: 6.0 },
        ProbeDef { stat_key: "add_phys_atk", label: "Added Attack Physical Damage", mod_line: "Adds 15 to 25 Physical Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_3032590688", max_weight: 10.0 },
        ProbeDef { stat_key: "add_fire_atk", label: "Added Attack Fire Damage", mod_line: "Adds 15 to 25 Fire Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_1573130764", max_weight: 10.0 },
        ProbeDef { stat_key: "add_cold_atk", label: "Added Attack Cold Damage", mod_line: "Adds 15 to 25 Cold Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_4067062424", max_weight: 10.0 },
        ProbeDef { stat_key: "add_light_atk", label: "Added Attack Lightning Damage", mod_line: "Adds 15 to 25 Lightning Damage to Attacks", unit: 20.0, trade_id: "explicit.stat_1754445556", max_weight: 10.0 },
        ProbeDef { stat_key: "dex", label: "Dexterity", mod_line: "+30 to Dexterity", unit: 30.0, trade_id: "pseudo.pseudo_total_dexterity", max_weight: 6.0 },
        ProbeDef { stat_key: "life", label: "Maximum Life", mod_line: "+80 to maximum Life", unit: 80.0, trade_id: "pseudo.pseudo_total_life", max_weight: 5.0 },
    ]
}

/// Player martial weapons.
fn attack_weapon_probes(meta: &SlotMeta) -> Vec<ProbeDef> {
    let mut defs = Vec::new();
    // AttackWeapon (Mace / Bow / Crossbow / Quarterstaff / Spear / Sword / Axe / Dagger / Claw / Flail / Talisman / Trap).
    if !matches!(meta.trade_category, "weapon.bow" | "weapon.crossbow") {
        defs.push(ProbeDef { stat_key: "melee_lvl", label: "+Melee Skill Levels", mod_line: "+3 to Level of all Melee Skills", unit: 3.0, trade_id: "explicit.stat_9187492", max_weight: 60.0 });
    }
    if matches!(meta.trade_category, "weapon.bow" | "weapon.crossbow" | "weapon.spear" | "weapon.trap" | "weapon") {
        defs.push(ProbeDef { stat_key: "proj_lvl", label: "+Projectile Skill Levels", mod_line: "+3 to Level of all Projectile Skills", unit: 3.0, trade_id: "explicit.stat_1202301673", max_weight: 60.0 });
    }
    defs.extend([
        ProbeDef { stat_key: "attack_lvl_crafted", label: "+Attack Skill Levels (Essence)", mod_line: "+3 to Level of all Attack Skills", unit: 3.0, trade_id: "crafted.stat_3035140377", max_weight: 60.0 },
        ProbeDef { stat_key: "attack_lvl", label: "+Attack Skill Levels", mod_line: "+3 to Level of all Attack Skills", unit: 3.0, trade_id: "explicit.stat_3035140377", max_weight: 60.0 },
        ProbeDef { stat_key: "phys_dmg", label: "% Increased Physical Damage", mod_line: "80% increased Physical Damage", unit: 80.0, trade_id: "explicit.stat_1509134228", max_weight: 8.0 },
        ProbeDef { stat_key: "add_phys", label: "Added Physical Damage", mod_line: "Adds 80 to 140 Physical Damage", unit: 110.0, trade_id: "explicit.stat_1940865751", max_weight: 8.0 },
        ProbeDef { stat_key: "add_fire", label: "Added Fire Damage", mod_line: "Adds 80 to 140 Fire Damage", unit: 110.0, trade_id: "explicit.stat_709508406", max_weight: 8.0 },
        ProbeDef { stat_key: "add_cold", label: "Added Cold Damage", mod_line: "Adds 80 to 140 Cold Damage", unit: 110.0, trade_id: "explicit.stat_1037193709", max_weight: 8.0 },
        ProbeDef { stat_key: "add_light", label: "Added Lightning Damage", mod_line: "Adds 80 to 140 Lightning Damage", unit: 110.0, trade_id: "explicit.stat_3336890334", max_weight: 8.0 },
        ProbeDef { stat_key: "wed", label: "% Elemental Damage with Attacks", mod_line: "80% increased Elemental Damage with Attacks", unit: 80.0, trade_id: "explicit.stat_387439868", max_weight: 8.0 },
        ProbeDef { stat_key: "attack_speed", label: "Attack Speed (Local)", mod_line: "15% increased Attack Speed", unit: 15.0, trade_id: "explicit.stat_210067635", max_weight: 10.0 },
        ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance (Local)", mod_line: "25% increased Critical Hit Chance", unit: 25.0, trade_id: "explicit.stat_2375316951", max_weight: 8.0 },
        ProbeDef { stat_key: "crit_dmg", label: "Critical Damage Bonus", mod_line: "+30% to Critical Damage Bonus", unit: 30.0, trade_id: "explicit.stat_2694482655", max_weight: 8.0 },
        ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 6.0 },
        ProbeDef { stat_key: "dex", label: "Dexterity", mod_line: "+30 to Dexterity", unit: 30.0, trade_id: "pseudo.pseudo_total_dexterity", max_weight: 4.0 },
        ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 4.0 },
    ]);
    defs
}

/// The slot a request asks about, resolved against the build, with its zero-mod baseline.
struct SlotTarget<'a> {
    meta: SlotMeta,
    equipped: Option<&'a pob2_model::Item>,
    /// Item text every probe line is appended to.
    base_item_raw: String,
    w_opts: WhatifOptions,
    zero: ZeroProbe,
}

/// Zero-mod baseline probe: the slot holding `base_item_raw` with NO added mod.
/// Subtracting `after_swap` from every stat probe guarantees zero phantom ES/Armour/EHP
/// contamination on empty slots and eliminates any itemtext round-trip drift.
#[derive(Clone, Copy)]
struct ZeroProbe {
    base_dps: f64,
    base_ehp: f64,
    after_swap: StatDeltas,
}

/// Change of each probed stat against the snapshot.
#[derive(Clone, Copy, Default)]
struct StatDeltas {
    dps: f64,
    ehp: f64,
    life: f64,
    es: f64,
    mana: f64,
    spirit: f64,
    minion_life: f64,
}

impl StatDeltas {
    fn minus(self, from: Self) -> Self {
        StatDeltas {
            dps: self.dps - from.dps,
            ehp: self.ehp - from.ehp,
            life: self.life - from.life,
            es: self.es - from.es,
            mana: self.mana - from.mana,
            spirit: self.spirit - from.spirit,
            minion_life: self.minion_life - from.minion_life,
        }
    }
}

impl<'a> SlotTarget<'a> {
    fn resolve(ctx: &WeightsCtx<'a>, meta: SlotMeta) -> Result<Self, ErrorObject> {
        let equipped = equipped_item(ctx.doc, &meta);
        let meta = match equipped {
            Some(it) if meta.is_generic_weapon => meta_for_equipped_weapon(meta, ctx.game, it),
            _ => meta,
        };
        // Build clean probe base item text for `meta.pob_slot`.
        let base_item_raw = if let Some(it) = equipped {
            let mut clean = it.clone();
            clean.raw = None;
            pob2_model::itemtext::build(&clean)
        } else {
            format!("Rarity: RARE\nWeight Probe\n{}\nImplicits: 0\n", meta.fallback_base)
        };
        let mut stats = vec![
            ctx.dps_stat.to_owned(),
            "TotalEHP".to_owned(),
            "Life".to_owned(),
            "EnergyShield".to_owned(),
            "Mana".to_owned(),
            "Spirit".to_owned(),
        ];
        if meta.is_squire {
            stats.push("Minion.Life".to_owned());
        }
        let w_opts = WhatifOptions {
            stats,
            fulldps: ctx.use_fulldps,
            ehp: None,
            scorecard: false,
            debug_verify: false,
        };
        let zero = ZeroProbe::measure(ctx, &meta, &base_item_raw, &w_opts)?;
        Ok(SlotTarget { meta, equipped, base_item_raw, w_opts, zero })
    }
}

impl ZeroProbe {
    /// For Jewels (`SlotArchetype::Jewel`), probes inject global jewel mods via `AddCustomMod`
    /// directly onto the snapshot so probing works even with 0 sockets or unique jewels equipped:
    /// nothing is swapped, so the snapshot itself is the baseline.
    fn measure(
        ctx: &WeightsCtx<'_>,
        meta: &SlotMeta,
        base_item_raw: &str,
        w_opts: &WhatifOptions,
    ) -> Result<Self, ErrorObject> {
        if meta.archetype == SlotArchetype::Jewel {
            return Ok(ZeroProbe {
                base_dps: ctx.snapshot_dps(),
                base_ehp: ctx.snapshot_ehp(),
                after_swap: StatDeltas::default(),
            });
        }
        let zero_probe = overlay::whatif(
            &ctx.eng,
            ctx.snap,
            &[OverlayEdit::ReplaceItem {
                slot: meta.pob_slot.to_owned(),
                raw: base_item_raw.to_owned(),
            }],
            w_opts,
        )
        .map_err(|d| ErrorObject::bad_args(d.message))?;

        let zp_after = |k: &str| zero_probe.after.get(k).copied().flatten().unwrap_or(0.0);
        Ok(ZeroProbe {
            base_dps: zp_after(ctx.dps_stat).max(0.0),
            base_ehp: zp_after("TotalEHP").max(1.0),
            after_swap: StatDeltas::read(ctx, &zero_probe),
        })
    }
}

impl StatDeltas {
    fn read(ctx: &WeightsCtx<'_>, res: &pob2_calc::WhatifResult) -> Self {
        let delta = |k: &str| res.delta.get(k).copied().flatten().unwrap_or(0.0);
        StatDeltas {
            dps: delta(ctx.dps_stat),
            ehp: delta("TotalEHP"),
            life: delta("Life"),
            es: delta("EnergyShield"),
            mana: delta("Mana"),
            spirit: delta("Spirit"),
            // Only requested for Squire slots; absent (0) everywhere else.
            minion_life: delta("Minion.Life"),
        }
    }
}

/// The item in the slot: the Squire's item set for `Squire:` slots, else the active one.
fn equipped_item<'a>(doc: &'a pob2_model::BuildDoc, meta: &SlotMeta) -> Option<&'a pob2_model::Item> {
    let item_id = if let Some(squire_slot) = meta.pob_slot.strip_prefix("Squire:") {
        doc.squire_item_set().and_then(|s| s.slot(squire_slot))
    } else {
        doc.active_item_set().and_then(|s| s.slot(meta.pob_slot))
    };
    item_id.and_then(|iid| doc.items.get(&iid))
}

/// Resolve generic "weapon"/"weapon 1"/"weapon 2"/"squire-weapon" from the equipped item base.
fn meta_for_equipped_weapon(mut meta: SlotMeta, game: &pob2_calc::GameData, item: &pob2_model::Item) -> SlotMeta {
    let Some((cat_id, fb, arch)) =
        game.base(&item.base_name).and_then(|base| weapon_category_from_item_type(&base.item_type))
    else {
        return meta;
    };
    meta.trade_category = cat_id;
    meta.fallback_base = fb;
    if !meta.is_squire {
        meta.archetype = arch;
        meta.can_roll_minion_levels = arch == SlotArchetype::Sceptre;
        meta.can_roll_spell_levels = arch == SlotArchetype::CasterWeapon || cat_id == "armour.focus";
        meta.can_roll_cast_speed = arch == SlotArchetype::CasterWeapon || cat_id == "armour.focus";
    }
    meta
}

impl WeightsCtx<'_> {
    fn snapshot_dps(&self) -> f64 {
        snap_pick_dps(self.snap).max(0.0)
    }

    fn snapshot_ehp(&self) -> f64 {
        self.snap.base_eval.output("TotalEHP").unwrap_or(1.0).max(1.0)
    }

    /// Estimated DPS% per point of Spirit ([`estimate::SPIRIT_DPS_PCT`]); 0 when nothing reserves it.
    fn spirit_dps_pct_per_pt(&self) -> f64 {
        if self.base.spirit_res <= 0.0 {
            return 0.0;
        }
        let tier = estimate::SPIRIT_DPS_PCT.iter().find(|t| self.base.spirit_unres <= t.0);
        tier.map_or(0.0, |&(_, minions, other)| if self.traits.uses_minions { minions } else { other })
    }

    /// Mode-weighted value of `delta` on a build with `base_dps` and `base_ehp`. The only place
    /// that turns stats into a score, so probe weights, `sum_to_beat`, `other_bases` and `--unique`
    /// can be compared. A loss counts as much as the same gain.
    fn score(&self, base_dps: f64, base_ehp: f64, delta: &StatDeltas) -> SlotScore {
        let dps_pct = if base_dps > 0.0 { (delta.dps / base_dps) * 100.0 } else { 0.0 };
        let ehp_pct = (delta.ehp / base_ehp) * 100.0;
        let effective_dps_pct = dps_pct + delta.spirit * self.spirit_dps_pct_per_pt();
        let mana_sustain = if delta.mana.abs() > 0.5 && self.base.mana > 0.0 {
            (delta.mana / self.base.mana.max(estimate::MANA_FLOOR)) * 100.0 * estimate::MANA_PER_PCT
        } else {
            0.0
        };
        // Only Squire slots ask for the minion's Life.
        let squire_life = if delta.minion_life.abs() > 0.5 && self.base.minion_life > 0.0 {
            (delta.minion_life / self.base.minion_life.max(estimate::SQUIRE_LIFE_FLOOR)) * 100.0 * estimate::SQUIRE_LIFE_PER_PCT * self.w_ehp
        } else {
            0.0
        };
        SlotScore {
            dps_pct,
            ehp_pct,
            effective_dps_pct,
            total: (effective_dps_pct * self.w_dps) + (ehp_pct * self.w_ehp) + mana_sustain + squire_life,
        }
    }
}

impl SlotTarget<'_> {
    /// Overlay edits that put `lines` on the build: global jewel mods, or the slot's item with
    /// the lines appended.
    fn edits_with(&self, lines: &[&str]) -> Vec<OverlayEdit> {
        if self.meta.archetype == SlotArchetype::Jewel {
            return lines.iter().map(|l| OverlayEdit::AddCustomMod { line: (*l).to_owned() }).collect();
        }
        let mut raw = format!("{}\n", self.base_item_raw.trim_end());
        for l in lines {
            raw.push_str(l);
            raw.push('\n');
        }
        vec![OverlayEdit::ReplaceItem { slot: self.meta.pob_slot.to_owned(), raw }]
    }

    /// Deltas of `res` over the zero-mod baseline.
    fn deltas(&self, ctx: &WeightsCtx<'_>, res: &pob2_calc::WhatifResult) -> StatDeltas {
        StatDeltas::read(ctx, res).minus(self.zero.after_swap)
    }

    fn score(&self, ctx: &WeightsCtx<'_>, delta: &StatDeltas) -> SlotScore {
        ctx.score(self.zero.base_dps, self.zero.base_ehp, delta)
    }
}

/// Mode-weighted value of a set of [`StatDeltas`] ([`WeightsCtx::score`]).
struct SlotScore {
    dps_pct: f64,
    ehp_pct: f64,
    /// `dps_pct` plus the DPS the Spirit is worth.
    effective_dps_pct: f64,
    /// Weighted DPS and EHP plus the [`estimate`]s.
    total: f64,
}

/// Evaluate every candidate probe on the slot. A probe the overlay rejects is skipped.
fn run_probes(
    ctx: &WeightsCtx<'_>,
    target: &SlotTarget<'_>,
    defs: &[ProbeDef],
    token: &CancelToken,
) -> Result<ProbeRun, ErrorObject> {
    let mut run = ProbeRun {
        probes: Vec::with_capacity(defs.len()),
        raw_scores: BTreeMap::new(),
        totals: Vec::new(),
    };
    for d in defs {
        token.check("weights")?;
        let Ok(res) = overlay::whatif(&ctx.eng, ctx.snap, &target.edits_with(&[d.mod_line]), &target.w_opts) else {
            continue;
        };
        let delta = target.deltas(ctx, &res);
        let score = target.score(ctx, &delta);
        let score_total = with_score_floors(ctx, &target.meta, d, score.total);

        let per_unit = (score_total / d.unit).max(0.0);
        if score_total > 0.05 && (score.dps_pct.abs() > 0.02 || score.ehp_pct.abs() > 0.02) {
            run.totals.push((d.stat_key, d.mod_line, score_total));
        }
        run.probes.push(ProbeEntry {
            stat_key: d.stat_key.to_owned(),
            mod_line: d.mod_line.to_owned(),
            unit: d.unit,
            dps_pct: (score.dps_pct * 100.0).round() / 100.0,
            ehp_pct: (score.ehp_pct * 100.0).round() / 100.0,
            life_delta: delta.life.round(),
            es_delta: delta.es.round(),
            mana_delta: delta.mana.round(),
            spirit_delta: (delta.spirit * 10.0).round() / 10.0,
            per_unit_score: (per_unit * 1000.0).round() / 1000.0,
        });
        run.raw_scores.insert(
            d.stat_key,
            RawScore {
                per_unit,
                reason: probe_reason(&target.meta, d, &delta, &score),
                label: d.label,
                trade_id: d.trade_id,
                max_weight: d.max_weight,
                unit: d.unit,
            },
        );
    }
    Ok(run)
}

/// Raise `score_total` to the minimum value of stats the calculator scores low or not at all:
/// movement speed, area of effect and resistances below or near the cap. Like [`estimate`], the
/// floors are hand-set judgements with low confidence, not game data.
fn with_score_floors(ctx: &WeightsCtx<'_>, meta: &SlotMeta, d: &ProbeDef, mut score_total: f64) -> f64 {
    if d.stat_key == "ms" {
        score_total = score_total.max(if meta.archetype == SlotArchetype::Jewel {
            3.0
        } else if meta.is_squire {
            4.5
        } else {
            6.0
        });
    }
    if matches!(d.stat_key, "minion_aoe" | "desec_minion_aoe") && ctx.traits.uses_minions {
        score_total = score_total.max(if meta.archetype == SlotArchetype::Jewel {
            (d.unit / 8.0) * 4.2 * ctx.w_dps
        } else {
            3.5 * ctx.w_dps
        });
    }
    if d.stat_key == "presence_aoe" && (ctx.traits.uses_minions || ctx.traits.has_banner_gem) {
        score_total = score_total.max(1.8);
    }
    if d.stat_key == "banner_aoe" && ctx.traits.has_banner_gem {
        score_total = score_total.max(2.0);
    }
    if d.stat_key == "curse_aoe" && ctx.traits.has_blasphemy_gem {
        score_total = score_total.max(1.6);
    }
    if d.stat_key == "parried_dur" && ctx.traits.uses_squire {
        score_total = score_total.max(1.2);
    }
    if matches!(d.stat_key, "fire_res" | "cold_res" | "light_res") {
        score_total = score_total.max(resist_score_floor(ctx, meta, d.stat_key));
    }
    if d.stat_key == "chaos_res" && !ctx.traits.is_ci && !meta.is_squire && ctx.base.chaos < 75.0 {
        score_total = score_total.max(5.5 * ctx.w_ehp);
    }
    score_total
}

/// Minimum score of an elemental resistance probe, from the current resistance and its overcap.
fn resist_score_floor(ctx: &WeightsCtx<'_>, meta: &SlotMeta, stat_key: &str) -> f64 {
    if meta.is_squire {
        let cur = match stat_key {
            "fire_res" => ctx.base.minion_fire,
            "cold_res" => ctx.base.minion_cold,
            _ => ctx.base.minion_light,
        };
        if cur < 75.0 {
            (75.0 - cur).min(30.0) * 0.20 * ctx.w_ehp
        } else {
            1.8 * ctx.w_ehp
        }
    } else {
        let (cur, over) = match stat_key {
            "fire_res" => (ctx.base.fire, ctx.base.fire_over),
            "cold_res" => (ctx.base.cold, ctx.base.cold_over),
            _ => (ctx.base.light, ctx.base.light_over),
        };
        if cur < 75.0 {
            (75.0 - cur).min(35.0) * 0.28 * ctx.w_ehp
        } else if over < 25.0 {
            4.5 * ctx.w_ehp
        } else {
            2.5 * ctx.w_ehp
        }
    }
}

/// One-line explanation of a probe's score.
fn probe_reason(meta: &SlotMeta, d: &ProbeDef, delta: &StatDeltas, score: &SlotScore) -> String {
    if matches!(d.stat_key, "spirit" | "inc_spirit" | "local_flat_spirit") && delta.spirit > 0.5 {
        format!("+{:.0} Spirit -> +{:.1}% est. army DPS", delta.spirit, score.effective_dps_pct)
    } else if d.stat_key == "life" && delta.spirit > 0.5 && delta.es > 1.0 {
        format!("+{:.0} Life -> +{:.0} ES & +{:.1} Spirit (Beidat double-dip!)", d.unit, delta.es, delta.spirit)
    } else if meta.is_squire && d.stat_key == "life" && delta.minion_life > 0.5 {
        format!("+{:.0} Squire Life ({:+.2}% DPS)", delta.minion_life, score.dps_pct)
    } else if d.stat_key == "ms" {
        "Clear speed & dodge mobility".to_owned()
    } else if matches!(d.stat_key, "minion_aoe" | "desec_minion_aoe") && score.dps_pct.abs() < 0.05 {
        "Minion clear speed & AoE overlap".to_owned()
    } else if d.stat_key == "presence_aoe" && score.dps_pct.abs() < 0.05 {
        "Aura / Banner / Squire presence reach".to_owned()
    } else if d.stat_key == "banner_aoe" && score.dps_pct.abs() < 0.05 {
        "Banner zone coverage".to_owned()
    } else if d.stat_key == "curse_aoe" && score.dps_pct.abs() < 0.05 {
        "Blasphemy curse radius".to_owned()
    } else if d.stat_key == "parried_dur" && score.dps_pct.abs() < 0.05 {
        "Longer Parried debuff uptime".to_owned()
    } else if delta.es > 1.0 && score.dps_pct.abs() < 0.05 {
        format!("+{:.0} ES ({:+.2}% EHP)", delta.es, score.ehp_pct)
    } else if score.dps_pct.abs() >= 0.05 {
        format!("{:+.2}% DPS, {:+.2}% EHP", score.dps_pct, score.ehp_pct)
    } else if delta.mana > 1.0 {
        format!("+{:.0} Mana sustain", delta.mana)
    } else if d.stat_key == "int" && delta.mana.abs() < 0.1 && delta.es.abs() < 0.1 && score.dps_pct.abs() < 0.05 {
        "0 gain (Enfolding Dawn / no Int scaling)".to_owned()
    } else if score.ehp_pct.abs() >= 0.05 {
        format!("{:+.2}% EHP", score.ehp_pct)
    } else if meta.is_squire && matches!(d.stat_key, "fire_res" | "cold_res" | "light_res") {
        "Squire resistance cap".to_owned()
    } else {
        "Resist swap headroom".to_owned()
    }
}

impl SlotMeta {
    /// Resistances (defensive player slots & Squire armour — never emitted on weapons!).
    fn has_resist_probes(&self) -> bool {
        matches!(self.archetype, SlotArchetype::Armour | SlotArchetype::Jewellery | SlotArchetype::SquireArmour)
    }
}

/// Probe scores of one slot with the factor that turns them into Trade2 weights.
struct SlotScores<'a> {
    raw: &'a BTreeMap<&'static str, RawScore>,
    scale: f64,
}

impl SlotScores<'_> {
    /// Unscaled score per unit of a stat; `0.0` when it was not probed.
    fn per_unit(&self, stat_key: &str) -> f64 {
        self.raw.get(stat_key).map(|x| x.per_unit).unwrap_or(0.0)
    }

    fn weight(&self, s: &RawScore) -> f64 {
        round_clean((s.per_unit * self.scale).clamp(0.0, s.max_weight))
    }
}

fn max_elemental_res_score(raw_scores: &BTreeMap<&'static str, RawScore>) -> f64 {
    ["fire_res", "cold_res", "light_res"]
        .iter()
        .filter_map(|k| raw_scores.get(k).map(|x| x.per_unit))
        .fold(0.0_f64, f64::max)
}

/// Smooth continuous defensive/offensive scale normalization (no 0.005 cliff or ES/CI blowup).
fn weight_scale(meta: &SlotMeta, raw_scores: &BTreeMap<&'static str, RawScore>) -> f64 {
    let life_raw = raw_scores.get("life").map(|x| x.per_unit).unwrap_or(0.0);
    let flat_es_raw = raw_scores
        .get("global_flat_es")
        .or_else(|| raw_scores.get("local_flat_es"))
        .map(|x| x.per_unit)
        .unwrap_or(0.0);
    let ele_raw_max = max_elemental_res_score(raw_scores);
    if matches!(meta.archetype, SlotArchetype::Armour | SlotArchetype::Jewellery) {
        let anchor = life_raw
            .max(flat_es_raw / 2.2)
            .max(ele_raw_max / 2.2)
            .max(0.03);
        (1.2 / anchor).clamp(4.0, 35.0)
    } else if meta.archetype == SlotArchetype::Jewel {
        let max_j = raw_scores
            .iter()
            .filter(|(k, _)| !matches!(**k, "max_fire_res" | "max_cold_res" | "max_light_res" | "ms"))
            .map(|(_, x)| x.per_unit)
            .fold(0.0_f64, f64::max)
            .max(0.05);
        (3.0 / max_j).clamp(2.5, 25.0)
    } else {
        let max_off = raw_scores
            .iter()
            .filter(|(k, _)| !matches!(**k, "minion_lvl" | "spell_lvl" | "melee_lvl" | "proj_lvl" | "attack_lvl" | "attack_lvl_crafted" | "lucky_crit_parried"))
            .map(|(_, x)| x.per_unit)
            .fold(0.0_f64, f64::max)
            .max(0.05);
        (2.5 / max_off).clamp(2.0, 25.0)
    }
}

/// Optional hard filter for +Minion Skills on Amulet / Helmet / Sceptre when non-Squire
/// minion build. Squire builds skip forced Spectre hard filters unless `--min-minion` is
/// explicitly passed, weighting `+Minion Skill Levels` dynamically via its probe instead.
fn minion_level_filter(ctx: &WeightsCtx<'_>, meta: &SlotMeta) -> Option<u32> {
    let auto_minion_min = ctx.params.min_minion.or_else(|| {
        if !ctx.traits.uses_minions || ctx.traits.uses_squire {
            None
        } else if meta.pob_slot == "Amulet" {
            Some(3)
        } else if meta.pob_slot == "Helmet" {
            Some(2)
        } else if meta.archetype == SlotArchetype::Sceptre {
            Some(3)
        } else {
            None
        }
    });
    auto_minion_min.filter(|&m| m > 0 && meta.can_roll_minion_levels)
}

/// Trade2 weight entries of a slot, highest weight first (ties keep the emission order).
fn weight_entries(
    ctx: &WeightsCtx<'_>,
    meta: &SlotMeta,
    defs: &[ProbeDef],
    scores: &SlotScores<'_>,
    minion_filtered: bool,
) -> Vec<WeightEntry> {
    let mut weights: Vec<WeightEntry> = Vec::new();
    push_spirit_weights(&mut weights, meta, scores);
    if meta.has_resist_probes() {
        if ctx.flux_enabled {
            push_fluxable_resist_weights(&mut weights, ctx, meta, scores);
        } else {
            push_resist_weights(&mut weights, scores);
        }
    }
    push_attribute_weights(&mut weights, meta, scores);
    push_remaining_weights(&mut weights, meta, defs, scores, minion_filtered);
    weights.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal));
    weights
}

/// Flat Spirit weight on Amulet / Body Armour (implicit Solar + explicit + desecrated).
fn push_spirit_weights(weights: &mut Vec<WeightEntry>, meta: &SlotMeta, scores: &SlotScores<'_>) {
    if let Some(s) = scores.raw.get("spirit") {
        let w = scores.weight(s);
        if w >= 0.5 {
            if meta.pob_slot == "Amulet" {
                weights.push(WeightEntry::new(
                    "implicit.stat_3981240776",
                    "Spirit (Implicit / Solar)",
                    w,
                    25.0,
                    s.reason.clone(),
                ));
            }
            weights.push(WeightEntry::new(
                "explicit.stat_3981240776",
                "Spirit (Explicit)",
                w,
                25.0,
                s.reason.clone(),
            ));
            weights.push(WeightEntry::new(
                "desecrated.stat_3981240776",
                "Spirit (Desecrated)",
                w,
                25.0,
                s.reason.clone(),
            ));
        }
    }
}

/// Resistances when a Flux can change their element: one elemental total, plus Chaos valued as
/// a Void Flux target.
fn push_fluxable_resist_weights(
    weights: &mut Vec<WeightEntry>,
    ctx: &WeightsCtx<'_>,
    meta: &SlotMeta,
    scores: &SlotScores<'_>,
) {
    let ele_w = round_clean((max_elemental_res_score(scores.raw) * scores.scale).clamp(1.5, 4.5));
    let base_chaos = ctx.base.chaos;
    if !ctx.traits.is_ci && !meta.is_squire {
        let chaos_raw = scores.per_unit("chaos_res");
        let chaos_w = if base_chaos < 75.0 {
            round_clean((chaos_raw * scores.scale).max(ele_w * 1.8).clamp(2.5, 8.0))
        } else {
            // Already Chaos-capped (75%): keep modest swap-headroom weight, never force 8.0.
            round_clean((chaos_raw * scores.scale).max(ele_w * 0.85).clamp(1.2, 3.5))
        };
        let chaos_reason = if base_chaos < 75.0 {
            format!("Uncapped ({base_chaos:.0}%): 1.8x Ele Res (Void Flux {:.1}c + ~2:1 tier swap)", ctx.flux_prices.void)
        } else {
            format!("Capped ({base_chaos:.0}%): swap-headroom weight (Void Flux {:.1}c)", ctx.flux_prices.void)
        };
        weights.push(WeightEntry::new(
            "pseudo.pseudo_total_chaos_resistance",
            "Chaos Resistance",
            chaos_w,
            20.0,
            chaos_reason,
        ));
    }
    weights.push(WeightEntry::new(
        "pseudo.pseudo_total_elemental_resistance",
        "Total Elemental Resistance (Any — Fluxable!)",
        ele_w,
        70.0,
        format!(
            "Buy cheap Cold/Light Res & flip via Blazing {:.1}c / Crackling {:.1}c / Chilling {:.1}c Flux",
            ctx.flux_prices.blazing, ctx.flux_prices.crackling, ctx.flux_prices.chilling
        ),
    ));
}

/// Resistances one by one (`flux: false`).
fn push_resist_weights(weights: &mut Vec<WeightEntry>, scores: &SlotScores<'_>) {
    for k in ["chaos_res", "fire_res", "cold_res", "light_res"] {
        if let Some(s) = scores.raw.get(k) {
            let w = scores.weight(s);
            if w >= 0.25 {
                weights.push(WeightEntry::new(
                    s.trade_id,
                    s.label,
                    w,
                    s.unit,
                    s.reason.clone(),
                ));
            }
        }
    }
}

/// Attributes (Str / Dex / Int): when Strength dominates (`str_score > 1.5 * max(dex, int)`,
/// e.g. `Sturdy Ally` or Squire Str-stacking), keep explicit `Strength` as a distinct
/// high-weight Trade2 entry (alongside `All Attributes` on player slots) rather than folding
/// Strength down into generic attributes. Otherwise fold into `pseudo.pseudo_total_attributes`.
fn push_attribute_weights(weights: &mut Vec<WeightEntry>, meta: &SlotMeta, scores: &SlotScores<'_>) {
    let str_entry = scores.raw.get("str");
    let str_score = str_entry.map(|x| x.per_unit).unwrap_or(0.0);
    let dex_score = scores.per_unit("dex");
    let int_score = scores.per_unit("int");
    let other_attr_max = dex_score.max(int_score);
    let str_dominates = str_score > 0.0 && str_score > 1.5 * other_attr_max;
    if str_dominates {
        if let Some(s) = str_entry {
            let str_w = round_clean((s.per_unit * scores.scale).clamp(0.0, s.max_weight.max(8.0)));
            if str_w >= 0.20 {
                weights.push(WeightEntry::new(
                    s.trade_id,
                    "Strength (Direct Scaling)",
                    str_w,
                    s.unit,
                    format!("Strength dominates (>1.5x Dex/Int): {}", s.reason),
                ));
                if !meta.is_squire {
                    let all_attr_w = round_clean((other_attr_max * scores.scale).max(str_w * 0.25).clamp(0.0, 6.0));
                    if all_attr_w >= 0.20 {
                        weights.push(WeightEntry::new(
                            "pseudo.pseudo_total_all_attributes",
                            "All Attributes (Tree-Fungible)",
                            all_attr_w,
                            30.0,
                            "Extra Dex/Int from All Attributes frees travel nodes into Strength",
                        ));
                    }
                }
            }
        }
    } else {
        let attr_best = ["str", "dex", "int"]
            .iter()
            .filter_map(|k| scores.raw.get(k).map(|x| (*k, x)))
            .max_by(|a, b| a.1.per_unit.total_cmp(&b.1.per_unit));
        if let Some((best_k, best)) = attr_best {
            let w = scores.weight(best);
            if w >= 0.20 {
                let best_name = match best_k {
                    "str" => "Strength",
                    "dex" => "Dexterity",
                    _ => "Intelligence",
                };
                weights.push(WeightEntry::new(
                    "pseudo.pseudo_total_attributes",
                    "Total Attributes (Any — Tree-Fungible!)",
                    w,
                    30.0,
                    format!("Fungible via tree travel nodes -> flip to {best_name} ({})", best.reason),
                ));
            }
        }
    }
}

/// Remaining non-resist, non-flat-spirit, non-attribute stats.
fn push_remaining_weights(
    weights: &mut Vec<WeightEntry>,
    meta: &SlotMeta,
    defs: &[ProbeDef],
    scores: &SlotScores<'_>,
    minion_filtered: bool,
) {
    let skip_keys = ["spirit", "fire_res", "cold_res", "light_res", "chaos_res", "str", "dex", "int"];
    for d in defs {
        if skip_keys.contains(&d.stat_key) {
            continue;
        }
        if d.stat_key == "minion_lvl" && minion_filtered && meta.archetype != SlotArchetype::Sceptre {
            continue;
        }
        let Some(s) = scores.raw.get(d.stat_key) else {
            continue;
        };
        let w = scores.weight(s);
        if w < 0.20 {
            continue;
        }
        weights.push(WeightEntry::new(
            s.trade_id,
            s.label,
            w,
            d.unit,
            s.reason.clone(),
        ));
        push_desecrated_variant(weights, meta, d, s, w);
    }
}

/// The `{desecrated}` Trade2 stat of a probe that can also roll as one, at the same weight.
fn push_desecrated_variant(weights: &mut Vec<WeightEntry>, meta: &SlotMeta, d: &ProbeDef, s: &RawScore, w: f64) {
    // Sceptres frequently roll `{desecrated} #% increased Spirit` in PoE2 1.0.
    if d.stat_key == "inc_spirit" && meta.archetype == SlotArchetype::Sceptre {
        weights.push(WeightEntry::new(
            "desecrated.stat_3984865854",
            "% Increased Spirit (Desecrated)",
            w,
            d.unit,
            s.reason.clone(),
        ));
    }
    // Rare Jewels frequently roll Preserved Cranium `{desecrated}` variants of explicit stats.
    if meta.archetype == SlotArchetype::Jewel && d.stat_key == "minion_dmg" {
        weights.push(WeightEntry::new(
            "desecrated.stat_1589917703",
            "Minion % Damage (Desecrated)",
            w,
            8.0,
            s.reason.clone(),
        ));
    }
    if meta.archetype == SlotArchetype::Jewel && d.stat_key == "minion_aoe" {
        weights.push(WeightEntry::new(
            "desecrated.stat_3811191316",
            "Minion Area of Effect (Desecrated)",
            w,
            6.0,
            s.reason.clone(),
        ));
    }
    if meta.archetype == SlotArchetype::Jewel && d.stat_key == "armour" {
        weights.push(WeightEntry::new(
            "desecrated.stat_2866361420",
            "% Increased Armour (Desecrated)",
            w,
            10.0,
            s.reason.clone(),
        ));
    }
    if meta.archetype == SlotArchetype::Jewel && d.stat_key == "companion_dmg" {
        weights.push(WeightEntry::new(
            "desecrated.stat_234296660",
            "Companion % Damage (Desecrated)",
            w,
            10.0,
            s.reason.clone(),
        ));
    }
}

/// The PoE2 Trade2 Weighted Sum search of a slot.
struct TradeSearch {
    query: Value,
    url: String,
    min_weight: f64,
    hard_filter_desc: Vec<String>,
}

impl TradeSearch {
    /// Build exact PoE2 Trade2 Weighted Sum query JSON.
    fn build(ctx: &WeightsCtx<'_>, meta: &SlotMeta, weights: &[WeightEntry], minion_min: Option<u32>) -> Self {
        let mut hard_filter_desc: Vec<String> = Vec::new();
        if let Some(mmin) = minion_min {
            hard_filter_desc.push(format!("+{mmin} to Level of all Minion Skills"));
        }
        let filters_obj = item_filters(ctx, meta, weights, &mut hard_filter_desc);

        // Put the `weight` group FIRST at index 0 so `sort.statgroup.0` works cleanly on GGG Trade2
        // (GGG Trade2 rejects `Unknown sort key: statgroup.1` when `and` precedes `weight`).
        let mut stats_groups: Vec<Value> = Vec::new();
        let weight_filters: Vec<Value> = weights
            .iter()
            .map(|w| json!({ "id": w.id, "value": { "weight": w.weight } }))
            .collect();
        let min_weight = min_weight_filter(ctx, meta);
        stats_groups.push(json!({
            "type": "weight",
            "value": { "min": min_weight },
            "filters": weight_filters,
        }));
        if let Some(mmin) = minion_min {
            stats_groups.push(json!({
                "type": "and",
                "filters": [{ "id": "explicit.stat_2162097452", "value": { "min": mmin } }],
            }));
        }

        let mut query_obj = serde_json::Map::new();
        query_obj.insert("status".into(), json!({ "option": "securable" }));
        if let Some(jt) = meta.trade_type {
            query_obj.insert("type".into(), json!(jt));
        }
        query_obj.insert("filters".into(), Value::Object(filters_obj));
        query_obj.insert("stats".into(), json!(stats_groups));
        let query = json!({
            "query": Value::Object(query_obj),
            "sort": { "statgroup.0": "desc" },
        });
        let url = trade_search_url(ctx.league, &query);
        TradeSearch { query, url, min_weight, hard_filter_desc }
    }
}

/// `query.filters` of a slot search; the ones worth telling the user go to `hard_filter_desc`.
fn item_filters(
    ctx: &WeightsCtx<'_>,
    meta: &SlotMeta,
    weights: &[WeightEntry],
    hard_filter_desc: &mut Vec<String>,
) -> serde_json::Map<String, Value> {
    let mut filters_obj = serde_json::Map::new();
    if meta.archetype == SlotArchetype::Jewel {
        // Trade2 rejects combining top-level `"type": "Sapphire"|"Ruby"|"Emerald"` with
        // `type_filters.filters.category = "jewel"` — only set `category` when `trade_type` is None.
        let type_filter_inner = if meta.trade_type.is_some() {
            json!({ "rarity": { "option": "nonunique" } })
        } else {
            json!({
                "category": { "option": meta.trade_category },
                "rarity": { "option": "nonunique" }
            })
        };
        filters_obj.insert("type_filters".into(), json!({ "filters": type_filter_inner }));
        hard_filter_desc.push(match meta.trade_type {
            Some(jt) => format!("Non-Unique {jt} Jewel"),
            None => "Non-Unique Jewel".into(),
        });
    } else if meta.is_squire {
        filters_obj.insert(
            "type_filters".into(),
            json!({ "filters": { "category": { "option": meta.trade_category }, "rarity": { "option": "nonunique" } } }),
        );
        hard_filter_desc.push("Non-Unique".into());
    } else {
        filters_obj.insert(
            "type_filters".into(),
            json!({ "filters": { "category": { "option": meta.trade_category } } }),
        );
    }
    let mut eq_filters = serde_json::Map::new();
    // Exclude 0% base-crit Quarterstaff traps (e.g. Dreaming Quarterstaff) whenever crit scales DPS.
    if meta.trade_category == "weapon.warstaff"
        && weights.iter().any(|w| w.id == "explicit.stat_2375316951" || w.id == "explicit.stat_2694482655")
    {
        eq_filters.insert("crit".into(), json!({ "min": 10.0 }));
        hard_filter_desc.push(">= 10% Base Crit (excludes 0% crit bases)".into());
    }
    if let Some(es_min) = min_es_filter(ctx, meta).filter(|&v| v > 0 && meta.archetype == SlotArchetype::Armour) {
        eq_filters.insert("es".into(), json!({ "min": es_min }));
        hard_filter_desc.push(format!(">= {es_min} ES (Q20 projected)"));
    }
    if let Some(s_min) = ctx.params.min_sockets.filter(|&v| v > 0) {
        eq_filters.insert("rune_sockets".into(), json!({ "min": s_min }));
        hard_filter_desc.push(format!(">= {s_min} Rune Sockets"));
    }
    if !eq_filters.is_empty() {
        filters_obj.insert("equipment_filters".into(), json!({ "filters": eq_filters }));
    }
    if ctx.flux_enabled && meta.has_resist_probes() {
        filters_obj.insert(
            "misc_filters".into(),
            json!({ "filters": { "corrupted": { "option": "false" } } }),
        );
        hard_filter_desc.push("Uncorrupted (Fluxable)".into());
    }
    if let Some(price) = price_filter(ctx) {
        filters_obj.insert("trade_filters".into(), price);
    }
    filters_obj
}

/// Minimum base Energy Shield: the request's, or a per-slot default on ES builds.
fn min_es_filter(ctx: &WeightsCtx<'_>, meta: &SlotMeta) -> Option<u32> {
    ctx.params.min_es.or_else(|| {
        if ctx.base.es > ctx.base.life * 0.8 && meta.archetype == SlotArchetype::Armour {
            match meta.pob_slot {
                "Helmet" => Some(300),
                "Gloves" => Some(160),
                "Body Armour" => Some(550),
                "Weapon 2" if meta.trade_category == "armour.focus" => Some(380),
                _ => None,
            }
        } else {
            None
        }
    })
}

/// Minimum weighted sum: the request's, or a per-slot default.
fn min_weight_filter(ctx: &WeightsCtx<'_>, meta: &SlotMeta) -> f64 {
    ctx.params.min_weight.unwrap_or(match meta.archetype {
        SlotArchetype::Sceptre => 200.0,
        SlotArchetype::Jewel => 25.0,
        SlotArchetype::Quiver
        | SlotArchetype::CasterWeapon
        | SlotArchetype::AttackWeapon
        | SlotArchetype::SquireWeapon => 100.0,
        SlotArchetype::SquireGloves => 40.0,
        SlotArchetype::SquireArmour => 120.0,
        _ => match meta.pob_slot {
            "Amulet" => 120.0,
            "Helmet" => 150.0,
            "Gloves" => 200.0,
            _ => 140.0,
        },
    })
}

/// `trade_filters` for a positive `max_price`. Relative currencies leave out `option`.
fn price_filter(ctx: &WeightsCtx<'_>) -> Option<Value> {
    let mp = ctx.params.max_price.filter(|&v| v > 0.0)?;
    let mp_val = if mp.fract().abs() < 1e-9 { json!(mp.round() as i64) } else { json!(mp) };
    let price = if is_relative_currency(ctx.currency) {
        json!({ "max": mp_val })
    } else {
        json!({ "max": mp_val, "option": ctx.currency })
    };
    Some(json!({ "filters": { "price": price } }))
}

fn trade_search_url(league: &str, query: &Value) -> String {
    let q_str = serde_json::to_string(query).unwrap_or_else(|_| "{}".into());
    format!(
        "https://www.pathofexile.com/trade2/search/poe2/{}?q={}",
        url_encode(league),
        url_encode(&q_str)
    )
}

/// `sum_to_beat`: weighted-sum score equivalent of the currently equipped item over a
/// zero-mod blank base in this slot (0.0 for empty slots or Jewel archetype). It has no
/// [`with_score_floors`]: those are per probe, so a listing with resistances the build does not
/// need yet can pass the bar a little early.
fn sum_to_beat(ctx: &WeightsCtx<'_>, target: &SlotTarget<'_>, scale: f64) -> f64 {
    let Some(item) = target.equipped.filter(|_| target.meta.archetype != SlotArchetype::Jewel) else {
        return 0.0;
    };
    let blank_base_name = if item.base_name.is_empty() { target.meta.fallback_base } else { &item.base_name };
    let blank_raw = format!("Rarity: NORMAL\n{blank_base_name}\nImplicits: 0\n");
    let edit = OverlayEdit::ReplaceItem { slot: target.meta.pob_slot.to_owned(), raw: blank_raw };
    let Ok(r) = overlay::whatif(&ctx.eng, ctx.snap, &[edit], &target.w_opts) else {
        return 0.0;
    };
    // Removing the item's mods loses what they give.
    let item_value = StatDeltas::default().minus(target.deltas(ctx, &r));
    round_clean(target.score(ctx, &item_value).total.max(0.0) * scale)
}

/// `linearity_check`: test top positive single-mod probes in synthetic pairs to measure
/// the largest nonlinearity gap (%) between additive weighted sum and exact engine eval.
fn linearity_check(
    ctx: &WeightsCtx<'_>,
    target: &SlotTarget<'_>,
    mut totals: Vec<(&'static str, &'static str, f64)>,
    token: &CancelToken,
) -> Result<Value, ErrorObject> {
    totals.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(b.0)));
    totals.truncate(3);
    let mut lin_pairs: Vec<Value> = Vec::new();
    let mut largest_gap_pct = 0.0_f64;
    for (i, &(ka, la, sa)) in totals.iter().enumerate() {
        for &(kb, lb, sb) in &totals[i + 1..] {
            token.check("weights")?;
            let Ok(r) = overlay::whatif(&ctx.eng, ctx.snap, &target.edits_with(&[la, lb]), &target.w_opts) else {
                continue;
            };
            let actual = target.score(ctx, &target.deltas(ctx, &r)).total;
            let predicted = sa + sb;
            let denom = actual.abs().max(predicted.abs()).max(1e-6);
            let gap_pct = (((actual - predicted).abs() / denom) * 100.0 * 100.0).round() / 100.0;
            if gap_pct > largest_gap_pct {
                largest_gap_pct = gap_pct;
            }
            lin_pairs.push(json!({
                "a": ka,
                "b": kb,
                "predicted": (predicted * 100.0).round() / 100.0,
                "actual": (actual * 100.0).round() / 100.0,
                "gap_pct": gap_pct,
            }));
        }
    }
    Ok(json!({
        "largest_gap_pct": largest_gap_pct,
        "probes_tested": lin_pairs.len(),
        "linear": largest_gap_pct <= 15.0,
        "pairs": lin_pairs,
    }))
}

/// `other_bases`: for martial weapon slots (`AttackWeapon` / `SquireWeapon`), compute
/// additive weighted-sum base offsets so one category-wide Trade2 query compares all
/// weapon bases accurately.
fn other_bases(
    ctx: &WeightsCtx<'_>,
    target: &SlotTarget<'_>,
    scale: f64,
    token: &CancelToken,
) -> Result<Option<Vec<Value>>, ErrorObject> {
    if !matches!(target.meta.archetype, SlotArchetype::AttackWeapon | SlotArchetype::SquireWeapon) {
        return Ok(None);
    }
    let ref_base_name = target
        .equipped
        .map(|it| it.base_name.as_str())
        .filter(|b| !b.is_empty() && ctx.game.base(b).is_some())
        .unwrap_or(target.meta.fallback_base);
    let Some(ref_base) = ctx.game.base(ref_base_name) else {
        return Ok(None);
    };
    let mut rows: Vec<(f64, Value)> = Vec::new();
    for alt in alternative_weapon_bases(ctx, ref_base_name, &ref_base.item_type) {
        token.check("weights")?;
        let alt_raw = if let Some(it) = target.equipped {
            let mut swapped = it.clone();
            swapped.raw = None;
            swapped.base_name = alt.name.clone();
            pob2_model::itemtext::build(&swapped)
        } else {
            format!("Rarity: RARE\nWeight Probe\n{}\nImplicits: 0\n", alt.name)
        };
        let edit = OverlayEdit::ReplaceItem { slot: target.meta.pob_slot.to_owned(), raw: alt_raw };
        let Ok(r) = overlay::whatif(&ctx.eng, ctx.snap, &[edit], &target.w_opts) else {
            continue;
        };
        let score = target.score(ctx, &target.deltas(ctx, &r));
        let add_to_sum = (score.total * scale * 10.0).round() / 10.0;
        let w_info = alt.weapon.as_ref();
        rows.push((
            add_to_sum,
            json!({
                "base": alt.name,
                "add_to_sum": add_to_sum,
                "dps_pct": (score.dps_pct * 100.0).round() / 100.0,
                "ehp_pct": (score.ehp_pct * 100.0).round() / 100.0,
                "crit_chance": w_info.map(|w| w.crit_chance_base),
                "attack_rate": w_info.map(|w| w.attack_rate_base),
            }),
        ));
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(Some(rows.into_iter().map(|(_, v)| v).collect()))
}

/// Up to 16 other visible weapon bases of `item_type`: highest level first, then physical DPS.
fn alternative_weapon_bases<'a>(
    ctx: &WeightsCtx<'a>,
    ref_base_name: &str,
    item_type: &str,
) -> Vec<&'a pob2_calc::constants::BaseInfo> {
    let hidden_bases: std::collections::BTreeSet<&str> = ctx
        .pack
        .items()
        .bases
        .iter()
        .filter(|b| b.hidden)
        .map(|b| ctx.pack.str(b.name))
        .collect();
    let mut candidates: Vec<&pob2_calc::constants::BaseInfo> = ctx
        .game
        .bases
        .values()
        .map(|b| b.as_ref())
        .filter(|b| {
            !hidden_bases.contains(b.name.as_str())
                && b.item_type == item_type
                && b.name != ref_base_name
                && b.weapon.is_some()
        })
        .collect();
    let base_dps_est = |b: &pob2_calc::constants::BaseInfo| -> f64 {
        b.weapon
            .as_ref()
            .map(|w| {
                let lo = w.damage.get("PhysicalMin").copied().unwrap_or(0.0);
                let hi = w.damage.get("PhysicalMax").copied().unwrap_or(0.0);
                (lo + hi) * 0.5 * w.attack_rate_base
            })
            .unwrap_or(0.0)
    };
    candidates.sort_by(|a, b| {
        let la = a.req_level.unwrap_or(0.0);
        let lb = b.req_level.unwrap_or(0.0);
        lb.total_cmp(&la)
            .then(base_dps_est(b).total_cmp(&base_dps_est(a)))
            .then(a.name.cmp(&b.name))
    });
    candidates.truncate(16);
    candidates
}

/// Strip leading PoB `{variant:...}`, `{tags:...}`, `{range:...}` tags from a Unique mod line.
fn strip_pob_line_prefixes(line: &str) -> (&str, bool) {
    let mut s = line.trim();
    let mut has_variant = false;
    while s.starts_with('{') {
        let Some(end) = s.find('}') else { break };
        let tag = &s[1..end];
        if tag.starts_with("variant:") {
            has_variant = true;
        }
        s = s[end + 1..].trim_start();
    }
    (s, has_variant)
}

/// Resolve every `(lo-hi)` range in `line` at `roll` (`0.0` = min, `0.5` = mid, `1.0` = max).
/// Returns `(resolved_line, had_range, first_span)`.
fn resolve_range_at(line: &str, roll: f64) -> (String, bool, f64) {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut had_range = false;
    let mut first_span = 0.0_f64;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some(rel_end) = line[i + 1..].find(')') {
                let inner = &line[i + 1..i + 1 + rel_end];
                if let Some((a_s, b_s)) = inner.split_once('-') {
                    if let (Ok(a), Ok(b)) = (a_s.trim().parse::<f64>(), b_s.trim().parse::<f64>()) {
                        let v = a + (b - a) * roll.clamp(0.0, 1.0);
                        let is_int = a.fract().abs() < 1e-9 && b.fract().abs() < 1e-9;
                        if is_int {
                            out.push_str(&format!("{}", v.round() as i64));
                        } else {
                            out.push_str(&format!("{:.2}", v));
                        }
                        if !had_range {
                            first_span = (b - a).abs();
                        }
                        had_range = true;
                        i += rel_end + 2;
                        continue;
                    }
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, had_range, first_span)
}

/// Natural equipment slot for a Unique base item type.
fn natural_slot_for_base(game: &pob2_calc::GameData, base_name: &str) -> (&'static str, bool) {
    let Some(base) = game.base(base_name) else {
        return ("Jewel", true);
    };
    let t = base.item_type.as_str();
    match t {
        "Jewel" => ("Jewel", true),
        "Amulet" => ("Amulet", false),
        "Ring" => ("Ring 1", false),
        "Belt" => ("Belt", false),
        "Helmet" => ("Helmet", false),
        "Body Armour" => ("Body Armour", false),
        "Gloves" => ("Gloves", false),
        "Boots" => ("Boots", false),
        "Focus" | "Quiver" | "Shield" | "Tower Shield" | "Crest Shield" | "Targe" | "Buckler" => {
            ("Weapon 2", false)
        }
        _ => ("Weapon 1", false),
    }
}

/// A Unique as the pack describes it.
struct UniqueItem {
    name: String,
    base: String,
    lines: Vec<String>,
    /// Client `Mods.datc64` + `.csd` evidence when a Divine Orb rerolls a discrete
    /// identity-selecting stat (`lo < hi`) on this Unique (e.g. Mageblood Legacies,
    /// Pale Sovereign's Demand Affinities, Controlled Metamorphosis ring radius, Timeless Jewels).
    divine_rerolls_mod_identity: Vec<String>,
}

/// Find a Unique by exact name, else by a part of its name.
fn find_unique(pack: &pob2_data::Pack, unique_query: &str) -> Result<UniqueItem, ErrorObject> {
    let q_low = unique_query.trim().to_ascii_lowercase();
    let found_pack = pack
        .items()
        .uniques
        .iter()
        .find(|u| pack.str(u.name).eq_ignore_ascii_case(unique_query.trim()))
        .or_else(|| {
            pack.items()
                .uniques
                .iter()
                .find(|u| pack.str(u.name).to_ascii_lowercase().contains(&q_low))
        });

    if let Some(u) = found_pack {
        let divine_rerolls_mod_identity: Vec<String> = u
            .meta
            .iter()
            .filter(|&&(k, _)| pack.str(k) == "DivineRerollsModIdentity")
            .map(|&(_, v)| pack.str(v).to_owned())
            .collect();
        Ok(UniqueItem {
            name: pack.str(u.name).to_owned(),
            base: pack.str(u.base).to_owned(),
            lines: u.lines.iter().map(|&s| pack.str(s).to_owned()).collect(),
            divine_rerolls_mod_identity,
        })
    } else {
        Err(ErrorObject::not_found(format!(
            "no unique item matching {unique_query:?} found in pack"
        )))
    }
}

/// A Unique's lines partitioned into range-variable, variant-choice, and fixed lines.
/// Indices point into `mid`, which holds every line at its middle roll.
struct UniqueLines {
    /// `(index, line, span)` of lines with a roll range.
    ranges: Vec<(usize, String, f64)>,
    /// `(index, line)` of lines that belong to one `{variant:...}`.
    variants: Vec<(usize, String)>,
    fixed: Vec<String>,
    mid: Vec<String>,
}

impl UniqueLines {
    fn partition(raw_lines: &[String]) -> Self {
        let mut out = UniqueLines {
            ranges: Vec::new(),
            variants: Vec::new(),
            fixed: Vec::new(),
            mid: Vec::with_capacity(raw_lines.len()),
        };
        for (idx, raw) in raw_lines.iter().enumerate() {
            let (clean, has_variant) = strip_pob_line_prefixes(raw);
            let (mid, has_range, span) = resolve_range_at(clean, 0.5);
            out.mid.push(mid);
            if has_variant {
                out.variants.push((idx, clean.to_owned()));
            } else if has_range && span > 0.0 {
                out.ranges.push((idx, clean.to_owned(), span));
            } else if !clean.is_empty() {
                out.fixed.push(clean.to_owned());
            }
        }
        out
    }
}

/// Evaluates single lines of one Unique against the build.
struct UniqueProbe<'a> {
    ctx: &'a WeightsCtx<'a>,
    item: &'a UniqueItem,
    lines: &'a UniqueLines,
    slot_name: &'static str,
    is_jewel: bool,
    w_opts: WhatifOptions,
    base_dps: f64,
    base_ehp: f64,
}

impl UniqueProbe<'_> {
    /// The item with every rolled line at mid roll and `override_line` at `override_idx`.
    /// Other variants' lines are left out.
    fn item_text(&self, override_idx: usize, override_line: &str) -> String {
        let mut s = format!("Rarity: UNIQUE\n{}\n{}\nImplicits: 0\n", self.item.name, self.item.base);
        for (i, line) in self.lines.mid.iter().enumerate() {
            if self.lines.variants.iter().any(|(vi, _)| *vi == i) && i != override_idx {
                continue;
            }
            if i == override_idx {
                s.push_str(override_line);
            } else {
                s.push_str(line);
            }
            s.push('\n');
        }
        s
    }

    /// Change of the build's stats with `line` in place of the item's line `idx` (jewels: with
    /// `line` added as a global mod). `None` when the overlay rejects it.
    fn eval(&self, idx: usize, line: &str) -> Option<StatDeltas> {
        let edit = if self.is_jewel {
            OverlayEdit::AddCustomMod { line: line.to_owned() }
        } else {
            self.wear(self.item_text(idx, line))
        };
        self.whatif(edit)
    }

    /// The same without any variant line: what a variant line is measured against. A jewel's line
    /// is added to the build as it is.
    fn without_variant(&self) -> Option<StatDeltas> {
        if self.is_jewel { Some(StatDeltas::default()) } else { self.whatif(self.wear(self.item_text(usize::MAX, ""))) }
    }

    fn wear(&self, raw: String) -> OverlayEdit {
        OverlayEdit::ReplaceItem { slot: self.slot_name.to_owned(), raw }
    }

    fn whatif(&self, edit: OverlayEdit) -> Option<StatDeltas> {
        let res = overlay::whatif(&self.ctx.eng, self.ctx.snap, &[edit], &self.w_opts).ok()?;
        Some(StatDeltas::read(self.ctx, &res))
    }

    fn score(&self, delta: &StatDeltas) -> SlotScore {
        self.ctx.score(self.base_dps, self.base_ehp, delta)
    }

    /// Perturb each range-variable line between roll=0 (min) and roll=1 (max).
    fn push_range_rows(&self, rows: &mut Vec<(f64, Value)>, token: &CancelToken) -> Result<(), ErrorObject> {
        for (idx, clean, span) in &self.lines.ranges {
            token.check("weights")?;
            let (line_min, _, _) = resolve_range_at(clean, 0.0);
            let (line_max, _, _) = resolve_range_at(clean, 1.0);
            let (Some(at_min), Some(at_max)) = (self.eval(*idx, &line_min), self.eval(*idx, &line_max)) else {
                continue;
            };
            let spread = self.score(&at_max.minus(at_min));
            let per_unit = if *span > 0.0 { spread.total / *span } else { spread.total };
            rows.push((
                spread.total.abs(),
                json!({
                    "kind": "roll_range",
                    "line": clean,
                    "roll_0": line_min,
                    "roll_1": line_max,
                    "span": span,
                    "dps_spread_pct": (spread.dps_pct * 100.0).round() / 100.0,
                    "ehp_spread_pct": (spread.ehp_pct * 100.0).round() / 100.0,
                    "score_spread": (spread.total * 100.0).round() / 100.0,
                    "per_unit_weight": round_clean(per_unit.abs() * 10.0),
                }),
            ));
        }
        Ok(())
    }

    /// Evaluate variant-choice lines (Unique Jewels like Heart of the Well, Against the Darkness,
    /// Megalomaniac, Pale Sovereign's Demand) by what each adds to the item without any of them.
    fn push_variant_rows(&self, rows: &mut Vec<(f64, Value)>, token: &CancelToken) -> Result<(), ErrorObject> {
        if self.lines.variants.is_empty() {
            return Ok(());
        }
        let Some(without) = self.without_variant() else { return Ok(()) };
        for (idx, clean) in &self.lines.variants {
            token.check("weights")?;
            let (line_max, _, _) = resolve_range_at(clean, 1.0);
            let Some(at_max) = self.eval(*idx, &line_max) else {
                continue;
            };
            let gain = self.score(&at_max.minus(without));
            rows.push((
                gain.total.abs(),
                json!({
                    "kind": "variant",
                    "line": clean,
                    "roll_1": line_max,
                    "dps_spread_pct": (gain.dps_pct * 100.0).round() / 100.0,
                    "ehp_spread_pct": (gain.ehp_pct * 100.0).round() / 100.0,
                    "score_spread": (gain.total * 100.0).round() / 100.0,
                    "weight": round_clean(gain.total.max(0.0) * 10.0),
                }),
            ));
        }
        Ok(())
    }
}

/// `--unique <Name>` mode: perturbs only variable/rollable lines between `roll=0` and `roll=1`
/// (and evaluates selectable variant lines for Unique Jewels such as `Pale Sovereign's Demand`,
/// `Heart of the Well`, `Against the Darkness`, and `Megalomaniac`) to emit a build-specific
/// Unique roll-spread weighted Trade2 URL.
fn compute_unique_weights(
    ctx: &WeightsCtx<'_>,
    unique_query: &str,
    token: &CancelToken,
) -> Result<Value, ErrorObject> {
    let item = find_unique(ctx.pack, unique_query)?;
    let (slot_name, is_jewel) = natural_slot_for_base(ctx.game, &item.base);
    let lines = UniqueLines::partition(&item.lines);
    let probe = UniqueProbe {
        ctx,
        item: &item,
        lines: &lines,
        slot_name,
        is_jewel,
        w_opts: WhatifOptions {
            stats: vec![
                ctx.dps_stat.to_owned(),
                "TotalEHP".to_owned(),
                "Life".to_owned(),
                "EnergyShield".to_owned(),
                "Mana".to_owned(),
                "Spirit".to_owned(),
            ],
            fulldps: ctx.use_fulldps,
            ..Default::default()
        },
        base_dps: ctx.snapshot_dps(),
        base_ehp: ctx.snapshot_ehp(),
    };
    let mut variable_rows: Vec<(f64, Value)> = Vec::new();
    probe.push_range_rows(&mut variable_rows, token)?;
    probe.push_variant_rows(&mut variable_rows, token)?;
    variable_rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let variable_out: Vec<Value> = variable_rows.into_iter().map(|(_, v)| v).collect();

    // Build build-specific Unique Trade2 URL (filtered by exact Unique `name` + `rarity: unique`).
    let mut filters_obj = serde_json::Map::new();
    filters_obj.insert(
        "type_filters".into(),
        json!({ "filters": { "rarity": { "option": "unique" } } }),
    );
    if let Some(price) = price_filter(ctx) {
        filters_obj.insert("trade_filters".into(), price);
    }
    let trade_query = json!({
        "query": {
            "status": { "option": "securable" },
            "name": item.name,
            "filters": Value::Object(filters_obj),
        },
        "sort": { "price": "asc" },
    });
    let trade_url = trade_search_url(ctx.league, &trade_query);

    let divine_rerolls_identity = !item.divine_rerolls_mod_identity.is_empty();
    let divine_warning = divine_rerolls_identity.then(|| {
        format!(
            "Divine Orb rerolls discrete identity-selecting modifier stats on {} ({}) — do NOT Divine to chase numeric rolls; buy the desired roll naturally.",
            item.name,
            item.divine_rerolls_mod_identity.join(", "),
        )
    });

    Ok(json!({
        "schema": SCHEMA,
        "pack_hash": ctx.pack_hash,
        "unique": item.name,
        "base": item.base,
        "slot": slot_name,
        "is_jewel": is_jewel,
        "league": ctx.league,
        "mode": ctx.mode,
        "dps_metric": ctx.dps_stat,
        "divine_rerolls_mod_identity": divine_rerolls_identity,
        "divine_reroll_sources": item.divine_rerolls_mod_identity,
        "divine_warning": divine_warning,
        "estimates": estimate::in_uniques(ctx.traits.uses_squire),
        "variable_lines": variable_out,
        "fixed_lines": lines.fixed,
        "trade_query": trade_query,
        "trade_url": trade_url,
    }))
}

impl Engine {

    /// Evaluate the removal DPS% and EHP% impact of every equipped gear & jewel slot using the
    /// cached [`BaseSnapshot`] overlay (single source of truth for CLI, SDK, and UI).
    pub fn trade_slot_impacts(
        &self,
        params: &TradeSlotImpactsParams,
        token: &CancelToken,
    ) -> Result<Value, ErrorObject> {
        let b: BuildRef = self.target(params.build.as_deref(), &Target::default())?;
        let sp = SummaryParams {
            build: params.build.clone(),
            main: params.main.clone(),
            preset: params.preset.clone(),
            config: params.config.clone(),
            weapon_set: params.weapon_set,
            fulldps: params.fulldps_groups.clone(),
            ..Default::default()
        };
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(pob2_calc::FullDpsSelection::Saved);

        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = &c.parser;
        let opts = pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: params.weapon_set,
                overrides,
                ..Default::default()
            },
            main_socket_group: Some(main),
            main_active_skill: None,
        };
        let snap = pob2_calc::snapshot::BaseSnapshot::build(
            &self.pack, &c.game, parser, &td, &cat, &b.doc, &opts, sel,
        );
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser, tree: &td, cat: &cat };

        let use_fulldps = snap
            .fulldps
            .as_ref()
            .is_some_and(|f| !f.skills.is_empty() && f.result.full_dps > 0.0);
        let dps_stat = if use_fulldps { "FullDPS" } else { "AllDPS" };
        let base_dps = snap_pick_dps(&snap);
        let base_ehp = snap.base_eval.output("TotalEHP").unwrap_or(0.0);

        let mut candidate_slots: Vec<String> = vec![
            "Weapon 1".into(),
            "Weapon 2".into(),
            "Helmet".into(),
            "Body Armour".into(),
            "Gloves".into(),
            "Boots".into(),
            "Amulet".into(),
            "Ring 1".into(),
            "Ring 2".into(),
            "Belt".into(),
        ];
        let mut jewel_slots: Vec<String> = b
            .doc
            .active_item_set()
            .map(|s| {
                s.slots
                    .iter()
                    .filter(|sl| sl.name.starts_with("Jewel ") && sl.item_id != 0)
                    .map(|sl| sl.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        jewel_slots.sort();
        candidate_slots.extend(jewel_slots);

        let w_opts = WhatifOptions {
            stats: vec![dps_stat.to_owned(), "TotalEHP".to_owned()],
            fulldps: use_fulldps,
            ..Default::default()
        };

        struct SlotImpactRow {
            slot: String,
            item_id: u32,
            item_name: String,
            base_name: String,
            rarity: String,
            is_jewel: bool,
            dps_pct: f64,
            ehp_pct: f64,
        }
        let mut rows: Vec<SlotImpactRow> = Vec::new();
        for slot in &candidate_slots {
            if token.is_cancelled() {
                return Err(ErrorObject::cancelled("trade_slot_impacts cancelled", Vec::new()));
            }
            let Some(it) = b
                .doc
                .active_item_set()
                .and_then(|s| s.slot(slot))
                .and_then(|iid| b.doc.items.get(&iid))
            else {
                continue;
            };
            let blank_base = if !it.base_name.is_empty() {
                it.base_name.as_str()
            } else if slot.starts_with("Jewel ") {
                "Sapphire"
            } else {
                "Gold Ring"
            };
            let blank_raw = format!("Rarity: NORMAL\n{blank_base}\nImplicits: 0\n");
            let (dps_pct, ehp_pct) = match overlay::whatif(
                &eng,
                &snap,
                &[OverlayEdit::ReplaceItem { slot: slot.clone(), raw: blank_raw }],
                &w_opts,
            ) {
                Ok(w) => (
                    w.pct.get(dps_stat).copied().flatten().unwrap_or(0.0),
                    w.pct.get("TotalEHP").copied().flatten().unwrap_or(0.0),
                ),
                Err(_) => (0.0, 0.0),
            };
            rows.push(SlotImpactRow {
                slot: slot.clone(),
                item_id: it.id,
                item_name: trade_item_display_name(it),
                base_name: it.base_name.clone(),
                rarity: it.rarity.as_str().to_string(),
                is_jewel: slot.starts_with("Jewel "),
                dps_pct,
                ehp_pct,
            });
        }

        let weakest_slot: Option<String> = rows
            .iter()
            .filter(|r| !r.is_jewel)
            .min_by(|a, b| {
                (a.dps_pct.abs() + a.ehp_pct.abs())
                    .partial_cmp(&(b.dps_pct.abs() + b.ehp_pct.abs()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|r| r.slot.clone());

        let slots_json: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                json!({
                    "slot": r.slot,
                    "itemId": r.item_id,
                    "itemName": r.item_name,
                    "baseName": r.base_name,
                    "rarity": r.rarity,
                    "isJewel": r.is_jewel,
                    "damageDeltaPct": r.dps_pct,
                    "ehpDeltaPct": r.ehp_pct,
                    "weakest": weakest_slot.as_deref() == Some(r.slot.as_str()),
                })
            })
            .collect();

        Ok(json!({
            "schema": SCHEMA,
            "pack_hash": self.pack.pack_hash(),
            "baseDps": base_dps,
            "baseEhp": base_ehp,
            "slots": slots_json,
        }))
    }

    /// Score every modifier the slot's base can roll by its exact DPS% / EHP% gain when added.
    pub fn trade_slot_affixes(
        &self,
        params: &TradeSlotAffixesParams,
        token: &CancelToken,
    ) -> Result<Value, ErrorObject> {
        let slot = params.slot.as_deref().unwrap_or("Ring 1");
        let mode = params.mode.as_deref().unwrap_or("balanced");
        let upgrades_only = params.upgrades_only.unwrap_or(true);

        let b: BuildRef = self.target(params.build.as_deref(), &Target::default())?;
        let sp = SummaryParams {
            build: params.build.clone(),
            main: params.main.clone(),
            preset: params.preset.clone(),
            config: params.config.clone(),
            weapon_set: params.weapon_set,
            fulldps: params.fulldps_groups.clone(),
            ..Default::default()
        };
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(pob2_calc::FullDpsSelection::Saved);

        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = &c.parser;
        let opts = pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: params.weapon_set,
                overrides,
                ..Default::default()
            },
            main_socket_group: Some(main),
            main_active_skill: None,
        };
        let snap = pob2_calc::snapshot::BaseSnapshot::build(
            &self.pack, &c.game, parser, &td, &cat, &b.doc, &opts, sel,
        );
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser, tree: &td, cat: &cat };

        let use_fulldps = snap
            .fulldps
            .as_ref()
            .is_some_and(|f| !f.skills.is_empty() && f.result.full_dps > 0.0);
        let dps_stat = if use_fulldps { "FullDPS" } else { "AllDPS" };

        let item_opt = b
            .doc
            .active_item_set()
            .and_then(|s| s.slot(slot))
            .and_then(|iid| b.doc.items.get(&iid))
            .cloned();

        let (item_id, item_name, base_name, rarity, is_unique, current_mods, base_raw) =
            if let Some(ref it) = item_opt {
                let mut clean = it.clone();
                clean.raw = None;
                let raw = pob2_model::itemtext::build(&clean);
                let mods: Vec<Value> = it
                    .mods
                    .iter()
                    .map(|m| json!({ "text": m.text, "checked": false }))
                    .collect();
                let is_uniq = matches!(it.rarity, pob2_model::Rarity::Unique | pob2_model::Rarity::Relic);
                (
                    Some(it.id),
                    trade_item_display_name(it),
                    it.base_name.clone(),
                    it.rarity.as_str().to_string(),
                    is_uniq,
                    mods,
                    raw,
                )
            } else {
                let fallback_base = fallback_base_for_slot(slot);
                let raw = format!("Rarity: RARE\nUpgrade Target\n{fallback_base}\nImplicits: 0\n");
                (None, format!("Empty {slot}"), fallback_base.to_string(), "RARE".to_string(), false, Vec::new(), raw)
            };

        let pool = trade_affix_pool(&self.pack, &base_name, b.doc.character.level);
        let w_opts = WhatifOptions {
            stats: vec![dps_stat.to_owned(), "TotalEHP".to_owned()],
            fulldps: use_fulldps,
            ..Default::default()
        };

        // When the target slot is empty, subtract the zero-mod fallback base's delta so
        // candidate affixes are not credited with phantom ES/EHP from `fallback_base_for_slot`.
        let (base_dmg_pct, base_ehp_pct) = if item_id.is_none() {
            overlay::whatif(
                &eng,
                &snap,
                &[OverlayEdit::ReplaceItem { slot: slot.to_string(), raw: base_raw.clone() }],
                &w_opts,
            )
            .ok()
            .map(|w| (
                w.pct.get(dps_stat).copied().flatten().unwrap_or(0.0),
                w.pct.get("TotalEHP").copied().flatten().unwrap_or(0.0),
            ))
            .unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };

        let mut scored: Vec<(f64, String, f64, f64)> = Vec::new();
        for line in pool {
            if token.is_cancelled() {
                return Err(ErrorObject::cancelled("trade_slot_affixes cancelled", Vec::new()));
            }
            let with_mod = format!("{}\n{}\n", base_raw.trim_end(), line);
            let Ok(w) = overlay::whatif(
                &eng,
                &snap,
                &[OverlayEdit::ReplaceItem { slot: slot.to_string(), raw: with_mod }],
                &w_opts,
            ) else {
                continue;
            };
            let dmg_pct = w.pct.get(dps_stat).copied().flatten().unwrap_or(0.0) - base_dmg_pct;
            let ehp_pct = w.pct.get("TotalEHP").copied().flatten().unwrap_or(0.0) - base_ehp_pct;
            if upgrades_only && dmg_pct <= 0.05 && ehp_pct <= 0.05 {
                continue;
            }
            let score = match mode {
                "damage" => dmg_pct,
                "survival" => ehp_pct,
                _ => dmg_pct + ehp_pct,
            };
            scored.push((score, line, dmg_pct, ehp_pct));
        }

        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });

        let modifiers: Vec<Value> = scored
            .into_iter()
            .enumerate()
            .map(|(i, (score, text, dmg_pct, ehp_pct))| {
                json!({
                    "text": text,
                    "damagePct": dmg_pct,
                    "ehpPct": ehp_pct,
                    "score": score,
                    "checked": i < 6 && score > 0.0,
                })
            })
            .collect();

        Ok(json!({
            "schema": SCHEMA,
            "pack_hash": self.pack.pack_hash(),
            "slot": slot,
            "itemId": item_id,
            "itemName": item_name,
            "baseName": base_name,
            "rarity": rarity,
            "isUnique": is_unique,
            "currentMods": current_mods,
            "modifiers": modifiers,
        }))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TradeSlotImpactsParams {
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub main: Option<Value>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
    #[serde(default, alias = "fulldps")]
    pub fulldps_groups: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TradeSlotAffixesParams {
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, alias = "upgradesOnly")]
    pub upgrades_only: Option<bool>,
    #[serde(default)]
    pub main: Option<Value>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
    #[serde(default, alias = "fulldps")]
    pub fulldps_groups: Option<Value>,
}

/// Build a canonical PoE2 1.0 Trade2 category-fallback payload when a slot cannot be weighted
/// (e.g. a Jewel socket or empty build), sharing the canonical `DEFAULT_FLUX_*` constants.
#[allow(clippy::too_many_arguments)]
pub fn fallback_trade_link(
    slot: &str,
    category: &str,
    league: &str,
    mode: &str,
    max_price: Option<f64>,
    currency: &str,
    flux: bool,
    item_name: &str,
    error: Option<String>,
) -> Value {
    let mut filters = json!({
        "type_filters": { "filters": { "category": { "option": category } } },
    });
    if flux {
        filters["misc_filters"] = json!({ "filters": { "corrupted": { "option": "false" } } });
    }
    if let Some(mp) = max_price.filter(|v| *v > 0.0) {
        let price_filter = if is_relative_currency(currency) {
            json!({ "max": mp })
        } else {
            json!({ "max": mp, "option": currency })
        };
        filters["trade_filters"] = json!({ "filters": { "price": price_filter } });
    }
    let query = json!({
        "query": {
            "status": { "option": "securable" },
            "filters": filters,
        }
    });
    let q_str = serde_json::to_string(&query).unwrap_or_else(|_| "{}".into());
    let url = format!(
        "https://www.pathofexile.com/trade2/search/poe2/{}?q={}",
        url_encode(league),
        url_encode(&q_str)
    );
    json!({
        "tradeUrl": url,
        "itemName": item_name,
        "slot": slot,
        "category": category,
        "realm": "poe2",
        "league": league,
        "mode": mode,
        "maxPrice": max_price.unwrap_or(0.0),
        "currency": currency,
        "weighted": false,
        "error": error,
        "fluxEnabled": false,
        "fluxPricesC": {
            "blazing": DEFAULT_FLUX_BLAZING_C,
            "crackling": DEFAULT_FLUX_CRACKLING_C,
            "chilling": DEFAULT_FLUX_CHILLING_C,
            "void": DEFAULT_FLUX_VOID_C,
        },
        "hardFilters": [],
        "minWeight": 0.0,
        "weights": [],
    })
}

fn snap_pick_dps(snap: &pob2_calc::snapshot::BaseSnapshot) -> f64 {
    if let Some(f) = snap.fulldps.as_ref() {
        if !f.skills.is_empty() && f.result.full_dps > 0.0 {
            return f.result.full_dps;
        }
    }
    let player_dps = snap
        .base_eval
        .output("CombinedDPS")
        .or_else(|| snap.base_eval.output("TotalDPS"))
        .unwrap_or(0.0);
    let minion_dps = snap
        .base_eval
        .minion
        .as_ref()
        .and_then(|m| m.output.get("CombinedDPS").or_else(|| m.output.get("TotalDPS")))
        .unwrap_or(0.0);
    player_dps.max(minion_dps)
}

fn trade_item_display_name(item: &pob2_model::Item) -> String {
    match item.title.as_deref() {
        Some(t) if !t.is_empty() && t != item.base_name => format!("{t}, {}", item.base_name),
        _ if !item.base_name.is_empty() => item.base_name.clone(),
        _ => "Item".to_string(),
    }
}

fn fallback_base_for_slot(slot: &str) -> &'static str {
    if slot.starts_with("Jewel ") {
        "Sapphire"
    } else if slot.contains("Amulet") {
        "Gold Amulet"
    } else if slot.contains("Belt") {
        "Heavy Belt"
    } else if slot.contains("Boots") {
        "Lattice Sandals"
    } else if slot.contains("Gloves") {
        "Sirenscale Gloves"
    } else if slot.contains("Helmet") {
        "Ancestral Tiara"
    } else if slot.contains("Body") {
        "Runeforged Sacrificial Regalia"
    } else if slot.contains("Weapon 1") {
        "Omen Sceptre"
    } else if slot.contains("Weapon 2") {
        "Tasalian Focus"
    } else {
        "Gold Ring"
    }
}

/// Every modifier a rare `base_name` can roll that a level `char_level` character could wear, one
/// line set per stat: its best such tier at a middle roll. All of it comes from the pack.
fn trade_affix_pool(pack: &pob2_data::Pack, base_name: &str, char_level: u32) -> Vec<String> {
    let Some(base) = pack.base(base_name) else { return Vec::new() };
    let tags: std::collections::BTreeSet<String> =
        base.tags.iter().map(|&t| pack.str(t).to_ascii_lowercase()).collect();
    let pool = if pack.str(base.item_type) == "Jewel" { "Jewel" } else { "Item" };
    let mut best: BTreeMap<(String, String), (f64, String)> = BTreeMap::new();
    for a in &pack.items().affixes {
        let level = a.level.unwrap_or(1.0);
        // An item needs a character level of 80% of its highest modifier level.
        if pack.str(a.pool) != pool
            || !matches!(pack.opt_str(a.kind), Some("Prefix" | "Suffix"))
            || (level * 0.8).floor() > f64::from(char_level)
            || !pack.affix_rolls_on(a, &tags)
        {
            continue;
        }
        let text = a.lines.iter().map(|&l| pack.str(l)).collect::<Vec<_>>().join("\n");
        let shape: String = text.chars().filter(|c| !c.is_ascii_digit() && !"()-.".contains(*c)).collect();
        let group = pack.opt_str(a.group).unwrap_or_default().to_string();
        let entry = best.entry((group, shape)).or_insert((f64::MIN, String::new()));
        if level > entry.0 {
            *entry = (level, pob2_calc::item::resolve_rolls(&text, 0.5));
        }
    }
    let mut lines: Vec<String> = best.into_values().map(|(_, text)| text).collect();
    lines.sort();
    lines.dedup();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_common_slot_aliases() {
        assert_eq!(resolve_slot("amulet").unwrap().trade_category, "accessory.amulet");
        assert_eq!(resolve_slot("helm").unwrap().pob_slot, "Helmet");
        assert_eq!(resolve_slot("gloves").unwrap().trade_category, "armour.gloves");
        assert_eq!(resolve_slot("chest").unwrap().pob_slot, "Body Armour");
        assert_eq!(resolve_slot("focus").unwrap().trade_category, "armour.focus");
        assert_eq!(resolve_slot("sceptre").unwrap().archetype, SlotArchetype::Sceptre);
        assert!(resolve_slot("weapon").unwrap().is_generic_weapon);
        assert!(resolve_slot("nonexistent_slot").is_err());
    }

    #[test]
    fn url_encodes_league_and_json_safely() {
        assert_eq!(url_encode("Conquerors of Wraeclast"), "Conquerors%20of%20Wraeclast");
        assert_eq!(url_encode("{\"a\":1}"), "%7B%22a%22%3A1%7D");
    }

    #[test]
    fn maps_weapon_item_types_to_trade2_categories() {
        assert_eq!(weapon_category_from_item_type("Two Handed Mace").unwrap().0, "weapon.twomace");
        assert_eq!(weapon_category_from_item_type("Sceptre").unwrap().0, "weapon.sceptre");
        assert_eq!(weapon_category_from_item_type("Wand").unwrap().0, "weapon.wand");
        assert_eq!(weapon_category_from_item_type("Quarterstaff").unwrap().0, "weapon.warstaff");
        assert_eq!(weapon_category_from_item_type("Thrusting One Hand Sword").unwrap().0, "weapon.onesword");
        assert_eq!(weapon_category_from_item_type("Tower Shield").unwrap().0, "armour.shield");
        assert_eq!(weapon_category_from_item_type("Crest Shield").unwrap().0, "armour.shield");
        assert_eq!(weapon_category_from_item_type("Targe").unwrap().0, "armour.shield");
        assert_eq!(weapon_category_from_item_type("Buckler").unwrap().0, "armour.buckler");
        assert_eq!(weapon_category_from_item_type("Focus").unwrap().0, "armour.focus");
        assert_eq!(weapon_category_from_item_type("Quiver").unwrap().0, "armour.quiver");
        assert!(resolve_slot("weapon 2").unwrap().is_generic_weapon);
    }

    #[test]
    fn resolves_squire_slot_aliases() {
        for (alias, slot, arch, cat) in [
            ("squire-weapon", "Squire:Weapon 1", SlotArchetype::SquireWeapon, "weapon"),
            ("squire weapon", "Squire:Weapon 1", SlotArchetype::SquireWeapon, "weapon"),
            ("squire-gloves", "Squire:Gloves", SlotArchetype::SquireGloves, "armour.gloves"),
            ("squire gloves", "Squire:Gloves", SlotArchetype::SquireGloves, "armour.gloves"),
            ("squire-boots", "Squire:Boots", SlotArchetype::SquireArmour, "armour.boots"),
            ("squire boots", "Squire:Boots", SlotArchetype::SquireArmour, "armour.boots"),
            ("squire-helmet", "Squire:Helmet", SlotArchetype::SquireArmour, "armour.helmet"),
            ("squire helmet", "Squire:Helmet", SlotArchetype::SquireArmour, "armour.helmet"),
            ("squire-body", "Squire:Body Armour", SlotArchetype::SquireArmour, "armour.chest"),
            ("squire body", "Squire:Body Armour", SlotArchetype::SquireArmour, "armour.chest"),
        ] {
            let m = resolve_slot(alias).unwrap_or_else(|e| panic!("failed to resolve {alias}: {}", e.message));
            assert_eq!(m.pob_slot, slot, "{alias}");
            assert_eq!(m.archetype, arch, "{alias}");
            assert_eq!(m.trade_category, cat, "{alias}");
            assert!(m.is_squire, "{alias}");
        }
        assert!(resolve_slot("squire-boots").unwrap().can_roll_ms);
        assert!(!resolve_slot("squire-helmet").unwrap().can_roll_ms);
        assert!(resolve_slot("squire-weapon").unwrap().is_generic_weapon);
    }

    #[test]
    fn resolves_all_poe2_slots_including_jewels_quiver_and_weapons() {
        for (alias, arch, cat, jt) in [
            ("jewel", SlotArchetype::Jewel, "jewel", None),
            ("sapphire", SlotArchetype::Jewel, "jewel", Some("Sapphire")),
            ("sapphire jewel", SlotArchetype::Jewel, "jewel", Some("Sapphire")),
            ("ruby", SlotArchetype::Jewel, "jewel", Some("Ruby")),
            ("ruby jewel", SlotArchetype::Jewel, "jewel", Some("Ruby")),
            ("emerald", SlotArchetype::Jewel, "jewel", Some("Emerald")),
            ("emerald jewel", SlotArchetype::Jewel, "jewel", Some("Emerald")),
            ("buckler", SlotArchetype::Armour, "armour.buckler", None),
            ("quiver", SlotArchetype::Quiver, "armour.quiver", None),
            ("staff", SlotArchetype::CasterWeapon, "weapon.staff", None),
            ("bow", SlotArchetype::AttackWeapon, "weapon.bow", None),
            ("crossbow", SlotArchetype::AttackWeapon, "weapon.crossbow", None),
            ("quarterstaff", SlotArchetype::AttackWeapon, "weapon.warstaff", None),
            ("spear", SlotArchetype::AttackWeapon, "weapon.spear", None),
            ("mace", SlotArchetype::AttackWeapon, "weapon.onemace", None),
            ("two-hand mace", SlotArchetype::AttackWeapon, "weapon.twomace", None),
            ("sword", SlotArchetype::AttackWeapon, "weapon.onesword", None),
            ("axe", SlotArchetype::AttackWeapon, "weapon.oneaxe", None),
            ("dagger", SlotArchetype::AttackWeapon, "weapon.dagger", None),
            ("claw", SlotArchetype::AttackWeapon, "weapon.claw", None),
            ("flail", SlotArchetype::AttackWeapon, "weapon.flail", None),
            ("talisman", SlotArchetype::AttackWeapon, "weapon.talisman", None),
            ("trap", SlotArchetype::AttackWeapon, "weapon.trap", None),
            ("squire-shield", SlotArchetype::SquireArmour, "armour.shield", None),
        ] {
            let m = resolve_slot(alias).unwrap_or_else(|e| panic!("failed to resolve {alias}: {}", e.message));
            assert_eq!(m.archetype, arch, "{alias}");
            assert_eq!(m.trade_category, cat, "{alias}");
            assert_eq!(m.trade_type, jt, "{alias}");
        }
    }

    #[test]
    fn all_new_probe_mod_lines_parse_under_v1_0_parser() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = pob2_data::Pack::open(&pack_path).unwrap();
        let calc = crate::calc::CalcData::shared(&pack).unwrap();
        let parser = &calc.parser;
        let lines = [
            "Minions have 30% increased Critical Hit Chance",
            "Minions have 25% increased Critical Damage Bonus",
            "Minions deal 25% increased Damage",
            "Minions have 10% increased Attack and Cast Speed",
            "25% increased Critical Hit Chance for Attacks",
            "25% increased Critical Damage Bonus for Attack Damage",
            "15% increased Critical Damage Bonus",
            "+3 to Level of all Attack Skills",
            "+3 to Level of all Projectile Skills",
            "80% increased Elemental Damage with Attacks",
            "Aura Skills have 10% increased Magnitudes",
            "+1 to Level of all Minion Skills",
            "Allies in your Presence deal 80% increased Damage",
            "Allies in your Presence have 30% increased Critical Hit Chance",
            "Allies in your Presence have 30% increased Critical Damage Bonus",
            "Allies in your Presence have 15% increased Attack Speed",
            "Allies in your Presence deal 20 to 35 added Attack Fire Damage",
            "Aura Skills have 15% increased Magnitudes",
            "30% increased Spirit",
            "Minions have 15% increased Area of Effect",
            "+200 to Armour",
            "80% increased Armour",
            "+200 to Evasion Rating",
            "80% increased Evasion Rating",
            "+30% of Armour also applies to Elemental Damage",
            "15% increased Block chance",
            "+3 to Level of all Melee Skills",
            "Adds 80 to 140 Physical Damage",
            "Adds 80 to 140 Fire Damage",
            "25% increased Critical Hit Chance",
            "+30% to Critical Damage Bonus",
            "15% increased Attack Speed",
            "+30 to Strength",
            "+2 to Level of all Melee Skills",
            "Adds 15 to 25 Physical Damage to Attacks",
            "Adds 15 to 25 Fire Damage to Attacks",
            "+20% to Critical Damage Bonus",
            "+25 to Strength",
            "Critical Hit Chance is Lucky against Parried enemies",
            "+40 to Strength",
            "+30% to Fire Resistance",
            "+30% to Cold Resistance",
            "+30% to Lightning Resistance",
            "+100 to maximum Life",
            "30% increased Movement Speed",
            // Jewel & Quiver probes
            "Minions deal 12% increased Damage",
            "Minions have 20% increased Critical Damage Bonus",
            "Minions have 15% increased Critical Hit Chance",
            "Minions have 4% increased Attack and Cast Speed",
            "Minions have 12% increased maximum Life",
            "Minions have 8% increased Area of Effect",
            "Companions deal 18% increased Damage",
            "Companions have 6% increased Attack Speed",
            "6% increased Block chance",
            "15% increased Armour",
            "15% increased Evasion Rating",
            "12% increased maximum Energy Shield",
            "+2% to Maximum Fire Resistance",
            "+2% to Maximum Cold Resistance",
            "+2% to Maximum Lightning Resistance",
            "20% increased Presence Area of Effect",
            "Banner Skills have 12% increased Area of Effect",
            "12% increased Area of Effect of Curses",
            "2% increased Movement Speed",
            "15% increased Parried Debuff Duration",
            "+2 to Level of all Projectile Skills",
            "30% increased Damage with Bow Skills",
            "20% increased Projectile Speed",
            "Adds 15 to 25 Cold Damage to Attacks",
            "Adds 15 to 25 Lightning Damage to Attacks",
        ];
        for line in lines {
            let parsed = parser.parse(line);
            assert_eq!(
                parsed.status,
                pob2_mods::ParseStatus::Parsed,
                "probe mod line failed to parse cleanly: {line:?} -> {parsed:?}"
            );
        }
    }

    #[test]
    fn expands_batch_weight_scopes() {
        let (sc_no_sq, slots_no_sq) = expand_batch_slots("all", false).unwrap();
        assert_eq!(sc_no_sq, "all");
        assert_eq!(slots_no_sq.len(), 13);
        assert!(slots_no_sq.contains(&"sapphire"));
        assert!(!slots_no_sq.contains(&"squire-weapon"));

        let (sc_sq, slots_sq) = expand_batch_slots("all", true).unwrap();
        assert_eq!(sc_sq, "all");
        assert_eq!(slots_sq.len(), 18);
        assert!(slots_sq.contains(&"squire-weapon"));

        let (sc_j, slots_j) = expand_batch_slots("jewels", false).unwrap();
        assert_eq!(sc_j, "jewels");
        assert_eq!(slots_j, vec!["sapphire", "ruby", "emerald"]);

        let (sc_g, slots_g) = expand_batch_slots("gear", false).unwrap();
        assert_eq!(sc_g, "gear");
        assert_eq!(slots_g.len(), 10);

        let (sc_s, slots_s) = expand_batch_slots("squire", true).unwrap();
        assert_eq!(sc_s, "squire");
        assert_eq!(slots_s.len(), 5);

        assert!(expand_batch_slots("helmet", false).is_none());
    }

    #[test]
    fn weights_batch_all_and_jewels_share_snapshot() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let opts = crate::engine::EngineOptions {
            ..Default::default()
        };
        let eng = Engine::new(pack, opts);
        let mini_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true"><Gem nameSpec="Summon Squire" level="18" enabled="true"/></Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#;
        eng.load(mini_xml, None).unwrap();
        let tok = CancelToken::new();

        let j_res = eng
            .weights(&WeightsParams { slot: Some("jewels".into()), ..Default::default() }, &tok)
            .unwrap();
        assert_eq!(j_res["scope"], "jewels");
        assert_eq!(j_res["slot_count"], 3);
        let j_slots = j_res["slots"].as_object().unwrap();
        assert!(j_slots.contains_key("Jewel (Sapphire)"));
        assert!(j_slots.contains_key("Jewel (Ruby)"));
        assert!(j_slots.contains_key("Jewel (Emerald)"));

        let all_res = eng
            .weights(&WeightsParams { slot: Some("all".into()), ..Default::default() }, &tok)
            .unwrap();
        assert_eq!(all_res["scope"], "all");
        assert_eq!(all_res["slot_count"], 18); // 10 player + 3 jewels + 5 squire
        let all_slots = all_res["slots"].as_object().unwrap();
        assert!(all_slots.contains_key("Helmet"));
        assert!(all_slots.contains_key("Jewel (Sapphire)"));
        assert!(all_slots.contains_key("Squire:Weapon 1"));
        assert!(all_slots["Helmet"]["trade_url"].as_str().unwrap().starts_with("https://www.pathofexile.com/trade2/search/poe2/"));
    }

    #[test]
    fn all_fallback_bases_exist_in_v1_0_pack() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = pob2_data::Pack::open(&pack_path).unwrap();
        let calc = crate::calc::CalcData::shared(&pack).unwrap();
        let aliases = [
            "amulet", "helmet", "gloves", "boots", "body", "belt", "ring 1", "ring 2",
            "focus", "weapon 2", "shield", "buckler", "quiver", "sceptre", "wand", "staff",
            "bow", "crossbow", "quarterstaff", "spear", "mace", "two-hand mace", "sword",
            "two-hand sword", "axe", "two-hand axe", "dagger", "claw", "flail", "talisman", "trap", "weapon 1",
            "squire-weapon", "squire-gloves", "squire-boots", "squire-helmet", "squire-body",
            "squire-shield",
        ];
        let mut missing = Vec::new();
        for a in aliases {
            let m = resolve_slot(a).unwrap();
            if calc.game.base(m.fallback_base).is_none() {
                missing.push((a, m.fallback_base));
            }
        }
        assert!(missing.is_empty(), "fallback_base(s) not in poe2-1_0.pack: {missing:?}");
    }

    #[test]
    fn weights_emit_positive_expected_roll_and_typical_score() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let opts = crate::engine::EngineOptions {
            ..Default::default()
        };
        let eng = Engine::new(pack, opts);
        let mini_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true"><Gem nameSpec="Skeletal Arsonist" level="18" enabled="true"/></Skill>
    <Skill enabled="true" includeInFullDPS="true"><Gem nameSpec="Summon Squire" level="18" enabled="true"/></Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#;
        eng.load(mini_xml, None).unwrap();
        let tok = CancelToken::new();

        let all_res = eng
            .weights(&WeightsParams { slot: Some("all".into()), ..Default::default() }, &tok)
            .unwrap();
        let all_slots = all_res["slots"].as_object().unwrap();
        assert_eq!(all_slots.len(), 18);

        let mut total_entries = 0usize;
        for (slot_name, slot_val) in all_slots {
            let weights = slot_val["weights"].as_array().unwrap();
            assert!(!weights.is_empty(), "slot {slot_name} returned empty weights");
            for entry in weights {
                total_entries += 1;
                let w = entry["weight"].as_f64().unwrap();
                let exp_roll = entry["expected_roll"].as_f64().unwrap();
                let typ_score = entry["typical_score"].as_f64().unwrap();
                assert!(
                    exp_roll > 0.0,
                    "slot {slot_name} entry {:?} has non-positive expected_roll={exp_roll}",
                    entry["id"]
                );
                assert!(
                    typ_score > 0.0,
                    "slot {slot_name} entry {:?} has non-positive typical_score={typ_score}",
                    entry["id"]
                );
                assert_eq!(
                    typ_score,
                    round_clean(w * exp_roll),
                    "slot {slot_name} entry {:?} typical_score mismatch",
                    entry["id"]
                );
            }
        }
        assert!(total_entries > 40, "expected many emitted weight entries, got {total_entries}");

        // Verify special roll sizes on Amulet & Jewels.
        let amu_weights = all_slots["Amulet"]["weights"].as_array().unwrap();
        let find_roll = |arr: &[Value], id: &str| {
            arr.iter()
                .find(|e| e["id"].as_str() == Some(id))
                .and_then(|e| e["expected_roll"].as_f64())
        };
        assert_eq!(find_roll(amu_weights, "pseudo.pseudo_total_elemental_resistance"), Some(70.0));
        assert_eq!(find_roll(amu_weights, "pseudo.pseudo_total_chaos_resistance"), Some(20.0));
        if let Some(sp) = find_roll(amu_weights, "implicit.stat_3981240776") {
            assert_eq!(sp, 25.0);
        }
        if let Some(sp) = find_roll(amu_weights, "explicit.stat_3981240776") {
            assert_eq!(sp, 25.0);
        }
        if let Some(sp) = find_roll(amu_weights, "desecrated.stat_3981240776") {
            assert_eq!(sp, 25.0);
        }
        let sap_weights = all_slots["Jewel (Sapphire)"]["weights"].as_array().unwrap();
        if let Some(dm) = find_roll(sap_weights, "desecrated.stat_1589917703") {
            assert_eq!(dm, 8.0);
        }
        let rub_weights = all_slots["Jewel (Ruby)"]["weights"].as_array().unwrap();
        if let Some(da) = find_roll(rub_weights, "desecrated.stat_3811191316") {
            assert_eq!(da, 6.0);
        }
        if let Some(darm) = find_roll(rub_weights, "desecrated.stat_2866361420") {
            assert_eq!(darm, 10.0);
        }
        let em_weights = all_slots["Jewel (Emerald)"]["weights"].as_array().unwrap();
        if let Some(dc) = find_roll(em_weights, "desecrated.stat_234296660") {
            assert_eq!(dc, 10.0);
        }
    }

    #[test]
    fn weights_relative_currency_omits_price_option() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let opts = crate::engine::EngineOptions {
            ..Default::default()
        };
        let eng = Engine::new(pack, opts);
        let mini_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
</PathOfBuilding2>"#;
        eng.load(mini_xml, None).unwrap();
        let tok = CancelToken::new();

        for cur in ["relative", "any", "ex_eq", ""] {
            let res = eng
                .weights(
                    &WeightsParams {
                        slot: Some("helmet".into()),
                        max_price: Some(500.0),
                        currency: Some(cur.into()),
                        ..Default::default()
                    },
                    &tok,
                )
                .unwrap();
            let price = &res["trade_query"]["query"]["filters"]["trade_filters"]["filters"]["price"];
            assert_eq!(price["max"], json!(500), "currency={cur:?}");
            assert!(
                price.get("option").is_none(),
                "currency={cur:?} must omit price.option, got {price}"
            );
        }

        let div_res = eng
            .weights(
                &WeightsParams {
                    slot: Some("helmet".into()),
                    max_price: Some(5.0),
                    currency: Some("divine".into()),
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        let div_price = &div_res["trade_query"]["query"]["filters"]["trade_filters"]["filters"]["price"];
        assert_eq!(div_price["max"], json!(5));
        assert_eq!(div_price["option"], json!("divine"));

        // Regression: Sapphire jewel must NOT emit both `type: "Sapphire"` and `category: "jewel"`.
        let sap_res = eng
            .weights(&WeightsParams { slot: Some("sapphire".into()), ..Default::default() }, &tok)
            .unwrap();
        assert_eq!(sap_res["trade_query"]["query"]["type"], json!("Sapphire"));
        assert!(
            sap_res["trade_query"]["query"]["filters"]["type_filters"]["filters"].get("category").is_none(),
            "sapphire query must omit category when type is set"
        );
    }

    #[test]
    fn weights_comma_separated_slot_list_returns_custom_scope() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let opts = crate::engine::EngineOptions {
            ..Default::default()
        };
        let eng = Engine::new(pack, opts);
        let mini_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true"><Gem nameSpec="Summon Squire" level="18" enabled="true"/></Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#;
        eng.load(mini_xml, None).unwrap();
        let tok = CancelToken::new();

        let res = eng
            .weights(
                &WeightsParams {
                    slot: Some("helmet,sapphire,squire-gloves".into()),
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        assert_eq!(res["scope"], "custom");
        assert_eq!(res["slot_count"], 3);
        let slots = res["slots"].as_object().unwrap();
        assert!(slots.contains_key("Helmet"));
        assert!(slots.contains_key("Jewel (Sapphire)"));
        assert!(slots.contains_key("Squire:Gloves"));
        assert!(slots["Helmet"]["weights"].as_array().unwrap().iter().all(|e| {
            e["expected_roll"].as_f64().unwrap() > 0.0 && e["typical_score"].as_f64().unwrap() > 0.0
        }));

        // Reject invalid slot inside comma list and empty comma list upfront.
        assert!(eng
            .weights(
                &WeightsParams {
                    slot: Some("helmet,bogus_slot".into()),
                    ..Default::default()
                },
                &tok,
            )
            .is_err());
        assert!(eng
            .weights(
                &WeightsParams {
                    slot: Some(" , ".into()),
                    ..Default::default()
                },
                &tok,
            )
            .is_err());
    }

    #[test]
    fn squire_weapon_weights_cover_full_poe2_1_0_pool_and_block_zero_crit_bases() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let opts = crate::engine::EngineOptions {
            ..Default::default()
        };
        let eng = Engine::new(pack, opts);
        let mini_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes="50986,52006"/></Tree>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Staff
Sinister Quarterstaff
Physical Damage: 250-400
Critical Hit Chance: 13%
Attacks per Second: 1.30
Implicits: 0
+3 to Level of all Melee Skills</Item>
    <ItemSet id="1"/>
    <ItemSet id="2" title="Squire"><Slot name="Weapon 1" itemId="1"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Summon Squire" level="20" enabled="true"/>
      <Gem nameSpec="Whirling Assault" level="20" enabled="true"/>
    </Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#;
        eng.load(mini_xml, None).unwrap();
        let tok = CancelToken::new();
        let res = eng
            .weights(
                &WeightsParams {
                    slot: Some("squire-weapon".into()),
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        let w_ids: Vec<&str> = res["weights"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["id"].as_str())
            .collect();
        for required in [
            "explicit.stat_9187492",
            "crafted.stat_3035140377",
            "explicit.stat_1509134228",
            "explicit.stat_1940865751",
            "explicit.stat_709508406",
            "explicit.stat_1037193709",
            "explicit.stat_3336890334",
            "explicit.stat_2375316951",
            "explicit.stat_2694482655",
        ] {
            assert!(w_ids.contains(&required), "missing {required} in squire-weapon weights: {w_ids:?}");
        }
        assert!(!w_ids.contains(&"explicit.stat_587431675"), "must use local weapon crit ID explicit.stat_2375316951");
        assert_eq!(
            res["trade_query"]["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("nonunique")
        );
        assert_eq!(
            res["trade_query"]["query"]["filters"]["equipment_filters"]["filters"]["crit"]["min"],
            json!(10.0)
        );
        // Verify --min-sockets merges rune_sockets.min into equipment_filters cleanly.
        let res_3s = eng.weights(&WeightsParams { slot: Some("squire-gloves".into()), min_sockets: Some(3), ..Default::default() }, &tok).unwrap();
        assert_eq!(res_3s["trade_query"]["query"]["filters"]["equipment_filters"]["filters"]["rune_sockets"]["min"], json!(3));
        // Wave 2: sum_to_beat, linearity_check, and martial other_bases are present.
        assert!(res["sum_to_beat"].as_f64().is_some());
        assert!(res["linearity_check"]["largest_gap_pct"].as_f64().is_some());
        let ob = res["other_bases"].as_array().expect("martial weapon emits other_bases");
        assert!(!ob.is_empty(), "Quarterstaff should list alternate bases");
        assert!(ob[0]["base"].as_str().is_some());
        assert!(ob[0]["add_to_sum"].as_f64().is_some());
    }

    #[test]
    fn weights_unique_mode_handles_jewels_and_ranged_uniques() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let opts = crate::engine::EngineOptions {
            ..Default::default()
        };
        let eng = Engine::new(pack, opts);
        let mini_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="Lich" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Doom Turn
Ring
Implicits: 0
{tags:minion}Minions have 5% increased maximum Life</Item>
    <Item id="2">Rarity: RARE
Doom Coil
Ring
Implicits: 0
{tags:minion}Minions have 5% increased maximum Life</Item>
    <Item id="3">Rarity: RARE
Doom Locket
Solar Amulet
Implicits: 0
{tags:minion}Minions have 5% increased maximum Life</Item>
    <ItemSet id="1"><Slot name="Ring 1" itemId="1"/><Slot name="Ring 2" itemId="2"/><Slot name="Amulet" itemId="3"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true"><Gem nameSpec="Skeletal Arsonist" level="18" enabled="true"/></Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#;
        eng.load(mini_xml, None).unwrap();
        let tok = CancelToken::new();

        // 1. Unique Jewel with one line per Affinity. The third bonus of Greater Leadership
        // (minion damage) needs three items with a minion modifier, which the build wears.
        let psd = eng
            .weights(
                &WeightsParams {
                    unique: Some("Pale Sovereign's Demand".into()),
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        assert_eq!(psd["unique"], "Pale Sovereign's Demand");
        assert_eq!(psd["is_jewel"], true);
        assert_eq!(psd["divine_rerolls_mod_identity"], true);
        assert!(psd["divine_warning"].as_str().is_some_and(|w| w.contains("do NOT Divine")));
        let vars = psd["variable_lines"].as_array().unwrap();
        assert!(!vars.is_empty());
        let spread = |line: &str| {
            let row = vars.iter().find(|v| v["line"] == line).unwrap_or_else(|| panic!("no {line} in {vars:?}"));
            row["dps_spread_pct"].as_f64().unwrap()
        };
        assert_eq!(vars[0]["line"], "Grants Greater Leadership Affinity", "{:?}", vars[0]);
        assert!(spread("Grants Greater Leadership Affinity") > spread("Grants Lesser Leadership Affinity"));
        assert_eq!(spread("Grants Greater Molten Affinity"), 0.0, "no fire items");
        assert!(psd["trade_url"].as_str().unwrap().contains("Pale%20Sovereign"));

        // 2. Mageblood: client Mods.datc64 + CSD prove Divine Orb rerolls Legacy selections [1..=14].
        let mb = eng
            .weights(
                &WeightsParams {
                    unique: Some("Mageblood".into()),
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        assert_eq!(mb["unique"], "Mageblood");
        assert_eq!(mb["divine_rerolls_mod_identity"], true);
        let mb_srcs = mb["divine_reroll_sources"].as_array().unwrap();
        assert_eq!(mb_srcs.len(), 4, "Mageblood has 4 Legacy slots: {mb_srcs:?}");
        assert!(mb["divine_warning"].as_str().is_some_and(|w| w.contains("local_unique_mages_legacy_1")));

        // 3. Pack Unique Jewel: Heart of the Well (no rollable identity-selecting stat in Mods.datc64).
        let hotw = eng
            .weights(
                &WeightsParams {
                    unique: Some("Heart of the Well".into()),
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        assert_eq!(hotw["unique"], "Heart of the Well");
        assert_eq!(hotw["is_jewel"], true);
        assert_eq!(hotw["divine_rerolls_mod_identity"], false);
        assert!(hotw["divine_warning"].is_null());
        assert!(hotw["trade_url"].as_str().unwrap().starts_with("https://www.pathofexile.com/trade2/search/poe2/"));

        // 4. `search` on uniques also surfaces `divine_rerolls_mod_identity` from the pack.
        let s_mb = crate::search::search(
            eng.pack(),
            "Mageblood",
            &["uniques"],
            None,
            5,
            None,
        );
        assert_eq!(s_mb[0].name, "Mageblood");
        assert_eq!(s_mb[0].other.get("divine_rerolls_mod_identity"), Some(&json!(true)));
    }

    #[test]
    fn k31_probes_and_slot_resolution_match_poe2_1_0_1() {
        // 1. Quiver crit probes emit PoE2 1.0.1 attack-scoped Trade2 IDs & INC crit dmg.
        let qp = quiver_probes();
        let q_cc = qp.iter().find(|p| p.stat_key == "crit_chance").unwrap();
        let q_cd = qp.iter().find(|p| p.stat_key == "crit_dmg").unwrap();
        assert_eq!(q_cc.trade_id, "explicit.stat_2194114101");
        assert_eq!(q_cc.mod_line, "25% increased Critical Hit Chance for Attacks");
        assert_eq!(q_cd.trade_id, "explicit.stat_3714003708");
        assert_eq!(q_cd.mod_line, "25% increased Critical Damage Bonus for Attack Damage");

        // 2. Jewel & Squire Gloves crit dmg / augment effect probes use broad `explicit.*` IDs.
        let non_minion = BuildTraits { is_ci: false, uses_minions: false, uses_squire: false, has_banner_gem: false, has_blasphemy_gem: false };
        let sap_meta = resolve_slot("sapphire").unwrap();
        let jp = jewel_probes(&sap_meta, &non_minion);
        let j_cd = jp.iter().find(|p| p.stat_key == "crit_dmg").unwrap();
        assert_eq!(j_cd.trade_id, "explicit.stat_3556824919");
        assert_eq!(j_cd.mod_line, "15% increased Critical Damage Bonus");
        let sg = squire_gloves_probes();
        assert_eq!(sg.iter().find(|p| p.stat_key == "crit_dmg_crafted").unwrap().trade_id, "explicit.stat_3556824919");
        assert_eq!(sg.iter().find(|p| p.stat_key == "augment_effect_crafted").unwrap().trade_id, "explicit.stat_2081918629");

        // 3. Ring & Amulet minion_as probe uses "Attack and Cast Speed" (`explicit.stat_3091578504`).
        let minion_traits = BuildTraits { is_ci: false, uses_minions: true, uses_squire: false, has_banner_gem: false, has_blasphemy_gem: false };
        for alias in ["ring 1", "amulet"] {
            let meta = resolve_slot(alias).unwrap();
            let dp = defensive_probes(&meta, &minion_traits);
            let mas = dp.iter().find(|p| p.stat_key == "minion_as").unwrap();
            assert_eq!(mas.trade_id, "explicit.stat_3091578504");
            assert_eq!(mas.mod_line, "Minions have 10% increased Attack and Cast Speed");
        }

        // 4. Focus includes Desecrated `+1 to Level of all Minion Skills` on minion builds.
        let focus_meta = resolve_slot("focus").unwrap();
        let fp = defensive_probes(&focus_meta, &minion_traits);
        let f_ml = fp.iter().find(|p| p.stat_key == "desec_minion_lvl").unwrap();
        assert_eq!(f_ml.trade_id, "desecrated.stat_2162097452");
        assert_eq!(f_ml.mod_line, "+1 to Level of all Minion Skills");

        // 5. Expanded player attack_weapon_probes cover core martial mods by weapon class.
        let bow_probes = attack_weapon_probes(&resolve_slot("bow").unwrap());
        let bow_ids: Vec<&str> = bow_probes.iter().map(|p| p.trade_id).collect();
        for req in [
            "explicit.stat_1202301673",
            "explicit.stat_3035140377",
            "crafted.stat_3035140377",
            "explicit.stat_1509134228",
            "explicit.stat_1940865751",
            "explicit.stat_709508406",
            "explicit.stat_1037193709",
            "explicit.stat_3336890334",
            "explicit.stat_387439868",
            "explicit.stat_2694482655",
        ] {
            assert!(bow_ids.contains(&req), "bow attack_weapon_probes missing {req}: {bow_ids:?}");
        }
        assert!(!bow_ids.contains(&"explicit.stat_9187492"), "bow must not probe +Melee skills");

        let mace_ids: Vec<&str> = attack_weapon_probes(&resolve_slot("mace").unwrap()).iter().map(|p| p.trade_id).collect();
        assert!(mace_ids.contains(&"explicit.stat_9187492"));
        assert!(!mace_ids.contains(&"explicit.stat_1202301673"));

        // 6. Talisman & Trap resolve cleanly in both `resolve_slot` and `weapon_category_from_item_type`.
        let tal = resolve_slot("talisman").unwrap();
        assert_eq!(tal.trade_category, "weapon.talisman");
        assert_eq!(tal.archetype, SlotArchetype::AttackWeapon);
        assert_eq!(weapon_category_from_item_type("Talisman").map(|x| x.0), Some("weapon.talisman"));

        let trp = resolve_slot("trap").unwrap();
        assert_eq!(trp.trade_category, "weapon.trap");
        assert_eq!(trp.archetype, SlotArchetype::AttackWeapon);
        assert_eq!(weapon_category_from_item_type("Trap").map(|x| x.0), Some("weapon.trap"));

        // 7. End-to-end eval: caster-minion build scores Ring minion_as & Focus desec_minion_lvl > 0.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack = std::sync::Arc::new(pob2_data::Pack::open(root.join("packs/poe2-1_0.pack")).unwrap());
        let eng = Engine::new(pack, crate::engine::EngineOptions::default());
        let caster_minion_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" includeInFullDPS="true">
      <Gem nameSpec="Skeletal Frost Mage" level="18" enabled="true"/>
    </Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#;
        eng.load(caster_minion_xml, None).unwrap();
        let tok = CancelToken::new();

        let ring_res = eng.weights(&WeightsParams { slot: Some("ring 1".into()), ..Default::default() }, &tok).unwrap();
        let ring_mas = ring_res["weights"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == "explicit.stat_3091578504")
            .expect("caster-minion Ring weights must include minion Attack & Cast Speed");
        assert!(ring_mas["weight"].as_f64().unwrap() > 0.0, "caster-minion Ring minion_as must score > 0: {ring_mas}");

        let focus_res = eng.weights(&WeightsParams { slot: Some("focus".into()), ..Default::default() }, &tok).unwrap();
        let focus_ml = focus_res["weights"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == "desecrated.stat_2162097452")
            .expect("minion Focus weights must include desecrated +1 Minion Skills");
        assert!(focus_ml["weight"].as_f64().unwrap() > 0.0, "Focus desecrated +1 Minion must score > 0: {focus_ml}");
    }
}
