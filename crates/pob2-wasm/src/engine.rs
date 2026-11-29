//! In-memory RPC engine for `pob2-wasm` (CAP-11 §5.4, §7.2): implements the complete Phase 6
//! CAP-11 RPC surface with zero filesystem, zero network, zero OS threads and zero wall-clock
//! calls so every method produces byte-identical JSON to native `pob2` (minus timing fields).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use pob2_calc::overlay::{self, OverlayEdit, StatSelector, WhatifOptions, DEFAULT_STATS};
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::sweep::{self as csweep, SweepControl};
use pob2_calc::{BuildOptions, FullDpsOptions, FullDpsSelection, Phase2Options};
use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_sdk::*;
use pob2_tree::EffectiveTree;
use serde_json::{json, Value};

use crate::calc::{self, CalcData};
use crate::search;
use crate::sessions::{self, SessionRev, Sessions, SnapCache, SnapKey};

/// Engine-wide snapshot LRU capacity.
pub const ENGINE_SNAP_CAP: usize = 4;

/// Phase 6 methods served by the WASM engine (no WebSocket `subscribe`).
pub const WASM_PHASE6_METHODS: [&str; 6] = ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search"];

/// Phase 6 features advertised by the WASM engine (no WebSocket `subscribe`).
pub const WASM_PHASE6_FEATURES: [&str; 4] = ["hover_delta", "heatmap", "nodepower", "upgrade"];

/// Known later-phase methods not served (`unsupported`, not `no_method`).
pub const LATER_METHODS: [&str; 1] = ["set_config"];

/// Default selectors that need a Full DPS snapshot.
const FULLDPS_STATS: [&str; 2] = ["FullDPS", "IL"];

/// Tiny PoB2 XML fixture used for the in-memory `selftest`.
const MICRO_XML: &str = r#"<PathOfBuilding2><Build level="10" className="Witch" ascendClassName="None" mainSocketGroup="1"/><Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" mainActiveSkill="1"><Gem nameSpec="Raise Zombie" level="1" quality="0" enabled="true"/></Skill></SkillSet></Skills><Tree activeSpec="1"><Spec treeVersion="0_5" classId="3" ascendClassId="0" nodes=""/></Tree></PathOfBuilding2>"#;

struct Build {
    id: String,
    snapshot_id: String,
    name: Option<String>,
    doc: Arc<BuildDoc>,
    tree: Arc<OnceLock<Arc<EffectiveTree>>>,
    snaps: Arc<SnapCache>,
}

#[derive(Default)]
struct State {
    builds: BTreeMap<u64, Build>,
    next_build: u64,
    next_snap: u64,
    last: Option<u64>,
    sessions: Sessions,
}

impl State {
    // @spec CAP-11#7.2
    fn key_of(&self, id: &str) -> Option<u64> {
        self.builds.iter().find(|(_, b)| b.id == id).map(|(k, _)| *k)
    }

    // @spec CAP-11#7.2, CAP-11#9
    fn key(&self, build: Option<&str>) -> Result<u64, ErrorObject> {
        match build {
            Some(id) => self.key_of(id).ok_or_else(|| ErrorObject::not_found(format!("no build {id}"))),
            None => self.last.ok_or_else(ErrorObject::no_build),
        }
    }
}

/// Optional edit-session target of a read method (`session`, `revision`).
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Target {
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    revision: Option<u64>,
}

/// Extra per-query members of `breakdown` / `breakdown_tree`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BreakdownExtra {
    #[serde(default)]
    main: Option<Value>,
    #[serde(default)]
    weapon_set: Option<u8>,
}

/// Base-snapshot query members of `whatif` / `hover_delta` / sweeps.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BaseQuery {
    #[serde(default)]
    main: Option<Value>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    weapon_set: Option<u8>,
    #[serde(default)]
    fulldps_groups: Option<Value>,
    #[serde(default)]
    fulldps: Option<bool>,
    #[serde(default)]
    scorecard: Option<bool>,
}

impl BaseQuery {
    // @spec CAP-09#5, CAP-10#6.7
    fn parse(other: &BTreeMap<String, Value>) -> Result<BaseQuery, ErrorObject> {
        let v = Value::Object(other.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        serde_json::from_value(v).map_err(|e| ErrorObject::bad_args(format!("invalid params: {e}")))
    }

    // @spec CAP-11#6.4, CAP-10#6.7
    fn summary_params(&self) -> SummaryParams {
        SummaryParams { main: self.main.clone(), preset: self.preset.clone(), config: self.config.clone(), weapon_set: self.weapon_set, fulldps: self.fulldps_groups.clone(), ..Default::default() }
    }
}

/// Extra sweep members carried on the TS index signature.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SweepExtra {
    #[serde(default)]
    ids: Option<Vec<NodeRef>>,
    #[serde(default)]
    sample: Option<u32>,
    #[serde(default)]
    var: Option<String>,
    #[serde(default)]
    values: Option<Vec<Value>>,
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    fulldps: Option<bool>,
}

impl SweepExtra {
    // @spec CAP-09#5, CAP-09#8
    fn parse(other: &BTreeMap<String, Value>) -> Result<SweepExtra, ErrorObject> {
        let v = Value::Object(other.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        serde_json::from_value(v).map_err(|e| ErrorObject::bad_args(format!("invalid params: {e}")))
    }
}

/// A build snapshot taken out of the state lock for a read.
struct BuildRef {
    identity: Identity,
    doc: Arc<BuildDoc>,
    tree: Arc<OnceLock<Arc<EffectiveTree>>>,
    snaps: Arc<SnapCache>,
}

impl BuildRef {
    // @spec CAP-11#5.2
    fn identity(&self) -> Identity {
        self.identity.clone()
    }
}

/// Evaluated overlay paired with the stat selectors requested.
struct Evaluated {
    result: overlay::WhatifResult,
    stats: Vec<String>,
}

/// Pure in-memory engine backing the `pob2-wasm` linear-memory ABI (also directly testable on
/// native targets without WASM).
pub struct WasmEngine {
    pack: Arc<Pack>,
    calc: Arc<CalcData>,
    state: RwLock<State>,
    layouts: Mutex<BTreeMap<String, Arc<Value>>>,
    snap_lru: SnapCache,
    snap_builds: AtomicU64,
}

// @spec CAP-11#5.3, CAP-11#9
fn conflict(session: &str, base: u64, current: u64) -> ErrorObject {
    ErrorObject::new(ErrorCode::Conflict, format!("base_revision {base} is not the current revision {current}")).with_data(json!({ "session": session, "base_revision": base, "current_revision": current }))
}

// @spec CAP-11#7.2
fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, ErrorObject> {
    serde_json::to_value(v).map_err(|e| ErrorObject::new(ErrorCode::Internal, format!("serialization failed: {e}")))
}

// @spec CAP-11#7.1, CAP-11#9
fn error_value(jsonrpc: Option<String>, id: Option<RpcId>, error: ErrorObject) -> Value {
    serde_json::to_value(RpcError { jsonrpc, id, error }).unwrap_or(Value::Null)
}

// @spec CAP-11#5.3, CAP-11#7.3
fn rev_ref(build_id: &str, sid: &str, r: &SessionRev) -> BuildRef {
    BuildRef {
        identity: Identity { build_id: Some(build_id.to_owned()), snapshot_id: Some(r.snapshot_id.clone()), session: Some(sid.to_owned()), revision: Some(r.revision) },
        doc: Arc::clone(&r.doc),
        tree: Arc::clone(&r.tree),
        snaps: Arc::clone(&r.snaps),
    }
}

// @spec CAP-09#11, CAP-11#9
fn overlay_error(d: Diagnostic) -> ErrorObject {
    let code = match d.code.as_str() {
        "sweep.unknown_node" | "overlay.unknown_item" => ErrorCode::NotFound,
        _ => ErrorCode::BadArgs,
    };
    ErrorObject::new(code, d.message.clone()).with_data(json!({ "diagnostic": d }))
}

// @spec CAP-09#5
fn sdk_scorecard(s: &pob2_calc::Scorecard) -> Scorecard {
    Scorecard {
        dimensions: s
            .dimensions
            .iter()
            .map(|e| ScorecardEntry {
                dimension: e.dimension.clone(),
                label: e.label.clone(),
                metrics: e.metrics.iter().map(|m| ScorecardMetric { stat: m.stat.clone(), label: m.label.clone(), before: m.before, after: m.after, delta: m.delta, pct: m.pct, weakest: m.weakest }).collect(),
                verdict: e.verdict.clone(),
            })
            .collect(),
    }
}

// @spec CAP-09#5
fn sdk_red_flag(f: &pob2_calc::RedFlag) -> RedFlag {
    RedFlag { code: f.code.clone(), severity: f.severity, message: f.message.clone(), subject: f.subject.clone(), stat: f.stat.clone(), value: f.value, limit: f.limit }
}

// @spec CAP-04#5
fn hashes(eff: &EffectiveTree, idx: &[u32]) -> Vec<u32> {
    idx.iter().map(|&i| eff.ctx.graph.hash(i)).collect()
}

// @spec CAP-09#7.1
fn sdk_filters(f: Option<&NodePowerFilters>) -> Result<csweep::NodePowerFilters, ErrorObject> {
    let Some(f) = f else { return Ok(csweep::NodePowerFilters::default()) };
    if let Some(m) = f.mode.filter(|m| !(1..=2).contains(m)) {
        return Err(ErrorObject::bad_args(format!("filters.mode must be 1 or 2, got {m}")));
    }
    Ok(csweep::NodePowerFilters {
        node_type: f.node_type.clone(),
        ascendancy: f.ascendancy.map(|a| match a {
            AscendancyFilter::Only => csweep::AscendancyFilter::Only,
            AscendancyFilter::Exclude => csweep::AscendancyFilter::Exclude,
        }),
        keyword: f.keyword.clone(),
        mode: f.mode,
    })
}

// @spec CAP-09#7.4
fn sdk_step(s: &csweep::PowerReportPathStep) -> PowerReportPathStep {
    PowerReportPathStep { id: s.id, name: s.name.clone(), value: s.value, cumulative: s.cumulative, dist: s.dist }
}

// @spec CAP-09#5, CAP-09#7.4
fn sdk_row(r: &csweep::SweepRow) -> SweepRow {
    SweepRow {
        id: r.id,
        name: r.name.clone(),
        node_type: r.node_type.clone(),
        alloc: r.alloc,
        dist: r.dist,
        asc: r.asc.as_ref().map(|a| {
            a.as_ref().map(|x| match x {
                csweep::AscRef::Flag(b) => AscRef::Flag(*b),
                csweep::AscRef::Name(n) => AscRef::Name(n.clone()),
            })
        }),
        value: r.value,
        per_point: r.per_point,
        path_value: r.path_value,
        offence: r.offence,
        defence: r.defence,
        rank: r.rank,
        path: r.path.clone(),
        path_steps: r.path_steps.as_ref().map(|v| v.iter().map(sdk_step).collect()),
        variant: r.variant.clone(),
    }
}

// @spec CAP-09#4, CAP-11#5.3
fn sdk_edit(e: &OverlayEdit) -> Edit {
    let ids = |v: &[u32]| v.iter().copied().map(NodeRef::Id).collect();
    match e {
        OverlayEdit::AddNodes { ids: v, mode } => Edit::AddNodes { ids: ids(v), mode: Some(*mode) },
        OverlayEdit::RemoveNodes { ids: v } => Edit::RemoveNodes { ids: ids(v) },
        OverlayEdit::SetAttributeChoice { node, attr } => Edit::SetAttributeChoice {
            node: NodeRef::Id(*node),
            attr: match attr {
                pob2_model::Attribute::Str => "Str",
                pob2_model::Attribute::Dex => "Dex",
                pob2_model::Attribute::Int => "Int",
            }
            .to_owned(),
        },
        OverlayEdit::GrantPassive { node } => Edit::GrantPassive { notable: NodeRef::Id(*node) },
        OverlayEdit::ReplaceItem { slot, raw } => Edit::ReplaceItem { slot: slot.clone(), item: raw.clone() },
        OverlayEdit::ReplaceRune { slot, socket, rune } => Edit::ReplaceRune { slot: slot.clone(), index: *socket as u32 + 1, rune: rune.clone() },
        OverlayEdit::ToggleFlask { slot } => Edit::ToggleFlask { slot: slot.clone() },
        OverlayEdit::ToggleCharm { slot } => Edit::ToggleCharm { slot: slot.clone() },
        OverlayEdit::SetGem { group, index, gem, level, quality, enabled } => Edit::SetGem { group: *group, index: *index, gem: gem.clone(), level: *level, quality: *quality, enabled: *enabled },
        OverlayEdit::AddSupport { group, gem, .. } => Edit::AddSupport { group: *group, gem: gem.clone() },
        OverlayEdit::SetMain { group } => Edit::SetMain { group: GroupRef::Index(u64::from(*group)) },
        OverlayEdit::SetFullDps { groups } => Edit::SetFullDps { groups: FullDpsGroups::Indices(groups.clone()) },
        OverlayEdit::SetConfig { var, value } => {
            let v = match value {
                None => Value::Null,
                Some(pob2_model::ConfigValue::Bool(b)) => json!(b),
                Some(pob2_model::ConfigValue::Number(n)) => json!(n),
                Some(pob2_model::ConfigValue::String(s)) => json!(s),
            };
            Edit::SetConfig { config: BTreeMap::from([(var.clone(), v)]) }
        }
        OverlayEdit::AddCustomMod { line } => Edit::AddCustomMod { line: line.clone() },
    }
}

// @spec CAP-09#9, CAP-09#5
fn sdk_upgrade_row(r: &csweep::UpgradeRow, identity: &Identity) -> UpgradeRow {
    UpgradeRow {
        id: r.id.clone(),
        label: r.label.clone(),
        value: r.value,
        rank: r.rank,
        identity: identity.clone(),
        stats: r.stats.clone(),
        before: r.before.clone(),
        after: r.after.clone(),
        delta: r.delta.clone(),
        pct: r.pct.clone(),
        scorecard: r.scorecard.as_ref().map(sdk_scorecard),
        red_flags: r.red_flags.as_ref().map(|v| v.iter().map(sdk_red_flag).collect()),
        edits: r.edits.iter().map(sdk_edit).collect(),
        recipe: r.recipe.clone(),
        requirements_failed: r.requirements_failed.clone(),
    }
}

// @spec CAP-09#9, CAP-05#10.1
fn item_label(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    match lines.as_slice() {
        [first, second, ..] if first.starts_with("Rarity:") => (*second).to_owned(),
        [first, ..] => (*first).to_owned(),
        [] => String::new(),
    }
}

// @spec CAP-09#9
fn engine_kind(k: UpgradeKind) -> csweep::UpgradeKind {
    match k {
        UpgradeKind::Anoint => csweep::UpgradeKind::Anoint,
        UpgradeKind::Support => csweep::UpgradeKind::Support,
        UpgradeKind::Item => csweep::UpgradeKind::Item,
        UpgradeKind::Rune => csweep::UpgradeKind::Rune,
        UpgradeKind::Config => csweep::UpgradeKind::Config,
    }
}

// @spec CAP-09#9
fn kind_name(k: UpgradeKind) -> &'static str {
    engine_kind(k).as_str()
}

impl WasmEngine {
    /// Initialize a [`WasmEngine`] strictly from in-memory bytes: Data Pack, `parser-rules.json`
    /// and `config-rules.json` (CAP-11 §5.4). Empty rule slices use the copies embedded in a
    /// schema 2 single-file pack.
    // @spec CAP-11#5.4, CAP-01#6
    pub fn from_bytes(pack_bytes: Vec<u8>, parser_rules: &[u8], config_rules: &[u8]) -> Result<WasmEngine, ErrorObject> {
        let pack = Pack::from_bytes(pack_bytes).map_err(|e| {
            ErrorObject::new(ErrorCode::Pack, format!("{}: {}", e.code, e.message)).with_data(json!({
                "diagnostic": Diagnostic::error(e.code, "CAP-01", "pack", e.message),
            }))
        })?;
        let calc = CalcData::from_bytes(&pack, parser_rules, config_rules)?;
        Ok(WasmEngine {
            pack: Arc::new(pack),
            calc: Arc::new(calc),
            state: RwLock::new(State::default()),
            layouts: Mutex::new(BTreeMap::new()),
            snap_lru: SnapCache::with_capacity(ENGINE_SNAP_CAP),
            snap_builds: AtomicU64::new(0),
        })
    }

    /// The loaded Data Pack.
    // @spec CAP-11#5.4
    pub fn pack(&self) -> &Pack {
        &self.pack
    }

    /// Number of [`BaseSnapshot`]s built by this engine (cache misses).
    // @spec CAP-09#6.2
    pub fn snapshot_builds(&self) -> u64 {
        self.snap_builds.load(Ordering::SeqCst)
    }

    /// Handle one JSON-RPC request string (single object or batch array) and return the JSON
    /// response string (`None` only for blank input).
    // @spec CAP-11#5.4, CAP-11#7.1, CAP-11#9
    pub fn handle_text(&self, text: &str) -> Option<Value> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if t.len() as u64 > Limits::default().max_request_bytes {
            let e = ErrorObject::bad_args(format!("request of {} bytes exceeds max_request_bytes", t.len()));
            return Some(error_value(None, None, e));
        }
        Some(match serde_json::from_str::<Value>(t) {
            Ok(v) => self.handle_value(v),
            Err(e) => error_value(None, None, ErrorObject::new(ErrorCode::Parse, format!("invalid JSON: {e}"))),
        })
    }

    /// Handle one parsed request object or a batch array.
    // @spec CAP-11#5.2, CAP-11#5.4, CAP-11#7.1
    pub fn handle_value(&self, v: Value) -> Value {
        match v {
            Value::Array(items) => {
                let limits = Limits::default();
                if items.is_empty() {
                    return error_value(None, None, ErrorObject::bad_args("empty batch"));
                }
                if items.len() > limits.max_batch as usize {
                    let e = ErrorObject::bad_args(format!("batch of {} exceeds max_batch {}", items.len(), limits.max_batch));
                    return error_value(None, None, e);
                }
                Value::Array(items.into_iter().map(|item| self.handle_one(item)).collect())
            }
            other => self.handle_one(other),
        }
    }

    // @spec CAP-11#5.4, CAP-11#7.1, CAP-11#9
    fn handle_one(&self, v: Value) -> Value {
        let raw_id = v.get("id").cloned().and_then(|id| serde_json::from_value::<RpcId>(id).ok());
        let req: RpcRequest = match serde_json::from_value(v) {
            Ok(r) => r,
            Err(e) => return error_value(None, raw_id, ErrorObject::new(ErrorCode::Parse, format!("invalid request: {e}"))),
        };
        match self.dispatch(&req) {
            Ok(val) => serde_json::to_value(req.respond(val, 0.0)).unwrap_or(Value::Null),
            Err(e) => serde_json::to_value(req.fail(e)).unwrap_or(Value::Null),
        }
    }

    /// Direct method call (transport-free, for Rust unit tests).
    // @spec CAP-11#4, CAP-11#5.4, CAP-11#7.2
    pub fn call(&self, method: &str, params: Value) -> Result<Value, ErrorObject> {
        let req = RpcRequest { jsonrpc: None, id: None, method: method.to_owned(), params };
        self.dispatch(&req)
    }

    // @spec CAP-11#5.2, CAP-11#5.4, CAP-11#7.2, CAP-11#9
    fn dispatch(&self, req: &RpcRequest) -> Result<Value, ErrorObject> {
        match req.method.as_str() {
            "capabilities" | "hello" => to_value(&self.capabilities()),
            "ping" => to_value(&PingResult {
                schema: SCHEMA.to_owned(),
                pong: true,
                version: VERSION.to_owned(),
                boot_ms: 0.0,
                workers: 1,
                pack_hash: Some(self.pack.pack_hash().to_owned()),
                diagnostics: Vec::new(),
            }),
            "load" => {
                let p: LoadParams = req.params_as()?;
                let (_, text) = p.input()?;
                to_value(&self.load(text, p.name.clone())?)
            }
            "info" => {
                let p: BuildParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
                to_value(&build::info_in(&b.doc, b.identity(), 0.0, &self.pack))
            }
            "inspect" => {
                let p: BuildParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
                to_value(&self.inspect(&b))
            }
            "summary" => {
                let p: SummaryParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
                to_value(&self.summary(&b, &p)?)
            }
            "evaluate" => {
                let p: EvaluateParams = req.params_as()?;
                let b = self.target(p.summary.build.as_deref(), &req.params_as()?)?;
                to_value(&self.summary(&b, &p.summary_params())?)
            }
            "set_main" => {
                let p: SetMainParams = req.params_as()?;
                to_value(&self.set_main(p.build.as_deref(), &p.group)?)
            }
            "config_schema" => {
                let p: ConfigSchemaParams = req.params_as()?;
                to_value(&calc::config_schema(&self.calc, &p, None, self.pack.pack_hash()))
            }
            "config_get" => {
                let p: ConfigGetParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
                to_value(&calc::config_get(&self.calc, &b.doc, &p, b.identity(), self.pack.pack_hash())?)
            }
            "tree_layout" => {
                let p: TreeLayoutParams = req.params_as()?;
                let v = p.tree_version.clone().unwrap_or_else(|| self.pack.header().latest_tree_version.clone());
                self.tree_layout(&v).map(|l| (*l).clone())
            }
            "tree_state" => {
                let p: TreeStateParams = req.params_as()?;
                let mode = check_mode(p.mode, "tree_state")?;
                let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
                let t = self.effective_tree(&b)?;
                to_value(&TreeStateResult::from_view(pob2_tree::tree_state(&t, mode), b.identity(), Some(self.pack.pack_hash())))
            }
            "node_detail" => {
                let p: NodeDetailParams = req.params_as()?;
                let mode = check_mode(p.mode, "node_detail")?;
                let node = p.node.id().ok_or_else(|| ErrorObject::bad_args("node_detail: node must be a node id"))?;
                let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
                let t = self.effective_tree(&b)?;
                let v = pob2_tree::node_detail(&t, node, mode).ok_or_else(|| {
                    let msg = format!("node {node} is not in tree {}", t.ctx.graph.version);
                    ErrorObject::not_found(msg.clone()).with_data(json!({ "diagnostic": Diagnostic::error("tree.unknown_node", "CAP-04", node.to_string(), msg) }))
                })?;
                to_value(&NodeDetailResult::from_view(v, b.identity(), Some(self.pack.pack_hash())))
            }
            "groups" => {
                let p: BuildParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
                to_value(&build::groups(&b.doc, b.identity(), Some(self.pack.pack_hash())))
            }
            "set_fulldps" => {
                let p: SetFullDpsParams = req.params_as()?;
                let b = self.mutate(p.build.as_deref(), true, |doc| sessions::set_fulldps(doc, &p.groups))?;
                to_value(&build::groups(&b.doc, b.identity(), Some(self.pack.pack_hash())))
            }
            "allocate" => {
                let p: AllocateParams = req.params_as()?;
                let b = self.mutate(p.build.as_deref(), false, |doc| sessions::allocate(doc, &self.pack, &p.ids, p.mode))?;
                to_value(&build::info_in(&b.doc, b.identity(), 0.0, &self.pack))
            }
            "deallocate" => {
                let p: DeallocateParams = req.params_as()?;
                let b = self.mutate(p.build.as_deref(), false, |doc| sessions::deallocate(doc, &self.pack, &p.ids))?;
                to_value(&build::info_in(&b.doc, b.identity(), 0.0, &self.pack))
            }
            "breakdown" | "breakdown_tree" => {
                let p: BreakdownParams = req.params_as()?;
                let x: BreakdownExtra = req.params_as()?;
                let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
                self.breakdown(&b, &p, &x, req.method == "breakdown_tree")
            }
            "export" => {
                let p: ExportParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
                to_value(&self.export(&b, p.format.unwrap_or_default()))
            }
            "session_open" => {
                let p: SessionOpenParams = req.params_as()?;
                to_value(&self.session_open(p.build.as_deref())?)
            }
            "session_apply" => {
                let p: SessionApplyParams = req.params_as()?;
                to_value(&self.session_apply(&p)?)
            }
            "session_undo" | "session_redo" => {
                let p: SessionStepParams = req.params_as()?;
                to_value(&self.session_step(&p.session, req.method == "session_undo")?)
            }
            "session_diff" => {
                let p: SessionDiffParams = req.params_as()?;
                to_value(&self.session_diff(&p)?)
            }
            "session_commit" => {
                let p: SessionCommitParams = req.params_as()?;
                to_value(&self.session_commit(&p.session)?)
            }
            "builds" => {
                let _: EmptyParams = req.params_as()?;
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                to_value(&BuildsResult {
                    schema: SCHEMA.to_owned(),
                    pack_hash: Some(self.pack.pack_hash().to_owned()),
                    builds: st.builds.values().map(|b| BuildListEntry { build_id: b.id.clone(), snapshot_id: Some(b.snapshot_id.clone()), name: b.name.clone() }).collect(),
                    diagnostics: Vec::new(),
                })
            }
            "drop" => {
                let p: DropParams = req.params_as()?;
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let key = st.key_of(&p.build).ok_or_else(|| ErrorObject::not_found(format!("no build {}", p.build)))?;
                st.builds.remove(&key);
                st.sessions.map.retain(|_, s| s.build_id != p.build);
                if st.last == Some(key) {
                    st.last = st.builds.keys().next_back().copied();
                }
                to_value(&DropResult { schema: SCHEMA.to_owned(), dropped: p.build, diagnostics: Vec::new() })
            }
            "selftest" => {
                let _: EmptyParams = req.params_as()?;
                to_value(&self.selftest())
            }
            "schema" => {
                let p: SchemaParams = req.params_as()?;
                let doc = generate_schema(p.type_name.as_deref());
                if doc.is_null() {
                    let name = p.type_name.unwrap_or_default();
                    return Err(ErrorObject::not_found(format!("no schema type or method named {name}")).with_data(json!({ "type": name })));
                }
                to_value(&SchemaResult { schema: SCHEMA.to_owned(), json_schema: doc, diagnostics: Vec::new() })
            }
            "whatif" => {
                let p: WhatifParams = req.params_as()?;
                to_value(&self.whatif(&p)?)
            }
            "hover_delta" => {
                let p: HoverDeltaParams = req.params_as()?;
                to_value(&self.hover_delta(&p)?)
            }
            "encyclopedia" => {
                let p: EncyclopediaParams = req.params_as()?;
                to_value(&encyclopedia(&p)?)
            }
            "combo" => {
                let p: ComboParams = req.params_as()?;
                to_value(&self.combo(&p)?)
            }
            "optimize" => {
                let p: OptimizeParams = req.params_as()?;
                to_value(&self.optimize(&p)?)
            }
            "search" => {
                let p: SearchParams = req.params_as()?;
                to_value(&self.search(&p)?)
            }
            "nodepower" => {
                let p: NodePowerParams = req.params_as()?;
                to_value(&self.nodepower(&p)?)
            }
            "heatmap" => {
                let p: HeatmapParams = req.params_as()?;
                to_value(&self.heatmap(&p)?)
            }
            "upgrade" => {
                let p: UpgradeParams = req.params_as()?;
                to_value(&self.upgrade(&p)?)
            }
            "realism" => {
                let p: RealismParams = req.params_as()?;
                let b = self.target(
                    p.build.as_deref(),
                    &Target { session: p.session.clone(), revision: p.revision },
                )?;
                to_value(&calc::realism(&self.calc, &self.pack, &b.doc, &p, b.identity())?)
            }
            "cancel" => {
                let _: CancelParams = req.params_as()?;
                to_value(&CancelResult { schema: SCHEMA.to_owned(), ok: false, diagnostics: Vec::new() })
            }
            "shutdown" => Ok(json!({ "schema": SCHEMA, "bye": true, "diagnostics": [] })),
            m => match method_feature(m) {
                Some(f) => Err(ErrorObject::unsupported(m, Some(f))),
                None if LATER_METHODS.contains(&m) => Err(ErrorObject::unsupported(m, None)),
                None => Err(ErrorObject::no_method(m)),
            },
        }
    }

    /// `capabilities` for the `wasm` transport.
    // @spec CAP-11#5.2, CAP-11#5.3, CAP-11#5.4, CAP-11#7.2
    pub fn capabilities(&self) -> CapabilitiesResult {
        let mut caps = CapabilitiesResult::phase2(&self.pack, "wasm");
        for f in PHASE5_FEATURES.iter().chain(WASM_PHASE6_FEATURES.iter()).chain(PHASE10_FEATURES.iter()) {
            if !caps.features.iter().any(|x| x == f) {
                caps.features.push((*f).to_owned());
            }
        }
        for m in PHASE5_METHODS
            .iter()
            .chain(WASM_PHASE6_METHODS.iter())
            .chain(PHASE9_METHODS.iter())
            .chain(REALISM_METHODS.iter())
            .chain(PHASE10_METHODS.iter())
        {
            if !caps.methods.iter().any(|x| x == m) {
                caps.methods.push((*m).to_owned());
            }
        }
        caps.export_formats = Some(vec!["xml".to_owned(), "code".to_owned(), "build".to_owned()]);
        caps.load_formats = Some(vec!["xml".to_owned(), "code".to_owned(), "json".to_owned(), "build".to_owned()]);
        caps
    }

    // @spec CAP-11#11, CAP-11#5.4
    fn selftest(&self) -> SelftestResult {
        let mut checks = Vec::new();
        checks.push(match self.pack.verify() {
            Ok(()) => SelftestCheck::new("pack: hash verified", true, Some(json!({ "pack_hash": self.pack.pack_hash(), "tree_versions": self.pack.header().tree_versions }))),
            Err(e) => SelftestCheck::new("pack: hash verified", false, Some(json!({ "error": format!("{}: {}", e.code, e.message) }))),
        });
        checks.push(match pob2_model::import(MICRO_XML, Some(&self.pack), &Default::default()) {
            Ok(doc) => SelftestCheck::new("import: micro XML", true, Some(json!({ "level": doc.character.level, "groups": doc.groups().len() }))),
            Err(e) => SelftestCheck::new("import: micro XML", false, Some(json!({ "error": e.message }))),
        });
        SelftestResult::from_checks(checks, Some(self.pack.pack_hash().to_owned()))
    }

    // @spec CAP-11#5.3, CAP-11#7.3, CAP-11#9
    fn target(&self, build: Option<&str>, t: &Target) -> Result<BuildRef, ErrorObject> {
        let Some(sid) = t.session.as_deref() else {
            if t.revision.is_some() {
                return Err(ErrorObject::bad_args("revision needs session"));
            }
            return self.build_ref(build);
        };
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let s = st.sessions.get(sid)?;
        if let Some(b) = build.filter(|b| *b != s.build_id) {
            return Err(ErrorObject::bad_args(format!("session {sid} edits build {}, not {b}", s.build_id)));
        }
        let r = s.rev(t.revision)?;
        Ok(rev_ref(&s.build_id, sid, r))
    }

    // @spec CAP-11#7.2, CAP-11#7.3
    fn build_ref(&self, build: Option<&str>) -> Result<BuildRef, ErrorObject> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let b = match build {
            Some(id) => st.key_of(id).and_then(|k| st.builds.get(&k)).ok_or_else(|| ErrorObject::not_found(format!("no build {id}")))?,
            None => st.last.and_then(|k| st.builds.get(&k)).ok_or_else(ErrorObject::no_build)?,
        };
        Ok(BuildRef { identity: Identity::build(b.id.clone(), b.snapshot_id.clone()), doc: Arc::clone(&b.doc), tree: Arc::clone(&b.tree), snaps: Arc::clone(&b.snaps) })
    }

    // @spec CAP-11#7.2, CAP-11#7.3, CAP-11#5.5
    fn mutate(&self, build: Option<&str>, keep_tree: bool, f: impl FnOnce(&mut BuildDoc) -> Result<(), ErrorObject>) -> Result<BuildRef, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = st.key(build)?;
        let doc = st.builds.get(&key).map(|b| Arc::clone(&b.doc)).ok_or_else(ErrorObject::no_build)?;
        let mut next = (*doc).clone();
        f(&mut next)?;
        st.next_snap += 1;
        let snap = format!("s{}", st.next_snap);
        let b = st.builds.get_mut(&key).ok_or_else(ErrorObject::no_build)?;
        b.doc = Arc::new(next);
        b.snapshot_id = snap;
        if !keep_tree {
            b.tree = Arc::new(OnceLock::new());
        }
        b.snaps = Arc::default();
        Ok(BuildRef { identity: Identity::build(b.id.clone(), b.snapshot_id.clone()), doc: Arc::clone(&b.doc), tree: Arc::clone(&b.tree), snaps: Arc::clone(&b.snaps) })
    }

    // @spec CAP-04#5, CAP-11#5.3
    fn effective_tree(&self, b: &BuildRef) -> Result<Arc<EffectiveTree>, ErrorObject> {
        if let Some(t) = b.tree.get() {
            return Ok(Arc::clone(t));
        }
        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let t = Arc::new(EffectiveTree::from_doc(&td.ctx, &self.pack, &self.calc.parser, &b.doc));
        Ok(Arc::clone(b.tree.get_or_init(|| t)))
    }

    // @spec CAP-11#5.3, CAP-11#5.5
    fn tree_layout(&self, version: &str) -> Result<Arc<Value>, ErrorObject> {
        if let Some(v) = self.layouts.lock().unwrap_or_else(|e| e.into_inner()).get(version) {
            return Ok(Arc::clone(v));
        }
        let view = pob2_tree::tree_layout(&self.pack, version).map_err(|d| ErrorObject::not_found(d.message.clone()).with_data(json!({ "diagnostic": d, "tree_version": version })))?;
        let v = Arc::new(to_value(&TreeLayoutResult::from_view(view, Some(self.pack.pack_hash())))?);
        self.layouts.lock().unwrap_or_else(|e| e.into_inner()).insert(version.to_owned(), Arc::clone(&v));
        Ok(v)
    }

    // @spec CAP-11#6.2, CAP-13#5
    fn inspect(&self, b: &BuildRef) -> InspectResult {
        let mut r = build::inspect(&b.doc, b.identity(), Some(self.pack.pack_hash()));
        match self.calc.evaluate(&self.pack, &b.doc, &BuildOptions::default()).map(|e| calc::items_of(&self.calc, &b.doc, &e)) {
            Ok(details) => calc::enrich_inspect(&mut r, &details),
            Err(e) => r.diagnostics.push(Diagnostic::warning("cli.rules_unavailable", "CAP-11", "inspect", format!("item lines and computed values unavailable: {}", e.message))),
        }
        r
    }

    // @spec CAP-11#6.4, CAP-11#7.2, CAP-10#6.7, CAP-08#5, CAP-08#6.6
    fn summary(&self, b: &BuildRef, p: &SummaryParams) -> Result<SummaryResult, ErrorObject> {
        if let Some(ws) = p.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("summary: weapon_set must be 1 or 2, got {ws}")));
        }
        let overrides = calc::summary_overrides(p)?;
        let main = calc::summary_main(&b.doc, p)?;
        let selection = calc::summary_fulldps(&b.doc, p)?;
        let bopts = BuildOptions { weapon_set: p.weapon_set, overrides, ..Default::default() };
        let e1 = self.calc.evaluate(&self.pack, &b.doc, &bopts)?;
        let full = match selection {
            Some(selection) => Some(self.calc.evaluate_full_dps(&self.pack, &b.doc, &FullDpsOptions { build: bopts.clone(), selection, threads: 1 })?),
            None => None,
        };
        let e2 = self.calc.evaluate_phase2(&self.pack, &b.doc, &Phase2Options { build: bopts, main_socket_group: Some(main), main_active_skill: None })?;
        let items = calc::items_of(&self.calc, &b.doc, &e1);
        let info = build::info_in(&b.doc, b.identity(), 0.0, &self.pack);
        let mut bref = BuildSummaryRef::from(&info);
        if main != bref.main_socket_group {
            bref.main_socket_group = main;
            bref.main_skill = b.doc.groups().get(main as usize - 1).and_then(|g| g.gems.first()).map(|g| g.name_spec.clone());
        }
        Ok(calc::summary(&e1, &e2, &items, bref, b.identity(), self.pack.pack_hash(), p, full.as_ref()))
    }

    // @spec CAP-11#7.2, CAP-11#7.3, CAP-11#5.5
    fn set_main(&self, build: Option<&str>, group: &GroupRef) -> Result<SetMainResult, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = st.key(build)?;
        let doc = st.builds.get(&key).map(|b| Arc::clone(&b.doc)).ok_or_else(ErrorObject::no_build)?;
        let main = group.resolve(&doc)?;
        let mut next = (*doc).clone();
        next.selection.main_socket_group = main;
        next.selection.main_group_guessed = false;
        st.next_snap += 1;
        let snap = format!("s{}", st.next_snap);
        let b = st.builds.get_mut(&key).ok_or_else(ErrorObject::no_build)?;
        b.doc = Arc::new(next);
        b.snapshot_id = snap;
        b.snaps = Arc::default();
        let info = build::info(&b.doc, Identity::build(b.id.clone(), b.snapshot_id.clone()), 0.0, None);
        Ok(SetMainResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity: info.identity.clone(),
            main_socket_group: main,
            main_skill: info.main_skill.clone(),
            diagnostics: Vec::new(),
        })
    }

    // @spec CAP-11#7.2
    fn load(&self, text: &str, name: Option<String>) -> Result<InfoResult, ErrorObject> {
        let doc = pob2_model::import(text, Some(&self.pack), &Default::default()).map_err(|e| ErrorObject::from_import(&e))?;
        let name = name.filter(|n| !n.is_empty()).or_else(|| doc.character.name.clone());
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.next_build += 1;
        st.next_snap += 1;
        let key = st.next_build;
        let b = Build { id: format!("b{key}"), snapshot_id: format!("s{}", st.next_snap), name: name.clone(), doc: Arc::new(doc), tree: Arc::new(OnceLock::new()), snaps: Arc::default() };
        let mut info = build::info_in(&b.doc, Identity::build(b.id.clone(), b.snapshot_id.clone()), 0.0, &self.pack);
        if name.is_some() {
            info.name = name;
        }
        st.builds.insert(key, b);
        st.last = Some(key);
        Ok(info)
    }

    // @spec CAP-11#5.3, CAP-08#4, CAP-08#6.7, CAP-10#6.7
    fn breakdown(&self, b: &BuildRef, p: &BreakdownParams, x: &BreakdownExtra, tree: bool) -> Result<Value, ErrorObject> {
        if p.stat.trim().is_empty() {
            return Err(ErrorObject::bad_args("breakdown needs stat"));
        }
        if let Some(a) = p.actor.as_deref().filter(|a| !matches!(*a, "player" | "minion")) {
            return Err(ErrorObject::bad_args(format!("actor must be player or minion, got {a:?}")));
        }
        if let Some(ws) = x.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("breakdown: weapon_set must be 1 or 2, got {ws}")));
        }
        let sp = SummaryParams { main: x.main.clone(), preset: p.preset.clone(), config: p.config.clone(), weapon_set: x.weapon_set, ..Default::default() };
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let opts = Phase2Options { build: BuildOptions { weapon_set: x.weapon_set, overrides, ..Default::default() }, main_socket_group: Some(main), main_active_skill: None };
        let e = self.calc.evaluate_breakdown(&self.pack, &b.doc, &opts, p.stat.trim(), p.actor.as_deref())?;
        match tree {
            true => to_value(&calc::breakdown_tree_result(&e, b.identity(), self.pack.pack_hash())?),
            false => to_value(&calc::breakdown_result(&e, b.identity(), self.pack.pack_hash())?),
        }
    }

    // @spec CAP-11#6.2, CAP-11#7.2, CAP-02#7
    fn export(&self, b: &BuildRef, format: ExportFormat) -> ExportResult {
        let (xml, code, build, diagnostics) = match format {
            ExportFormat::Xml => (Some(pob2_model::export_xml(&b.doc)), None, None, Vec::new()),
            ExportFormat::Code => (None, Some(pob2_model::export_code(&b.doc)), None, Vec::new()),
            ExportFormat::Build => {
                let (out, diags) = pob2_model::ggg_build::export_with_diagnostics(&b.doc, &self.pack);
                (None, None, Some(out), diags)
            }
        };
        ExportResult { schema: SCHEMA.to_owned(), pack_hash: Some(self.pack.pack_hash().to_owned()), identity: b.identity(), format: Some(format), xml, code, build, diagnostics }
    }

    // @spec CAP-11#5.3, CAP-09#5
    fn rev_stats(&self, build_id: &str, sid: &str, r: &SessionRev) -> Result<BTreeMap<String, Option<f64>>, ErrorObject> {
        if let Some(s) = r.stats.get() {
            return Ok(s.clone());
        }
        let p = SummaryParams { fields: Some(sessions::DELTA_STATS.iter().map(|s| (*s).to_owned()).collect()), ..Default::default() };
        let s = self.summary(&rev_ref(build_id, sid, r), &p)?;
        let stats: BTreeMap<String, Option<f64>> = sessions::DELTA_STATS.iter().map(|k| ((*k).to_owned(), s.player.get(*k).copied().flatten())).collect();
        Ok(r.stats.get_or_init(|| stats).clone())
    }

    /// The innate item-skill notices (CAP-06 §8) of a `replace_item` session edit (same as the
    /// native engine): the item-skill group re-bound (supports kept, ineligible ones reported) or
    /// disabled.
    // @spec CAP-06#8, CAP-09#4, CAP-11#5.3
    fn innate_swap_diagnostics(&self, before: &BuildDoc, after: &BuildDoc) -> Vec<Diagnostic> {
        let eval = |d: &BuildDoc| self.calc.evaluate_phase2(&self.pack, d, &Phase2Options::default()).map(|e| e.diagnostics);
        match (eval(before), eval(after)) {
            (Ok(b), Ok(a)) => overlay::innate_swap_diagnostics(&b, &a),
            _ => Vec::new(),
        }
    }

    // @spec CAP-11#5.3, CAP-11#7.3
    fn session_open(&self, build: Option<&str>) -> Result<SessionOpenResult, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = st.key(build)?;
        let b = st.builds.get(&key).ok_or_else(ErrorObject::no_build)?;
        let (build_id, snapshot_id) = (b.id.clone(), b.snapshot_id.clone());
        let mut base = SessionRev::new(0, snapshot_id.clone(), Arc::clone(&b.doc), Vec::new(), Arc::clone(&b.tree));
        base.snaps = Arc::clone(&b.snaps);
        let session = st.sessions.open(build_id.clone(), base);
        Ok(SessionOpenResult { schema: SCHEMA.to_owned(), pack_hash: Some(self.pack.pack_hash().to_owned()), session, revision: 0, snapshot_id, build_id: Some(build_id), diagnostics: Vec::new() })
    }

    // @spec CAP-11#5.3, CAP-09#3, CAP-09#5, CAP-11#9
    fn session_apply(&self, p: &SessionApplyParams) -> Result<SessionApplyResult, ErrorObject> {
        if p.edits.is_empty() {
            return Err(ErrorObject::bad_args("session_apply needs edits"));
        }
        let (cur, build_id) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let s = st.sessions.get(&p.session)?;
            if p.base_revision != s.ptr {
                return Err(conflict(&s.id, p.base_revision, s.ptr));
            }
            (s.current().share(), s.build_id.clone())
        };
        let mut doc = (*cur.doc).clone();
        let mut diagnostics = sessions::apply_edits(&mut doc, &self.pack, &p.edits)?;
        if p.edits.iter().any(|e| matches!(e, Edit::ReplaceItem { .. })) {
            diagnostics.extend(self.innate_swap_diagnostics(&cur.doc, &doc));
        }
        let next = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let s = st.sessions.get_mut(&p.session)?;
            if p.base_revision != s.ptr {
                return Err(conflict(&s.id, p.base_revision, s.ptr));
            }
            let (r, evicted) = s.push(Arc::new(doc), p.edits.clone());
            diagnostics.extend(evicted);
            r.share()
        };
        let summary_delta = match (self.rev_stats(&build_id, &p.session, &cur), self.rev_stats(&build_id, &p.session, &next)) {
            (Ok(a), Ok(z)) => Some(sessions::summary_delta(&a, &z)),
            (Err(e), _) | (_, Err(e)) => {
                diagnostics.push(Diagnostic::warning("cli.rules_unavailable", "CAP-11", "summary_delta", format!("summary_delta unavailable: {}", e.message)));
                None
            }
        };
        Ok(SessionApplyResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            build_id: Some(build_id),
            session: Some(p.session.clone()),
            revision: next.revision,
            snapshot_id: next.snapshot_id.clone(),
            summary_delta,
            diagnostics,
        })
    }

    // @spec CAP-11#5.3, CAP-11#9
    fn session_step(&self, session: &str, back: bool) -> Result<SessionRevisionResult, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let s = st.sessions.get_mut(session)?;
        let build_id = s.build_id.clone();
        let r = s.step(back)?;
        Ok(SessionRevisionResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            build_id: Some(build_id),
            session: Some(session.to_owned()),
            revision: r.revision,
            snapshot_id: r.snapshot_id.clone(),
            diagnostics: Vec::new(),
        })
    }

    // @spec CAP-11#5.3, CAP-09#5
    fn session_diff(&self, p: &SessionDiffParams) -> Result<SessionDiffResult, ErrorObject> {
        let (edits, from, to, build_id) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let s = st.sessions.get(&p.session)?;
            (s.edits_between(p.from, p.to)?, s.rev(Some(p.from))?.share(), s.rev(Some(p.to))?.share(), s.build_id.clone())
        };
        let before = self.rev_stats(&build_id, &p.session, &from)?;
        let after = self.rev_stats(&build_id, &p.session, &to)?;
        Ok(SessionDiffResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            session: Some(p.session.clone()),
            from: Some(p.from),
            to: Some(p.to),
            build_diff: sessions::build_diff(&edits),
            edits,
            output_deltas: sessions::output_deltas(&before, &after),
            diagnostics: Vec::new(),
        })
    }

    // @spec CAP-11#5.3, CAP-11#7.3
    fn session_commit(&self, session: &str) -> Result<SessionCommitResult, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let s = st.sessions.get(session)?;
        let (r, build_id) = (s.current().share(), s.build_id.clone());
        let key = st.key_of(&build_id).ok_or_else(|| ErrorObject::not_found(format!("no build {build_id}")))?;
        st.next_snap += 1;
        let snap = format!("s{}", st.next_snap);
        let b = st.builds.get_mut(&key).ok_or_else(ErrorObject::no_build)?;
        b.doc = Arc::clone(&r.doc);
        b.tree = Arc::clone(&r.tree);
        b.snaps = Arc::new(r.snaps.rekeyed(&snap));
        b.snapshot_id = snap.clone();
        Ok(SessionCommitResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            build_id,
            snapshot_id: snap,
            session: Some(session.to_owned()),
            revision: Some(r.revision),
            diagnostics: Vec::new(),
        })
    }

    // @spec CAP-09#5, CAP-09#6.2, CAP-11#7.3, CAP-10#6.7
    fn base_snapshot(&self, b: &BuildRef, q: &BaseQuery, fulldps: bool) -> Result<Arc<BaseSnapshot>, ErrorObject> {
        if let Some(ws) = q.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("weapon_set must be 1 or 2, got {ws}")));
        }
        let sp = q.summary_params();
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = match fulldps {
            false => FullDpsSelection::None,
            true => calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(FullDpsSelection::Saved),
        };
        let key = SnapKey {
            snapshot_id: b.identity.snapshot_id.clone().unwrap_or_default(),
            main,
            fulldps: format!("{sel:?}"),
            config: serde_json::to_string(&(&sp.preset, &sp.config)).unwrap_or_default(),
            weapon_set: q.weapon_set,
        };
        if let Some(s) = b.snaps.get(&key) {
            return Ok(s);
        }
        if let Some(s) = self.snap_lru.get(&key) {
            return Ok(b.snaps.insert(key, s));
        }
        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let cat = self.calc.catalog(&self.pack)?;
        let opts = Phase2Options { build: BuildOptions { weapon_set: q.weapon_set, overrides, ..Default::default() }, main_socket_group: Some(main), main_active_skill: None };
        let snap = BaseSnapshot::build(&self.pack, &self.calc.game, &self.calc.parser, &td, &cat, &b.doc, &opts, sel);
        self.snap_builds.fetch_add(1, Ordering::SeqCst);
        let snap = self.snap_lru.insert(key.clone(), snap);
        Ok(b.snaps.insert(key, snap))
    }

    // @spec CAP-09#4, CAP-09#5, CAP-11#7.2, CAP-11#9
    fn evaluate_overlay(&self, b: &BuildRef, q: &BaseQuery, edits: &[Edit], stats: Option<&Vec<String>>, fulldps: bool) -> Result<Evaluated, ErrorObject> {
        let snap = self.base_snapshot(b, q, fulldps)?;
        let overlay_edits = sessions::overlay_edits(&b.doc, &self.pack, edits)?;
        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let cat = self.calc.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &self.calc.game, parser: &self.calc.parser, tree: &td, cat: &cat };
        let stats: Vec<String> = match stats {
            Some(s) if !s.is_empty() => s.clone(),
            _ => DEFAULT_STATS.iter().filter(|s| fulldps || !FULLDPS_STATS.contains(*s)).map(|s| (*s).to_owned()).collect(),
        };
        let opts = WhatifOptions { stats: stats.clone(), fulldps, ehp: None, scorecard: q.scorecard.unwrap_or(true), debug_verify: false };
        let result = overlay::whatif(&eng, &snap, &overlay_edits, &opts).map_err(overlay_error)?;
        Ok(Evaluated { result, stats })
    }

    // @spec CAP-09#5, CAP-11#5.3
    fn delta_result(&self, b: &BuildRef, e: Evaluated, edits: Vec<Edit>) -> DeltaResult {
        let r = e.result;
        DeltaResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity: b.identity(),
            stats: Some(e.stats),
            before: Some(r.before),
            after: Some(r.after),
            delta: r.delta,
            pct: r.pct,
            scorecard: r.scorecard.as_ref().map(sdk_scorecard),
            red_flags: Some(r.red_flags.iter().map(sdk_red_flag).collect()),
            edits: Some(edits),
            diagnostics: r.diagnostics,
        }
    }

    // @spec CAP-11#7.2, CAP-09#4, CAP-09#5, CAP-11#6.2
    fn whatif(&self, p: &WhatifParams) -> Result<DeltaResult, ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let edits: Vec<Edit> = match &p.edits {
            Some(e) => e.clone(),
            None => {
                let mut v = Vec::new();
                if let Some(ids) = p.add.as_ref().filter(|a| !a.is_empty()) {
                    v.push(Edit::AddNodes { ids: ids.clone(), mode: None });
                }
                if let Some(ids) = p.remove.as_ref().filter(|a| !a.is_empty()) {
                    v.push(Edit::RemoveNodes { ids: ids.clone() });
                }
                v
            }
        };
        if edits.is_empty() {
            return Err(ErrorObject::bad_args("whatif needs edits (or add / remove)"));
        }
        let q = BaseQuery::parse(&p.other)?;
        let e = self.evaluate_overlay(&b, &q, &edits, p.stats.as_ref(), p.fulldps.unwrap_or(true))?;
        Ok(self.delta_result(&b, e, edits))
    }

    // @spec CAP-11#5.3, CAP-09#5, CAP-04#5, CAP-11#9
    fn hover_delta(&self, p: &HoverDeltaParams) -> Result<HoverDeltaResult, ErrorObject> {
        let mode = p.mode.unwrap_or(0);
        if mode > 2 {
            return Err(ErrorObject::bad_args(format!("hover_delta: mode must be 0, 1 or 2, got {mode}")));
        }
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let fulldps = q.fulldps.unwrap_or(true);
        let (node, action, path, path_cost, orphans, edits) = match (&p.node, &p.edits) {
            (_, Some(e)) => {
                if e.is_empty() {
                    return Err(ErrorObject::bad_args("hover_delta: edits is empty"));
                }
                (None, "edits", Vec::new(), None, Vec::new(), e.clone())
            }
            (Some(n), None) => {
                let (hash, _) = sessions::node_of(&self.pack, &b.doc, n, true)?;
                let snap = self.base_snapshot(&b, &q, fulldps)?;
                let eff = &snap.sets[usize::from(snap.weapon_set.clamp(1, 2) - 1)].effective;
                let idx = eff.ctx.graph.index(hash).ok_or_else(|| ErrorObject::not_found(format!("node {hash} is not in tree {}", b.doc.tree_version)))?;
                if eff.is_allocated(idx) {
                    let orphans: Vec<u32> = hashes(eff, eff.orphans_if_removed(idx)).into_iter().filter(|h| *h != hash).collect();
                    let ids = std::iter::once(hash).chain(orphans.iter().copied()).map(NodeRef::Id).collect();
                    (Some(hash), "remove", vec![hash], Some(1 + orphans.len() as u32), orphans, vec![Edit::RemoveNodes { ids }])
                } else if eff.is_active(idx) {
                    let msg = format!("node {hash} is granted or a class start, not user-allocated");
                    return Err(ErrorObject::bad_args(msg.clone()).with_data(json!({ "diagnostic": Diagnostic::error("tree.not_removable", "CAP-04", hash.to_string(), msg) })));
                } else {
                    let np = eff.path_to(idx, mode).filter(|np| !np.nodes.is_empty()).ok_or_else(|| {
                        let msg = format!("node {hash} is unreachable");
                        ErrorObject::bad_args(msg.clone()).with_data(json!({ "node": hash, "diagnostic": Diagnostic::error("tree.unreachable", "CAP-04", hash.to_string(), msg) }))
                    })?;
                    let path = hashes(eff, &np.nodes);
                    let ids = path.iter().copied().map(NodeRef::Id).collect();
                    (Some(hash), "add", path.clone(), Some(path.len() as u32), Vec::new(), vec![Edit::AddNodes { ids, mode: Some(mode) }])
                }
            }
            (None, None) => return Err(ErrorObject::bad_args("hover_delta needs node or edits")),
        };
        let e = self.evaluate_overlay(&b, &q, &edits, p.stats.as_ref(), fulldps)?;
        Ok(HoverDeltaResult { node, action: Some(action.to_owned()), path, path_cost, orphans: Some(orphans), delta: self.delta_result(&b, e, edits) })
    }

    // @spec CAP-11#8, CAP-11#7.2
    fn search(&self, p: &SearchParams) -> Result<SearchResult, ErrorObject> {
        let query = p.query.clone().unwrap_or_default();
        if query.trim().is_empty() {
            return Err(ErrorObject::bad_args("search needs query"));
        }
        let domains = search::domains(p.domain.as_deref())?;
        let limit = p.limit.unwrap_or(search::DEFAULT_LIMIT) as usize;
        let t: Target = serde_json::from_value(Value::Object(p.other.iter().map(|(k, v)| (k.clone(), v.clone())).collect())).unwrap_or_default();
        let annotated = p.build.is_some() || t.session.is_some();
        let tree = if annotated && domains.contains(&"nodes") {
            let b = self.target(p.build.as_deref(), &t)?;
            Some((self.effective_tree(&b)?, b.doc.tree_version.clone()))
        } else {
            None
        };
        let annot = |hash: u32| -> Option<(bool, Option<u32>)> {
            let (eff, _) = tree.as_ref()?;
            let i = eff.ctx.graph.index(hash)?;
            Some((eff.is_allocated(i), eff.path_dist(i).map(u32::from)))
        };
        let version = tree.as_ref().map(|(_, v)| v.as_str());
        let results = search::search(&self.pack, &query, &domains, version, limit, tree.as_ref().map(|_| &annot as search::NodeAnnot<'_>));
        Ok(SearchResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            query,
            domain: Some(p.domain.clone().unwrap_or_else(|| "nodes".to_owned())),
            results,
            diagnostics: Vec::new(),
        })
    }

    // @spec CAP-09#7.1, CAP-09#7.4, CAP-09#8, CAP-11#5.3, CAP-11#7.2
    fn run_sweep(&self, p: &NodePowerParams, method: &str) -> Result<(BuildRef, csweep::SweepResult), ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let stat = p.stat.clone().filter(|s| !s.trim().is_empty());
        if p.limit == Some(0) {
            return Err(ErrorObject::bad_args(format!("{method}: limit must be >= 1")));
        }
        let shard = match p.shard {
            Some([i, n]) if n == 0 || i >= n => return Err(ErrorObject::bad_args(format!("{method}: shard [{i}, {n}] needs 0 <= index < count"))),
            Some([i, n]) => Some((i, n)),
            None => None,
        };
        let fulldps = p.fulldps.unwrap_or_else(|| stat.as_deref().is_some_and(|s| StatSelector::parse(s).needs_fulldps()));
        let filters = sdk_filters(p.filters.as_ref())?;
        let snap = self.base_snapshot(&b, &q, fulldps)?;
        let path = p.path == Some(true);
        let spec = csweep::SweepSpec {
            stat,
            max_depth: p.max_depth,
            per_point: p.per_point == Some(true),
            allocated: p.allocated == Some(true),
            limit: p.limit.map(|l| l as usize),
            path,
            path_steps: path,
            filters,
            ids: p.ids.clone(),
            shard,
            fulldps,
            threads: 1,
            control: SweepControl::default(),
        };
        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let cat = self.calc.catalog(&self.pack)?;
        let r = if path { csweep::power_report(&self.pack, &self.calc.game, &self.calc.parser, &td, &cat, &snap, &spec) } else { csweep::node_power(&self.pack, &self.calc.game, &self.calc.parser, &td, &cat, &snap, &spec) }.map_err(overlay_error)?;
        Ok((b, r))
    }

    // @spec CAP-09#5, CAP-11#5.3
    fn sdk_sweep(&self, b: &BuildRef, r: &csweep::SweepResult) -> SweepResult {
        SweepResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity: b.identity(),
            stat: r.stat.clone(),
            rows: r.rows.iter().map(sdk_row).collect(),
            candidates: r.candidates,
            evals: r.evals,
            unique_keys: r.unique_keys,
            ms: r.ms,
            threads: r.threads,
            partial: r.partial,
            diagnostics: r.diagnostics.clone(),
        }
    }

    // @spec CAP-11#7.2, CAP-09#7.1, CAP-09#7.3, CAP-09#7.4, CAP-09#8
    fn nodepower(&self, p: &NodePowerParams) -> Result<SweepResult, ErrorObject> {
        let (b, r) = self.run_sweep(p, "nodepower")?;
        Ok(self.sdk_sweep(&b, &r))
    }

    // @spec CAP-11#5.3, CAP-09#7.5
    fn heatmap(&self, p: &HeatmapParams) -> Result<HeatmapResult, ErrorObject> {
        let (b, r) = self.run_sweep(p, "heatmap")?;
        let s = csweep::compute_heatmap_scale(&r.rows, p.per_point == Some(true));
        Ok(HeatmapResult { sweep: self.sdk_sweep(&b, &r), scale: HeatmapScale { min: s.min, max: s.max, p50: s.p50, p95: s.p95, field: s.field } })
    }

    // @spec CAP-11#7.2, CAP-09#9, CAP-09#5, CAP-09#8
    fn upgrade(&self, p: &UpgradeParams) -> Result<UpgradeResult, ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let extra = SweepExtra::parse(&p.other)?;
        let kind = p.kind.unwrap_or(if p.candidates.is_some() { UpgradeKind::Item } else { UpgradeKind::Anoint });
        if p.limit == Some(0) {
            return Err(ErrorObject::bad_args("upgrade: limit must be >= 1"));
        }
        let rank_stat = p.stat.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "AllDPS".to_owned());
        let needs = |s: &str| StatSelector::parse(s).needs_fulldps();
        let fulldps = extra.fulldps.unwrap_or_else(|| needs(&rank_stat) || p.stats.iter().flatten().any(|s| needs(s)));
        let stats: Vec<String> = match &p.stats {
            Some(s) if !s.is_empty() => s.clone(),
            _ => DEFAULT_STATS.iter().filter(|s| fulldps || !FULLDPS_STATS.contains(*s)).map(|s| (*s).to_owned()).collect(),
        };
        let snap = self.base_snapshot(&b, &q, fulldps)?;
        let spec = csweep::UpgradeSpec {
            stats,
            rank_stat,
            scorecard: q.scorecard.unwrap_or(true),
            fulldps,
            limit: p.limit.map(|l| l as usize),
            threads: 1,
            control: SweepControl::default(),
        };
        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let cat = self.calc.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &self.calc.game, parser: &self.calc.parser, tree: &td, cat: &cat };
        let slot = || p.slot.clone().filter(|s| !s.is_empty()).ok_or_else(|| ErrorObject::bad_args(format!("upgrade kind {} with text candidates needs slot", kind_name(kind))));
        let r = match (&p.candidates, kind) {
            (Some(list), _) if list.is_empty() => return Err(ErrorObject::bad_args("upgrade: candidates is empty")),
            (Some(list), UpgradeKind::Item) if list.iter().all(|c| matches!(c, UpgradeCandidateSpec::Text(_))) => {
                let slot = slot()?;
                let items: Vec<csweep::ItemCandidate> = list.iter().filter_map(|c| if let UpgradeCandidateSpec::Text(t) = c { Some(csweep::ItemCandidate { label: item_label(t), slot: slot.clone(), raw: t.clone() }) } else { None }).collect();
                csweep::item_sweep(&eng, &snap, &items, &spec)
            }
            (Some(list), UpgradeKind::Rune) if list.iter().all(|c| matches!(c, UpgradeCandidateSpec::Text(_))) => {
                let slot = slot()?;
                let socket = p.index.or(extra.index).unwrap_or(1).checked_sub(1).ok_or_else(|| ErrorObject::bad_args("upgrade: rune index is 1-based"))? as usize;
                let runes: Vec<(String, usize, String)> = list.iter().filter_map(|c| if let UpgradeCandidateSpec::Text(t) = c { Some((slot.clone(), socket, t.trim().to_owned())) } else { None }).collect();
                csweep::rune_sweep(&eng, &snap, &runes, &spec)
            }
            (Some(list), _) => {
                let mut cands = Vec::new();
                for (i, c) in list.iter().enumerate() {
                    let (cid, label, edits) = match c {
                        UpgradeCandidateSpec::Overlay(o) => {
                            if o.edits.is_empty() {
                                return Err(ErrorObject::bad_args(format!("upgrade: candidate {i} has no edits")));
                            }
                            let cid = o.id.clone().unwrap_or_else(|| format!("c{}", i + 1));
                            (cid.clone(), o.label.clone().unwrap_or(cid), sessions::overlay_edits(&b.doc, &self.pack, &o.edits)?)
                        }
                        UpgradeCandidateSpec::Text(t) => match kind {
                            UpgradeKind::Item => (format!("{i:04}"), item_label(t), vec![OverlayEdit::ReplaceItem { slot: slot()?, raw: t.clone() }]),
                            UpgradeKind::Rune => {
                                let socket = p.index.or(extra.index).unwrap_or(1).checked_sub(1).ok_or_else(|| ErrorObject::bad_args("upgrade: rune index is 1-based"))? as usize;
                                (format!("c{}", i + 1), t.trim().to_owned(), vec![OverlayEdit::ReplaceRune { slot: slot()?, socket, rune: t.trim().to_owned() }])
                            }
                            k => return Err(ErrorObject::bad_args(format!("upgrade kind {} takes overlay candidates ({{label?, edits}}), not text", kind_name(k)))),
                        },
                    };
                    cands.push(csweep::UpgradeCandidate { id: cid, label, edits, recipe: None });
                }
                csweep::upgrade_sweep(&eng, &snap, engine_kind(kind), &cands, &spec)
            }
            (None, UpgradeKind::Anoint) => {
                let ids = match &extra.ids {
                    Some(refs) => Some(refs.iter().map(|r| sessions::node_of(&self.pack, &b.doc, r, true).map(|(h, _)| h)).collect::<Result<Vec<u32>, _>>()?),
                    None => None,
                };
                csweep::anoint_sweep(&eng, &snap, ids.as_deref(), extra.sample.map(|n| n as usize), &spec)
            }
            (None, UpgradeKind::Support) => {
                let group = match p.group {
                    Some(g) => g,
                    None => calc::summary_main(&b.doc, &q.summary_params())?,
                };
                csweep::support_sweep(&eng, &snap, group, &spec)
            }
            (None, UpgradeKind::Config) => {
                let values = match &extra.values {
                    Some(v) => Some(v.iter().map(|x| calc::json_config(x).map_err(|e| ErrorObject::bad_args(format!("upgrade values: {e}")))).collect::<Result<Vec<_>, _>>()?),
                    None => None,
                };
                csweep::config_sweep(&eng, &snap, extra.var.as_deref(), values.as_deref(), &spec)
            }
            (None, k) => return Err(ErrorObject::bad_args(format!("upgrade kind {} needs candidates", kind_name(k)))),
        }
        .map_err(overlay_error)?;
        let identity = b.identity();
        let rows: Vec<UpgradeRow> = r.rows.iter().map(|x| sdk_upgrade_row(x, &identity)).collect();
        Ok(UpgradeResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity,
            kind: r.kind,
            stat: r.stat,
            rows,
            candidates: r.candidates,
            evals: r.evals,
            skipped: r.skipped,
            partial: r.partial,
            diagnostics: r.diagnostics,
        })
    }
}

// ---- Phase 10: combo / optimize (CAP-08 §6.10, CAP-09 §14) ------------------------------------

/// Engine combo options from `combo` params (DSL text is parsed here; `combo.apl_parse` → bad_args).
// @spec CAP-08#6.10, CAP-11#7.2
pub(crate) fn combo_options(p: &ComboParams, threads: usize) -> Result<pob2_calc::ComboOptions, ErrorObject> {
    let apl = match &p.apl {
        None => None,
        Some(AplSpec::Text(t)) => Some(pob2_calc::parse_apl(t).map_err(overlay_error)?),
        Some(AplSpec::Rules(r)) => Some(serde_json::from_value(serde_json::to_value(r).unwrap_or_default()).map_err(|e| ErrorObject::bad_args(format!("combo: invalid apl rule: {e}")))?),
    };
    let d = pob2_calc::ComboOptions::default();
    Ok(pob2_calc::ComboOptions { window: p.window.unwrap_or(d.window), burst_window: p.burst_window.unwrap_or(d.burst_window), apl, prebuff: p.prebuff.unwrap_or(false), ammo_switch: p.ammo_switch.unwrap_or(false), threads })
}

/// The engine combo result as the wire report (same serde shape; `timeline: false` drops events).
// @spec CAP-08#6.10, CAP-11#7.2
pub(crate) fn combo_report(r: &pob2_calc::ComboResult, timeline: bool) -> ComboReport {
    let mut rep: ComboReport = serde_json::from_value(serde_json::to_value(r).unwrap_or_default()).unwrap_or_default();
    if !timeline {
        rep.timeline.clear();
    }
    rep
}

/// Links-solver result as the wire `OptimizeResult` body.
// @spec CAP-09#14.1, CAP-11#7.2
pub(crate) fn links_result(r: pob2_calc::LinkResult, edit: impl Fn(&OverlayEdit) -> Edit, flag: impl Fn(&pob2_calc::RedFlag) -> RedFlag) -> OptimizeResult {
    OptimizeResult {
        schema: SCHEMA.to_owned(),
        kind: "links".into(),
        stat: r.stat.clone(),
        before: r.before,
        after: r.after,
        delta: r.delta,
        improved: r.improved,
        edits: r.edits.iter().map(edit).collect(),
        red_flags: r.red_flags.iter().map(flag).collect(),
        evaluated: r.evaluated,
        links: Some(LinksReport {
            group: r.group,
            skill: r.skill,
            slots: r.slots,
            original: r.original,
            best: r.best,
            candidates: r.candidates.into_iter().map(|c| LinkCandidate { name: c.name, gain: c.gain, current: c.current, lineage: c.lineage }).collect(),
            lineage_elsewhere: r.lineage_elsewhere,
        }),
        diagnostics: r.diagnostics,
        ..Default::default()
    }
}

/// Respec-solver result as the wire `OptimizeResult` body.
// @spec CAP-09#14.2, CAP-11#7.2
pub(crate) fn respec_result(r: pob2_calc::RespecResult, edit: impl Fn(&OverlayEdit) -> Edit, flag: impl Fn(&pob2_calc::RedFlag) -> RedFlag) -> OptimizeResult {
    let node = |n: pob2_calc::RespecNode| RespecNode { id: n.id, name: n.name, step: n.step };
    OptimizeResult {
        schema: SCHEMA.to_owned(),
        kind: "respec".into(),
        stat: r.stat.clone(),
        before: r.before,
        after: r.after,
        delta: r.delta,
        improved: r.improved,
        edits: r.edits.iter().map(edit).collect(),
        red_flags: r.red_flags.iter().map(flag).collect(),
        evaluated: r.evaluated,
        respec: Some(RespecReport { points: r.points, removed: r.removed.into_iter().map(node).collect(), added: r.added.into_iter().map(node).collect(), points_before: r.points_before, points_after: r.points_after, connected: r.connected }),
        diagnostics: r.diagnostics,
        ..Default::default()
    }
}

impl WasmEngine {
    /// `combo`: Auto-Combo graph + default / custom APL timeline (combo-aware what-if with `edits`).
    // @spec CAP-08#6.10, CAP-11#7.2
    fn combo(&self, p: &ComboParams) -> Result<ComboResult, ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let opts = combo_options(p, 1)?;
        let snap = self.base_snapshot(&b, &q, true)?;

        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let cat = self.calc.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &self.calc.game, parser: &self.calc.parser, tree: &td, cat: &cat };
        let timeline = p.timeline.unwrap_or(true);
        let (report, whatif) = match p.edits.as_ref().filter(|e| !e.is_empty()) {
            None => (combo_report(&pob2_calc::evaluate_combo(&eng, &snap, &opts).map_err(overlay_error)?, timeline), None),
            Some(edits) => {
                let oe = sessions::overlay_edits(&b.doc, &self.pack, edits)?;
                let w = pob2_calc::combo_whatif(&eng, &snap, &oe, &opts).map_err(overlay_error)?;
                let cw = ComboWhatif { edits: edits.clone(), after: combo_report(&w.after, timeline), delta_sustained: w.delta_sustained, delta_burst: w.delta_burst, delta_static: w.delta_static };
                (combo_report(&w.before, timeline), Some(cw))
            }
        };
        Ok(ComboResult { schema: SCHEMA.to_owned(), pack_hash: Some(self.pack.pack_hash().to_owned()), identity: b.identity(), report, whatif })
    }

    /// `optimize`: support-gem links (`kind: "links"`) or K-point respec (`kind: "respec"`).
    // @spec CAP-09#14.1, CAP-09#14.2, CAP-11#7.2
    fn optimize(&self, p: &OptimizeParams) -> Result<OptimizeResult, ErrorObject> {
        if !OPTIMIZE_KINDS.contains(&p.kind.as_str()) {
            return Err(ErrorObject::bad_args(format!("optimize: kind must be links or respec, got {:?}", p.kind)));
        }
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let stat = p.stat.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "FullDPS".to_owned());
        let snap = self.base_snapshot(&b, &q, true)?;

        let td = self.calc.tree(&self.pack, &b.doc.tree_version)?;
        let cat = self.calc.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &self.calc.game, parser: &self.calc.parser, tree: &td, cat: &cat };
        let ctl = SweepControl { cancel: None, deadline: None, progress: None };
        let threads = 1;
        let gate = p.gate.unwrap_or(true);
        let mut r = if p.kind == "links" {
            let group = match p.group {
                Some(g) => g,
                None => calc::summary_main(&b.doc, &q.summary_params())?,
            };
            let d = pob2_calc::LinkOptions::default();
            let o = pob2_calc::LinkOptions { group, stat, beam: p.beam.map_or(d.beam, |v| v as usize), top: p.top.map_or(d.top, |v| v as usize), gate, threads };
            links_result(pob2_calc::optimize_links(&eng, &snap, &o, &ctl).map_err(overlay_error)?, sdk_edit, sdk_red_flag)
        } else {
            let o = pob2_calc::RespecOptions { points: p.points.unwrap_or(2), stat, gate, threads };
            respec_result(pob2_calc::optimize_respec(&eng, &snap, &o, &ctl).map_err(overlay_error)?, sdk_edit, sdk_red_flag)
        };
        r.pack_hash = Some(self.pack.pack_hash().to_owned());
        r.identity = b.identity();
        Ok(r)
    }
}
