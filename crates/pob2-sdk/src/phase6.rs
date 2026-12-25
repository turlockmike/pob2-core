//! Phase 6 wire types (CAP-11 §5.3 / §7.2 / §8, CAP-09 §4 / §5 / §7 / §9): live what-if
//! (`whatif`, `hover_delta`) with the 5-Dimension Scorecard and Red Flags, Node Power and the
//! Power Report (`nodepower`), `heatmap`, `upgrade` sweeps, `search` and `subscribe`.
//!
//! JSON member names, nullability and enum tags match `sdk/ts/src/index.d.ts` and the M3 mock
//! server (`sdk/ts/test/mock-server.js` `M3_HANDLERS`) verbatim. Rust field names that differ
//! from the wire name carry a `rename` (`SweepRow::per_point` → `perPoint`,
//! `SweepRow::path_value` → `pathValue`, `*::node_type` → `type`, `SearchParams::domain` /
//! `SearchResult::domain` → `in`). TS members typed `x?: T | null` are `Option<Option<T>>`, so an
//! absent member and an explicit `null` stay apart on a round trip.
//!
//! `cancel` is a Phase 0 method: its [`crate::CancelParams`] / [`crate::CancelResult`] live in
//! `params` / `results`; [`CancelledData`] is the `data` of a `cancelled` error.

use std::collections::BTreeMap;

use crate::phase1::NodeRef;
use crate::phase5::{nullable, Edit};
use crate::results::{schema_tag, Identity};
use pob2_data::{Diagnostic, Severity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Methods an M3 (Phase 6) server adds; same order as the TS mock's `M3_METHODS`. `cancel` is
/// already in [`crate::PHASE0_METHODS`].
pub const PHASE6_METHODS: [&str; 7] = ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search", "subscribe"];

/// Features an M3 server adds on top of [`crate::PHASE5_FEATURES`] (TS mock `M3_FEATURES`).
pub const PHASE6_FEATURES: [&str; 5] = ["hover_delta", "heatmap", "nodepower", "upgrade", "subscribe"];

/// The five scorecard dimensions in engine order (TS `ScorecardDimension`, mock `M3_SCORECARD`).
pub const SCORECARD_DIMENSIONS: [&str; 5] = ["damage", "ehp", "sustain", "resources", "speed"];

/// Engine verdicts of a scorecard dimension (TS `ScorecardEntry.verdict`; open set).
pub const SCORECARD_VERDICTS: [&str; 4] = ["better", "worse", "same", "mixed"];

/// Red-Flag constraint gate codes (TS `RedFlagCode`; open set).
pub const RED_FLAG_CODES: [&str; 3] = ["resist_uncapped", "attribute_unmet", "spirit_over_reserved"];

/// `upgrade` sweep kinds (TS `UPGRADE_KINDS`).
pub const UPGRADE_KINDS: [&str; 5] = ["anoint", "support", "item", "rune", "config"];

// ---- Scorecard & Red Flags (CAP-09 §5) --------------------------------------------------------

/// One engine metric of a scorecard dimension, verbatim (TS `ScorecardMetric extends StatDelta`:
/// `before` / `after` / `delta` / `pct`, each `null` when non-finite or `before = 0` for `pct`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScorecardMetric {
    pub stat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub delta: Option<f64>,
    pub pct: Option<f64>,
    /// Marks the weakest max-hit metric of the `ehp` dimension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weakest: Option<bool>,
}

/// One dimension of the 5-Dimension Scorecard (TS `ScorecardEntry`); `dimension` is one of
/// [`SCORECARD_DIMENSIONS`] (open set) and `verdict` is the engine's, never derived by a client.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScorecardEntry {
    pub dimension: String,
    pub label: String,
    pub metrics: Vec<ScorecardMetric>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
}

/// 5-Dimension Scorecard attached to every what-if / hover / upgrade comparison.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Scorecard {
    pub dimensions: Vec<ScorecardEntry>,
}

/// One constraint an overlay breaks (TS `RedFlag`): uncapped resistance, unmet attribute
/// requirement, over-reserved Spirit. `value` is the engine value after the overlay and `limit`
/// the bound it is compared with, verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RedFlag {
    /// One of [`RED_FLAG_CODES`] (open set).
    pub code: String,
    pub severity: Severity,
    pub message: String,
    /// What it concerns, e.g. `FireResist`, `Str`, `Spirit`, `item:Helmet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<f64>")]
    pub value: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<f64>")]
    pub limit: Option<Option<f64>>,
}

// ---- What-if & hover delta (CAP-09 §4, CAP-11 §5.3 / §7.2) ------------------------------------

/// `whatif` params (TS `WhatifParams`): a CAP-09 Edit overlay, or the v0 `add` / `remove` node
/// lists, on the committed build or an edit-session revision. Members TS carries on its index
/// signature (e.g. `preset`, `config`) land in `other`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WhatifParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<Edit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<Vec<NodeRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<Vec<NodeRef>>,
    /// CAP-09 stat selectors (`CombinedDPS`, `Minion.CombinedDPS`, `IL`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fulldps: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// CAP-09 DeltaResult (TS `DeltaResult`): `before` / `after` / `delta` / `pct` maps keyed by stat
/// selector (`pct` is `null` when `before = 0`), the scorecard, red flags and the overlay echo.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeltaResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<BTreeMap<String, Option<f64>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<BTreeMap<String, Option<f64>>>,
    pub delta: BTreeMap<String, Option<f64>>,
    pub pct: BTreeMap<String, Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scorecard: Option<Scorecard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub red_flags: Option<Vec<RedFlag>>,
    /// Echo of the overlay evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<Edit>>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `hover_delta` params (TS `HoverDeltaParams`): one node (path / orphan preview) or an Edit list
/// (swap preview). `coalesce` is the latest-wins key (UI: `"hover"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HoverDeltaParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<Edit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    /// 0 = both weapon sets, 1 = Weapon Set I, 2 = Weapon Set II.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coalesce: Option<String>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// `hover_delta` result (TS `HoverDeltaResult extends DeltaResult`): the evaluated path of an
/// unallocated node (`action: "add"`), the node and its orphans for an allocated one (`"remove"`),
/// or an Edit-list swap (`"edits"`, `path_cost: null`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HoverDeltaResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    pub path: Vec<u32>,
    pub path_cost: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphans: Option<Vec<u32>>,
    #[serde(flatten)]
    pub delta: DeltaResult,
}

// ---- Node Power, Power Report & heatmap (CAP-09 §5 / §7, CAP-11 §5.3) -------------------------

/// `filters.ascendancy` of a sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AscendancyFilter {
    Only,
    Exclude,
}

/// `nodepower` / `heatmap` candidate filters (TS `NodePowerParams.filters`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodePowerFilters {
    /// Node types to keep (wire `type`).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<AscendancyFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u8>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// CAP-09 SweepSpec subset accepted by `nodepower` / `heatmap` (TS `NodePowerParams`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodePowerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// CAP-09 selector: `AllDPS`, `IL`, `FullDPS`, `TotalEHP`, `Life`, `EnergyShield`,
    /// `Minion.CombinedDPS`, `offence/defence` (default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_point: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Request path values and Power Report `path_steps`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<NodePowerFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<u32>>,
    /// `[index, count]` shard of the candidate list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Vec<u32>>")]
    pub shard: Option<[u32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fulldps: Option<bool>,
    /// Set by the SDK when `onProgress` is given on the WebSocket transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// `heatmap` params (TS `HeatmapParams = NodePowerParams`).
pub type HeatmapParams = NodePowerParams;

/// One step of a Power Report path (TS `PowerReportPathStep`): the node, its own value and the
/// cumulative power along the path so far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PowerReportPathStep {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub value: Option<f64>,
    pub cumulative: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dist: Option<u32>,
}

/// `SweepRow.asc`: an ascendancy flag or name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AscRef {
    Flag(bool),
    Name(String),
}

/// One CAP-09 SweepResult row (TS `SweepRow`; v0 row names `perPoint` / `pathValue` kept).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SweepRow {
    pub id: u32,
    pub name: String,
    /// Node type (wire `type`).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    pub alloc: bool,
    pub dist: u32,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<AscRef>")]
    pub asc: Option<Option<AscRef>>,
    pub value: Option<f64>,
    /// Wire `perPoint`.
    #[serde(rename = "perPoint")]
    pub per_point: Option<f64>,
    /// Wire `pathValue`.
    #[serde(rename = "pathValue", default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<f64>")]
    pub path_value: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<f64>")]
    pub offence: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<f64>")]
    pub defence: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_steps: Option<Vec<PowerReportPathStep>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

/// CAP-09 SweepResult (`nodepower`; TS `SweepResult` / `NodePowerResult`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SweepResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub stat: String,
    pub rows: Vec<SweepRow>,
    pub candidates: u64,
    pub evals: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_keys: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<bool>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `nodepower` result.
pub type NodePowerResult = SweepResult;

/// `heatmap.scale` (TS `HeatmapScale`): nearest-rank quantiles over the returned rows' `field`
/// (`value` | `perPoint`); raw values only, colour mapping is the UI's job.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HeatmapScale {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

/// `heatmap` result (TS `HeatmapResult extends SweepResult { scale }`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HeatmapResult {
    #[serde(flatten)]
    pub sweep: SweepResult,
    pub scale: HeatmapScale,
}

// ---- Upgrade sweeps (CAP-09 §9) ---------------------------------------------------------------

/// `upgrade` sweep kind (TS `UpgradeParams.kind`, [`UPGRADE_KINDS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum UpgradeKind {
    Anoint,
    Support,
    Item,
    Rune,
    Config,
}

/// One `upgrade` candidate overlay (TS `UpgradeCandidate`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeCandidate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub edits: Vec<Edit>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// One entry of `upgrade.candidates`: an overlay, or item / rune text (TS `UpgradeCandidate | string`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum UpgradeCandidateSpec {
    Text(String),
    Overlay(UpgradeCandidate),
}

/// `upgrade` spec (TS `UpgradeParams`); `candidates` may be omitted for server-enumerated kinds
/// (`anoint`, `support`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<UpgradeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<UpgradeCandidateSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// One ranked `upgrade` row (TS `UpgradeRow extends Omit<DeltaResult, 'schema' | 'pack_hash' |
/// 'diagnostics'>`): DeltaResult members + the edit echo, scorecard and red flags; attribute
/// requirement failures per row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub label: String,
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<BTreeMap<String, Option<f64>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<BTreeMap<String, Option<f64>>>,
    pub delta: BTreeMap<String, Option<f64>>,
    pub pct: BTreeMap<String, Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scorecard: Option<Scorecard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub red_flags: Option<Vec<RedFlag>>,
    pub edits: Vec<Edit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements_failed: Option<Vec<String>>,
}

/// `upgrade` result (TS `UpgradeResult`); `skipped` counts ineligible candidates (never evaluated
/// as zero).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub kind: String,
    pub stat: String,
    pub rows: Vec<UpgradeRow>,
    pub candidates: u64,
    pub evals: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<bool>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---- Search (CAP-11 §8) -----------------------------------------------------------------------

/// `search` params (TS `SearchParams`); `in` is `nodes` (default), `gems`, `items`, `uniques`,
/// `bases`, `mods`, `runes` or `config` (open set).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Wire `in`.
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// Code-point span of a matched field (TS `MatchSpan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MatchSpan {
    /// `name`, `stats.<i>`, …
    pub field: String,
    pub start: u32,
    pub end: u32,
}

/// One `search` hit (TS `SearchHit`); node hits carry v0 `{id, name, type, alloc, dist, stats}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit {
    pub id: NodeRef,
    pub name: String,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alloc: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub dist: Option<Option<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_spans: Option<Vec<MatchSpan>>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// `search` result (TS `SearchResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub query: String,
    /// Wire `in`.
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    pub results: Vec<SearchHit>,
    /// Automatic PoE1-vs-PoE2 anti-hallucination warnings when the search query references a
    /// PoE1-only term, a known false claim, or an exact redesigned mechanic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub poe1_traps: Vec<pob2_encyclopedia::TrapWarning>,
    /// Concise top-level warning when `results` is empty and `poe1_traps` matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---- Subscribe & cancellation (CAP-11 §5.3 / §7.2 / §9) ---------------------------------------

/// `subscribe` params as the TS SDK sends them (`SubscribeTarget` normalised to `{build}`,
/// `{session}` or `{events}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubscribeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
}

/// `subscribe` result (TS `SubscribeResult`, without the client-side `unsubscribe()`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SubscribeResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `data` of a `cancelled` error (TS `CancelledData`): `reason` (`aborted` | `timeout` |
/// `coalesced` | `cancelled`, open set) and the rows completed so far.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CancelledData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<Vec<Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn phase6_tables_are_distinct_and_gated() {
        let set = |xs: &[&str]| xs.iter().collect::<std::collections::BTreeSet<_>>().len();
        assert_eq!(set(&PHASE6_METHODS), PHASE6_METHODS.len());
        assert!(!PHASE6_METHODS.contains(&"cancel") && crate::PHASE0_METHODS.contains(&"cancel"));
        for m in PHASE6_METHODS {
            match crate::method_feature(m) {
                Some(f) => assert!(PHASE6_FEATURES.contains(&f), "{m} -> {f}"),
                None => assert!(["whatif", "search"].contains(&m), "{m}"),
            }
        }
        for f in PHASE6_FEATURES {
            assert!(crate::KNOWN_FEATURES.contains(&f), "{f}");
        }
    }

    #[test]
    fn sweep_row_keeps_v0_names_and_null_asc() {
        let v = json!({ "id": 14, "name": "Eldritch Battery", "type": "keystone", "alloc": false, "dist": 2, "asc": null,
            "value": 1.5, "perPoint": 0.75, "pathValue": null });
        let r: SweepRow = serde_json::from_value(v.clone()).unwrap();
        assert_eq!((r.asc.clone(), r.path_value, r.offence), (Some(None), Some(None), None));
        assert_eq!(serde_json::to_value(&r).unwrap(), json!({ "id": 14, "name": "Eldritch Battery", "type": "keystone",
            "alloc": false, "dist": 2, "asc": null, "value": 1.5, "perPoint": 0.75, "pathValue": null }));
    }
}
