//! Phase 10 wire types (CAP-08 §6.10, CAP-09 §14, CAP-11 §7.2): the `combo` Auto-Combo / APL
//! evaluator and the `optimize` multi-slot optimizers (support links, K-point respec).
//!
//! Member names mirror the engine's serde shapes (`pob2_calc::ComboResult`, …) verbatim, so the
//! server converts with a plain JSON round trip.

use std::collections::BTreeMap;

use crate::phase5::Edit;
use crate::phase6::RedFlag;
use crate::results::{schema_tag, Identity};
use pob2_data::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Methods a Phase 10 server adds.
pub const PHASE10_METHODS: [&str; 2] = ["combo", "optimize"];

/// Features a Phase 10 server adds (one per method).
pub const PHASE10_FEATURES: [&str; 2] = ["combo", "optimize"];

/// `optimize` kinds.
pub const OPTIMIZE_KINDS: [&str; 2] = ["links", "respec"];

/// One APL rule (structured form): exactly one of `cast` / `swap` / `wait`, an optional DSL
/// condition `if`, and counters gained / spent (`-1` = all stacks).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AplRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<f64>,
    #[serde(default, rename = "if", skip_serializing_if = "Option::is_none")]
    pub cond: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gain: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub spend: BTreeMap<String, f64>,
}

/// A custom APL: DSL text (`cast "Frost Bomb" if exposure.remaining < 1.0`, one rule per line)
/// or structured rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AplSpec {
    Text(String),
    Rules(Vec<AplRule>),
}

/// `combo` params.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// Custom APL; absent = the synthesized default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apl: Option<AplSpec>,
    /// Fight window (s, default 30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<f64>,
    /// Burst window (s, default 6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_window: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prebuff: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ammo_switch: Option<bool>,
    /// Combo-aware what-if: the rotation before and after this overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<Edit>>,
    /// Include the event timeline (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<bool>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// One skill of the combo inventory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboSkill {
    pub group: u32,
    pub index: u32,
    pub name: String,
    pub slug: String,
    pub effect_id: String,
    pub roles: Vec<String>,
    pub persistent: bool,
    pub weapon_set: Option<u8>,
    pub action_time: f64,
    pub cooldown: f64,
    pub uses: u32,
    pub state: Option<String>,
    pub damage_per_use: f64,
    pub casts: u32,
    pub uptime: f64,
    pub action_share: f64,
    pub direct_dps: f64,
    pub enabled_dps: f64,
    pub enabled_dps_static: f64,
    pub actor_dps: f64,
}

/// A timed or persistent state a producer applies.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboState {
    pub id: String,
    pub kind: String,
    pub group: u32,
    pub index: u32,
    pub producer: String,
    pub duration: f64,
    pub delay: f64,
    pub persistent: bool,
    pub bit: Option<u32>,
    pub uptime: f64,
    pub enabled_dps_static: f64,
    pub enabled_dps: f64,
    pub enabled_il_static: f64,
}

/// Graph node (`skill` / `state` / `ailment`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboNode {
    pub id: String,
    pub label: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub roles: Vec<String>,
}

/// Graph edge (`applies` / `enables` / `curse_slot` / `swap`) with its measured DPS.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub dps: f64,
}

/// Producer → consumer graph.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboGraph {
    pub nodes: Vec<ComboNode>,
    pub edges: Vec<ComboEdge>,
}

/// One timeline event.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboEvent {
    pub t: f64,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    pub duration: f64,
}

/// Memoization facts (`cold_ms` / `timeline_ms` are wall-clock, 0 on wasm32).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboMemo {
    pub states: u32,
    pub masks: u32,
    pub exact: bool,
    pub evaluations: u32,
    pub cold_ms: f64,
    pub timeline_ms: f64,
}

/// The engine's combo evaluation (`pob2_calc::ComboResult`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboReport {
    pub window: f64,
    pub burst_window: f64,
    /// SustainedRotationDPS.
    pub sustained_dps: f64,
    /// BurstWindowDPS.
    pub burst_dps: f64,
    pub burst_start: f64,
    pub static_full_dps: f64,
    pub continuous_dps: f64,
    pub skills: Vec<ComboSkill>,
    pub states: Vec<ComboState>,
    pub graph: ComboGraph,
    pub apl_source: String,
    pub apl: Vec<AplRule>,
    pub apl_text: String,
    pub timeline: Vec<ComboEvent>,
    pub memo: ComboMemo,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// Combo-aware what-if part of a `combo` result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboWhatif {
    pub edits: Vec<Edit>,
    pub after: ComboReport,
    pub delta_sustained: f64,
    pub delta_burst: f64,
    pub delta_static: f64,
}

/// `combo` result: the (base) combo report, plus `whatif` when `edits` were given.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComboResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(flatten)]
    pub report: ComboReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whatif: Option<ComboWhatif>,
}

/// `optimize` params.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OptimizeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// One of [`OPTIMIZE_KINDS`].
    pub kind: String,
    /// `links`: 1-based socket group (default: the main group).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    /// `respec`: points to refund and re-allocate (default 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<u32>,
    /// Maximized stat selector (default `FullDPS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beam: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<u32>,
    /// Refuse results that raise a Red Flag (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<bool>,
    /// `links`: exclude expensive Lineage supports not already socketed in the group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_lineage: Option<bool>,
    /// `links`: support gem names to exclude from candidate consideration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    /// `respec`: protect mechanically essential QoL Notables (AoE, duration, movement speed,
    /// reservation efficiency, freeze/chill/clear utility) that read 0 on single-target DPS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protect_qol: Option<bool>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// One ranked support candidate of the links solver.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LinkCandidate {
    pub name: String,
    pub gain: Option<f64>,
    pub current: bool,
    pub lineage: bool,
}

/// Links-solver details.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LinksReport {
    pub group: u32,
    pub skill: String,
    pub slots: Vec<u32>,
    pub original: Vec<String>,
    pub best: Vec<String>,
    pub candidates: Vec<LinkCandidate>,
    pub lineage_elsewhere: Vec<String>,
}

/// One refunded / allocated passive node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RespecNode {
    pub id: u32,
    pub name: String,
    pub step: f64,
}

/// Respec-solver details.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RespecReport {
    pub points: u32,
    pub removed: Vec<RespecNode>,
    pub added: Vec<RespecNode>,
    pub points_before: u32,
    pub points_after: u32,
    pub connected: bool,
}

/// `optimize` result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OptimizeResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub kind: String,
    pub stat: String,
    pub before: f64,
    pub after: f64,
    pub delta: f64,
    /// `true` only for a strictly better legal result.
    pub improved: bool,
    /// Overlay that applies the result (empty when not improved).
    pub edits: Vec<Edit>,
    pub red_flags: Vec<RedFlag>,
    pub evaluated: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<LinksReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respec: Option<RespecReport>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn phase10_tables_are_gated_and_known() {
        for (m, f) in PHASE10_METHODS.iter().zip(PHASE10_FEATURES) {
            assert_eq!(crate::method_feature(m), Some(f));
            assert!(crate::KNOWN_FEATURES.contains(&f));
        }
    }

    #[test]
    fn apl_spec_accepts_text_and_rules() {
        let t: ComboParams = serde_json::from_value(json!({ "apl": "cast \"Frost Bomb\"", "window": 20, "fulldps_groups": [4] })).unwrap();
        assert_eq!(t.apl, Some(AplSpec::Text("cast \"Frost Bomb\"".into())));
        assert_eq!(t.other["fulldps_groups"], json!([4]));
        let r: ComboParams = serde_json::from_value(json!({ "apl": [{ "cast": "Frost Bomb", "if": "exposure.remaining < 1" }, { "wait": 0.5 }] })).unwrap();
        let Some(AplSpec::Rules(rules)) = r.apl else { panic!() };
        assert_eq!(rules[0].cond.as_deref(), Some("exposure.remaining < 1"));
        assert_eq!(serde_json::to_value(&rules[1]).unwrap(), json!({ "wait": 0.5 }));
    }

    #[test]
    fn optimize_result_carries_schema_and_kind() {
        let v = serde_json::to_value(OptimizeResult { schema: crate::SCHEMA.into(), kind: "links".into(), ..Default::default() }).unwrap();
        assert_eq!(v["schema"], crate::SCHEMA);
        assert!(v["diagnostics"].is_array() && v.get("respec").is_none());
        let c = serde_json::to_value(ComboResult { schema: crate::SCHEMA.into(), ..Default::default() }).unwrap();
        assert!(c["sustained_dps"].is_number() && c.get("whatif").is_none());
    }
}
