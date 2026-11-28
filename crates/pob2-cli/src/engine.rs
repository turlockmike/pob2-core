//! The RPC dispatcher shared by every transport (stdio, Unix socket, loopback HTTP/WebSocket) and
//! by in-process callers such as `pob2-parity` (CAP-11 §7). One [`Engine`] holds the Data Pack
//! and the loaded builds; listeners in the same process share it.
//!
//! Phase 1 methods (`summary`, `tree_layout`, `tree_state`, `node_detail`, enriched `inspect`) and
//! the Phase 2 methods (`summary` offence, `set_main`, `evaluate`, `config_schema`, `config_get`)
//! use the calculation data of [`crate::calc`], loaded on first use (never at boot) from the rule
//! files beside the pack; [`Engine::warm_up`] starts that load on a background thread.

use crate::calc::{self, CalcData};
use pob2_calc::{BuildOptions, Phase2Options};
use pob2_data::Pack;
use pob2_model::BuildDoc;
use pob2_sdk::*;
use pob2_tree::EffectiveTree;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::Instant;

/// Methods the Phase 0 server answers in addition to [`PHASE0_METHODS`] (v0 `shutdown`).
pub const EXTRA_METHODS: [&str; 1] = ["shutdown"];

/// Known later-phase methods without a gating feature: calling them is `unsupported`, not
/// `no_method` (CAP-11 §7.2).
pub const LATER_METHODS: [&str; 11] = [
    "set_fulldps",
    "set_config",
    "whatif",
    "nodepower",
    "allocate",
    "deallocate",
    "search",
    "export",
    "breakdown",
    "breakdown_tree",
    "upgrade",
];

struct Build {
    id: String,
    snapshot_id: String,
    name: Option<String>,
    doc: Arc<BuildDoc>,
    load_ms: f64,
    /// The snapshot's EffectiveTree for its own weapon set (built on first tree query).
    tree: Arc<OnceLock<Arc<EffectiveTree>>>,
}

#[derive(Default)]
struct State {
    builds: BTreeMap<u64, Build>,
    next_build: u64,
    next_snap: u64,
    last: Option<u64>,
}

impl State {
    // @spec CAP-11#7.2
    fn key_of(&self, id: &str) -> Option<u64> {
        self.builds.iter().find(|(_, b)| b.id == id).map(|(k, _)| *k)
    }
}

/// Engine configuration.
#[derive(Debug, Clone)]
pub struct EngineOptions {
    /// Path the pack was opened from (reported by `selftest`).
    pub pack_path: Option<String>,
    /// Discovery step that chose the pack.
    pub pack_step: Option<String>,
    /// Process start, for `boot_s` / `boot_ms`.
    pub started: Instant,
    /// `ping.workers` / ready record `workers`.
    pub workers: u32,
    /// Directory of `parser-rules.json` / `config-rules.json`; `None` = search beside
    /// `pack_path`, then `./packs`, then the executable's directory ([`calc::find_rules_dir`]).
    pub rules_dir: Option<PathBuf>,
}

impl Default for EngineOptions {
    // @spec CAP-11#7.1
    fn default() -> EngineOptions {
        EngineOptions { pack_path: None, pack_step: None, started: Instant::now(), workers: 1, rules_dir: None }
    }
}

/// Result of handling one request line / body.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The response object, or an array of them for a batch.
    pub response: Value,
    /// True when the request was `shutdown`: write the response, then call
    /// [`Engine::request_shutdown`].
    pub shutdown: bool,
}

pub struct Engine {
    pack: Arc<Pack>,
    opts: EngineOptions,
    boot_ms: f64,
    state: RwLock<State>,
    shutdown: (Mutex<bool>, Condvar),
    /// Rules directory chosen at boot (file existence checks only).
    rules_dir: Option<PathBuf>,
    /// `tree_layout` results by tree version (content-addressed, immutable).
    layouts: Mutex<BTreeMap<String, Arc<Value>>>,
}

// @spec CAP-11#7.1
fn ms_since(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

// @spec CAP-11#7.2
fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, ErrorObject> {
    serde_json::to_value(v).map_err(|e| ErrorObject::new(ErrorCode::Internal, format!("serialization failed: {e}")))
}

impl Engine {
    // @spec CAP-11#7.1
    pub fn new(pack: Arc<Pack>, opts: EngineOptions) -> Engine {
        let rules_dir = opts.rules_dir.clone().or_else(|| calc::find_rules_dir(opts.pack_path.as_deref().map(std::path::Path::new)));
        let boot_ms = ms_since(opts.started);
        Engine {
            pack,
            opts,
            boot_ms,
            state: RwLock::new(State::default()),
            shutdown: (Mutex::new(false), Condvar::new()),
            rules_dir,
            layouts: Mutex::new(BTreeMap::new()),
        }
    }

    /// Calculation data (parser rules, game data, trees), loaded on first use and shared
    /// process-wide; `pack` error with `pack.rules_missing` when the rule files are absent.
    // @spec CAP-11#7.1, CAP-11#10.3, CAP-11#9
    pub fn calc(&self) -> Result<Arc<CalcData>, ErrorObject> {
        let dir = self.rules_dir.as_deref().ok_or_else(|| {
            let searched: Vec<String> = calc::rules_candidates(self.opts.pack_path.as_deref().map(std::path::Path::new)).iter().map(|p| p.display().to_string()).collect();
            calc::rules_error(format!("{} not found beside the pack (searched {})", calc::PARSER_RULES, searched.join(", ")), None)
        })?;
        CalcData::shared(&self.pack, dir)
    }

    /// Start loading the calculation data and the latest tree on a background thread so the first
    /// Phase 1 request does not pay for it; boot itself stays I/O-free.
    // @spec CAP-11#7.1, CAP-11#7.3
    pub fn warm_up(self: &Arc<Self>) {
        let e = Arc::clone(self);
        let _ = std::thread::Builder::new().name("pob2-warm-up".into()).spawn(move || {
            if let Ok(c) = e.calc() {
                let _ = c.tree(&e.pack, &e.pack.header().latest_tree_version);
            }
        });
    }

    // @spec CAP-11#7.1
    pub fn pack(&self) -> &Pack {
        &self.pack
    }

    // @spec CAP-11#7.1
    pub fn options(&self) -> &EngineOptions {
        &self.opts
    }

    /// Ready record for a listener (CAP-11 §7.1).
    // @spec CAP-11#7.1
    pub fn ready_record(&self, transport: &str, endpoint: Option<String>, token: Option<String>, url: Option<String>) -> ReadyRecord {
        ReadyRecord {
            ready: true,
            workers: self.opts.workers,
            boot_s: self.opts.started.elapsed().as_secs_f64(),
            version: Some(VERSION.to_owned()),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            endpoint,
            transport: Some(transport.to_owned()),
            token,
            url,
        }
    }

    // -- shutdown -------------------------------------------------------------

    // @spec CAP-11#7.1, CAP-11#7.2
    pub fn request_shutdown(&self) {
        let (m, cv) = &self.shutdown;
        *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    // @spec CAP-11#7.1, CAP-11#7.2
    pub fn is_shutdown(&self) -> bool {
        *self.shutdown.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Block until [`Engine::request_shutdown`] is called.
    // @spec CAP-11#7.1, CAP-11#7.2
    pub fn wait_shutdown(&self) {
        let (m, cv) = &self.shutdown;
        let mut down = m.lock().unwrap_or_else(|e| e.into_inner());
        while !*down {
            down = cv.wait(down).unwrap_or_else(|e| e.into_inner());
        }
    }

    // -- framing --------------------------------------------------------------

    /// Handle one JSON-lines request (or batch). Blank lines yield `None`.
    // @spec CAP-11#7.1, CAP-11#9
    pub fn handle_text(&self, text: &str, transport: &str) -> Option<Outcome> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if t.len() as u64 > Limits::default().max_request_bytes {
            let e = ErrorObject::bad_args(format!("request of {} bytes exceeds max_request_bytes", t.len()));
            return Some(Outcome { response: error_value(None, None, e), shutdown: false });
        }
        Some(match serde_json::from_str::<Value>(t) {
            Ok(v) => self.handle_value(v, transport),
            Err(e) => Outcome {
                response: error_value(None, None, ErrorObject::new(ErrorCode::Parse, format!("invalid JSON: {e}"))),
                shutdown: false,
            },
        })
    }

    /// Handle one parsed request object or a batch array.
    // @spec CAP-11#5.2, CAP-11#7.1
    pub fn handle_value(&self, v: Value, transport: &str) -> Outcome {
        match v {
            Value::Array(items) => {
                let limits = Limits::default();
                if items.is_empty() {
                    return Outcome { response: error_value(None, None, ErrorObject::bad_args("empty batch")), shutdown: false };
                }
                if items.len() > limits.max_batch as usize {
                    let e = ErrorObject::bad_args(format!("batch of {} exceeds max_batch {}", items.len(), limits.max_batch));
                    return Outcome { response: error_value(None, None, e), shutdown: false };
                }
                let mut shutdown = false;
                let out = items
                    .into_iter()
                    .map(|item| {
                        let (r, s) = self.handle_one(item, transport);
                        shutdown |= s;
                        r
                    })
                    .collect();
                Outcome { response: Value::Array(out), shutdown }
            }
            other => {
                let (response, shutdown) = self.handle_one(other, transport);
                Outcome { response, shutdown }
            }
        }
    }

    // @spec CAP-11#7.1, CAP-11#9
    fn handle_one(&self, v: Value, transport: &str) -> (Value, bool) {
        let raw_id = v.get("id").cloned().and_then(|id| serde_json::from_value::<RpcId>(id).ok());
        let req: RpcRequest = match serde_json::from_value(v) {
            Ok(r) => r,
            Err(e) => return (error_value(None, raw_id, ErrorObject::new(ErrorCode::Parse, format!("invalid request: {e}"))), false),
        };
        self.handle_request(&req, transport)
    }

    /// Handle one typed request: `(response, shutdown_requested)`.
    // @spec CAP-11#7.1, CAP-11#7.2
    pub fn handle_request(&self, req: &RpcRequest, transport: &str) -> (Value, bool) {
        let t0 = Instant::now();
        let result = self.dispatch(req, transport);
        let ms = ms_since(t0);
        match result {
            Ok(v) => (serde_json::to_value(req.respond(v, ms)).unwrap_or(Value::Null), req.method == "shutdown"),
            Err(e) => (serde_json::to_value(req.fail(e)).unwrap_or(Value::Null), false),
        }
    }

    /// Call `method` with `params` in-process (the transport-free API used by `pob2-parity`).
    // @spec CAP-11#4, CAP-11#7.2
    pub fn call(&self, method: &str, params: Value) -> Result<Value, ErrorObject> {
        let req = RpcRequest { jsonrpc: None, id: None, method: method.to_owned(), params };
        self.dispatch(&req, "in-process")
    }

    // -- methods --------------------------------------------------------------

    // @spec CAP-11#7.2, CAP-11#9, CAP-11#5.2
    fn dispatch(&self, req: &RpcRequest, transport: &str) -> Result<Value, ErrorObject> {
        match req.method.as_str() {
            "capabilities" | "hello" => to_value(&self.capabilities(transport)),
            "ping" => to_value(&PingResult {
                schema: SCHEMA.to_owned(),
                pong: true,
                version: VERSION.to_owned(),
                boot_ms: self.boot_ms,
                workers: self.opts.workers,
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
                self.with_build(p.build.as_deref(), |b| {
                    to_value(&build::info_in(&b.doc, self.identity(b), b.load_ms, &self.pack))
                })
            }
            "inspect" => {
                let p: BuildParams = req.params_as()?;
                let b = self.build_ref(p.build.as_deref())?;
                to_value(&self.inspect(&b))
            }
            "summary" => {
                let p: SummaryParams = req.params_as()?;
                let b = self.build_ref(p.build.as_deref())?;
                to_value(&self.summary(&b, &p)?)
            }
            "evaluate" => {
                let p: EvaluateParams = req.params_as()?;
                let b = self.build_ref(p.summary.build.as_deref())?;
                to_value(&self.summary(&b, &p.summary_params())?)
            }
            "set_main" => {
                let p: SetMainParams = req.params_as()?;
                to_value(&self.set_main(p.build.as_deref(), &p.group)?)
            }
            "config_schema" => {
                let p: ConfigSchemaParams = req.params_as()?;
                let c = self.calc()?;
                to_value(&calc::config_schema(&c, &p, None, self.pack.pack_hash()))
            }
            "config_get" => {
                let p: ConfigGetParams = req.params_as()?;
                let b = self.build_ref(p.build.as_deref())?;
                let c = self.calc()?;
                to_value(&calc::config_get(&c, &b.doc, &p, b.identity(), self.pack.pack_hash())?)
            }
            "tree_layout" => {
                let p: TreeLayoutParams = req.params_as()?;
                let v = p.tree_version.clone().unwrap_or_else(|| self.pack.header().latest_tree_version.clone());
                self.tree_layout(&v).map(|l| (*l).clone())
            }
            "tree_state" => {
                let p: TreeStateParams = req.params_as()?;
                let mode = check_mode(p.mode, "tree_state")?;
                no_session(p.session.as_deref())?;
                let b = self.build_ref(p.build.as_deref())?;
                let t = self.effective_tree(&b)?;
                to_value(&TreeStateResult::from_view(pob2_tree::tree_state(&t, mode), b.identity(), Some(self.pack.pack_hash())))
            }
            "node_detail" => {
                let p: NodeDetailParams = req.params_as()?;
                let mode = check_mode(p.mode, "node_detail")?;
                no_session(p.session.as_deref())?;
                let node = p.node.id().ok_or_else(|| ErrorObject::bad_args("node_detail: node must be a node id"))?;
                let b = self.build_ref(p.build.as_deref())?;
                let t = self.effective_tree(&b)?;
                let v = pob2_tree::node_detail(&t, node, mode).ok_or_else(|| {
                    let msg = format!("node {node} is not in tree {}", t.ctx.graph.version);
                    ErrorObject::not_found(msg.clone()).with_data(json!({ "diagnostic": pob2_data::Diagnostic::error("tree.unknown_node", "CAP-04", node.to_string(), msg) }))
                })?;
                to_value(&NodeDetailResult::from_view(v, b.identity(), Some(self.pack.pack_hash())))
            }
            "groups" => {
                let p: BuildParams = req.params_as()?;
                self.with_build(p.build.as_deref(), |b| to_value(&build::groups(&b.doc, self.identity(b), Some(self.pack.pack_hash()))))
            }
            "builds" => {
                let _: EmptyParams = req.params_as()?;
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                to_value(&BuildsResult {
                    schema: SCHEMA.to_owned(),
                    pack_hash: Some(self.pack.pack_hash().to_owned()),
                    builds: st
                        .builds
                        .values()
                        .map(|b| BuildListEntry { build_id: b.id.clone(), snapshot_id: Some(b.snapshot_id.clone()), name: b.name.clone() })
                        .collect(),
                    diagnostics: Vec::new(),
                })
            }
            "drop" => {
                let p: DropParams = req.params_as()?;
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let key = st.key_of(&p.build).ok_or_else(|| ErrorObject::not_found(format!("no build {}", p.build)))?;
                st.builds.remove(&key);
                if st.last == Some(key) {
                    st.last = st.builds.keys().next_back().copied();
                }
                to_value(&DropResult { schema: SCHEMA.to_owned(), dropped: p.build, diagnostics: Vec::new() })
            }
            "selftest" => {
                let _: EmptyParams = req.params_as()?;
                let checks = crate::selftest::in_process_checks(&self.pack, self.opts.pack_path.as_deref(), self.opts.pack_step.as_deref());
                to_value(&SelftestResult::from_checks(checks, Some(self.pack.pack_hash().to_owned())))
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
            "cancel" => {
                // Requests on a connection run to completion in order, so nothing is ever in flight
                // when a cancel is read: `ok: false` (CAP-11 §7.2 semantics for an unknown id).
                let _: CancelParams = req.params_as()?;
                to_value(&CancelResult { schema: SCHEMA.to_owned(), ok: false, diagnostics: Vec::new() })
            }
            "shutdown" => Ok(json!({ "schema": SCHEMA, "bye": true, "diagnostics": [] })),
            m => match method_feature(m) {
                Some(f) => Err(ErrorObject::unsupported(m, Some(f))),
                None if LATER_METHODS.contains(&m) || m.starts_with("session_") => Err(ErrorObject::unsupported(m, None)),
                None => Err(ErrorObject::no_method(m)),
            },
        }
    }

    /// `capabilities` for `transport`: Phase 0, 1 and 2 methods, the `tree_layout` feature, plus
    /// `shutdown`.
    // @spec CAP-11#5.2, CAP-11#5.3, CAP-11#7.2
    pub fn capabilities(&self, transport: &str) -> CapabilitiesResult {
        let mut caps = CapabilitiesResult::phase2(&self.pack, transport);
        caps.methods.extend(EXTRA_METHODS.iter().map(|m| (*m).to_owned()));
        caps
    }

    /// A snapshot of one build (cheap clone of the shared parts); the state lock is released.
    // @spec CAP-11#7.2, CAP-11#7.3
    fn build_ref(&self, build: Option<&str>) -> Result<BuildRef, ErrorObject> {
        self.with_build(build, |b| {
            Ok(BuildRef {
                identity: self.identity(b),
                doc: Arc::clone(&b.doc),
                load_ms: b.load_ms,
                tree: Arc::clone(&b.tree),
            })
        })
    }

    /// The build's EffectiveTree (its own weapon set), built once per snapshot.
    // @spec CAP-04#5, CAP-11#5.3
    fn effective_tree(&self, b: &BuildRef) -> Result<Arc<EffectiveTree>, ErrorObject> {
        if let Some(t) = b.tree.get() {
            return Ok(Arc::clone(t));
        }
        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let t = Arc::new(EffectiveTree::from_doc(&td.ctx, &self.pack, &c.parser, &b.doc));
        Ok(Arc::clone(b.tree.get_or_init(|| t)))
    }

    /// `tree_layout` of a version (cached; `not_found` + `tree.unknown_version` when absent).
    // @spec CAP-11#5.3, CAP-11#5.5
    pub fn tree_layout(&self, version: &str) -> Result<Arc<Value>, ErrorObject> {
        if let Some(v) = self.layouts.lock().unwrap_or_else(|e| e.into_inner()).get(version) {
            return Ok(Arc::clone(v));
        }
        let view = pob2_tree::tree_layout(&self.pack, version).map_err(|d| ErrorObject::not_found(d.message.clone()).with_data(json!({ "diagnostic": d, "tree_version": version })))?;
        let v = Arc::new(to_value(&TreeLayoutResult::from_view(view, Some(self.pack.pack_hash())))?);
        self.layouts.lock().unwrap_or_else(|e| e.into_inner()).insert(version.to_owned(), Arc::clone(&v));
        Ok(v)
    }

    /// `inspect`: the BuildDoc references plus, when the calculation data loads, each item's
    /// lines, scope, parse status and computed local values (`cli.rules_unavailable` otherwise).
    // @spec CAP-11#6.2, CAP-13#5
    fn inspect(&self, b: &BuildRef) -> InspectResult {
        let mut r = build::inspect(&b.doc, b.identity(), Some(self.pack.pack_hash()));
        match self.calc().and_then(|c| c.evaluate(&self.pack, &b.doc, &BuildOptions::default()).map(|e| calc::items_of(&c, &b.doc, &e))) {
            Ok(details) => calc::enrich_inspect(&mut r, &details),
            Err(e) => r.diagnostics.push(pob2_data::Diagnostic::warning("cli.rules_unavailable", "CAP-11", "inspect", format!("item lines and computed values unavailable: {}", e.message))),
        }
        r
    }

    /// CAP-11 §6.4 `summary` of a build with per-query overrides (never committed).
    // @spec CAP-11#6.4, CAP-11#7.2, CAP-10#6.7
    pub fn summary_of(&self, build: Option<&str>, p: &SummaryParams) -> Result<SummaryResult, ErrorObject> {
        let b = self.build_ref(build)?;
        self.summary(&b, p)
    }

    /// The Phase 2 summary of one query: `main` picks the socket group (index or gem / label
    /// substring), `preset` / `config` override the config, `weapon_set` the active set; the
    /// build itself is never changed (CAP-10 §6.7).
    // @spec CAP-11#6.4, CAP-11#7.2, CAP-10#6.7, CAP-08#5
    fn summary(&self, b: &BuildRef, p: &SummaryParams) -> Result<SummaryResult, ErrorObject> {
        if let Some(ws) = p.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("summary: weapon_set must be 1 or 2, got {ws}")));
        }
        let overrides = calc::summary_overrides(p)?;
        let main = calc::summary_main(&b.doc, p)?;
        let c = self.calc()?;
        let bopts = BuildOptions { weapon_set: p.weapon_set, overrides, ..Default::default() };
        let e1 = c.evaluate(&self.pack, &b.doc, &bopts)?;
        let e2 = c.evaluate_phase2(&self.pack, &b.doc, &Phase2Options { build: bopts, main_socket_group: Some(main), main_active_skill: None })?;
        let items = calc::items_of(&c, &b.doc, &e1);
        let info = build::info_in(&b.doc, b.identity(), b.load_ms, &self.pack);
        let mut bref = BuildSummaryRef::from(&info);
        if main != bref.main_socket_group {
            bref.main_socket_group = main;
            bref.main_skill = b.doc.groups().get(main as usize - 1).and_then(|g| g.gems.first()).map(|g| g.name_spec.clone());
        }
        Ok(calc::summary(&e1, &e2, &items, bref, b.identity(), self.pack.pack_hash(), p))
    }

    /// `set_main`: make `group` the main socket group of the build, publishing a new Snapshot
    /// (CAP-11 §7.3: serialized under the state write lock; in-flight reads keep their Snapshot).
    // @spec CAP-11#7.2, CAP-11#7.3, CAP-11#5.5
    pub fn set_main(&self, build: Option<&str>, group: &GroupRef) -> Result<SetMainResult, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = match build {
            Some(id) => st.key_of(id).ok_or_else(|| ErrorObject::not_found(format!("no build {id}")))?,
            None => st.last.ok_or_else(ErrorObject::no_build)?,
        };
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
        // The EffectiveTree does not depend on the main group: the new Snapshot shares it.
        let info = build::info(&b.doc, Identity::build(b.id.clone(), b.snapshot_id.clone()), b.load_ms, None);
        Ok(SetMainResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity: info.identity.clone(),
            main_socket_group: main,
            main_skill: info.main_skill.clone(),
            diagnostics: Vec::new(),
        })
    }

    // @spec CAP-11#5.2
    fn identity(&self, b: &Build) -> Identity {
        Identity::build(b.id.clone(), b.snapshot_id.clone())
    }

    // @spec CAP-11#7.2
    fn with_build<T>(&self, build: Option<&str>, f: impl FnOnce(&Build) -> Result<T, ErrorObject>) -> Result<T, ErrorObject> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let b = match build {
            Some(id) => st.key_of(id).and_then(|k| st.builds.get(&k)).ok_or_else(|| ErrorObject::not_found(format!("no build {id}")))?,
            None => st.last.and_then(|k| st.builds.get(&k)).ok_or_else(ErrorObject::no_build)?,
        };
        f(b)
    }

    /// Import `text` (format sniffed per CAP-02) and register it as the newest build.
    // @spec CAP-11#7.2
    pub fn load(&self, text: &str, name: Option<String>) -> Result<InfoResult, ErrorObject> {
        let t0 = Instant::now();
        let doc = pob2_model::import(text, Some(&self.pack), &Default::default()).map_err(|e| ErrorObject::from_import(&e))?;
        let load_ms = ms_since(t0);
        let name = name.filter(|n| !n.is_empty()).or_else(|| doc.character.name.clone());
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.next_build += 1;
        st.next_snap += 1;
        let key = st.next_build;
        let b = Build { id: format!("b{key}"), snapshot_id: format!("s{}", st.next_snap), name: name.clone(), doc: Arc::new(doc), load_ms, tree: Arc::new(OnceLock::new()) };
        let mut info = build::info_in(&b.doc, self.identity(&b), load_ms, &self.pack);
        if name.is_some() {
            info.name = name;
        }
        st.builds.insert(key, b);
        st.last = Some(key);
        Ok(info)
    }
}

/// A build snapshot taken out of the state lock for a read (CAP-11 §7.3).
struct BuildRef {
    identity: Identity,
    doc: Arc<BuildDoc>,
    load_ms: f64,
    tree: Arc<OnceLock<Arc<EffectiveTree>>>,
}

impl BuildRef {
    // @spec CAP-11#5.2
    fn identity(&self) -> Identity {
        self.identity.clone()
    }
}

/// Edit sessions are not served yet: `session` ⇒ `unsupported` (feature `edit_session`).
// @spec CAP-11#5.3, CAP-11#9
fn no_session(session: Option<&str>) -> Result<(), ErrorObject> {
    match session {
        Some(_) => Err(ErrorObject::unsupported("session", Some("edit_session"))),
        None => Ok(()),
    }
}

/// `{id, error}` response value.
// @spec CAP-11#7.1, CAP-11#9
pub fn error_value(jsonrpc: Option<String>, id: Option<RpcId>, error: ErrorObject) -> Value {
    serde_json::to_value(RpcError { jsonrpc, id, error }).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-12#6.4
    fn engine() -> Engine {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-0_5.pack");
        let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
        Engine::new(Arc::new(pack), EngineOptions::default())
    }

    // @spec CAP-11#4, CAP-11#7.2, CAP-11#9, CAP-11#5.2
    #[test]
    fn in_process_call_uses_the_transport_dispatch() {
        let e = engine();
        let caps = e.call("capabilities", json!({})).unwrap();
        assert_eq!(caps["transport"], "in-process");
        assert!(caps["methods"].as_array().unwrap().iter().any(|m| m == "shutdown"));
        assert_eq!(e.call("ping", Value::Null).unwrap()["pong"], true);
        assert_eq!(e.call("info", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert!(caps["features"].as_array().unwrap().iter().any(|f| f == "tree_layout"));
        let gated = e.call("breakdown", json!({})).unwrap_err();
        assert_eq!((gated.code, gated.data.unwrap()["feature"].clone()), (ErrorCode::Unsupported, json!("breakdown")));
        assert_eq!(e.call("whatif", json!({})).unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(e.call("summary", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert_eq!(e.call("tree_state", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert_eq!(e.call("tree_state", json!({ "mode": 3 })).unwrap_err().code, ErrorCode::BadArgs);
        let layout = e.call("tree_layout", json!({ "tree_version": "0_5" })).unwrap();
        assert_eq!(layout["nodes"].as_array().map(Vec::len), Some(4914));
        assert_eq!(e.call("tree_layout", json!({ "tree_version": "9_9" })).unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(e.call("frobnicate", json!({})).unwrap_err().code, ErrorCode::NoMethod);
        let info = e.call("load", json!({ "xml": crate::selftest::MICRO_XML, "name": "micro" })).unwrap();
        assert_eq!((info["build_id"].as_str(), info["snapshot_id"].as_str(), info["name"].as_str()), (Some("b1"), Some("s1"), Some("micro")));
        assert_eq!(e.call("info", json!({})).unwrap()["build_id"], "b1");
        assert_eq!(e.call("info", json!({ "build": "b9" })).unwrap_err().code, ErrorCode::NotFound);
    }

    /// An engine with the repo's rule files (Phase 1-2 methods).
    // @spec CAP-12#6.4
    fn calc_engine() -> Engine {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let p = root.join("packs/poe2-0_5.pack");
        let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
        let opts = EngineOptions { pack_path: Some(p.display().to_string()), rules_dir: Some(root.join("packs")), ..EngineOptions::default() };
        Engine::new(Arc::new(pack), opts)
    }

    // @spec CAP-11#7.2, CAP-11#7.3, CAP-11#6.4, CAP-10#6.7, CAP-11#5.5
    #[test]
    fn phase2_set_main_evaluate_and_config_methods() {
        let e = calc_engine();
        let caps = e.call("capabilities", json!({})).unwrap();
        for m in PHASE2_METHODS {
            assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "{m} advertised");
        }
        assert_eq!(e.call("set_main", json!({ "group": 5 })).unwrap_err().code, ErrorCode::NoBuild);
        let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/moonlaif.char.json")).unwrap();
        e.load(&text, None).unwrap();
        // evaluate: per-query main / preset, the build keeps its saved main group (4) and snapshot.
        let ev = e.call("evaluate", json!({ "main": 5, "preset": "uber" })).unwrap();
        assert_eq!(ev["player"]["CombinedDPS"].as_f64(), Some(172.68095000000002));
        assert_eq!((ev["build"]["mainSocketGroup"].as_u64(), ev["snapshot_id"].as_str()), (Some(5), Some("s1")));
        assert_eq!(e.call("info", json!({})).unwrap()["mainSocketGroup"], 4);
        let ov = e.call("evaluate", json!({ "main": "Frost Bomb", "overrides": { "enemyIsBoss": "None" } })).unwrap();
        assert_eq!(ov["player"]["CombinedDPS"].as_f64(), Some(986.6171250000001));
        assert_eq!(ov["config"]["overrides"]["enemyIsBoss"], "None");
        assert_eq!(e.call("evaluate", json!({ "preset": "nope" })).unwrap_err().code, ErrorCode::BadArgs);
        // set_main: a mutation publishing a new snapshot.
        let sm = e.call("set_main", json!({ "group": "frost bomb" })).unwrap();
        assert_eq!((sm["mainSocketGroup"].as_u64(), sm["snapshot_id"].as_str(), sm["mainSkill"].as_str()), (Some(5), Some("s2"), Some("Frost Bomb")));
        assert_eq!(e.call("info", json!({})).unwrap()["mainSocketGroup"], 5);
        let s = e.call("summary", json!({})).unwrap();
        assert_eq!((s["player"]["TotalDPS"].as_f64(), s["player"]["CombinedDPS"].as_f64()), (Some(575.6031666666668), Some(575.6031666666668)));
        assert_eq!(s["snapshot_id"], "s2");
        assert_eq!(e.call("set_main", json!({ "group": 11 })).unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(e.call("set_main", json!({ "group": 5, "build": "b9" })).unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(e.call("set_main", json!({})).unwrap_err().code, ErrorCode::BadArgs);
        // config_schema / config_get.
        let cs = e.call("config_schema", json!({ "keyword": "boss" })).unwrap();
        let boss = cs["options"].as_array().unwrap().iter().find(|o| o["var"] == "enemyIsBoss").expect("enemyIsBoss");
        assert_eq!((boss["type"].as_str(), boss["default"].as_str()), (Some("list"), Some("Pinnacle")));
        assert_eq!(cs["presets"], json!(["mapping", "boss", "pinnacle", "uber"]));
        let cg = e.call("config_get", json!({})).unwrap();
        assert_eq!(cg["snapshot_id"], "s2");
        assert_eq!(cg["context_hash"], s["config"]["context_hash"], "config_get and summary share the ConfigContext");
        let uber = e.call("config_get", json!({ "preset": "uber" })).unwrap();
        let v = uber["values"].as_array().unwrap().iter().find(|v| v["var"] == "enemyIsBoss").unwrap();
        assert_eq!((v["value"].as_str(), v["status"].as_str()), (Some("Uber"), Some("input")));
        assert_ne!(uber["context_hash"], cg["context_hash"]);
    }

    // @spec CAP-11#7.1, CAP-11#5.2, CAP-11#9
    #[test]
    fn framing_ignores_blank_lines_and_rejects_bad_input() {
        let e = engine();
        assert!(e.handle_text("  \n", "stdio").is_none());
        let p = e.handle_text("not json", "stdio").unwrap();
        assert_eq!((p.response["id"].clone(), p.response["error"]["code"].clone()), (Value::Null, json!("parse")));
        assert_eq!(e.handle_value(json!([]), "stdio").response["error"]["code"], "bad_args");
        let b = e.handle_value(json!([{ "id": 1, "method": "ping" }, { "jsonrpc": "2.0", "id": "x", "method": "nope" }]), "stdio");
        assert_eq!(b.response[0]["id"], 1);
        assert_eq!((b.response[1]["jsonrpc"].as_str(), b.response[1]["error"]["code"].as_str()), (Some("2.0"), Some("no_method")));
        let bye = e.handle_text(r#"{"id":2,"method":"shutdown"}"#, "stdio").unwrap();
        assert!(bye.shutdown);
        assert_eq!(bye.response["result"]["bye"], true);
    }
}
