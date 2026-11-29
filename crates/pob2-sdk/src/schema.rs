//! JSON Schema of every Phase 0-6 and 9 request, result, notification and envelope type plus the
//! `pob2-parity/1` ParityReport (CAP-11 §5.1: the SDK code-generation source; CAP-12 §12).
//!
//! The document is deterministic: serde_json maps are ordered (`BTreeMap`) and the type and
//! method tables below are fixed, so two runs give byte-identical output.

use crate::params::*;
use crate::parity::*;
use crate::phase1::*;
use crate::phase10::*;
use crate::phase2::*;
use crate::phase5::*;
use crate::phase6::*;
use crate::phase9::*;
use crate::protocol::*;
use crate::realism::*;
use crate::results::*;
use schemars::generate::{SchemaGenerator, SchemaSettings};
use schemars::{JsonSchema, Schema};
use serde_json::{json, Map, Value};

/// JSON Schema dialect of the generated document.
pub const JSON_SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

type SubschemaFn = fn(&mut SchemaGenerator) -> Schema;

struct TypeEntry {
    name: &'static str,
    kind: &'static str,
    sub: SubschemaFn,
    root: fn() -> Schema,
}

// @spec CAP-11#5.1
fn sub<T: JsonSchema>(g: &mut SchemaGenerator) -> Schema {
    g.subschema_for::<T>()
}

// @spec CAP-11#5.1
fn root<T: JsonSchema>() -> Schema {
    settings().into_generator().into_root_schema_for::<T>()
}

// @spec CAP-11#5.1
fn settings() -> SchemaSettings {
    SchemaSettings::draft2020_12()
}

macro_rules! types {
    ($($kind:literal => [$($t:ty),* $(,)?]),* $(,)?) => {
        &[$($(TypeEntry { name: stringify!($t), kind: $kind, sub: sub::<$t>, root: root::<$t> },)*)*]
    };
}

/// Every schema-covered type, grouped by kind (`envelope`, `params`, `result`, `notification`,
/// `report`, `shared`). Order is the document order.
const TYPES: &[TypeEntry] = types! {
    "envelope" => [RpcRequest, RpcResponse, RpcError, RpcReply, RpcNotification, RpcId, ErrorObject, ErrorCode, CliError],
    "params" => [
        EmptyParams, LoadParams, BuildParams, DropParams, CancelParams, SchemaParams, SummaryParams, TreeLayoutParams, TreeStateParams, NodeDetailParams,
        SetMainParams, EvaluateParams, ConfigSchemaParams, ConfigGetParams,
        SetFullDpsParams, AllocateParams, DeallocateParams, BreakdownParams, ExportParams, SessionOpenParams,
        SessionApplyParams, SessionStepParams, SessionDiffParams,
        WhatifParams, HoverDeltaParams, NodePowerParams, UpgradeParams, SearchParams, SubscribeParams,
        EncyclopediaParams, RealismParams, ComboParams, OptimizeParams,
    ],
    "result" => [
        CapabilitiesResult, PingResult, InfoResult, InspectResult, GroupsResult, BuildsResult, DropResult,
        CancelResult, SchemaResult, SelftestResult, VersionInfo, ReadyRecord, BuildSummaryRef,
        SummaryResult, TreeLayoutResult, TreeStateResult, NodeDetailResult, SetMainResult, ConfigSchemaResult,
        ConfigGetResult, SetFullDpsResult, BreakdownResult, BreakdownTreeResult, ExportResult, SessionOpenResult,
        SessionApplyResult, SessionRevisionResult, SessionDiffResult, SessionCommitResult,
        DeltaResult, HoverDeltaResult, SweepResult, HeatmapResult, UpgradeResult, SearchResult, SubscribeResult,
        EncyclopediaResult, RealismResult, ComboResult, OptimizeResult,
    ],
    "notification" => [ProgressParams, SnapshotChanged],
    "report" => [ParityReport, ValidationError],
    "shared" => [
        Identity, Platform, Limits, PackInfo, ResolutionStatus, InspectItem, InspectRune, InspectGem, InspectTree,
        InspectConfig, GroupInfo, BuildListEntry, SelftestCheck, pob2_data::Diagnostic, pob2_data::Severity,
        ItemLineInfo, InspectItemRune, NodeRef, SummaryConfig, TreeBounds, TreePoint, TreeLayoutNode, TreeArc, TreeEdge,
        TreeGroup, TreeAscendancy, TreeClass, TreeStateNode, TreePoints, TreeJewel, NodeStatLine,
        SummaryPlayer, GroupRef, ConfigOptionInfo, ConfigListItem, ConfigGate, ConfigValueInfo,
        FullDpsRow, FullDpsGroups, FullDpsKeyword, BreakdownSourceKind, BreakdownSource, BreakdownRow, BucketValue,
        BreakdownBuckets, BreakdownInput, BreakdownTreeNode, ExportFormat, Edit, SummaryDelta, BuildDiffEntry, StatDelta,
        ScorecardMetric, ScorecardEntry, Scorecard, RedFlag, AscendancyFilter, NodePowerFilters, PowerReportPathStep, AscRef,
        SweepRow, HeatmapScale, UpgradeKind, UpgradeCandidate, UpgradeCandidateSpec, UpgradeRow, MatchSpan, SearchHit,
        CancelledData, EncyclopediaHit, pob2_encyclopedia::EncyclopediaEntry, pob2_encyclopedia::TrapClaim,
        pob2_encyclopedia::TrapWarning, pob2_encyclopedia::TrapMatch, pob2_encyclopedia::Status, pob2_encyclopedia::MatchKind,
        AplRule, AplSpec, ComboSkill, ComboState, ComboNode, ComboEdge, ComboGraph, ComboEvent, ComboMemo, ComboReport,
        ComboWhatif, LinkCandidate, LinksReport, RespecNode, RespecReport,
    ],
};

/// Method → (params type, result type).
const METHODS: &[(&str, &str, &str)] = &[
    ("capabilities", "EmptyParams", "CapabilitiesResult"),
    ("hello", "EmptyParams", "CapabilitiesResult"),
    ("ping", "EmptyParams", "PingResult"),
    ("load", "LoadParams", "InfoResult"),
    ("info", "BuildParams", "InfoResult"),
    ("inspect", "BuildParams", "InspectResult"),
    ("groups", "BuildParams", "GroupsResult"),
    ("builds", "EmptyParams", "BuildsResult"),
    ("drop", "DropParams", "DropResult"),
    ("selftest", "EmptyParams", "SelftestResult"),
    ("cancel", "CancelParams", "CancelResult"),
    ("schema", "SchemaParams", "SchemaResult"),
    ("summary", "SummaryParams", "SummaryResult"),
    ("tree_layout", "TreeLayoutParams", "TreeLayoutResult"),
    ("tree_state", "TreeStateParams", "TreeStateResult"),
    ("node_detail", "NodeDetailParams", "NodeDetailResult"),
    ("set_main", "SetMainParams", "SetMainResult"),
    ("evaluate", "EvaluateParams", "SummaryResult"),
    ("config_schema", "ConfigSchemaParams", "ConfigSchemaResult"),
    ("config_get", "ConfigGetParams", "ConfigGetResult"),
    ("set_fulldps", "SetFullDpsParams", "SetFullDpsResult"),
    ("allocate", "AllocateParams", "InfoResult"),
    ("deallocate", "DeallocateParams", "InfoResult"),
    ("breakdown", "BreakdownParams", "BreakdownResult"),
    ("breakdown_tree", "BreakdownParams", "BreakdownTreeResult"),
    ("export", "ExportParams", "ExportResult"),
    ("session_open", "SessionOpenParams", "SessionOpenResult"),
    ("session_apply", "SessionApplyParams", "SessionApplyResult"),
    ("session_undo", "SessionStepParams", "SessionRevisionResult"),
    ("session_redo", "SessionStepParams", "SessionRevisionResult"),
    ("session_diff", "SessionDiffParams", "SessionDiffResult"),
    ("session_commit", "SessionStepParams", "SessionCommitResult"),
    ("whatif", "WhatifParams", "DeltaResult"),
    ("hover_delta", "HoverDeltaParams", "HoverDeltaResult"),
    ("nodepower", "NodePowerParams", "SweepResult"),
    ("heatmap", "NodePowerParams", "HeatmapResult"),
    ("upgrade", "UpgradeParams", "UpgradeResult"),
    ("search", "SearchParams", "SearchResult"),
    ("subscribe", "SubscribeParams", "SubscribeResult"),
    ("encyclopedia", "EncyclopediaParams", "EncyclopediaResult"),
    ("realism", "RealismParams", "RealismResult"),
    ("combo", "ComboParams", "ComboResult"),
    ("optimize", "OptimizeParams", "OptimizeResult"),
];

/// Notification method → params type.
const NOTIFICATIONS: &[(&str, &str)] = &[("progress", "ProgressParams"), ("snapshot_changed", "SnapshotChanged")];

// @spec CAP-11#5.1
fn short_name(full: &str) -> &str {
    full.rsplit("::").next().unwrap_or(full)
}

// @spec CAP-11#5.1
fn def_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/$defs/{name}") })
}

/// Names accepted by [`generate_schema`]'s filter: type names and method names.
// @spec CAP-11#5.1
pub fn schema_names() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = TYPES.iter().map(|t| short_name(t.name)).collect();
    v.extend(METHODS.iter().map(|(m, _, _)| *m));
    v.extend(NOTIFICATIONS.iter().map(|(m, _)| *m));
    v
}

// @spec CAP-11#5.1
fn type_entry(name: &str) -> Option<&'static TypeEntry> {
    TYPES.iter().find(|t| short_name(t.name).eq_ignore_ascii_case(name))
}

// @spec CAP-11#5.1
fn stamp(mut doc: Map<String, Value>, title: &str) -> Value {
    doc.insert("$schema".into(), json!(JSON_SCHEMA_DIALECT));
    doc.insert("title".into(), json!(title));
    doc.insert("x-pob2-schema".into(), json!(SCHEMA));
    doc.insert("x-pob2-protocol".into(), json!(PROTOCOL));
    doc.insert("x-pob2-parity-schema".into(), json!(PARITY_SCHEMA));
    doc.insert("x-pob2-version".into(), json!(VERSION));
    Value::Object(doc)
}

// @spec CAP-11#5.1
fn full_document() -> Value {
    let mut g = settings().into_generator();
    let mut kinds: Map<String, Value> = Map::new();
    for t in TYPES {
        let reference = (t.sub)(&mut g).to_value();
        let name = short_name(t.name);
        // Simple enums may be inlined by schemars; register them under their own name.
        if reference.get("$ref").is_none() {
            g.definitions_mut().insert(name.to_owned(), reference);
        }
        if let Some(list) = kinds.entry(t.kind).or_insert_with(|| json!([])).as_array_mut() {
            list.push(json!(name));
        }
    }
    let defs = g.take_definitions(true);
    let methods: Map<String, Value> = METHODS
        .iter()
        .map(|(m, p, r)| {
            let feature = method_feature(m);
            (
                (*m).to_owned(),
                json!({ "params": def_ref(p), "result": def_ref(r), "feature": feature, "mutation": MUTATIONS.contains(m) }),
            )
        })
        .collect();
    let notifications: Map<String, Value> =
        NOTIFICATIONS.iter().map(|(m, p)| ((*m).to_owned(), json!({ "params": def_ref(p) }))).collect();
    let mut doc = Map::new();
    doc.insert("$defs".into(), Value::Object(defs));
    doc.insert("x-pob2-kinds".into(), Value::Object(kinds));
    doc.insert("x-pob2-methods".into(), Value::Object(methods));
    doc.insert("x-pob2-notifications".into(), Value::Object(notifications));
    doc.insert("x-pob2-features".into(), json!(KNOWN_FEATURES));
    doc.insert("x-pob2-error-codes".into(), json!(ErrorCode::ALL.iter().map(|c| c.as_str()).collect::<Vec<_>>()));
    stamp(doc, "pob2/1")
}

// @spec CAP-11#5.1
fn method_document(method: &str, params: &str, result: &str) -> Value {
    let (p, r) = (type_entry(params).expect("params type"), type_entry(result).expect("result type"));
    let mut g = settings().into_generator();
    let pref = (p.sub)(&mut g).to_value();
    let rref = (r.sub)(&mut g).to_value();
    let mut doc = Map::new();
    doc.insert("$defs".into(), Value::Object(g.take_definitions(true)));
    doc.insert("x-pob2-method".into(), json!(method));
    doc.insert("x-pob2-feature".into(), json!(method_feature(method)));
    doc.insert("properties".into(), json!({ "params": pref, "result": rref }));
    doc.insert("type".into(), json!("object"));
    stamp(doc, method)
}

/// JSON Schema document.
///
/// - `None`: every type under `$defs`, plus `x-pob2-methods` (method → params/result refs,
///   gating feature, mutation flag), `x-pob2-notifications`, `x-pob2-kinds`, feature and error
///   code lists.
/// - `Some(type name)` (case-insensitive, e.g. `CapabilitiesResult`, `ParityReport`): that
///   type's root schema with the `$defs` it references.
/// - `Some(method name)` (e.g. `load`, `progress`): `{params, result}` for that method.
/// - Unknown name: `Value::Null` (the server maps it to `not_found`).
// @spec CAP-11#5.1
pub fn generate_schema(filter: Option<&str>) -> Value {
    let Some(name) = filter.map(str::trim).filter(|s| !s.is_empty()) else {
        return full_document();
    };
    if let Some(&(m, p, r)) = METHODS.iter().find(|(m, _, _)| m.eq_ignore_ascii_case(name)) {
        return method_document(m, p, r);
    }
    if let Some(&(m, p)) = NOTIFICATIONS.iter().find(|(m, _)| m.eq_ignore_ascii_case(name)) {
        let entry = type_entry(p).expect("notification params type");
        let Value::Object(mut doc) = (entry.root)().to_value() else { return Value::Null };
        doc.insert("x-pob2-notification".into(), json!(m));
        return stamp(doc, m);
    }
    match type_entry(name) {
        Some(t) => match (t.root)().to_value() {
            Value::Object(doc) => stamp(doc, short_name(t.name)),
            _ => Value::Null,
        },
        None => Value::Null,
    }
}
