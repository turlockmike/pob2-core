//! Phase 5 wire types (CAP-11 §5.3 / §6.2 / §7.2, CAP-08 §4, CAP-09 §3): the EHP / max-hit /
//! Full DPS summary keys, `set_fulldps`, `allocate` / `deallocate`, `breakdown` /
//! `breakdown_tree`, `export` and the edit-session methods (`session_open`, `session_apply`,
//! `session_undo`, `session_redo`, `session_diff`, `session_commit`).
//!
//! JSON member names, enum tags and `Edit` kinds match `sdk/ts/src/index.d.ts` and the M2-complete
//! mock server (`sdk/ts/test/mock-server.js` `M2_FULL_HANDLERS`) verbatim. Rust field names that
//! differ from the wire name carry a `rename` (`BreakdownSource::ref_id` → `ref`,
//! `BreakdownRow::mod_text` → `mod`, `BreakdownBuckets::override_val` → `override`,
//! `StatDelta::before` / `after` → `from` / `to`, `Edit::SetAttributeChoice::attr` → `choice`,
//! `FullDpsRow::skill_part` → `part`).

use std::collections::BTreeMap;

use crate::phase1::NodeRef;
use crate::phase2::GroupRef;
use crate::results::{schema_tag, GroupInfo, Identity};
use pob2_data::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Phase 5 `player` keys of a summary: EHP, maximum hit taken per damage type, damage reduction,
/// movement speed, the enemy crit inputs of EHP, and the Full DPS roll-up. Keys already in
/// [`crate::SUMMARY_PLAYER_KEYS`] keep their v0 position; keys the engine does not produce are
/// omitted, exactly as PoB leaves them unset.
pub const SUMMARY_PHASE5_KEYS: [&str; 14] = [
    "TotalEHP",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "PhysicalDamageReduction",
    "EffectiveMovementSpeedMod",
    "EnemyCritChance",
    "EnemyCritEffect",
    "FullDPS",
    "FullDotDPS",
    "TotalNumberOfHits",
    "SecondMinimalMaximumHitTaken",
];

/// Methods an M2-complete (Phase 5) server adds; same order as the TS mock's `M2_FULL_METHODS`.
pub const PHASE5_METHODS: [&str; 12] = [
    "set_fulldps",
    "allocate",
    "deallocate",
    "breakdown",
    "breakdown_tree",
    "export",
    "session_open",
    "session_apply",
    "session_undo",
    "session_redo",
    "session_diff",
    "session_commit",
];

/// Features an M2-complete server advertises (TS mock `M2_FULL_FEATURES`).
pub const PHASE5_FEATURES: [&str; 4] = ["tree_layout", "breakdown", "edit_session", "export"];

// ---- Full DPS (CAP-11 §6.4, §7.2) -------------------------------------------------------------

/// One `summary.fullDPS` row: engine values verbatim (TS `FullDpsRow`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FullDpsRow {
    /// 1-based socket group the row comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub name: String,
    /// `null` = non-finite.
    pub dps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<f64>,
    /// Socket group / skill label; a source ending with `(Infernal Legion)` feeds `infernalLegionIgniteDPS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Skill part label (wire `part`).
    #[serde(rename = "part", default, skip_serializing_if = "Option::is_none")]
    pub skill_part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_minion: Option<bool>,
    /// A derived row (ailment / trigger roll-up) rather than a socket-group skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_derived: Option<bool>,
}

/// `"all"` / `"none"` selector of `set_fulldps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FullDpsKeyword {
    All,
    None,
}

/// `set_fulldps` selection: 1-based socket group indices, `"all"` or `"none"` (TS `FullDpsGroups`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FullDpsGroups {
    Indices(Vec<u32>),
    Keyword(FullDpsKeyword),
}

/// `set_fulldps` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetFullDpsParams {
    pub groups: FullDpsGroups,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

/// `set_fulldps` result: the v0 groups list plus the new Snapshot identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetFullDpsResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default)]
    pub groups: Vec<GroupInfo>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---- Tree mutation (CAP-11 §7.2) --------------------------------------------------------------

/// `allocate` params: node ids (numbers or decimal strings), optional alloc mode; result is `info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AllocateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub ids: Vec<NodeRef>,
    /// 0 = both weapon sets, 1 = Weapon Set I, 2 = Weapon Set II.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u8>,
}

/// `deallocate` params; result is `info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeallocateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub ids: Vec<NodeRef>,
}

// ---- Breakdown (CAP-11 §5.3, CAP-08 §4) -------------------------------------------------------

/// `breakdown` / `breakdown_tree` params.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Output key (`Life`, `CombinedDPS`, `Minion.Life`, …).
    pub stat: String,
    /// `player` (default) or `minion`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rulesVersion")]
    pub rules_version: Option<String>,
}

/// Where a breakdown entry comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BreakdownSourceKind {
    TreeNode,
    Item,
    Rune,
    Gem,
    Config,
    Base,
    Buff,
    Derived,
}

/// Breakdown provenance; `ref` uses the ids of `tree_layout` (node id), `inspect` (slot),
/// `groups` (`{group, index}`) and config (`var`). Absent ⇒ `None`; an explicit `null` is kept
/// as `Some(Value::Null)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownSource {
    pub kind: BreakdownSourceKind,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub ref_id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// One contributing mod row (CAP-03 Tabulate): `(value, mod, source)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownRow {
    pub value: Option<f64>,
    /// Mod text, or the structured mod (wire `mod`).
    #[serde(rename = "mod", default, skip_serializing_if = "Option::is_none")]
    pub mod_text: Option<Value>,
    /// Mod type (`BASE`, `INC`, `MORE`, `OVERRIDE`, `FLAG`; wire `type`).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub mod_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<BreakdownSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// One multiplier bucket: the engine value, or the rows contributing to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum BucketValue {
    Value(f64),
    Rows(Vec<BreakdownRow>),
}

/// CAP-08 multiplier buckets of one breakdown entry. A bucket present as `null` stays `null`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownBuckets {
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<BucketValue>")]
    pub base: Option<Option<BucketValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<BucketValue>")]
    pub inc: Option<Option<BucketValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<BucketValue>")]
    pub more: Option<Option<BucketValue>>,
    /// Wire `override`.
    #[serde(rename = "override", default, skip_serializing_if = "Option::is_none", with = "nullable")]
    #[schemars(with = "Option<BucketValue>")]
    pub override_val: Option<Option<BucketValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<Value>,
}

/// Absent ⇒ `None`, `null` ⇒ `Some(None)`, value ⇒ `Some(Some(v))`.
pub(crate) mod nullable {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    // @spec CAP-08#4
    pub fn serialize<T: Serialize, S: Serializer>(v: &Option<Option<T>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(inner) => inner.serialize(s),
            None => s.serialize_none(),
        }
    }

    // @spec CAP-08#4
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

/// A present member (including `null`) deserializes to `Some(value)`.
// @spec CAP-11#5.3
fn present_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// One named formula input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownInput {
    pub name: String,
    pub value: Option<f64>,
}

/// One `breakdown_tree` entry with a stable `node_id`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownTreeNode {
    pub node_id: String,
    pub label: String,
    pub value: Option<f64>,
    /// Output key this entry evaluates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// CAP-08 formula id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<BreakdownInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buckets: Option<BreakdownBuckets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<BreakdownRow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<BreakdownSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<BreakdownTreeNode>>,
}

/// `breakdown_tree` result: the tree for `stat` of `actor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownTreeResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub stat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    pub root: BreakdownTreeNode,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `breakdown` result: the flat CAP-08 Breakdown of `stat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BreakdownResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Output key (the mock's flattened root carries it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<BreakdownInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buckets: Option<BreakdownBuckets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<BreakdownRow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<BreakdownSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<BreakdownTreeNode>>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---- Export (CAP-11 §6.2, §7.2) ---------------------------------------------------------------

/// `export` format: PoB2 XML (v0 default), share code, or GGG Build Planner `.build` JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Xml,
    Code,
    Build,
}

/// `export` params: the committed build, or an edit-session revision (exported without committing).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExportParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

/// `export` result: `xml`, `code`, or `build` for the requested format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExportResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---- Edit sessions (CAP-11 §5.3, CAP-09 §3) ---------------------------------------------------

/// One CAP-09 Edit as sent to `session_apply` / `hover_delta` (TS `makeEdit(kind, fields)` →
/// `{kind, ...fields}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Edit {
    AddNodes {
        ids: Vec<NodeRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u8>,
    },
    RemoveNodes {
        ids: Vec<NodeRef>,
    },
    /// Attribute node choice (`Str` | `Dex` | `Int`; wire `choice`).
    SetAttributeChoice {
        node: NodeRef,
        #[serde(rename = "choice")]
        attr: String,
    },
    SetMain {
        group: GroupRef,
    },
    #[serde(rename = "set_fulldps")]
    SetFullDps {
        groups: FullDpsGroups,
    },
    SetConfig {
        config: BTreeMap<String, Value>,
    },
    AddCustomMod {
        line: String,
    },
    /// Anoint / Instill: grant a notable by node id or name.
    GrantPassive {
        notable: NodeRef,
    },
    /// PoB `repSlotName` / `repItem`: `item` is the PoB item text.
    ReplaceItem {
        slot: String,
        item: String,
    },
    ReplaceRune {
        slot: String,
        index: u32,
        rune: String,
    },
    ToggleFlask {
        slot: String,
    },
    ToggleCharm {
        slot: String,
    },
    SetGem {
        group: u32,
        index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gem: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quality: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
    },
    AddSupport {
        group: u32,
        gem: String,
    },
}

impl Edit {
    /// The wire `kind` tag.
    // @spec CAP-11#5.3, CAP-09#3
    pub fn kind(&self) -> &'static str {
        match self {
            Edit::AddNodes { .. } => "add_nodes",
            Edit::RemoveNodes { .. } => "remove_nodes",
            Edit::SetAttributeChoice { .. } => "set_attribute_choice",
            Edit::SetMain { .. } => "set_main",
            Edit::SetFullDps { .. } => "set_fulldps",
            Edit::SetConfig { .. } => "set_config",
            Edit::AddCustomMod { .. } => "add_custom_mod",
            Edit::GrantPassive { .. } => "grant_passive",
            Edit::ReplaceItem { .. } => "replace_item",
            Edit::ReplaceRune { .. } => "replace_rune",
            Edit::ToggleFlask { .. } => "toggle_flask",
            Edit::ToggleCharm { .. } => "toggle_charm",
            Edit::SetGem { .. } => "set_gem",
            Edit::AddSupport { .. } => "add_support",
        }
    }
}

/// Every `Edit` kind tag, in declaration order.
pub const EDIT_KINDS: [&str; 14] = [
    "add_nodes",
    "remove_nodes",
    "set_attribute_choice",
    "set_main",
    "set_fulldps",
    "set_config",
    "add_custom_mod",
    "grant_passive",
    "replace_item",
    "replace_rune",
    "toggle_flask",
    "toggle_charm",
    "set_gem",
    "add_support",
];

/// `session_open` params.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionOpenParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

/// `session_open` result: revision 0 is the build's committed Snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionOpenResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub session: String,
    pub revision: u64,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `session_apply` params: `base_revision` ≠ current ⇒ `conflict`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionApplyParams {
    pub session: String,
    pub base_revision: u64,
    pub edits: Vec<Edit>,
}

/// CAP-09 DeltaResult over the default stats (`summary_delta`): stat → delta / percent change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<BTreeMap<String, Option<f64>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pct: Option<BTreeMap<String, Option<f64>>>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// `session_apply` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionApplyResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub revision: u64,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_delta: Option<SummaryDelta>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `session_undo` / `session_redo` / `session_commit` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionStepParams {
    pub session: String,
}

/// `session_undo` / `session_redo` result (pointer move only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionRevisionResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub revision: u64,
    pub snapshot_id: String,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `session_diff` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionDiffParams {
    pub session: String,
    pub from: u64,
    pub to: u64,
}

/// One `session_diff.build_diff` entry: a BuildDoc path, or `{path, …}` with detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum BuildDiffEntry {
    Path(String),
    Detail {
        path: String,
        #[serde(flatten)]
        other: BTreeMap<String, Value>,
    },
}

/// One `session_diff.output_deltas` member (wire `{from, to, delta, pct}`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StatDelta {
    #[serde(rename = "from")]
    pub before: Option<f64>,
    #[serde(rename = "to")]
    pub after: Option<f64>,
    pub delta: Option<f64>,
    pub pct: Option<f64>,
}

/// `session_diff` result (deterministic edit order).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionDiffResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<u64>,
    pub edits: Vec<Edit>,
    /// BuildDoc paths changed.
    pub build_diff: Vec<BuildDiffEntry>,
    pub output_deltas: BTreeMap<String, StatDelta>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `session_commit` params.
pub type SessionCommitParams = SessionStepParams;

/// `session_commit` result: the build's new Snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionCommitResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub build_id: String,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // @spec CAP-11#6.4, CAP-11#7.2
    #[test]
    fn phase5_keys_and_tables_are_distinct() {
        let set = |xs: &[&str]| xs.iter().collect::<std::collections::BTreeSet<_>>().len();
        assert_eq!(set(&SUMMARY_PHASE5_KEYS), SUMMARY_PHASE5_KEYS.len());
        assert_eq!(set(&PHASE5_METHODS), PHASE5_METHODS.len());
        assert_eq!(set(&EDIT_KINDS), EDIT_KINDS.len());
        // Feature-gated methods name an advertised Phase 5 feature; the v0 mutations need none.
        for m in PHASE5_METHODS {
            match crate::method_feature(m) {
                Some(f) => assert!(PHASE5_FEATURES.contains(&f), "{m} -> {f}"),
                None => assert!(["set_fulldps", "allocate", "deallocate"].contains(&m), "{m}"),
            }
        }
    }

    // @spec CAP-11#5.3, CAP-09#3
    #[test]
    fn edit_kind_matches_the_serde_tag() {
        let e = Edit::SetFullDps { groups: FullDpsGroups::Keyword(FullDpsKeyword::All) };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v, json!({ "kind": "set_fulldps", "groups": "all" }));
        assert_eq!(v["kind"], e.kind());
    }

    // @spec CAP-08#4
    #[test]
    fn buckets_keep_absent_and_null_apart() {
        let b: BreakdownBuckets = serde_json::from_value(json!({ "base": 3, "override": null })).unwrap();
        assert_eq!(b.base, Some(Some(BucketValue::Value(3.0))));
        assert_eq!(b.override_val, Some(None));
        assert_eq!(b.inc, None);
        assert_eq!(serde_json::to_value(&b).unwrap(), json!({ "base": 3.0, "override": null }));
    }
}
