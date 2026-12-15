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
    #[serde(default)]
    pub main: Option<Value>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
    #[serde(default, rename = "rulesVersion")]
    pub rules_version: Option<String>,
    #[serde(default, alias = "fulldps")]
    pub fulldps_groups: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WeightEntry {
    pub id: String,
    pub label: String,
    pub weight: f64,
    pub reason: String,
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
    Sceptre,
    CasterWeapon,
    AttackWeapon,
}

#[derive(Debug, Clone, Copy)]
pub struct SlotMeta {
    pub pob_slot: &'static str,
    pub trade_category: &'static str,
    pub fallback_base: &'static str,
    pub archetype: SlotArchetype,
    pub is_generic_weapon: bool,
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
        "one handed mace" | "one hand mace" => Some(("weapon.onemace", "Expert Brigand Mace", SlotArchetype::AttackWeapon)),
        "two handed mace" | "two hand mace" => Some(("weapon.twomace", "Expert Cultist Greathammer", SlotArchetype::AttackWeapon)),
        "one handed sword" | "one hand sword" | "thrusting one hand sword" => Some(("weapon.onesword", "Longsword", SlotArchetype::AttackWeapon)),
        "two handed sword" | "two hand sword" => Some(("weapon.twosword", "Greatsword", SlotArchetype::AttackWeapon)),
        "one handed axe" | "one hand axe" => Some(("weapon.oneaxe", "Battle Axe", SlotArchetype::AttackWeapon)),
        "two handed axe" | "two hand axe" => Some(("weapon.twoaxe", "Great Axe", SlotArchetype::AttackWeapon)),
        "dagger" => Some(("weapon.dagger", "Dagger", SlotArchetype::AttackWeapon)),
        "claw" => Some(("weapon.claw", "Claw", SlotArchetype::AttackWeapon)),
        "flail" => Some(("weapon.flail", "Flail", SlotArchetype::AttackWeapon)),
        "focus" => Some(("armour.focus", "Tasalian Focus", SlotArchetype::Armour)),
        "shield" | "tower shield" | "crest shield" | "targe" => Some(("armour.shield", "Omen Crest Shield", SlotArchetype::Armour)),
        "buckler" => Some(("armour.buckler", "Painted Buckler", SlotArchetype::Armour)),
        "quiver" => Some(("armour.quiver", "Penetrating Quiver", SlotArchetype::Jewellery)),
        _ => None,
    }
}

/// Normalize user-facing slot aliases (`"helm"`, `"chest"`, `"ring"`, `"focus"`, etc.) to
/// canonical PoB2 slot names and PoE2 Trade2 equipment categories.
pub fn resolve_slot(raw: &str) -> Result<SlotMeta, ErrorObject> {
    let key = raw.trim().to_ascii_lowercase();
    let meta = match key.as_str() {
        "amulet" | "neck" => SlotMeta {
            pob_slot: "Amulet",
            trade_category: "accessory.amulet",
            fallback_base: "Solar Amulet",
            archetype: SlotArchetype::Jewellery,
            is_generic_weapon: false,
            can_roll_flat_spirit: true,
            can_roll_minion_levels: true,
            can_roll_spell_levels: true,
            can_roll_ms: false,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: true,
        },
        "helmet" | "helm" | "head" => SlotMeta {
            pob_slot: "Helmet",
            trade_category: "armour.helmet",
            fallback_base: "Ancestral Tiara",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: true,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "gloves" | "glove" | "hands" => SlotMeta {
            pob_slot: "Gloves",
            trade_category: "armour.gloves",
            fallback_base: "Sirenscale Gloves",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "boots" | "boot" | "feet" => SlotMeta {
            pob_slot: "Boots",
            trade_category: "armour.boots",
            fallback_base: "Lattice Sandals",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: true,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "body" | "body armour" | "chest" | "armour" | "armor" => SlotMeta {
            pob_slot: "Body Armour",
            trade_category: "armour.chest",
            fallback_base: "Vile Robe",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: false,
            can_roll_flat_spirit: true,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "belt" | "waist" => SlotMeta {
            pob_slot: "Belt",
            trade_category: "accessory.belt",
            fallback_base: "Heavy Belt",
            archetype: SlotArchetype::Jewellery,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "ring" | "ring 1" | "ring1" => SlotMeta {
            pob_slot: "Ring 1",
            trade_category: "accessory.ring",
            fallback_base: "Prismatic Ring",
            archetype: SlotArchetype::Jewellery,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: false,
        },
        "ring 2" | "ring2" => SlotMeta {
            pob_slot: "Ring 2",
            trade_category: "accessory.ring",
            fallback_base: "Prismatic Ring",
            archetype: SlotArchetype::Jewellery,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: false,
        },
        "focus" => SlotMeta {
            pob_slot: "Weapon 2",
            trade_category: "armour.focus",
            fallback_base: "Tasalian Focus",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: true,
            can_roll_ms: false,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: false,
        },
        "weapon 2" | "offhand" | "off-hand" => SlotMeta {
            pob_slot: "Weapon 2",
            trade_category: "armour.focus",
            fallback_base: "Tasalian Focus",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: true,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: true,
            can_roll_ms: false,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: false,
        },
        "shield" => SlotMeta {
            pob_slot: "Weapon 2",
            trade_category: "armour.shield",
            fallback_base: "Omen Crest Shield",
            archetype: SlotArchetype::Armour,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "sceptre" | "scepter" => SlotMeta {
            pob_slot: "Weapon 1",
            trade_category: "weapon.sceptre",
            fallback_base: "Rattling Sceptre",
            archetype: SlotArchetype::Sceptre,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: true,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        "wand" => SlotMeta {
            pob_slot: "Weapon 1",
            trade_category: "weapon.wand",
            fallback_base: "Siphoning Wand",
            archetype: SlotArchetype::CasterWeapon,
            is_generic_weapon: false,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: true,
            can_roll_ms: false,
            can_roll_cast_speed: true,
            can_roll_global_inc_es: false,
        },
        "weapon" | "weapon 1" | "mainhand" | "main-hand" => SlotMeta {
            pob_slot: "Weapon 1",
            trade_category: "weapon",
            fallback_base: "Expert Cultist Greathammer",
            archetype: SlotArchetype::AttackWeapon,
            is_generic_weapon: true,
            can_roll_flat_spirit: false,
            can_roll_minion_levels: false,
            can_roll_spell_levels: false,
            can_roll_ms: false,
            can_roll_cast_speed: false,
            can_roll_global_inc_es: false,
        },
        _ => {
            return Err(ErrorObject::bad_args(format!(
                "unsupported slot {raw:?}; expected one of amulet, helmet, gloves, boots, body, belt, ring, ring 2, focus, shield, sceptre, wand, weapon"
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

struct ProbeDef {
    stat_key: &'static str,
    label: &'static str,
    mod_line: &'static str,
    unit: f64,
    trade_id: &'static str,
    max_weight: f64,
}

impl Engine {
    /// Compute character-specific marginal stat weights + a Flux-aware PoE2 1.0 Trade2
    /// Weighted Sum search link for `params.slot`.
    pub fn weights(&self, params: &WeightsParams, token: &CancelToken) -> Result<Value, ErrorObject> {
        token.check("weights")?;
        let slot_in = params.slot.as_deref().unwrap_or("Amulet");
        let mut meta = resolve_slot(slot_in)?;
        let mode_raw = params.mode.as_deref().unwrap_or("balanced").trim().to_ascii_lowercase();
        let (mode, w_dps, w_ehp) = match mode_raw.as_str() {
            "balanced" => ("balanced", 1.00, 0.85),
            "damage" | "dps" => ("damage", 1.45, 0.25),
            "survival" | "defence" | "defense" | "ehp" => ("survival", 0.30, 1.45),
            _ => {
                return Err(ErrorObject::bad_args(format!(
                    "invalid --mode {mode_raw:?}; expected balanced, damage, or survival"
                )));
            }
        };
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
            rules_version: params.rules_version.clone(),
            fulldps: params.fulldps_groups.clone(),
            ..Default::default()
        };
        let rules = calc::summary_rules(&sp)?;
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(pob2_calc::FullDpsSelection::Saved);

        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = c.parser_for(&b.doc.tree_version, rules);
        let opts = pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: params.weapon_set,
                overrides,
                perform: pob2_calc::PerformOptions { rules, ..Default::default() },
                ..Default::default()
            },
            main_socket_group: Some(main),
            main_active_skill: None,
        };
        let snap = pob2_calc::snapshot::BaseSnapshot::build(
            &self.pack, &c.game, parser, &td, &cat, &b.doc, &opts, sel,
        );
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser, tree: &td, cat: &cat };

        // Resolve generic "weapon"/"weapon 1"/"weapon 2" from the build's equipped item base.
        let equipped_item = b
            .doc
            .active_item_set()
            .and_then(|s| s.slot(meta.pob_slot))
            .and_then(|iid| b.doc.items.get(&iid));
        if meta.is_generic_weapon {
            if let Some(it) = equipped_item {
                if let Some(base) = c.game.base(&it.base_name) {
                    if let Some((cat_id, fb, arch)) = weapon_category_from_item_type(&base.item_type) {
                        meta.trade_category = cat_id;
                        meta.fallback_base = fb;
                        meta.archetype = arch;
                        meta.can_roll_minion_levels = arch == SlotArchetype::Sceptre;
                        meta.can_roll_spell_levels = arch == SlotArchetype::CasterWeapon || cat_id == "armour.focus";
                        meta.can_roll_cast_speed = arch == SlotArchetype::CasterWeapon || cat_id == "armour.focus";
                    }
                }
            }
        }

        // Baseline readout from snapshot.
        let p_out = &snap.base_eval;
        let m_out = snap.base_eval.minion.as_ref();
        let base_life = p_out.output("Life").unwrap_or(0.0);
        let base_es = p_out.output("EnergyShield").unwrap_or(0.0);
        let base_mana = p_out.output("Mana").unwrap_or(0.0);
        let base_spirit = p_out.output("Spirit").unwrap_or(0.0);
        let base_spirit_res = p_out.output("SpiritReserved").unwrap_or(0.0);
        let base_spirit_unres = p_out.output("SpiritUnreserved").unwrap_or(0.0);
        let base_fire = p_out.output("FireResist").unwrap_or(0.0);
        let base_cold = p_out.output("ColdResist").unwrap_or(0.0);
        let base_light = p_out.output("LightningResist").unwrap_or(0.0);
        let base_chaos = p_out.output("ChaosResist").unwrap_or(0.0);
        let base_fire_over = p_out.output("FireResistOverCap").unwrap_or(0.0);
        let base_cold_over = p_out.output("ColdResistOverCap").unwrap_or(0.0);
        let base_light_over = p_out.output("LightningResistOverCap").unwrap_or(0.0);
        let is_ci = base_life <= 1.5 || base_chaos >= 100.0;

        let uses_minions = m_out
            .and_then(|m| m.output.get("CombinedDPS").or_else(|| m.output.get("TotalDPS")))
            .unwrap_or(0.0)
            > 0.0
            || b.doc
                .skill_sets
                .iter()
                .flat_map(|s| s.groups.iter())
                .filter(|g| g.enabled)
                .flat_map(|g| g.gems.iter())
                .any(|gm| {
                    let n = gm.name_spec.to_ascii_lowercase();
                    n.contains("spectre")
                        || n.contains("skeletal")
                        || n.contains("minion")
                        || n.contains("zombie")
                        || n.contains("raging spirits")
                });

        // Build clean probe base item text for `meta.pob_slot`.
        let base_item_raw = if let Some(it) = equipped_item {
            let mut clean = it.clone();
            clean.raw = None;
            pob2_model::itemtext::build(&clean)
        } else {
            format!("Rarity: RARE\nWeight Probe\n{}\nImplicits: 0\n", meta.fallback_base)
        };

        // Determine whether FullDPS actually has active rows & positive DPS on this snapshot.
        // (`BaseSnapshot::build` populates `snap.fulldps = Some(...)` even when no skill has
        // `includeInFullDPS="true"`, so we must check `full_dps > 0.0` before switching away from `AllDPS`.)
        let use_fulldps = snap
            .fulldps
            .as_ref()
            .is_some_and(|f| !f.skills.is_empty() && f.result.full_dps > 0.0);
        let dps_stat = if use_fulldps { "FullDPS" } else { "AllDPS" };
        let probe_stats = vec![
            dps_stat.to_owned(),
            "TotalEHP".to_owned(),
            "Life".to_owned(),
            "EnergyShield".to_owned(),
            "Mana".to_owned(),
            "Spirit".to_owned(),
        ];
        let w_opts = WhatifOptions {
            stats: probe_stats,
            fulldps: use_fulldps,
            ehp: None,
            scorecard: false,
            debug_verify: false,
        };

        // Zero-mod baseline probe: replaces `meta.pob_slot` with `base_item_raw` (NO added mod).
        // Subtracting this baseline from every stat probe guarantees zero phantom ES/Armour/EHP
        // contamination on empty slots and eliminates any itemtext round-trip drift.
        let zero_probe = overlay::whatif(
            &eng,
            &snap,
            &[OverlayEdit::ReplaceItem {
                slot: meta.pob_slot.to_owned(),
                raw: base_item_raw.clone(),
            }],
            &w_opts,
        )
        .map_err(|d| ErrorObject::bad_args(d.message))?;

        let zp_after = |k: &str| zero_probe.after.get(k).copied().flatten().unwrap_or(0.0);
        let zp_delta = |k: &str| zero_probe.delta.get(k).copied().flatten().unwrap_or(0.0);
        let base_dps = zp_after(dps_stat).max(0.0);
        let base_ehp = zp_after("TotalEHP").max(1.0);
        let zp_d_dps = zp_delta(dps_stat);
        let zp_d_ehp = zp_delta("TotalEHP");
        let zp_d_life = zp_delta("Life");
        let zp_d_es = zp_delta("EnergyShield");
        let zp_d_mana = zp_delta("Mana");
        let zp_d_spirit = zp_delta("Spirit");

        // Slot-legal candidate probes.
        let mut defs: Vec<ProbeDef> = Vec::new();
        let is_defensive_slot = matches!(meta.archetype, SlotArchetype::Armour | SlotArchetype::Jewellery);
        if is_defensive_slot {
            if !is_ci {
                defs.push(ProbeDef { stat_key: "life", label: "Maximum Life", mod_line: "+100 to maximum Life", unit: 100.0, trade_id: "pseudo.pseudo_total_life", max_weight: 6.0 });
            }
            defs.push(ProbeDef { stat_key: "mana", label: "Maximum Mana", mod_line: "+100 to maximum Mana", unit: 100.0, trade_id: "pseudo.pseudo_total_mana", max_weight: 3.0 });
            defs.push(ProbeDef { stat_key: "fire_res", label: "Fire Resistance", mod_line: "+35% to Fire Resistance", unit: 35.0, trade_id: "pseudo.pseudo_total_fire_resistance", max_weight: 6.0 });
            defs.push(ProbeDef { stat_key: "cold_res", label: "Cold Resistance", mod_line: "+35% to Cold Resistance", unit: 35.0, trade_id: "pseudo.pseudo_total_cold_resistance", max_weight: 6.0 });
            defs.push(ProbeDef { stat_key: "light_res", label: "Lightning Resistance", mod_line: "+35% to Lightning Resistance", unit: 35.0, trade_id: "pseudo.pseudo_total_lightning_resistance", max_weight: 6.0 });
            if !is_ci {
                defs.push(ProbeDef { stat_key: "chaos_res", label: "Chaos Resistance", mod_line: "+20% to Chaos Resistance", unit: 20.0, trade_id: "pseudo.pseudo_total_chaos_resistance", max_weight: 8.0 });
            }
            defs.push(ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 6.0 });
            defs.push(ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 6.0 });
            defs.push(ProbeDef { stat_key: "dex", label: "Dexterity", mod_line: "+30 to Dexterity", unit: 30.0, trade_id: "pseudo.pseudo_total_dexterity", max_weight: 6.0 });
            if meta.can_roll_flat_spirit {
                defs.push(ProbeDef { stat_key: "spirit", label: "Spirit", mod_line: "+25 to Spirit", unit: 25.0, trade_id: "explicit.stat_3981240776", max_weight: 18.0 });
            }
            if meta.archetype == SlotArchetype::Armour {
                defs.push(ProbeDef { stat_key: "local_flat_es", label: "Local Flat ES", mod_line: "+50 to maximum Energy Shield", unit: 50.0, trade_id: "explicit.stat_4052037485", max_weight: 6.0 });
                defs.push(ProbeDef { stat_key: "local_inc_es", label: "Local % ES", mod_line: "40% increased Energy Shield", unit: 40.0, trade_id: "explicit.stat_4015621042", max_weight: 4.5 });
            } else {
                defs.push(ProbeDef { stat_key: "global_flat_es", label: "Flat Energy Shield", mod_line: "+50 to maximum Energy Shield", unit: 50.0, trade_id: "pseudo.pseudo_total_energy_shield", max_weight: 6.0 });
            }
            if meta.can_roll_global_inc_es {
                defs.push(ProbeDef { stat_key: "global_inc_es", label: "% Increased Max ES", mod_line: "20% increased maximum Energy Shield", unit: 20.0, trade_id: "pseudo.pseudo_increased_energy_shield", max_weight: 10.0 });
            }
            if meta.can_roll_minion_levels && uses_minions {
                defs.push(ProbeDef { stat_key: "minion_lvl", label: "+Minion Skill Levels", mod_line: "+1 to Level of all Minion Skills", unit: 1.0, trade_id: "explicit.stat_2162097452", max_weight: 45.0 });
            }
            if meta.can_roll_spell_levels && !uses_minions {
                defs.push(ProbeDef { stat_key: "spell_lvl", label: "+Spell Skill Levels", mod_line: "+1 to Level of all Spell Skills", unit: 1.0, trade_id: "explicit.stat_124131830", max_weight: 45.0 });
            }
            if meta.can_roll_cast_speed && !uses_minions {
                defs.push(ProbeDef { stat_key: "cast_speed", label: "Cast Speed", mod_line: "15% increased Cast Speed", unit: 15.0, trade_id: "explicit.stat_2891184298", max_weight: 8.0 });
            }
            if meta.can_roll_ms {
                defs.push(ProbeDef { stat_key: "ms", label: "Movement Speed", mod_line: "30% increased Movement Speed", unit: 30.0, trade_id: "pseudo.pseudo_increased_movement_speed", max_weight: 6.0 });
            }
        } else if meta.archetype == SlotArchetype::Sceptre {
            defs.push(ProbeDef { stat_key: "minion_lvl", label: "+Minion Skill Levels", mod_line: "+1 to Level of all Minion Skills", unit: 1.0, trade_id: "explicit.stat_2162097452", max_weight: 150.0 });
            defs.push(ProbeDef { stat_key: "inc_spirit", label: "% Increased Spirit (Local)", mod_line: "40% increased Spirit", unit: 40.0, trade_id: "explicit.stat_3984865854", max_weight: 12.0 });
            defs.push(ProbeDef { stat_key: "local_flat_spirit", label: "Flat Spirit (Local)", mod_line: "+30 to Spirit", unit: 30.0, trade_id: "explicit.stat_2704225257", max_weight: 12.0 });
            defs.push(ProbeDef { stat_key: "ally_dmg", label: "Allies in Presence % Damage", mod_line: "Allies in your Presence deal 40% increased Damage", unit: 40.0, trade_id: "explicit.stat_1798257884", max_weight: 8.0 });
            defs.push(ProbeDef { stat_key: "ally_as", label: "Allies in Presence Attack Speed", mod_line: "Allies in your Presence have 15% increased Attack Speed", unit: 15.0, trade_id: "explicit.stat_1998951374", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_cs", label: "Allies in Presence Cast Speed", mod_line: "Allies in your Presence have 15% increased Cast Speed", unit: 15.0, trade_id: "explicit.stat_289128254", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_add_phys", label: "Allies Added Attack Physical", mod_line: "Allies in your Presence deal 25 to 45 added Attack Physical Damage", unit: 35.0, trade_id: "explicit.stat_1574590649", max_weight: 12.0 });
            defs.push(ProbeDef { stat_key: "ally_add_fire", label: "Allies Added Attack Fire", mod_line: "Allies in your Presence deal 25 to 45 added Attack Fire Damage", unit: 35.0, trade_id: "explicit.stat_849987426", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_add_cold", label: "Allies Added Attack Cold", mod_line: "Allies in your Presence deal 25 to 45 added Attack Cold Damage", unit: 35.0, trade_id: "explicit.stat_2347036682", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_add_light", label: "Allies Added Attack Lightning", mod_line: "Allies in your Presence deal 25 to 45 added Attack Lightning Damage", unit: 35.0, trade_id: "explicit.stat_2854751904", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_add_chaos", label: "Allies Added Attack Chaos", mod_line: "Allies in your Presence deal 25 to 45 added Attack Chaos Damage", unit: 35.0, trade_id: "explicit.stat_262946222", max_weight: 12.0 });
            defs.push(ProbeDef { stat_key: "ally_extra_chaos", label: "Allies Gain % Extra Chaos", mod_line: "Allies in your Presence Gain 15% of Damage as Extra Chaos Damage", unit: 15.0, trade_id: "explicit.stat_4258251165", max_weight: 14.0 });
            defs.push(ProbeDef { stat_key: "ally_extra_fire", label: "Allies Gain % Extra Fire", mod_line: "Allies in your Presence Gain 15% of Damage as Extra Fire Damage", unit: 15.0, trade_id: "explicit.stat_2173791158", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_cdr", label: "You & Allies Cooldown Recovery", mod_line: "You and Allies in your Presence have 15% increased Cooldown Recovery Rate", unit: 15.0, trade_id: "explicit.stat_36954843", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "ally_crit", label: "Allies Crit Chance", mod_line: "Allies in your Presence have 20% increased Critical Hit Chance", unit: 20.0, trade_id: "explicit.stat_1250712710", max_weight: 4.0 });
            defs.push(ProbeDef { stat_key: "ally_crit_dmg", label: "Allies Crit Damage Bonus", mod_line: "Allies in your Presence have +20% to Critical Damage Bonus", unit: 20.0, trade_id: "explicit.stat_3057012405", max_weight: 4.0 });
            defs.push(ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 4.0 });
            defs.push(ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 4.0 });
            defs.push(ProbeDef { stat_key: "mana", label: "Maximum Mana", mod_line: "+100 to maximum Mana", unit: 100.0, trade_id: "pseudo.pseudo_total_mana", max_weight: 2.0 });
        } else if meta.archetype == SlotArchetype::CasterWeapon {
            defs.push(ProbeDef { stat_key: "spell_lvl", label: "+Spell Skill Levels", mod_line: "+1 to Level of all Spell Skills", unit: 1.0, trade_id: "explicit.stat_124131830", max_weight: 50.0 });
            defs.push(ProbeDef { stat_key: "spell_dmg", label: "% Increased Spell Damage", mod_line: "60% increased Spell Damage", unit: 60.0, trade_id: "explicit.stat_2974417149", max_weight: 5.0 });
            defs.push(ProbeDef { stat_key: "cast_speed", label: "Cast Speed", mod_line: "20% increased Cast Speed", unit: 20.0, trade_id: "explicit.stat_2891184298", max_weight: 8.0 });
            defs.push(ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance", mod_line: "50% increased Critical Hit Chance", unit: 50.0, trade_id: "explicit.stat_587431675", max_weight: 5.0 });
            defs.push(ProbeDef { stat_key: "mana", label: "Maximum Mana", mod_line: "+100 to maximum Mana", unit: 100.0, trade_id: "pseudo.pseudo_total_mana", max_weight: 2.0 });
            defs.push(ProbeDef { stat_key: "int", label: "Intelligence", mod_line: "+30 to Intelligence", unit: 30.0, trade_id: "pseudo.pseudo_total_intelligence", max_weight: 4.0 });
        } else {
            // AttackWeapon (Mace / Bow / Crossbow / Quarterstaff / Spear / Sword / Axe / Dagger / Claw / Flail).
            defs.push(ProbeDef { stat_key: "phys_dmg", label: "% Increased Physical Damage", mod_line: "80% increased Physical Damage", unit: 80.0, trade_id: "explicit.stat_1509134228", max_weight: 6.0 });
            defs.push(ProbeDef { stat_key: "attack_speed", label: "Attack Speed (Local)", mod_line: "15% increased Attack Speed", unit: 15.0, trade_id: "explicit.stat_210067635", max_weight: 10.0 });
            defs.push(ProbeDef { stat_key: "crit_chance", label: "Critical Hit Chance", mod_line: "25% increased Critical Hit Chance", unit: 25.0, trade_id: "explicit.stat_587431675", max_weight: 6.0 });
            defs.push(ProbeDef { stat_key: "str", label: "Strength", mod_line: "+30 to Strength", unit: 30.0, trade_id: "pseudo.pseudo_total_strength", max_weight: 4.0 });
            defs.push(ProbeDef { stat_key: "dex", label: "Dexterity", mod_line: "+30 to Dexterity", unit: 30.0, trade_id: "pseudo.pseudo_total_dexterity", max_weight: 4.0 });
        }

        // Spirit marginal value per +1 Spirit: scales down smoothly when build already has lots
        // of unreserved Spirit headroom (e.g. +232 unreserved Spirit doesn't starve for Spirit).
        let spirit_dps_pct_per_pt = if uses_minions && base_spirit_res > 0.0 {
            if base_spirit_unres <= 40.0 {
                0.35
            } else if base_spirit_unres <= 100.0 {
                0.20
            } else {
                0.08
            }
        } else if base_spirit_res > 0.0 && base_spirit_unres <= 40.0 {
            0.12
        } else {
            0.0
        };

        let mut probes = Vec::with_capacity(defs.len());
        let mut raw_scores: BTreeMap<&'static str, (f64, String, &'static str, &'static str, f64)> = BTreeMap::new();

        for d in &defs {
            token.check("weights")?;
            let modded_item = format!("{}\n{}\n", base_item_raw.trim_end(), d.mod_line);
            let edits = [OverlayEdit::ReplaceItem {
                slot: meta.pob_slot.to_owned(),
                raw: modded_item,
            }];
            let Ok(res) = overlay::whatif(&eng, &snap, &edits, &w_opts) else {
                continue;
            };
            let dps_delta = res.delta.get(dps_stat).copied().flatten().unwrap_or(0.0) - zp_d_dps;
            let dps_pct = if base_dps > 0.0 { (dps_delta / base_dps) * 100.0 } else { 0.0 };
            let ehp_delta = res.delta.get("TotalEHP").copied().flatten().unwrap_or(0.0) - zp_d_ehp;
            let ehp_pct = (ehp_delta / base_ehp) * 100.0;
            let life_delta = res.delta.get("Life").copied().flatten().unwrap_or(0.0) - zp_d_life;
            let es_delta = res.delta.get("EnergyShield").copied().flatten().unwrap_or(0.0) - zp_d_es;
            let mana_delta = res.delta.get("Mana").copied().flatten().unwrap_or(0.0) - zp_d_mana;
            let spirit_delta = res.delta.get("Spirit").copied().flatten().unwrap_or(0.0) - zp_d_spirit;

            let effective_dps_pct = dps_pct + spirit_delta.max(0.0) * spirit_dps_pct_per_pt;

            let mana_sustain_bonus = if mana_delta > 0.5 && base_mana > 0.0 {
                (mana_delta / base_mana.max(400.0)) * 100.0 * 0.14
            } else {
                0.0
            };

            let mut score_total = (effective_dps_pct * w_dps) + (ehp_pct * w_ehp) + mana_sustain_bonus;
            if d.stat_key == "ms" {
                score_total = score_total.max(6.0);
            }
            if matches!(d.stat_key, "fire_res" | "cold_res" | "light_res") {
                let (cur, over) = match d.stat_key {
                    "fire_res" => (base_fire, base_fire_over),
                    "cold_res" => (base_cold, base_cold_over),
                    _ => (base_light, base_light_over),
                };
                if cur < 75.0 {
                    score_total = score_total.max((75.0 - cur).min(35.0) * 0.28 * w_ehp);
                } else if over < 25.0 {
                    score_total = score_total.max(4.5 * w_ehp);
                } else {
                    score_total = score_total.max(2.5 * w_ehp);
                }
            }
            if d.stat_key == "chaos_res" && !is_ci && base_chaos < 75.0 {
                score_total = score_total.max(5.5 * w_ehp);
            }

            let per_unit = (score_total / d.unit).max(0.0);
            let reason = if matches!(d.stat_key, "spirit" | "inc_spirit" | "local_flat_spirit") && spirit_delta > 0.5 {
                format!("+{:.0} Spirit -> +{:.1}% est. army DPS", spirit_delta, effective_dps_pct)
            } else if d.stat_key == "life" && spirit_delta > 0.5 && es_delta > 1.0 {
                format!("+{:.0} Life -> +{:.0} ES & +{:.1} Spirit (Beidat double-dip!)", d.unit, es_delta, spirit_delta)
            } else if d.stat_key == "ms" {
                "Clear speed & dodge mobility".to_owned()
            } else if es_delta > 1.0 && dps_pct.abs() < 0.05 {
                format!("+{:.0} ES ({:+.2}% EHP)", es_delta, ehp_pct)
            } else if dps_pct.abs() >= 0.05 {
                format!("{:+.2}% DPS, {:+.2}% EHP", dps_pct, ehp_pct)
            } else if mana_delta > 1.0 {
                format!("+{:.0} Mana sustain", mana_delta)
            } else if d.stat_key == "int" && mana_delta.abs() < 0.1 && es_delta.abs() < 0.1 && dps_pct.abs() < 0.05 {
                "0 gain (Enfolding Dawn / no Int scaling)".to_owned()
            } else if ehp_pct.abs() >= 0.05 {
                format!("{:+.2}% EHP", ehp_pct)
            } else {
                "Resist swap headroom".to_owned()
            };

            probes.push(ProbeEntry {
                stat_key: d.stat_key.to_owned(),
                mod_line: d.mod_line.to_owned(),
                unit: d.unit,
                dps_pct: (dps_pct * 100.0).round() / 100.0,
                ehp_pct: (ehp_pct * 100.0).round() / 100.0,
                life_delta: life_delta.round(),
                es_delta: es_delta.round(),
                mana_delta: mana_delta.round(),
                spirit_delta: (spirit_delta * 10.0).round() / 10.0,
                per_unit_score: (per_unit * 1000.0).round() / 1000.0,
            });
            raw_scores.insert(d.stat_key, (per_unit, reason, d.label, d.trade_id, d.max_weight));
        }

        // Smooth continuous defensive/offensive scale normalization (no 0.005 cliff or ES/CI blowup).
        let life_raw = raw_scores.get("life").map(|x| x.0).unwrap_or(0.0);
        let flat_es_raw = raw_scores
            .get("global_flat_es")
            .or_else(|| raw_scores.get("local_flat_es"))
            .map(|x| x.0)
            .unwrap_or(0.0);
        let ele_raw_max = ["fire_res", "cold_res", "light_res"]
            .iter()
            .filter_map(|k| raw_scores.get(k).map(|x| x.0))
            .fold(0.0_f64, f64::max);
        let scale = if is_defensive_slot {
            let anchor = life_raw
                .max(flat_es_raw / 2.2)
                .max(ele_raw_max / 2.2)
                .max(0.03);
            (1.2 / anchor).clamp(4.0, 35.0)
        } else {
            let max_off = raw_scores
                .iter()
                .filter(|(k, _)| !matches!(**k, "minion_lvl" | "spell_lvl"))
                .map(|(_, x)| x.0)
                .fold(0.0_f64, f64::max)
                .max(0.05);
            (2.5 / max_off).clamp(2.0, 25.0)
        };

        let mut weights: Vec<WeightEntry> = Vec::new();
        let mut hard_filters: Vec<Value> = Vec::new();
        let mut hard_filter_desc: Vec<String> = Vec::new();

        // Optional hard filter for +Minion Skills on Amulet / Helmet / Sceptre when minion build.
        let auto_minion_min = params.min_minion.or_else(|| {
            if uses_minions && meta.pob_slot == "Amulet" {
                Some(3)
            } else if uses_minions && meta.pob_slot == "Helmet" {
                Some(2)
            } else if uses_minions && meta.archetype == SlotArchetype::Sceptre {
                Some(3)
            } else {
                None
            }
        });
        let minion_hard_filtered = auto_minion_min.is_some_and(|m| m > 0) && meta.can_roll_minion_levels;
        if minion_hard_filtered {
            let mmin = auto_minion_min.unwrap();
            hard_filters.push(json!({
                "id": "explicit.stat_2162097452",
                "value": { "min": mmin }
            }));
            hard_filter_desc.push(format!("+{mmin} to Level of all Minion Skills"));
        }

        // Flat Spirit weight on Amulet / Body Armour (implicit Solar + explicit + desecrated).
        if let Some((raw, reason, _, _, cap)) = raw_scores.get("spirit") {
            let w = round_clean((raw * scale).clamp(0.0, *cap));
            if w >= 0.5 {
                if meta.pob_slot == "Amulet" {
                    weights.push(WeightEntry {
                        id: "implicit.stat_3981240776".into(),
                        label: "Spirit (Implicit / Solar)".into(),
                        weight: w,
                        reason: reason.clone(),
                    });
                }
                weights.push(WeightEntry {
                    id: "explicit.stat_3981240776".into(),
                    label: "Spirit (Explicit)".into(),
                    weight: w,
                    reason: reason.clone(),
                });
                weights.push(WeightEntry {
                    id: "desecrated.stat_3981240776".into(),
                    label: "Spirit (Desecrated)".into(),
                    weight: w,
                    reason: reason.clone(),
                });
            }
        }

        // Resistances (defensive slots only — never emitted on Sceptres/Wands/Weapons!).
        if is_defensive_slot {
            if flux_enabled {
                let ele_w = round_clean((ele_raw_max * scale).clamp(1.5, 4.5));
                if !is_ci {
                    let chaos_raw = raw_scores.get("chaos_res").map(|x| x.0).unwrap_or(0.0);
                    let chaos_w = if base_chaos < 75.0 {
                        round_clean((chaos_raw * scale).max(ele_w * 1.8).clamp(2.5, 8.0))
                    } else {
                        // Already Chaos-capped (75%): keep modest swap-headroom weight, never force 8.0.
                        round_clean((chaos_raw * scale).max(ele_w * 0.85).clamp(1.2, 3.5))
                    };
                    let chaos_reason = if base_chaos < 75.0 {
                        format!("Uncapped ({base_chaos:.0}%): 1.8x Ele Res (Void Flux {:.1}c + ~2:1 tier swap)", flux_prices.void)
                    } else {
                        format!("Capped ({base_chaos:.0}%): swap-headroom weight (Void Flux {:.1}c)", flux_prices.void)
                    };
                    weights.push(WeightEntry {
                        id: "pseudo.pseudo_total_chaos_resistance".into(),
                        label: "Chaos Resistance".into(),
                        weight: chaos_w,
                        reason: chaos_reason,
                    });
                }
                weights.push(WeightEntry {
                    id: "pseudo.pseudo_total_elemental_resistance".into(),
                    label: "Total Elemental Resistance (Any — Fluxable!)".into(),
                    weight: ele_w,
                    reason: format!(
                        "Buy cheap Cold/Light Res & flip via Blazing {:.1}c / Crackling {:.1}c / Chilling {:.1}c Flux",
                        flux_prices.blazing, flux_prices.crackling, flux_prices.chilling
                    ),
                });
            } else {
                for k in ["chaos_res", "fire_res", "cold_res", "light_res"] {
                    if let Some((raw, reason, label, tid, cap)) = raw_scores.get(k) {
                        let w = round_clean((raw * scale).clamp(0.0, *cap));
                        if w >= 0.25 {
                            weights.push(WeightEntry {
                                id: (*tid).to_owned(),
                                label: (*label).to_owned(),
                                weight: w,
                                reason: reason.clone(),
                            });
                        }
                    }
                }
            }
        }

        // Attributes (Str / Dex / Int) are fungible in PoE2 because passive tree travel nodes can
        // be freely flipped between Str/Dex/Int: fold into a single `pseudo.pseudo_total_attributes`
        // weight priced at the build's best attribute marginal value.
        let attr_best = ["str", "dex", "int"]
            .iter()
            .filter_map(|k| raw_scores.get(k).map(|x| (*k, x.0, x.1.as_str(), x.4)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((best_k, best_raw, best_reason, best_cap)) = attr_best {
            let w = round_clean((best_raw * scale).clamp(0.0, best_cap));
            if w >= 0.20 {
                let best_name = match best_k {
                    "str" => "Strength",
                    "dex" => "Dexterity",
                    _ => "Intelligence",
                };
                weights.push(WeightEntry {
                    id: "pseudo.pseudo_total_attributes".into(),
                    label: "Total Attributes (Any — Tree-Fungible!)".into(),
                    weight: w,
                    reason: format!("Fungible via tree travel nodes -> flip to {best_name} ({best_reason})"),
                });
            }
        }

        // Remaining non-resist, non-flat-spirit, non-attribute stats.
        let skip_keys = ["spirit", "fire_res", "cold_res", "light_res", "chaos_res", "str", "dex", "int"];
        for d in &defs {
            if skip_keys.contains(&d.stat_key) {
                continue;
            }
            if d.stat_key == "minion_lvl" && minion_hard_filtered && meta.archetype != SlotArchetype::Sceptre {
                continue;
            }
            let Some((raw, reason, label, tid, cap)) = raw_scores.get(d.stat_key) else {
                continue;
            };
            let w = round_clean((raw * scale).clamp(0.0, *cap));
            if w < 0.20 {
                continue;
            }
            weights.push(WeightEntry {
                id: (*tid).to_owned(),
                label: (*label).to_owned(),
                weight: w,
                reason: reason.clone(),
            });
            // Sceptres frequently roll `{desecrated} #% increased Spirit` in PoE2 1.0.
            if d.stat_key == "inc_spirit" && meta.archetype == SlotArchetype::Sceptre {
                weights.push(WeightEntry {
                    id: "desecrated.stat_3984865854".into(),
                    label: "% Increased Spirit (Desecrated)".into(),
                    weight: w,
                    reason: reason.clone(),
                });
            }
        }

        weights.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal));

        // Build exact PoE2 Trade2 Weighted Sum query JSON.
        let mut filters_obj = serde_json::Map::new();
        filters_obj.insert(
            "type_filters".into(),
            json!({ "filters": { "category": { "option": meta.trade_category } } }),
        );
        let auto_min_es = params.min_es.or_else(|| {
            if base_es > base_life * 0.8 && meta.archetype == SlotArchetype::Armour {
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
        });
        if let Some(es_min) = auto_min_es {
            if es_min > 0 && meta.archetype == SlotArchetype::Armour {
                filters_obj.insert(
                    "equipment_filters".into(),
                    json!({ "filters": { "es": { "min": es_min } } }),
                );
                hard_filter_desc.push(format!(">= {es_min} ES (Q20 projected)"));
            }
        }
        if flux_enabled && is_defensive_slot {
            filters_obj.insert(
                "misc_filters".into(),
                json!({ "filters": { "corrupted": { "option": "false" } } }),
            );
            hard_filter_desc.push("Uncorrupted (Fluxable)".into());
        }
        if let Some(mp) = params.max_price {
            if mp > 0.0 {
                filters_obj.insert(
                    "trade_filters".into(),
                    json!({ "filters": { "price": { "max": mp, "option": currency } } }),
                );
            }
        }

        // Put the `weight` group FIRST at index 0 so `sort.statgroup.0` works cleanly on GGG Trade2
        // (GGG Trade2 rejects `Unknown sort key: statgroup.1` when `and` precedes `weight`).
        let mut stats_groups: Vec<Value> = Vec::new();
        let weight_filters: Vec<Value> = weights
            .iter()
            .map(|w| json!({ "id": w.id, "value": { "weight": w.weight } }))
            .collect();
        let min_weight = params.min_weight.unwrap_or(match meta.archetype {
            SlotArchetype::Sceptre => 200.0,
            SlotArchetype::CasterWeapon | SlotArchetype::AttackWeapon => 100.0,
            _ => match meta.pob_slot {
                "Amulet" => 120.0,
                "Helmet" => 150.0,
                "Gloves" => 200.0,
                _ => 140.0,
            },
        });
        stats_groups.push(json!({
            "type": "weight",
            "value": { "min": min_weight },
            "filters": weight_filters,
        }));
        if !hard_filters.is_empty() {
            stats_groups.push(json!({
                "type": "and",
                "filters": hard_filters,
            }));
        }

        let mut sort_obj = serde_json::Map::new();
        sort_obj.insert("statgroup.0".into(), json!("desc"));

        let trade_query = json!({
            "query": {
                "status": { "option": "securable" },
                "filters": Value::Object(filters_obj),
                "stats": stats_groups,
            },
            "sort": Value::Object(sort_obj),
        });
        let q_str = serde_json::to_string(&trade_query).unwrap_or_else(|_| "{}".into());
        let trade_url = format!(
            "https://www.pathofexile.com/trade2/search/poe2/{}?q={}",
            url_encode(league),
            url_encode(&q_str)
        );

        Ok(json!({
            "schema": SCHEMA,
            "pack_hash": self.pack.pack_hash(),
            "slot": meta.pob_slot,
            "category": meta.trade_category,
            "league": league,
            "mode": mode,
            "dps_metric": dps_stat,
            "flux_enabled": flux_enabled && is_defensive_slot,
            "flux_prices_c": {
                "blazing": flux_prices.blazing,
                "crackling": flux_prices.crackling,
                "chilling": flux_prices.chilling,
                "void": flux_prices.void,
            },
            "baseline": {
                "dps": base_dps,
                "ehp": base_ehp,
                "life": base_life,
                "es": base_es,
                "mana": base_mana,
                "spirit": base_spirit,
                "spirit_reserved": base_spirit_res,
                "spirit_unreserved": base_spirit_unres,
                "fire_res": base_fire,
                "cold_res": base_cold,
                "lightning_res": base_light,
                "chaos_res": base_chaos,
                "is_ci": is_ci,
                "uses_minions": uses_minions,
            },
            "hard_filters": hard_filter_desc,
            "min_weight": min_weight,
            "weights": weights,
            "probes": probes,
            "trade_query": trade_query,
            "trade_url": trade_url,
        }))
    }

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
            rules_version: params.rules_version.clone(),
            fulldps: params.fulldps_groups.clone(),
            ..Default::default()
        };
        let rules = calc::summary_rules(&sp)?;
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(pob2_calc::FullDpsSelection::Saved);

        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = c.parser_for(&b.doc.tree_version, rules);
        let opts = pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: params.weapon_set,
                overrides,
                perform: pob2_calc::PerformOptions { rules, ..Default::default() },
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

    /// Score candidate PoE2 1.0 affix mods by exact DPS% / EHP% gain when added to `slot`.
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
            rules_version: params.rules_version.clone(),
            fulldps: params.fulldps_groups.clone(),
            ..Default::default()
        };
        let rules = calc::summary_rules(&sp)?;
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(pob2_calc::FullDpsSelection::Saved);

        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = c.parser_for(&b.doc.tree_version, rules);
        let opts = pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: params.weapon_set,
                overrides,
                perform: pob2_calc::PerformOptions { rules, ..Default::default() },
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

        let pool = trade_affix_pool(slot);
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
            scored.push((score, line.to_string(), dmg_pct, ehp_pct));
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
    #[serde(default, alias = "rulesVersion")]
    pub rules_version: Option<String>,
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
    #[serde(default, alias = "rulesVersion")]
    pub rules_version: Option<String>,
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
        filters["trade_filters"] = json!({ "filters": { "price": { "max": mp, "option": currency } } });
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

fn trade_affix_pool(slot: &str) -> Vec<&'static str> {
    let sl_low = slot.to_ascii_lowercase();
    let mut pool: Vec<&'static str> = vec![
        "+80 to maximum Life",
        "+120 to maximum Mana",
        "20% increased maximum Mana",
        "+35 to Spirit",
        "15% increased Mana Regeneration Rate",
        "+35% to Fire Resistance",
        "+35% to Cold Resistance",
        "+35% to Lightning Resistance",
        "+20% to Chaos Resistance",
        "+25 to Strength",
        "+25 to Dexterity",
        "+25 to Intelligence",
        "+15 to all Attributes",
        "Minions have 25% increased maximum Life",
        "Minions deal 25% increased Damage",
        "Minions have 8% increased Attack and Cast Speed",
        "Minions have +20% to all Elemental Resistances",
        "25% increased Spell Damage",
        "25% increased Elemental Damage with Attacks",
        "25% increased Physical Damage",
        "10% increased Attack Speed",
        "10% increased Cast Speed",
        "25% increased Critical Hit Chance",
        "+25% to Critical Damage Bonus",
    ];
    if sl_low.contains("boots") {
        pool.push("30% increased Movement Speed");
    }
    if sl_low.contains("amulet") || sl_low.contains("weapon") || sl_low.contains("jewel") {
        pool.push("+2 to Level of all Minion Skills");
        pool.push("+2 to Level of all Spell Skills");
        pool.push("+2 to Level of all Attack Skills");
    }
    if sl_low.contains("amulet") || sl_low.contains("ring") || sl_low.contains("jewel") {
        pool.push("Offering Skills have 20% increased Buff effect");
    }
    if sl_low.contains("helmet")
        || sl_low.contains("body")
        || sl_low.contains("gloves")
        || sl_low.contains("boots")
        || sl_low.contains("weapon 2")
    {
        pool.push("+60 to maximum Energy Shield");
        pool.push("40% increased Energy Shield");
        pool.push("40% increased Armour");
        pool.push("40% increased Evasion Rating");
    }
    pool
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
}
