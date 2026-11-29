//! CAP-09 §4 / §5 overlays: `whatif(snapshot, overlay, stats, opts)` over an immutable
//! [`BaseSnapshot`], with the 5-Dimension [`Scorecard`] and the [`RedFlag`] constraint gate.
//!
//! An overlay is an ordered list of [`OverlayEdit`]s. Applying one never mutates the snapshot:
//!
//! - **pure tree edits** (`add_nodes`, `remove_nodes`, `set_attribute_choice`) go through
//!   [`BaseSnapshot::evaluate_tree_delta_req`] (trace-proven stage reuse, bit-exact);
//! - **pure item edits** (`replace_item` / `replace_rune` into an occupied slot, `toggle_flask`,
//!   `toggle_charm`) take the item fast path: the snapshot's config, per-weapon-set effective
//!   tree / tree input and parsed item table are reused, and only the one replaced (or
//!   rune-edited) item is parsed, through [`EquipOverrides`];
//! - **everything else** (`grant_passive`, gems, supports, config, custom mods, main group, Full
//!   DPS selection, mixed overlays) evaluates a non-destructive clone of the BuildDoc and
//!   options, reusing the snapshot's config, tree and parsed items whenever the edits leave them
//!   unchanged (edited items always get a fresh item id, so the cached parse table stays sound).
//!
//! With [`WhatifOptions::debug_verify`] the edited BuildDoc is also evaluated from scratch and
//! every computed output is compared bit for bit (`f64::to_bits`); a difference is a
//! `cache.reuse_mismatch` error diagnostic.

// `Diagnostic` is the engine's error type (as in `item.rs` / `config.rs`).
#![allow(clippy::result_large_err)]

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use pob2_data::{Diagnostic, Pack, Severity};
use pob2_model::{Attribute, BuildDoc, ConfigValue, Item, ModLine, ModSection};
use pob2_mods::ModParser;
use serde_json::Value as J;

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state_parsed, EquipOverrides, EquipmentOptions, EquipmentState};
use crate::fulldps::{finish_pass, full_dps_skill_list_inputs, merge_passes, pass_options, selected, selected_doc, skill_list_weapon_set, BEST_AILMENTS, FullDpsOptions, FullDpsResult, FullDpsSelection, FullDpsSkill, FullDpsTotals, Pass, DOT_DPS_CAP};
use crate::gem::SkillCatalog;
use crate::phase1::{BuildOptions, TreeData};
use crate::phase2::{eval_weapon_set, run_pass1, run_pass2_with_pass1, set_tree, Pass2Skills, Phase2Evaluation, Phase2Options};
use crate::snapshot::{evaluate_build_phase2_edited, evaluate_full_dps_edited, BaseSnapshot, DeltaRequest, TreeEdit};
use crate::tree::TreeInput;
use crate::CAP09;

// ---- Edits ------------------------------------------------------------------------------------

/// One CAP-09 §4 overlay edit. Node ids are tree hashes; socket groups are 1-based (PoB
/// `socketGroupList` order of the active skill set).
#[derive(Debug, Clone, PartialEq)]
pub enum OverlayEdit {
    /// `override.addNodes`: activate as-is (no pathing). `mode` 0 = both weapon sets, 1 = Weapon
    /// Set I, 2 = Weapon Set II.
    AddNodes { ids: Vec<u32>, mode: u8 },
    /// `override.removeNodes` (allocated nodes only).
    RemoveNodes { ids: Vec<u32> },
    /// Attribute choice of an attribute travel node.
    SetAttributeChoice { node: u32, attr: Attribute },
    /// Anoint preview: the Amulet's first enchant line becomes `Allocates <node name>` (an item
    /// replacement, so an existing anoint is replaced, never stacked). Without an equipped
    /// Amulet the node is granted directly (`TreeEdit::grant`).
    GrantPassive { node: u32 },
    /// `override.repSlotName` / `repItem`: PoB item text equipped in `slot`.
    ReplaceItem { slot: String, raw: String },
    /// `repRune`: the augment in socket `socket` of the item in `slot`.
    ///
    /// `socket` is **0-based** (Rust [`crate::item::ItemEdit::SetRune`] / [`EquipOverrides`]);
    /// the PoB oracle's Lua `index` is 1-based, so oracle `index = N` is `socket = N - 1`
    /// ([`edits_from_json`] maps it). `rune = "None"` empties the socket.
    ReplaceRune { slot: String, socket: usize, rune: String },
    ToggleFlask { slot: String },
    ToggleCharm { slot: String },
    /// Gem `index` (1-based) of `group`: rename / level / quality / enabled.
    SetGem { group: u32, index: u32, gem: Option<String>, level: Option<u32>, quality: Option<u32>, enabled: Option<bool> },
    /// Append a support gem to `group` (default level = the gem's natural maximum, quality 0).
    AddSupport { group: u32, gem: String, level: Option<u32> },
    /// Main socket group (BuildDoc selection and evaluation option, so Full DPS starts from the
    /// right weapon set too).
    SetMain { group: u32 },
    /// Exactly these 1-based groups in Full DPS.
    SetFullDps { groups: Vec<u32> },
    /// One ConfigTab input for this query (`None` resets it to the schema default).
    SetConfig { var: String, value: Option<ConfigValue> },
    /// One custom modifier line for this query.
    AddCustomMod { line: String },
}

impl OverlayEdit {
    /// The wire op name (`add_nodes`, `replace_item`, …).
    // @spec CAP-09#4
    pub fn op(&self) -> &'static str {
        match self {
            OverlayEdit::AddNodes { .. } => "add_nodes",
            OverlayEdit::RemoveNodes { .. } => "remove_nodes",
            OverlayEdit::SetAttributeChoice { .. } => "set_attribute_choice",
            OverlayEdit::GrantPassive { .. } => "grant_passive",
            OverlayEdit::ReplaceItem { .. } => "replace_item",
            OverlayEdit::ReplaceRune { .. } => "replace_rune",
            OverlayEdit::ToggleFlask { .. } => "toggle_flask",
            OverlayEdit::ToggleCharm { .. } => "toggle_charm",
            OverlayEdit::SetGem { .. } => "set_gem",
            OverlayEdit::AddSupport { .. } => "add_support",
            OverlayEdit::SetMain { .. } => "set_main",
            OverlayEdit::SetFullDps { .. } => "set_fulldps",
            OverlayEdit::SetConfig { .. } => "set_config",
            OverlayEdit::AddCustomMod { .. } => "add_custom_mod",
        }
    }

    /// `true` for the edits [`BaseSnapshot::evaluate_tree_delta_req`] answers.
    // @spec CAP-09#6.2
    pub fn is_tree(&self) -> bool {
        matches!(self, OverlayEdit::AddNodes { .. } | OverlayEdit::RemoveNodes { .. } | OverlayEdit::SetAttributeChoice { .. })
    }

    /// `true` for the edits the item fast path can answer.
    // @spec CAP-09#6.1
    pub fn is_item(&self) -> bool {
        matches!(self, OverlayEdit::ReplaceItem { .. } | OverlayEdit::ReplaceRune { .. } | OverlayEdit::ToggleFlask { .. } | OverlayEdit::ToggleCharm { .. })
    }
}

/// `overlay.invalid_edit` error.
// @spec CAP-09#11
fn invalid(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::error("overlay.invalid_edit", CAP09, "overlay", msg)
}

/// Attribute from its wire name (`Str` / `Dex` / `Int` or the full name).
// @spec CAP-09#4
fn attribute(s: &str) -> Option<Attribute> {
    match s.trim().to_ascii_lowercase().as_str() {
        "str" | "strength" => Some(Attribute::Str),
        "dex" | "dexterity" => Some(Attribute::Dex),
        "int" | "intelligence" => Some(Attribute::Int),
        _ => None,
    }
}

/// JSON scalar → config value (`null` = reset).
// @spec CAP-10#6.7
fn config_value(v: &J) -> Result<Option<ConfigValue>, Diagnostic> {
    match v {
        J::Null => Ok(None),
        J::Bool(b) => Ok(Some(ConfigValue::Bool(*b))),
        J::Number(n) => Ok(Some(ConfigValue::Number(n.as_f64().unwrap_or(0.0)))),
        J::String(s) => Ok(Some(ConfigValue::String(s.clone()))),
        _ => Err(invalid(format!("config value {v} must be a scalar"))),
    }
}

/// The edits of one oracle / wire edit object (`{"op": "add_nodes", "ids": [..]}`, …). A
/// `set_config` with several inputs yields one [`OverlayEdit::SetConfig`] per input (sorted).
/// `replace_rune.index` is the oracle's 1-based socket ([`OverlayEdit::ReplaceRune`]).
// @spec CAP-09#4, CAP-09#11
pub fn edits_from_json(e: &J) -> Result<Vec<OverlayEdit>, Diagnostic> {
    let op = e.get("op").or_else(|| e.get("kind")).and_then(J::as_str).unwrap_or("");
    let u32_of = |k: &str| e.get(k).and_then(J::as_u64).map(|v| v as u32).ok_or_else(|| invalid(format!("{op} needs {k}")));
    let str_of = |k: &str| e.get(k).and_then(J::as_str).map(str::to_string).ok_or_else(|| invalid(format!("{op} needs {k}")));
    let ids = || -> Result<Vec<u32>, Diagnostic> {
        let a = e.get("ids").and_then(J::as_array).ok_or_else(|| invalid(format!("{op} needs ids")))?;
        a.iter().map(|v| v.as_u64().map(|x| x as u32).or_else(|| v.as_str().and_then(|s| s.parse().ok())).ok_or_else(|| invalid(format!("bad node id {v}")))).collect()
    };
    let one = |x: OverlayEdit| Ok(vec![x]);
    match op {
        "add_nodes" => one(OverlayEdit::AddNodes { ids: ids()?, mode: e.get("mode").and_then(J::as_u64).unwrap_or(0) as u8 }),
        "remove_nodes" => one(OverlayEdit::RemoveNodes { ids: ids()? }),
        "set_attribute_choice" => {
            let a = str_of("attr").or_else(|_| str_of("choice"))?;
            one(OverlayEdit::SetAttributeChoice { node: u32_of("node")?, attr: attribute(&a).ok_or_else(|| invalid(format!("choice must be Str, Dex or Int, got {a:?}")))? })
        }
        "grant_passive" => one(OverlayEdit::GrantPassive { node: u32_of("node")? }),
        "replace_item" => one(OverlayEdit::ReplaceItem { slot: str_of("slot")?, raw: str_of("raw").or_else(|_| str_of("item"))? }),
        "replace_rune" => {
            let index = u32_of("index")?;
            let socket = (index as usize).checked_sub(1).ok_or_else(|| invalid("replace_rune index is 1-based"))?;
            one(OverlayEdit::ReplaceRune { slot: str_of("slot")?, socket, rune: str_of("rune")? })
        }
        "toggle_flask" => one(OverlayEdit::ToggleFlask { slot: str_of("slot")? }),
        "toggle_charm" => one(OverlayEdit::ToggleCharm { slot: str_of("slot")? }),
        "set_gem" => one(OverlayEdit::SetGem {
            group: u32_of("group")?,
            index: u32_of("index")?,
            gem: e.get("gem").or_else(|| e.get("name")).and_then(J::as_str).map(str::to_string),
            level: e.get("level").and_then(J::as_u64).map(|v| v as u32),
            quality: e.get("quality").and_then(J::as_u64).map(|v| v as u32),
            enabled: e.get("enabled").and_then(J::as_bool),
        }),
        "add_support" => one(OverlayEdit::AddSupport { group: u32_of("group")?, gem: str_of("name").or_else(|_| str_of("gem"))?, level: e.get("level").and_then(J::as_u64).map(|v| v as u32) }),
        "set_main" => one(OverlayEdit::SetMain { group: u32_of("group")? }),
        "set_fulldps" => one(OverlayEdit::SetFullDps { groups: e.get("groups").and_then(J::as_array).map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect()).ok_or_else(|| invalid("set_fulldps needs groups"))? }),
        "set_config" => {
            let input = e.get("input").or_else(|| e.get("config")).and_then(J::as_object).ok_or_else(|| invalid("set_config needs input"))?;
            input.iter().map(|(k, v)| Ok(OverlayEdit::SetConfig { var: k.clone(), value: config_value(v)? })).collect()
        }
        "add_custom_mod" => one(OverlayEdit::AddCustomMod { line: str_of("line")? }),
        other => Err(invalid(format!("unknown edit op {other}"))),
    }
}

// ---- Stat selectors ---------------------------------------------------------------------------

/// Suffix of Infernal Legion Full DPS rows.
pub const IL_SUFFIX: &str = "(Infernal Legion)";

/// CAP-09 §13.1 default what-if stats (oracle `DEFAULT_STATS`).
pub const DEFAULT_STATS: [&str; 10] = ["CombinedDPS", "Minion.CombinedDPS", "FullDPS", "IL", "TotalEHP", "Life", "EnergyShield", "Spirit", "Mana", "AllDPS"];

/// Player output keys always accepted as selectors (oracle `core.PLAYER_STATS`).
const PLAYER_STATS: [&str; 38] = [
    "TotalEHP", "Life", "LifeUnreserved", "Mana", "ManaUnreserved", "EnergyShield", "Armour", "Evasion", "Spirit", "PhysicalDamageReduction", "PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken",
    "LightningMaximumHitTaken", "ChaosMaximumHitTaken", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "BlockChance", "SpellBlockChance", "LifeRegenRecovery", "EnergyShieldRegenRecovery", "ManaRegenRecovery",
    "EffectiveMovementSpeedMod", "AverageHit", "Speed", "CritChance", "CritMultiplier", "HitChance", "TotalDPS", "TotalDotDPS", "CombinedDPS", "FullDPS", "FullDotDPS", "Str", "Dex", "Int",
];

/// Minion output keys always accepted after `Minion.` (oracle `core.MINION_STATS`).
const MINION_STATS: [&str; 17] = ["Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "Speed", "AverageHit", "TotalDPS", "TotalDotDPS", "CombinedDPS", "CritChance", "CritMultiplier", "HitChance", "LifeRegenRecovery"];

/// Player keys only `calcs.buildDefenceEstimations` (EHP) writes or rewrites.
const EHP_KEYS: [&str; 6] = ["TotalEHP", "SecondMinimalMaximumHitTaken", "NetLifeRegen", "NetManaRegen", "NetEnergyShieldRegen", "TotalNetRegen"];

/// A CAP-09 §4 stat selector.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum StatSelector {
    /// A CAP-08 player output key (`CombinedDPS`, `FullDPS`, `TotalEHP`, …).
    Key(String),
    /// `Minion.<key>`.
    Minion(String),
    /// Σ `dps` of the Full DPS "Best <Ailment> DPS" rows whose source ends in `(Infernal Legion)`.
    Il,
    /// Player `CombinedDPS` + `Minion.CombinedDPS` (finite-or-0; present if either is).
    AllDps,
    /// The composite `offence/defence` pair (`CalcsTab:CalculateCombinedOffDefStat`).
    OffenceDefence,
}

/// The outputs a selector reads: main evaluation and / or Full DPS.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatSource<'a> {
    pub eval: Option<&'a Phase2Evaluation>,
    pub fulldps: Option<&'a FullDpsResult>,
    /// PoB `usedFullDPS`: `FullDPS` / `FullDotDPS` are outputs only when the base Full DPS had
    /// skills (Calcs.lua:100).
    pub used_full_dps: bool,
}

/// Finite value or `None`.
// @spec CAP-09#4
fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

impl StatSelector {
    /// Parse a selector (`IL`, `AllDPS`, `offence/defence`, `Minion.<key>`, else a key).
    // @spec CAP-09#4
    pub fn parse(s: &str) -> StatSelector {
        match s {
            "IL" => StatSelector::Il,
            "AllDPS" => StatSelector::AllDps,
            "offence/defence" => StatSelector::OffenceDefence,
            _ => match s.strip_prefix("Minion.") {
                Some(k) => StatSelector::Minion(k.to_string()),
                None => StatSelector::Key(s.to_string()),
            },
        }
    }

    /// The selector's wire name.
    // @spec CAP-09#4
    pub fn name(&self) -> String {
        match self {
            StatSelector::Key(k) => k.clone(),
            StatSelector::Minion(k) => format!("Minion.{k}"),
            StatSelector::Il => "IL".into(),
            StatSelector::AllDps => "AllDPS".into(),
            StatSelector::OffenceDefence => "offence/defence".into(),
        }
    }

    /// `true` when the selector needs the EHP stage (`buildDefenceEstimations`).
    // @spec CAP-09#5
    pub fn needs_ehp(&self) -> bool {
        match self {
            StatSelector::Key(k) => EHP_KEYS.contains(&k.as_str()) || k.ends_with("MaximumHitTaken") || k.contains("EHP"),
            _ => false,
        }
    }

    /// `true` when the selector reads the Full DPS result.
    // @spec CAP-09#5, CAP-08#6.6
    pub fn needs_fulldps(&self) -> bool {
        matches!(self, StatSelector::Il) || matches!(self, StatSelector::Key(k) if k == "FullDPS" || k == "FullDotDPS")
    }

    /// `true` when the selector reads the main evaluation.
    // @spec CAP-09#5
    pub fn needs_main(&self) -> bool {
        !self.needs_fulldps()
    }

    /// `true` when the selector is in the always-known set (oracle `known_set`).
    // @spec CAP-09#4, CAP-09#11
    pub fn is_known(&self) -> bool {
        match self {
            StatSelector::Key(k) => PLAYER_STATS.contains(&k.as_str()) || DEFAULT_STATS.contains(&k.as_str()),
            StatSelector::Minion(k) => MINION_STATS.contains(&k.as_str()),
            _ => true,
        }
    }

    /// Value of the selector in `src`: `Ok(None)` when absent (or not finite), `Err` with
    /// `sweep.unknown_stat` for a key that is neither known nor present, and
    /// `sweep.stat_needs_fulldps` for a Full DPS selector without a Full DPS result. The
    /// composite `offence/defence` has no single value (`Ok(None)`; see [`offence_defence`]).
    // @spec CAP-09#4, CAP-09#11, CAP-07#6.5
    pub fn read_stat(&self, src: &StatSource<'_>) -> Result<Option<f64>, Diagnostic> {
        let needs = || Diagnostic::error("sweep.stat_needs_fulldps", CAP09, self.name(), format!("{} needs fulldps = true", self.name()));
        let unknown = || Diagnostic::error("sweep.unknown_stat", CAP09, self.name(), format!("unknown stat selector {}", self.name()));
        let main = |k: &str| src.eval.and_then(|e| finite(e.output(k)));
        let minion = |k: &str| src.eval.and_then(|e| e.minion.as_ref()).and_then(|m| finite(m.output.get(k)));
        match self {
            StatSelector::Il => {
                // PoB's actor rows carry no `source`; only the "Best <Ailment> DPS" rows do
                // (`source = sources.<ailment>`), in BEST_AILMENTS order (Calcs.lua calcFullDPS).
                let f = src.fulldps.ok_or_else(needs)?;
                let rows: Vec<f64> = BEST_AILMENTS.iter().filter_map(|k| f.best_ailments.get(*k)).filter(|b| b.dps > 0.0 && b.source.ends_with(IL_SUFFIX)).map(|b| b.dps).collect();
                Ok((!rows.is_empty()).then(|| rows.iter().sum()))
            }
            StatSelector::AllDps => {
                let (p, m) = (main("CombinedDPS"), minion("CombinedDPS"));
                Ok((p.is_some() || m.is_some()).then(|| p.unwrap_or(0.0) + m.unwrap_or(0.0)))
            }
            StatSelector::OffenceDefence => Ok(None),
            StatSelector::Key(k) if k == "FullDPS" || k == "FullDotDPS" => {
                let f = src.fulldps.ok_or_else(needs)?;
                Ok(src.used_full_dps.then_some(if k == "FullDPS" { f.full_dps } else { f.full_dot_dps }).filter(|v| v.is_finite()))
            }
            StatSelector::Key(k) => {
                let v = main(k);
                if v.is_none() && !self.is_known() {
                    return Err(unknown());
                }
                Ok(v)
            }
            StatSelector::Minion(k) => {
                let v = minion(k);
                if v.is_none() && !self.is_known() {
                    return Err(unknown());
                }
                Ok(v)
            }
        }
    }
}

/// `CalcsTab:CalculateCombinedOffDefStat(original = after, modified = before)` →
/// `(offence, defence)` (CalcsTab.lua:717).
// @spec CAP-09#7.3
pub fn offence_defence(before: &Phase2Evaluation, after: &Phase2Evaluation) -> (f64, f64) {
    let n = |e: &Phase2Evaluation, k: &str| e.output(k).unwrap_or(0.0);
    let es = |e: &Phase2Evaluation| e.output("EnergyShieldRecoveryCap").unwrap_or_else(|| n(e, "EnergyShield"));
    let (o, m) = (after, before);
    let defence = (n(o, "LifeUnreserved") - n(m, "LifeUnreserved")) / f64::max(3000.0, n(m, "Life"))
        + (n(o, "Armour") - n(m, "Armour")) / f64::max(10000.0, n(m, "Armour"))
        + (es(o) - es(m)) / f64::max(3000.0, es(m))
        + (n(o, "Evasion") - n(m, "Evasion")) / f64::max(10000.0, n(m, "Evasion"))
        + (n(o, "LifeRegenRecovery") - n(m, "LifeRegenRecovery")) / 500.0
        + (n(o, "EnergyShieldRegenRecovery") - n(m, "EnergyShieldRegenRecovery")) / 1000.0;
    let dps = |e: &Phase2Evaluation| n(e, "CombinedDPS") + e.minion.as_ref().map_or(0.0, |x| x.output.get("CombinedDPS").unwrap_or(0.0));
    let md = dps(m);
    ((dps(o) - md) / md, defence)
}

// ---- Scorecard & Red Flags --------------------------------------------------------------------

/// The five scorecard dimensions in engine order (`pob2_sdk::SCORECARD_DIMENSIONS`).
pub const SCORECARD_DIMENSIONS: [&str; 5] = ["damage", "ehp", "sustain", "resources", "speed"];

/// Red-Flag codes (`pob2_sdk::RED_FLAG_CODES`).
pub const RED_FLAG_CODES: [&str; 3] = ["resist_uncapped", "attribute_unmet", "spirit_over_reserved"];

/// `(dimension, label, metric stats)` of the scorecard (TS mock `M3_SCORECARD`).
const SCORECARD: [(&str, &str, &[&str]); 5] = [
    ("damage", "Damage", &["CombinedDPS", "FullDPS", "Minion.CombinedDPS"]),
    ("ehp", "EHP & weakest max hit", &["TotalEHP", "PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken", "LightningMaximumHitTaken", "ChaosMaximumHitTaken"]),
    ("sustain", "Net Sustain", &["NetLifeRegen", "NetEnergyShieldRegen", "NetManaRegen", "EnergyShieldRecharge"]),
    ("resources", "Spirit / Mana", &["SpiritUnreserved", "ManaUnreserved"]),
    ("speed", "Speed / Feel", &["Speed", "EffectiveMovementSpeedMod"]),
];

/// Sustain metrics written only by the EHP stage (`ehp.rs`, `buildDefenceEstimations`) and the
/// always-written recovery output each falls back to when the EHP stage did not run.
const SUSTAIN_FALLBACK: [(&str, &str); 3] = [("NetLifeRegen", "LifeRegenRecovery"), ("NetEnergyShieldRegen", "EnergyShieldRegenRecovery"), ("NetManaRegen", "ManaRegenRecovery")];

/// Sustain metric shown only when positive on either side.
const SUSTAIN_IF_POSITIVE: &str = "EnergyShieldRecharge";

/// Max-hit metrics the `ehp` dimension marks the weakest of.
const MAX_HITS: [&str; 5] = ["PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken", "LightningMaximumHitTaken", "ChaosMaximumHitTaken"];

/// One metric of a scorecard dimension (`pob2_sdk::ScorecardMetric`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScorecardMetric {
    pub stat: String,
    pub label: Option<String>,
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub delta: Option<f64>,
    pub pct: Option<f64>,
    /// `Some(true)` on the lowest max-hit metric (after) of the `ehp` dimension.
    pub weakest: Option<bool>,
}

/// One scorecard dimension (`pob2_sdk::ScorecardEntry`); `verdict` is `better` / `worse` /
/// `same` / `mixed` over the metric deltas.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScorecardEntry {
    pub dimension: String,
    pub label: String,
    pub metrics: Vec<ScorecardMetric>,
    pub verdict: Option<String>,
}

/// 5-Dimension Scorecard (`pob2_sdk::Scorecard`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scorecard {
    pub dimensions: Vec<ScorecardEntry>,
}

/// One broken constraint (`pob2_sdk::RedFlag`; `value` / `limit` use the SDK's
/// `Option<Option<f64>>` so absent and `null` stay apart).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RedFlag {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub subject: Option<String>,
    pub stat: Option<String>,
    pub value: Option<Option<f64>>,
    pub limit: Option<Option<f64>>,
}

/// Scorecard metric value: absent / non-finite → `None`.
// @spec CAP-09#5
fn metric_value(stat: &str, src: &StatSource<'_>) -> Option<f64> {
    let sel = StatSelector::parse(stat);
    if sel.needs_fulldps() && src.fulldps.is_none() {
        return None;
    }
    sel.read_stat(src).ok().flatten()
}

/// The key a scorecard metric reads: an EHP-only `Net*Regen` stat falls back to its recovery
/// output unless both sides carry it (so `sustain` is populated with EHP on or off, and before /
/// after always read the same key); `EnergyShieldRecharge` is dropped unless > 0 on a side.
// @spec CAP-09#5
fn sustain_stat<'s>(stat: &'s str, before: &StatSource<'_>, after: &StatSource<'_>) -> Option<&'s str> {
    if stat == SUSTAIN_IF_POSITIVE {
        return [before, after].iter().any(|src| metric_value(stat, src).is_some_and(|v| v > 0.0)).then_some(stat);
    }
    match SUSTAIN_FALLBACK.iter().find(|(net, _)| *net == stat) {
        Some((net, fallback)) if metric_value(net, before).is_none() || metric_value(net, after).is_none() => Some(fallback),
        _ => Some(stat),
    }
}

/// The 5-Dimension Scorecard of `before` → `after`.
// @spec CAP-09#5
pub fn scorecard(before: &StatSource<'_>, after: &StatSource<'_>) -> Scorecard {
    let dimensions = SCORECARD
        .iter()
        .map(|(dimension, label, stats)| {
            let mut metrics: Vec<ScorecardMetric> = stats
                .iter()
                .filter_map(|s| {
                    let s = sustain_stat(s, before, after)?;
                    let (b, a) = (metric_value(s, before), metric_value(s, after));
                    let delta = b.zip(a).map(|(b, a)| a - b);
                    let pct = b.zip(a).filter(|(b, _)| *b != 0.0).map(|(b, a)| (a - b) / b.abs() * 100.0);
                    Some(ScorecardMetric { stat: s.to_string(), label: None, before: b, after: a, delta, pct, weakest: None })
                })
                .collect();
            if *dimension == "ehp" {
                let low = metrics.iter().enumerate().filter(|(_, m)| MAX_HITS.contains(&m.stat.as_str())).filter_map(|(i, m)| m.after.map(|a| (i, a))).fold(None, |acc: Option<(usize, f64)>, (i, a)| match acc {
                    Some((_, x)) if x <= a => acc,
                    _ => Some((i, a)),
                });
                if let Some((i, _)) = low {
                    metrics[i].weakest = Some(true);
                }
            }
            let up = metrics.iter().any(|m| m.delta.is_some_and(|d| d > 0.0));
            let down = metrics.iter().any(|m| m.delta.is_some_and(|d| d < 0.0));
            let verdict = match (up, down) {
                (true, true) => "mixed",
                (true, false) => "better",
                (false, true) => "worse",
                (false, false) => "same",
            };
            ScorecardEntry { dimension: dimension.to_string(), label: label.to_string(), metrics, verdict: Some(verdict.to_string()) }
        })
        .collect();
    Scorecard { dimensions }
}

/// Red Flags of an evaluation: elemental resistance below its maximum, attribute below the
/// equipped gear's / gems' requirement, Spirit over-reserved.
// @spec CAP-09#5
pub fn red_flags(after: &Phase2Evaluation) -> Vec<RedFlag> {
    let mut out = Vec::new();
    let flag = |code: &str, severity: Severity, subject: &str, stat: &str, value: f64, limit: f64, message: String| RedFlag {
        code: code.into(),
        severity,
        message,
        subject: Some(subject.into()),
        stat: Some(stat.into()),
        value: Some(Some(value)),
        limit: Some(Some(limit)),
    };
    for r in ["FireResist", "ColdResist", "LightningResist"] {
        if let Some(v) = finite(after.output(r)) {
            // The engine writes no `<E>ResistMax` output; the cap is `<E>Resist + Missing<E>Resist`
            // (CalcDefence: `Missing<E>Resist = max - final`).
            let limit = finite(after.output(&format!("{r}Max"))).or_else(|| finite(after.output(&format!("Missing{r}"))).map(|m| v + m)).unwrap_or(75.0);
            if v < limit {
                out.push(flag("resist_uncapped", Severity::Warning, r, r, v, limit, format!("{r} {v}% is below the {limit}% cap")));
            }
        }
    }
    for a in ["Str", "Dex", "Int"] {
        let need = finite(after.output(&format!("Req{a}"))).unwrap_or(0.0);
        if let Some(v) = finite(after.output(a)) {
            if v < need {
                out.push(flag("attribute_unmet", Severity::Error, a, a, v, need, format!("{a} {v} is below the {need} required by equipped gear")));
            }
        }
    }
    if let Some(sp) = finite(after.output("SpiritUnreserved")) {
        if sp < 0.0 {
            out.push(flag("spirit_over_reserved", Severity::Error, "Spirit", "SpiritUnreserved", sp, 0.0, format!("Spirit over-reserved by {}", -sp)));
        }
    }
    out
}

// ---- What-if ----------------------------------------------------------------------------------

/// `whatif` options (CAP-09 §5).
#[derive(Debug, Clone)]
pub struct WhatifOptions {
    /// Stat selectors; empty = [`DEFAULT_STATS`].
    pub stats: Vec<String>,
    /// Allow Full DPS (default `true`); `false` with a Full DPS selector is
    /// `sweep.stat_needs_fulldps`. Full DPS runs only when a selector (or the scorecard) reads it.
    pub fulldps: bool,
    /// Force the EHP stage on / off; `None` = only when a selector (or the scorecard) needs it.
    pub ehp: Option<bool>,
    /// Attach the 5-Dimension Scorecard (and the Red Flags).
    pub scorecard: bool,
    /// Re-evaluate the edited BuildDoc from scratch and compare every output bit for bit.
    pub debug_verify: bool,
}

impl Default for WhatifOptions {
    // @spec CAP-09#5
    fn default() -> Self {
        WhatifOptions { stats: Vec::new(), fulldps: true, ehp: None, scorecard: false, debug_verify: false }
    }
}

/// Which evaluation path answered a [`whatif`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhatifPath {
    /// Empty overlay: the snapshot's own outputs.
    Base,
    /// [`BaseSnapshot::evaluate_tree_delta_req`].
    Tree,
    /// Item fast path (config, tree and parsed items reused).
    Item,
    /// Cloned BuildDoc / options.
    General,
}

/// The innate item-skill notices of an item swap (CAP-06 §8), from the evaluation diagnostics
/// before and after it: every `skill.innate_*` (group re-bound to the new item's skill, or disabled
/// because the item grants none) plus the `skill.support_ineligible` notices that are new — the
/// kept supports that cannot support the re-bound skill. Shared by `whatif` and the session
/// `replace_item` edit.
// @spec CAP-06#8, CAP-09#4
pub fn innate_swap_diagnostics(before: &[Diagnostic], after: &[Diagnostic]) -> Vec<Diagnostic> {
    let seen: BTreeSet<(&str, &str)> = before.iter().map(|d| (d.code.as_str(), d.message.as_str())).collect();
    after.iter().filter(|d| d.code.starts_with("skill.innate_") || (d.code == "skill.support_ineligible" && !seen.contains(&(d.code.as_str(), d.message.as_str())))).cloned().collect()
}

/// CAP-09 DeltaResult of one overlay: per selector `before` / `after` / `delta` / `pct`
/// (absent → value 0 plus a `sweep.stat_absent` info; `pct = None` when `before = 0`), the
/// scorecard, the Red Flags of the edited build and the diagnostics.
#[derive(Debug, Clone, Default)]
pub struct WhatifResult {
    pub before: BTreeMap<String, Option<f64>>,
    pub after: BTreeMap<String, Option<f64>>,
    pub delta: BTreeMap<String, Option<f64>>,
    pub pct: BTreeMap<String, Option<f64>>,
    pub scorecard: Option<Scorecard>,
    pub red_flags: Vec<RedFlag>,
    pub diagnostics: Vec<Diagnostic>,
    /// Path taken (`None` only for a default value).
    pub path: Option<WhatifPath>,
}

/// Engine handles a [`whatif`] reads (all owned by the caller, shared across calls).
#[derive(Debug, Clone, Copy)]
pub struct Engine<'a> {
    pub pack: &'a Pack,
    pub game: &'a GameData,
    pub parser: &'a ModParser,
    pub tree: &'a TreeData,
    pub cat: &'a SkillCatalog,
}

/// The validated overlay: its tree edit, the equivalent equipment overrides, option edits and
/// the facts that pick the evaluation path. The edited BuildDoc is built on demand.
#[derive(Debug, Default)]
struct Plan<'e> {
    edits: &'e [OverlayEdit],
    tree_edit: TreeEdit,
    overrides: EquipOverrides,
    /// The overrides alone express every item edit and the tree is unchanged by them.
    item_fast: bool,
    /// An item edit changes what the tree reads (granted passives, point mods, jewels).
    item_tree_change: bool,
    has_item: bool,
    /// Gem / support / main / Full DPS / config / custom mod / anoint edits.
    has_general: bool,
    config_changed: bool,
    main: Option<u32>,
    selection: Option<FullDpsSelection>,
    overrides_cfg: Vec<(String, Option<ConfigValue>)>,
    custom_lines: Vec<String>,
    /// Item id the edited BuildDoc's next new item gets.
    next_id: u32,
}

/// `true` when two items' tree facts (granted passives, point mods) are equal and neither is a
/// jewel slot: the effective tree cannot change by swapping them.
// @spec CAP-09#6.1, CAP-04#6.4
fn tree_neutral(eng: &Engine<'_>, slot: &str, old: &Item, new: &Item) -> bool {
    if slot.starts_with("Jewel ") {
        return false;
    }
    let g = &eng.tree.ctx.graph;
    let (a, b) = (pob2_tree::jewel::item_facts(eng.pack, g, eng.parser, old, slot), pob2_tree::jewel::item_facts(eng.pack, g, eng.parser, new, slot));
    let points = |f: &pob2_tree::jewel::ItemFacts| f.mods.iter().any(|m| m.name == "ExtraPoints" || m.name == "PassivePointsToWeaponSetPoints");
    a.granted == b.granted && !points(&a) && !points(&b) && a.from_nothing == b.from_nothing && a.alternate_class_start == b.alternate_class_start
}

/// The equipped item of `slot` in the active item set.
// @spec CAP-05#4.4
fn slot_item<'d>(doc: &'d BuildDoc, slot: &str) -> Option<(u32, &'d Item)> {
    let id = doc.active_item_set()?.slot(slot).filter(|id| *id != 0)?;
    doc.items.get(&id).map(|it| (id, it))
}

/// Parse raw PoB or PoE2 Ctrl+C clipboard item text for a `replace_item` edit, resolving magic
/// / normal affix-wrapped base names against `game.bases` (CAP-02 §6.2, §8).
// @spec CAP-02#6.2, CAP-02#8, CAP-09#4
fn parse_replacement_item(game: &GameData, id: u32, raw: &str) -> Item {
    let mut item = pob2_model::itemtext::parse(id, raw);
    if game.base(&item.base_name).is_none() && !item.rarity.has_title() {
        let full = item.display_name();
        let best = game
            .bases
            .keys()
            .filter(|bn| !bn.is_empty() && bn.len() <= full.len())
            .filter_map(|bn| full.find(bn.as_str()).map(|pos| (bn.as_str(), pos)))
            .max_by_key(|(bn, _)| bn.len());
        if let Some((bn, pos)) = best {
            let p = &full[..pos];
            let s = &full[pos + bn.len()..];
            item.name_prefix = (!p.is_empty()).then(|| p.to_owned());
            item.name_suffix = (!s.is_empty()).then(|| s.to_owned());
            item.base_name = bn.to_owned();
        }
    }
    item
}

/// Validate `edits` against the snapshot and build the [`Plan`].
// @spec CAP-09#4, CAP-09#11
fn plan<'e>(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &'e [OverlayEdit]) -> Result<Plan<'e>, Diagnostic> {
    let doc = &snap.doc;
    let g = &eng.tree.ctx.graph;
    let node = |h: u32| g.index(h).map(|i| g.node(i)).ok_or_else(|| Diagnostic::error("sweep.unknown_node", CAP09, h.to_string(), format!("no passive node {h}")));
    let ngroups = doc.groups().len() as u32;
    let group = |gi: u32| if gi == 0 || gi > ngroups { Err(invalid(format!("no socket group {gi}"))) } else { Ok(()) };
    let mut p = Plan { edits, item_fast: true, next_id: doc.items.keys().next_back().copied().unwrap_or(0) + 1, ..Default::default() };
    let mut replacements = 0;
    for e in edits {
        match e {
            OverlayEdit::AddNodes { ids, mode } => {
                for &h in ids {
                    node(h)?;
                    p.tree_edit.add.retain(|&x| x != h);
                    p.tree_edit.add_mode.retain(|&(x, _)| x != h);
                    if *mode == 0 {
                        p.tree_edit.add.push(h);
                    } else {
                        p.tree_edit.add_mode.push((h, (*mode).min(2)));
                    }
                }
            }
            OverlayEdit::RemoveNodes { ids } => {
                for &h in ids {
                    node(h)?;
                    let added_here = p.tree_edit.add.contains(&h) || p.tree_edit.add_mode.iter().any(|&(x, _)| x == h);
                    if !doc.passives.nodes.contains_key(&h) && !added_here {
                        return Err(invalid(format!("node {h} is not allocated")));
                    }
                    p.tree_edit.add.retain(|&x| x != h);
                    p.tree_edit.add_mode.retain(|&(x, _)| x != h);
                    if doc.passives.nodes.contains_key(&h) && !p.tree_edit.remove.contains(&h) {
                        p.tree_edit.remove.push(h);
                    }
                }
            }
            OverlayEdit::SetAttributeChoice { node: h, attr } => {
                if !node(*h)?.is_attribute {
                    return Err(invalid(format!("node {h} is not an attribute node")));
                }
                p.tree_edit.attr.push((*h, *attr));
            }
            OverlayEdit::GrantPassive { node: h } => {
                replacements += 1;
                if node(*h)?.recipe.is_empty() {
                    return Err(invalid(format!("node {h} has no Instill recipe")));
                }
                p.has_general = true;
                if slot_item(doc, "Amulet").is_none() {
                    p.tree_edit.grant.push(*h);
                } else {
                    p.item_tree_change = true;
                }
            }
            OverlayEdit::ReplaceItem { slot, raw } => {
                replacements += 1;
                p.has_item = true;
                let item = parse_replacement_item(eng.game, p.next_id, raw);
                if eng.game.base(&item.base_name).is_none() {
                    return Err(Diagnostic::error("overlay.unknown_item", CAP09, slot.clone(), "unknown item base in replacement item"));
                }
                let drops_tree_change = offhand_drops(eng, snap, slot, &item).iter().any(|s| slot_item(doc, s).is_some_and(|(_, off)| tree_neutral_new(eng, s, off)));
                match slot_item(doc, slot) {
                    Some((_, old)) if !drops_tree_change && tree_neutral(eng, slot, old, &item) => p.overrides.replace_item = Some((slot.clone(), item)),
                    Some(_) => {
                        p.item_tree_change = true;
                        p.item_fast = false;
                    }
                    None => {
                        p.item_tree_change = drops_tree_change || tree_neutral_new(eng, slot, &item);
                        p.item_fast = false;
                    }
                }
            }
            OverlayEdit::ReplaceRune { slot, socket, rune } => {
                replacements += 1;
                p.has_item = true;
                let (_, it) = slot_item(doc, slot).ok_or_else(|| invalid(format!("no item in slot {slot}")))?;
                crate::item::edit_item(it, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }).map_err(|d| invalid(format!("{slot} has no rune socket {}: {}", socket + 1, d.message)))?;
                p.overrides.replace_rune = Some((slot.clone(), *socket, rune.clone()));
            }
            OverlayEdit::ToggleFlask { slot } | OverlayEdit::ToggleCharm { slot } => {
                p.has_item = true;
                let flask = matches!(e, OverlayEdit::ToggleFlask { .. });
                let prefix = if flask { "Flask" } else { "Charm" };
                if !slot.starts_with(prefix) || slot_item(doc, slot).is_none() {
                    return Err(invalid(format!("no {} in slot {slot}", prefix.to_lowercase())));
                }
                let list = if flask { &mut p.overrides.toggle_flask } else { &mut p.overrides.toggle_charm };
                match list.iter().position(|s| s == slot) {
                    Some(i) => {
                        list.remove(i);
                    }
                    None => list.push(slot.clone()),
                }
            }
            OverlayEdit::SetGem { group: gi, index, gem, .. } => {
                group(*gi)?;
                let n = doc.groups()[*gi as usize - 1].gems.len() as u32;
                if *index == 0 || *index > n {
                    return Err(invalid(format!("socket group {gi} has no gem {index}")));
                }
                if let Some(name) = gem.as_deref().filter(|s| !s.trim().is_empty()) {
                    if eng.cat.gem_for_display_name(name.trim()).is_none() {
                        return Err(invalid(format!("unknown gem {}", name.trim())));
                    }
                }
                p.has_general = true;
            }
            OverlayEdit::AddSupport { group: gi, gem, .. } => {
                group(*gi)?;
                if eng.cat.gem_for_display_name(gem.trim()).is_none() {
                    return Err(invalid(format!("unknown gem {}", gem.trim())));
                }
                p.has_general = true;
            }
            OverlayEdit::SetMain { group: gi } => {
                group(*gi)?;
                p.main = Some(*gi);
                p.has_general = true;
            }
            OverlayEdit::SetFullDps { groups } => {
                for &gi in groups {
                    group(gi)?;
                }
                p.selection = Some(FullDpsSelection::Groups(groups.clone()));
                p.has_general = true;
            }
            OverlayEdit::SetConfig { var, value } => {
                p.overrides_cfg.push((var.clone(), value.clone()));
                p.config_changed = true;
                p.has_general = true;
            }
            OverlayEdit::AddCustomMod { line } => {
                if line.trim().is_empty() {
                    return Err(invalid("add_custom_mod needs a non-empty line"));
                }
                p.custom_lines.push(line.trim().to_string());
                p.config_changed = true;
                p.has_general = true;
            }
        }
    }
    if replacements > 1 {
        return Err(invalid("one item/rune/anoint replacement per overlay"));
    }
    Ok(p)
}

/// Off-hand slots PoB drops when `item` replaces `slot` (CalcSetup `overrideTwoHand`, mirrored
/// by [`EquipOverrides`] in `equipment_state`): a two-hander replacing `Weapon 1*` drops every
/// incompatible `Weapon 2*` item, judged with the tree flags of the weapon set that equips it.
/// The edited BuildDoc removes those slots so a fresh evaluation of it (`debug_verify`, the
/// general path) equals the item fast path and the oracle.
// @spec CAP-09#6.1, CAP-05#6.1
fn offhand_drops(eng: &Engine<'_>, snap: &BaseSnapshot, slot: &str, item: &Item) -> Vec<String> {
    let Some(rt) = eng.game.base(&item.base_name).filter(|b| eng.game.weapon_types.get(&b.item_type).is_some_and(|w| !w.one_hand)).map(|b| b.item_type.as_str()) else {
        return Vec::new();
    };
    if !slot.starts_with("Weapon 1") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for off_slot in ["Weapon 2", "Weapon 2 Swap"] {
        let Some((_, off_item)) = slot_item(&snap.doc, off_slot) else { continue };
        let ws = if off_slot.ends_with("Swap") { 2 } else { 1 };
        let Some(set) = snap.sets.iter().find(|s| s.weapon_set == ws) else { continue };
        let flag = |f: &str| set.equipment.tree_flags.get(f).copied().unwrap_or(false);
        let off = eng.game.base(&off_item.base_name).map(|b| b.item_type.as_str()).unwrap_or("");
        let allowed = (flag("LordOfTheWilds") && rt == "Talisman" && off == "Sceptre" && !off_item.rarity.is_unique())
            || (flag("InstrumentsOfPower") && rt == "Staff" && off == "Focus")
            || (flag("GiantsBlood") && off != "Quiver" && matches!(rt, "Two Hand Sword" | "Two Hand Axe" | "Two Hand Mace"))
            || (rt == "Bow" && off == "Quiver");
        if !allowed {
            out.push(off_slot.to_string());
        }
    }
    out
}

/// A new item in an empty slot changes the tree when it grants passives or points.
// @spec CAP-09#6.1, CAP-04#6.4
fn tree_neutral_new(eng: &Engine<'_>, slot: &str, item: &Item) -> bool {
    let f = pob2_tree::jewel::item_facts(eng.pack, &eng.tree.ctx.graph, eng.parser, item, slot);
    slot.starts_with("Jewel ")
        || !f.granted.is_empty()
        || f.mods.iter().any(|m| m.name == "ExtraPoints" || m.name == "PassivePointsToWeaponSetPoints")
        || !f.from_nothing.is_empty()
        || f.alternate_class_start.is_some()
}

impl Plan<'_> {
    /// The edited evaluation options and Full DPS selection.
    // @spec CAP-09#4, CAP-10#6.7
    fn options(&self, snap: &BaseSnapshot) -> (Phase2Options, FullDpsSelection) {
        let mut opts = snap.opts.clone();
        if let Some(m) = self.main {
            opts.main_socket_group = Some(m);
        }
        for (k, v) in &self.overrides_cfg {
            opts.build.overrides.values.insert(k.clone(), v.clone());
        }
        opts.build.overrides.extra_custom_lines.extend(self.custom_lines.iter().cloned());
        (opts, self.selection.clone().unwrap_or_else(|| snap.fulldps_sel.clone()))
    }

    /// Clone of the snapshot's BuildDoc with every non-tree edit applied (edited items get new
    /// ids, so the snapshot's parsed item table stays valid for it).
    // @spec CAP-09#4, CAP-02#4
    fn edited_doc(&self, eng: &Engine<'_>, snap: &BaseSnapshot) -> BuildDoc {
        let mut doc = snap.doc.clone();
        let mut next = self.next_id;
        let mut resolve = false;
        let set_index = doc.item_sets.iter().position(|s| s.id == doc.selection.active_item_set).unwrap_or(0);
        let put = |doc: &mut BuildDoc, slot: &str, item: Item| {
            let id = item.id;
            doc.items.insert(id, item);
            if doc.item_sets.is_empty() {
                doc.item_sets.push(pob2_model::ItemSet { id: doc.selection.active_item_set.max(1), title: None, use_second_weapon_set: false, slots: Vec::new(), rune_slots: Vec::new(), xml_extra: Default::default() });
            }
            let last = doc.item_sets.len() - 1;
            let set = &mut doc.item_sets[set_index.min(last)];
            match set.slots.iter_mut().find(|s| s.name == slot) {
                Some(s) => s.item_id = id,
                None => set.slots.push(pob2_model::ItemSlot { name: slot.to_string(), item_id: id, xml_extra: Default::default() }),
            }
        };
        let skill_set = doc.skill_sets.iter().position(|s| s.id == doc.selection.active_skill_set).unwrap_or(0);
        for e in self.edits {
            match e {
                OverlayEdit::ReplaceItem { slot, raw } => {
                    let item = parse_replacement_item(eng.game, next, raw);
                    next += 1;
                    let drops = offhand_drops(eng, snap, slot, &item);
                    put(&mut doc, slot, item);
                    if let Some(set) = doc.item_sets.get_mut(set_index) {
                        set.slots.retain(|s| !drops.contains(&s.name));
                    }
                }
                OverlayEdit::ReplaceRune { slot, socket, rune } => {
                    if let Some((_, it)) = slot_item(&doc, slot) {
                        if let Ok(mut it) = crate::item::edit_item(it, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }) {
                            it.id = next;
                            next += 1;
                            put(&mut doc, slot, it);
                        }
                    }
                }
                OverlayEdit::GrantPassive { node } => {
                    if let Some((_, it)) = slot_item(&doc, "Amulet") {
                        let g = &eng.tree.ctx.graph;
                        let name = g.index(*node).map(|i| g.node(i).name.clone()).unwrap_or_default();
                        let mut it = it.clone();
                        it.id = next;
                        next += 1;
                        it.raw = None;
                        let line = format!("Allocates {name}");
                        match it.mods.iter_mut().find(|m| m.section == ModSection::Enchant) {
                            Some(m) => *m = ModLine::new(ModSection::Enchant, line),
                            None => it.mods.insert(0, ModLine::new(ModSection::Enchant, line)),
                        }
                        it.anoints = vec![pob2_model::NodeRef { name, hash: Some(*node), res: pob2_model::Res::Resolved }];
                        put(&mut doc, "Amulet", it);
                    }
                }
                OverlayEdit::ToggleFlask { slot } | OverlayEdit::ToggleCharm { slot } => {
                    if let Some(s) = doc.item_sets.get_mut(set_index).and_then(|set| set.slots.iter_mut().find(|s| s.name == *slot)) {
                        let on = s.xml_extra.get("active").is_some_and(|v| v == "true");
                        s.xml_extra.insert("active".into(), (!on).to_string());
                    }
                }
                OverlayEdit::SetGem { group, index, gem, level, quality, enabled } => {
                    if let Some(x) = doc.skill_sets.get_mut(skill_set).and_then(|s| s.groups.get_mut(*group as usize - 1)).and_then(|g| g.gems.get_mut(*index as usize - 1)) {
                        if let Some(name) = gem.as_deref().filter(|s| !s.trim().is_empty()) {
                            x.name_spec = name.trim().to_string();
                            x.gem_id = eng.cat.gem_for_display_name(name.trim()).map(|f| f.id.clone());
                            x.variant_id = None;
                            x.skill_id = None;
                            x.resolved_gem = None;
                            x.res = pob2_model::Res::Unchecked;
                            resolve = true;
                        }
                        if let Some(l) = level {
                            x.level = *l;
                        }
                        if let Some(q) = quality {
                            x.quality = *q;
                        }
                        if let Some(on) = enabled {
                            x.enabled = *on;
                        }
                    }
                }
                OverlayEdit::AddSupport { group, gem, level } => {
                    let found = eng.cat.gem_for_display_name(gem.trim());
                    let lvl = level.unwrap_or_else(|| found.map_or(20, |g| g.natural_max_level.max(1)));
                    if let Some(g) = doc.skill_sets.get_mut(skill_set).and_then(|s| s.groups.get_mut(*group as usize - 1)) {
                        let mut x = new_support(gem.trim(), lvl);
                        x.gem_id = found.map(|f| f.id.clone());
                        g.gems.push(x);
                        resolve = true;
                    }
                }
                OverlayEdit::SetMain { group } => {
                    doc.selection.main_socket_group = *group;
                    doc.selection.main_group_guessed = false;
                }
                _ => {}
            }
        }
        if resolve {
            let n = doc.diagnostics.len();
            pob2_model::resolve::resolve(&mut doc, eng.pack);
            doc.diagnostics.truncate(n);
        }
        doc
    }
}

/// A new support gem instance (enabled, quality 0).
// @spec CAP-02#4, CAP-06#4.1
fn new_support(name: &str, level: u32) -> pob2_model::GemInstance {
    pob2_model::GemInstance {
        name_spec: name.to_string(),
        gem_id: None,
        variant_id: None,
        skill_id: None,
        resolved_gem: None,
        res: pob2_model::Res::Unchecked,
        support: true,
        level,
        quality: 0,
        enabled: true,
        enable_global1: true,
        enable_global2: true,
        count: 1,
        corrupted: false,
        corrupt_level: None,
        skill_minion: None,
        minion_res: pob2_model::Res::Unchecked,
        reservation: None,
        xml_extra: Default::default(),
    }
}

/// Inputs of one weapon set for an overlay evaluation.
struct SetIn<'s> {
    diags: Cow<'s, [Diagnostic]>,
    tin: Cow<'s, TreeInput>,
    eq: Cow<'s, EquipmentState>,
}

/// Overlay evaluation over cached snapshot layers (item fast path and general path).
struct OverlayEval<'s> {
    eng: Engine<'s>,
    snap: &'s BaseSnapshot,
    doc: &'s BuildDoc,
    config: Cow<'s, ConfigContext>,
    /// Reuse the snapshot's effective tree / tree input.
    reuse_tree: bool,
    /// Reuse the snapshot's equipment as well.
    reuse_eq: bool,
    tree_edit: Option<&'s TreeEdit>,
    overrides: &'s EquipOverrides,
    sets: [OnceCell<SetIn<'s>>; 2],
}

impl<'s> OverlayEval<'s> {
    /// Inputs of weapon set `ws` (built at most once).
    // @spec CAP-09#6.1, CAP-09#6.2
    fn set(&self, ws: u8) -> &SetIn<'s> {
        let i = usize::from(ws.clamp(1, 2) - 1);
        self.sets[i].get_or_init(|| {
            let base = &self.snap.sets[i];
            let (diags, tin): (Cow<'s, [Diagnostic]>, Cow<'s, TreeInput>) = if self.reuse_tree {
                (Cow::Borrowed(&base.effective.diagnostics[..]), Cow::Borrowed(&base.tree_input))
            } else {
                let (eff, tin) = set_tree(self.eng.pack, self.eng.parser, self.eng.tree, self.doc, &self.config, base.weapon_set, self.tree_edit);
                (Cow::Owned(eff.diagnostics), Cow::Owned(tin))
            };
            let eq = if self.reuse_eq {
                Cow::Borrowed(&*base.equipment)
            } else {
                Cow::Owned(equipment_state_parsed(self.eng.game, self.eng.parser, self.doc, &self.snap.parsed_items, &tin, &self.config, &EquipmentOptions { weapon_set: base.weapon_set, overrides: self.overrides.clone() }))
            };
            SetIn { diags, tin, eq }
        })
    }

    /// One Phase 2 evaluation (pass 1 + pass 2) over the overlay inputs.
    // @spec CAP-09#6.1, CAP-08#5
    fn stage(&self, doc: &BuildDoc, opts: &Phase2Options) -> Phase2Evaluation {
        let ws = eval_weapon_set(doc, opts);
        let cur = self.set(ws);
        let other = || {
            let o = self.set(3 - ws);
            (&*o.tin, &*o.eq)
        };
        let pass1 = run_pass1(self.eng.pack, self.eng.game, self.eng.cat, doc, opts, &self.config, ws, &cur.tin, &cur.eq, &other);
        run_pass2_with_pass1(self.eng.game, self.eng.cat, doc, opts, Cow::Borrowed(&*self.config), ws, &cur.diags, &cur.tin, &cur.eq, Cow::Owned(pass1), None, Pass2Skills::Needed)
    }

    /// `calcs.calcFullDPS` over the overlay inputs (sequential, list order).
    // @spec CAP-09#6.3, CAP-08#6.6
    fn fulldps(&self, build: &BuildOptions, sel: &FullDpsSelection) -> FullDpsResult {
        let dot_cap = self.eng.game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP);
        if *sel == FullDpsSelection::None {
            return FullDpsTotals::default().finish(dot_cap);
        }
        let owned = selected_doc(self.doc, sel);
        let fdoc = owned.as_ref().unwrap_or(self.doc);
        let ws = skill_list_weapon_set(fdoc, build);
        let cur = self.set(ws);
        let other = || {
            let o = self.set(3 - ws);
            (&*o.tin, &*o.eq)
        };
        let (all, _) = full_dps_skill_list_inputs(self.eng.game, self.eng.cat, fdoc, build, &self.config, ws, &cur.tin, &cur.eq, &other);
        let skills: Vec<FullDpsSkill> = all.into_iter().filter(|s| selected(s, sel)).collect();
        let rows: Vec<(Pass, Vec<Diagnostic>)> = skills.iter().map(|s| finish_pass(self.eng.cat, s, &self.stage(fdoc, &pass_options(build, s)))).collect();
        merge_passes(&rows, dot_cap)
    }
}

/// `opts` with `skip_ehp` set.
// @spec CAP-09#5
fn with_ehp(opts: &Phase2Options, ehp: bool) -> Phase2Options {
    Phase2Options { build: BuildOptions { skip_ehp: !ehp, ..opts.build.clone() }, ..opts.clone() }
}

/// Bit patterns of every computed output of a main evaluation.
// @spec CAP-09#6.2
fn eval_bits(e: &Phase2Evaluation) -> BTreeMap<String, Option<u64>> {
    let mut m = BTreeMap::new();
    for (k, v) in e.player.iter() {
        m.insert(format!("player.{k}"), Some(v.to_bits()));
    }
    for (k, v) in e.offence.output.iter() {
        m.insert(format!("offence.{k}"), Some(v.to_bits()));
    }
    if let Some(mn) = &e.minion {
        for (k, v) in mn.output.iter() {
            m.insert(format!("minion.{k}"), Some(v.to_bits()));
        }
    }
    m
}

/// Bit patterns of a Full DPS result (totals and rows).
// @spec CAP-09#6.3
fn fulldps_bits(f: &FullDpsResult) -> BTreeMap<String, Option<u64>> {
    let mut m = BTreeMap::new();
    for (k, v) in [("FullDPS", f.full_dps), ("FullDotDPS", f.full_dot_dps), ("TotalDotDPS", f.total_dot_dps), ("dotDPS", f.dot_dps), ("cull", f.cull_multiplier), ("impale", f.impale_dps), ("decay", f.decay_dps)] {
        m.insert(format!("fulldps.{k}"), Some(v.to_bits()));
    }
    for (i, r) in f.skills.iter().enumerate() {
        m.insert(format!("fulldps.row{i}.{}.dps", r.source), Some(r.dps.to_bits()));
        m.insert(format!("fulldps.row{i}.{}.count", r.source), Some(r.count.to_bits()));
    }
    for (k, b) in &f.best_ailments {
        m.insert(format!("fulldps.best.{k}"), Some(b.dps.to_bits()));
    }
    m
}

/// Keys whose bit patterns differ between two maps (presence counts).
// @spec CAP-09#6.2
fn diff_bits(a: &BTreeMap<String, Option<u64>>, b: &BTreeMap<String, Option<u64>>) -> Vec<String> {
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter().filter(|k| a.get(*k).copied().flatten() != b.get(*k).copied().flatten()).cloned().collect()
}

/// The BuildDoc an overlay produces (every non-tree edit applied; tree edits stay overlays),
/// for callers that inspect the edited socket groups (CAP-08 §6.10 combo inventory).
// @spec CAP-09#4, CAP-08#6.10
#[allow(clippy::result_large_err)]
pub fn overlay_doc(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit]) -> Result<BuildDoc, Diagnostic> {
    if edits.is_empty() {
        return Ok(snap.doc.clone());
    }
    Ok(plan(eng, snap, edits)?.edited_doc(eng, snap))
}

/// The full Full DPS result (per-actor rows and best ailments, not just the scalar selectors
/// [`whatif`] reports) after an overlay, through the general overlay path. `None` when the
/// snapshot was built without Full DPS.
// @spec CAP-09#4, CAP-09#6.3, CAP-08#6.10
#[allow(clippy::result_large_err)]
pub fn overlay_full_dps(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit]) -> Result<Option<FullDpsResult>, Diagnostic> {
    let Some(base) = snap.fulldps.as_ref() else {
        return Ok(None);
    };
    if edits.is_empty() {
        return Ok(Some((*base.result).clone()));
    }
    let p = plan(eng, snap, edits)?;
    let (eopts, esel) = p.options(snap);
    let doc = p.edited_doc(eng, snap);
    let config = if p.config_changed {
        Cow::Owned(ConfigContext::resolve(&eng.game.config, eng.parser, doc.active_config_set(), &doc.config.quest_stats, &eopts.build.overrides, doc.character.level))
    } else {
        Cow::Borrowed(&snap.config)
    };
    let tree_same = p.tree_edit.is_empty() && !p.item_tree_change && config.flag("ignoreJewelLimits") == snap.config.flag("ignoreJewelLimits");
    let no_items = !p.has_item && !edits.iter().any(|e| matches!(e, OverlayEdit::GrantPassive { .. }));
    let empty = EquipOverrides::default();
    let ev = OverlayEval { eng: *eng, snap, doc: &doc, config, reuse_tree: tree_same, reuse_eq: tree_same && no_items && !p.config_changed, tree_edit: Some(&p.tree_edit), overrides: &empty, sets: Default::default() };
    let f = ev.fulldps(&eopts.build, &esel);
    drop(ev);
    Ok(Some(f))
}

/// The main-skill evaluation after an overlay (EHP stage off) through the general overlay path
/// (a `set_main` edit reads any group's outputs, CAP-08 §6.10 cadence).
// @spec CAP-09#4, CAP-08#6.10
#[allow(clippy::result_large_err)]
pub fn overlay_main_eval(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit]) -> Result<Phase2Evaluation, Diagnostic> {
    if edits.is_empty() {
        return Ok((*snap.main_no_ehp_eval).clone());
    }
    let p = plan(eng, snap, edits)?;
    let (eopts, _) = p.options(snap);
    let doc = p.edited_doc(eng, snap);
    let config = if p.config_changed {
        Cow::Owned(ConfigContext::resolve(&eng.game.config, eng.parser, doc.active_config_set(), &doc.config.quest_stats, &eopts.build.overrides, doc.character.level))
    } else {
        Cow::Borrowed(&snap.config)
    };
    let tree_same = p.tree_edit.is_empty() && !p.item_tree_change && config.flag("ignoreJewelLimits") == snap.config.flag("ignoreJewelLimits");
    let no_items = !p.has_item && !edits.iter().any(|e| matches!(e, OverlayEdit::GrantPassive { .. }));
    let empty = EquipOverrides::default();
    let ev = OverlayEval { eng: *eng, snap, doc: &doc, config, reuse_tree: tree_same, reuse_eq: tree_same && no_items && !p.config_changed, tree_edit: Some(&p.tree_edit), overrides: &empty, sets: Default::default() };
    let e = ev.stage(&doc, &with_ehp(&eopts, false));
    drop(ev);
    Ok(e)
}

/// CAP-09 §5 `whatif(snapshot, overlay, stats, opts)`.
///
/// Errors (`Err`) are request-level: an invalid edit (`overlay.invalid_edit`,
/// `overlay.unknown_item`, `sweep.unknown_node`), an unknown selector (`sweep.unknown_stat`) or
/// a Full DPS selector without Full DPS (`sweep.stat_needs_fulldps`).
// @spec CAP-09#4, CAP-09#5, CAP-09#6.1, CAP-09#6.2, CAP-09#10, CAP-09#11
#[allow(clippy::result_large_err)]
pub fn whatif(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit], opts: &WhatifOptions) -> Result<WhatifResult, Diagnostic> {
    let names: Vec<String> = if opts.stats.is_empty() { DEFAULT_STATS.iter().map(|s| s.to_string()).collect() } else { opts.stats.clone() };
    let sels: Vec<StatSelector> = names.iter().map(|s| StatSelector::parse(s)).collect();
    let base_src = StatSource { eval: Some(&snap.base_eval), fulldps: snap.fulldps.as_ref().map(|f| &*f.result), used_full_dps: snap.fulldps.as_ref().is_some_and(|f| f.result.has_rows()) };
    for s in &sels {
        if s.needs_fulldps() {
            if !opts.fulldps {
                return Err(Diagnostic::error("sweep.stat_needs_fulldps", CAP09, s.name(), format!("{} needs fulldps = true", s.name())));
            }
            if snap.fulldps.is_none() {
                return Err(Diagnostic::error("sweep.stat_needs_fulldps", CAP09, s.name(), format!("{} needs a snapshot built with Full DPS", s.name())));
            }
        } else {
            s.read_stat(&base_src)?;
        }
    }
    let p = plan(eng, snap, edits)?;

    let need_fulldps = opts.fulldps && snap.fulldps.is_some() && (sels.iter().any(StatSelector::needs_fulldps) || opts.scorecard);
    let need_ehp = opts.ehp.unwrap_or_else(|| {
        opts.scorecard
            || sels.iter().any(|s| {
                s.needs_ehp()
                    || match s {
                        StatSelector::Key(k) => snap.base_eval.output(k).map(f64::to_bits) != snap.main_no_ehp_eval.output(k).map(f64::to_bits),
                        StatSelector::Minion(k) => {
                            let m = |e: &Phase2Evaluation| e.minion.as_ref().and_then(|x| x.output.get(k)).map(f64::to_bits);
                            m(&snap.base_eval) != m(&snap.main_no_ehp_eval)
                        }
                        _ => false,
                    }
            })
    });
    let need_main = opts.scorecard || sels.iter().any(StatSelector::needs_main);
    let before_eval = if need_ehp { &snap.base_eval } else { &snap.main_no_ehp_eval };

    let path = if edits.is_empty() {
        WhatifPath::Base
    } else if edits.iter().all(OverlayEdit::is_tree) {
        WhatifPath::Tree
    } else if edits.iter().all(OverlayEdit::is_item) && p.item_fast && !p.item_tree_change {
        WhatifPath::Item
    } else {
        WhatifPath::General
    };

    let (eopts, esel) = p.options(snap);
    let mut diagnostics = Vec::new();
    // `(main, fulldps)` after the overlay.
    let (after_eval, after_fd): (Option<Cow<'_, Phase2Evaluation>>, Option<Cow<'_, FullDpsResult>>) = match path {
        WhatifPath::Base => (need_main.then_some(Cow::Borrowed(&**before_eval)), need_fulldps.then(|| Cow::Borrowed(&*snap.fulldps.as_ref().expect("fulldps").result))),
        WhatifPath::Tree => {
            let r = snap.evaluate_tree_delta_req(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &p.tree_edit, DeltaRequest { need_main, need_ehp, need_fulldps });
            (r.eval.map(|e| Cow::Owned(std::sync::Arc::unwrap_or_clone(e))), r.fulldps.map(|f| Cow::Owned(std::sync::Arc::unwrap_or_clone(f))))
        }
        WhatifPath::Item => {
            let ev = OverlayEval { eng: *eng, snap, doc: &snap.doc, config: Cow::Borrowed(&snap.config), reuse_tree: true, reuse_eq: false, tree_edit: None, overrides: &p.overrides, sets: Default::default() };
            let main = need_main.then(|| Cow::Owned(ev.stage(&snap.doc, &with_ehp(&snap.opts, need_ehp))));
            let fd = need_fulldps.then(|| Cow::Owned(ev.fulldps(&snap.opts.build, &snap.fulldps_sel)));
            (main, fd)
        }
        WhatifPath::General => {
            let doc = p.edited_doc(eng, snap);
            let config = if p.config_changed {
                Cow::Owned(ConfigContext::resolve(&eng.game.config, eng.parser, doc.active_config_set(), &doc.config.quest_stats, &eopts.build.overrides, doc.character.level))
            } else {
                Cow::Borrowed(&snap.config)
            };
            let tree_same = p.tree_edit.is_empty() && !p.item_tree_change && config.flag("ignoreJewelLimits") == snap.config.flag("ignoreJewelLimits");
            let no_items = !p.has_item && !edits.iter().any(|e| matches!(e, OverlayEdit::GrantPassive { .. }));
            let empty = EquipOverrides::default();
            let ev = OverlayEval { eng: *eng, snap, doc: &doc, config, reuse_tree: tree_same, reuse_eq: tree_same && no_items && !p.config_changed, tree_edit: Some(&p.tree_edit), overrides: &empty, sets: Default::default() };
            let main = need_main.then(|| Cow::Owned(ev.stage(&doc, &with_ehp(&eopts, need_ehp))));
            let fd = need_fulldps.then(|| {
                let f = ev.fulldps(&eopts.build, &esel);
                Cow::Owned(f)
            });
            drop(ev);
            (main, fd)
        }
    };

    let after_src = StatSource { eval: after_eval.as_deref(), fulldps: after_fd.as_deref(), used_full_dps: after_fd.as_deref().is_some_and(FullDpsResult::has_rows) };
    let before_src = StatSource { eval: Some(before_eval), ..base_src };
    let mut res = WhatifResult { path: Some(path), ..Default::default() };
    for s in &sels {
        let name = s.name();
        if let StatSelector::OffenceDefence = s {
            let (o, d) = after_eval.as_deref().map_or((0.0, 0.0), |a| offence_defence(before_eval, a));
            for (k, v) in [("offence", o), ("defence", d)] {
                let v = v.is_finite().then_some(v);
                res.before.insert(k.into(), Some(0.0));
                res.after.insert(k.into(), v);
                res.delta.insert(k.into(), v);
                res.pct.insert(k.into(), None);
            }
            continue;
        }
        let b = s.read_stat(&before_src)?;
        let a = s.read_stat(&after_src)?;
        if b.is_none() && a.is_none() {
            res.diagnostics.push(Diagnostic::info("sweep.stat_absent", CAP09, name.clone(), format!("{name} is absent before and after the overlay")));
        }
        let (bv, av) = (b.unwrap_or(0.0), a.unwrap_or(0.0));
        let d = av - bv;
        res.before.insert(name.clone(), Some(bv));
        res.after.insert(name.clone(), Some(av));
        res.delta.insert(name.clone(), Some(d));
        res.pct.insert(name, (bv != 0.0).then(|| d / bv.abs() * 100.0));
    }
    if opts.scorecard {
        res.scorecard = Some(scorecard(&before_src, &after_src));
    }
    if let Some(a) = after_eval.as_deref() {
        res.red_flags = red_flags(a);
        // Innate item-skill notices of a `replace_item` swap (CAP-06 §8): the group re-bound to the
        // new item's skill or disabled, plus supports newly ineligible for the re-bound skill.
        if edits.iter().any(|e| matches!(e, OverlayEdit::ReplaceItem { .. })) {
            res.diagnostics.extend(innate_swap_diagnostics(&before_eval.diagnostics, &a.diagnostics));
        }
    }

    if opts.debug_verify && path != WhatifPath::Base {
        let doc = if p.has_item || p.has_general { Cow::Owned(p.edited_doc(eng, snap)) } else { Cow::Borrowed(&snap.doc) };
        let mut mismatch = Vec::new();
        if let Some(a) = after_eval.as_deref() {
            let fresh = evaluate_build_phase2_edited(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &doc, &with_ehp(&eopts, need_ehp), &p.tree_edit);
            mismatch.extend(diff_bits(&eval_bits(a), &eval_bits(&fresh)));
        }
        if let Some(f) = after_fd.as_deref() {
            let fopts = FullDpsOptions { build: eopts.build.clone(), selection: esel.clone(), threads: 1 };
            let fresh = evaluate_full_dps_edited(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &doc, &fopts, &p.tree_edit);
            mismatch.extend(diff_bits(&fulldps_bits(f), &fulldps_bits(&fresh)));
        }
        if !mismatch.is_empty() {
            diagnostics.push(
                Diagnostic::error("cache.reuse_mismatch", CAP09, format!("{path:?}"), format!("incremental result differs from a fresh recalc in {} outputs (first: {})", mismatch.len(), mismatch[0]))
                    .with_data(serde_json::json!({ "path": format!("{path:?}"), "keys": mismatch.iter().take(50).collect::<Vec<_>>() })),
            );
        }
    }
    res.diagnostics.extend(diagnostics);
    Ok(res)
}
