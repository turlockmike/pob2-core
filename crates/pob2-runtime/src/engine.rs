//! The RPC dispatcher shared by every transport (stdio, Unix socket, loopback HTTP/WebSocket) and
//! by in-process callers such as `pob2-parity` (CAP-11 §7). One [`Engine`] holds the Data Pack
//! and the loaded builds; listeners in the same process share it.
//!
//! Phase 1 methods (`summary`, `tree_layout`, `tree_state`, `node_detail`, enriched `inspect`) and
//! the Phase 2 methods (`summary` offence, `set_main`, `evaluate`, `config_schema`, `config_get`)
//! use the calculation data of [`crate::calc`], loaded on first use (never at boot) from the rule
//! files beside the pack; [`Engine::warm_up`] starts that load on a background thread.
//!
//! Phase 5 adds Full DPS to `summary`, the mutations `set_fulldps` / `allocate` / `deallocate`,
//! `breakdown` / `breakdown_tree`, `export` and the edit sessions of [`crate::sessions`]
//! (`session_open` … `session_commit`). Every read method accepts `session` (+ optional
//! `revision`) to read an edit-session revision instead of the committed build.
//!
//! Phase 6 adds `whatif`, `hover_delta`, `search`, `subscribe` and the CAP-09 sweeps `nodepower`,
//! `heatmap` and `upgrade` ([`crate::phase6`]), per-request cancellation (`cancel`,
//! [`crate::server::Hub`]), streamed sweep `progress` and the `snapshot_changed` notifications of
//! every mutation.

use crate::calc::{self, CalcData};
use crate::clock::Timer;
use crate::phase6::ENGINE_SNAP_CAP;
use crate::server::{id_key, CallCtx, Hub};
use crate::sessions::{self, SessionRev, Sessions, SnapCache};
use pob2_calc::{BuildOptions, FullDpsOptions, FullDpsSelection, Phase2Options};
use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_sdk::*;
use pob2_tree::EffectiveTree;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// Tiny PoB2 XML fixture used by the in-memory `selftest` and unit tests.
pub const MICRO_XML: &str = r#"<PathOfBuilding2><Build level="10" className="Witch" ascendClassName="None" mainSocketGroup="1"/><Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" mainActiveSkill="1"><Gem nameSpec="Raise Zombie" level="1" quality="0" enabled="true"/></Skill></SkillSet></Skills><Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes=""/></Tree></PathOfBuilding2>"#;

/// Methods the Phase 0 server answers in addition to [`PHASE0_METHODS`] (v0 `shutdown`).
pub const EXTRA_METHODS: [&str; 1] = ["shutdown"];

/// Known later-phase methods this engine does not serve: calling them is `unsupported`, not
/// `no_method` (CAP-11 §7.2).
pub const LATER_METHODS: [&str; 1] = ["set_config"];

/// Phase 6 methods this engine serves: every [`PHASE6_METHODS`] entry.
pub const SERVED_PHASE6_METHODS: [&str; 7] = PHASE6_METHODS;

/// Phase 6 features this engine advertises: every [`PHASE6_FEATURES`] entry.
pub const SERVED_PHASE6_FEATURES: [&str; 5] = PHASE6_FEATURES;

/// Phase 6 methods served by the in-memory WASM engine (no WebSocket `subscribe`).
pub const WASM_PHASE6_METHODS: [&str; 6] = ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search"];

/// Phase 6 features advertised by the in-memory WASM engine (no WebSocket `subscribe`).
pub const WASM_PHASE6_FEATURES: [&str; 4] = ["hover_delta", "heatmap", "nodepower", "upgrade"];

/// Optional callback invoked by RPC `selftest` (native CLI installs its full in-process suite).
pub type SelftestHook = Arc<dyn Fn(&Pack, Option<&str>, Option<&str>) -> Vec<SelftestCheck> + Send + Sync>;

/// Upper bound of the worker threads one Full DPS evaluation uses.
const MAX_FULL_DPS_THREADS: usize = 8;

struct Build {
    id: String,
    snapshot_id: String,
    name: Option<String>,
    doc: Arc<BuildDoc>,
    load_ms: f64,
    /// The snapshot's EffectiveTree for its own weapon set (built on first tree query).
    tree: Arc<OnceLock<Arc<EffectiveTree>>>,
    /// CAP-09 base snapshots of this Snapshot (shared with session revision 0).
    snaps: Arc<SnapCache>,
}

#[derive(Default)]
pub(crate) struct State {
    builds: BTreeMap<u64, Build>,
    next_build: u64,
    next_snap: u64,
    last: Option<u64>,
    pub(crate) sessions: Sessions,
}

impl State {
    fn key_of(&self, id: &str) -> Option<u64> {
        self.builds.iter().find(|(_, b)| b.id == id).map(|(k, _)| *k)
    }

    /// Key of `build` (default: the most recent build).
    fn key(&self, build: Option<&str>) -> Result<u64, ErrorObject> {
        match build {
            Some(id) => self.key_of(id).ok_or_else(|| ErrorObject::not_found(format!("no build {id}"))),
            None => self.last.ok_or_else(ErrorObject::no_build),
        }
    }
}

/// The optional edit-session target of a read method (`session`, `revision`).
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct Target {
    #[serde(default)]
    pub(crate) session: Option<String>,
    #[serde(default)]
    pub(crate) revision: Option<u64>,
}

/// Extra per-query members of `breakdown` / `breakdown_tree` (main group, weapon set).
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BreakdownExtra {
    #[serde(default)]
    main: Option<Value>,
    #[serde(default)]
    weapon_set: Option<u8>,
}

/// `conflict` for a stale `base_revision`.
fn conflict(session: &str, base: u64, current: u64) -> ErrorObject {
    ErrorObject::new(ErrorCode::Conflict, format!("base_revision {base} is not the current revision {current}")).with_data(json!({ "session": session, "base_revision": base, "current_revision": current }))
}

/// Engine configuration.
#[derive(Debug, Clone)]
pub struct EngineOptions {
    /// Path the pack was opened from (reported by `selftest`).
    pub pack_path: Option<String>,
    /// Discovery step that chose the pack.
    pub pack_step: Option<String>,
    /// Process start, for `boot_s` / `boot_ms`.
    #[cfg(not(target_arch = "wasm32"))]
    pub started: Instant,
    /// `ping.workers` / ready record `workers`.
    pub workers: u32,
}

impl Default for EngineOptions {
    fn default() -> EngineOptions {
        EngineOptions {
            pack_path: None,
            pack_step: None,
            #[cfg(not(target_arch = "wasm32"))]
            started: Instant::now(),
            workers: 1,
        }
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
    pub(crate) pack: Arc<Pack>,
    pub(crate) opts: EngineOptions,
    boot_ms: f64,
    wasm_mode: bool,
    preloaded_calc: Option<Arc<CalcData>>,
    selftest_hook: Option<SelftestHook>,
    pub(crate) state: RwLock<State>,
    shutdown: (Mutex<bool>, Condvar),
    /// `tree_layout` results by tree version (content-addressed, immutable).
    layouts: Mutex<BTreeMap<String, Arc<Value>>>,
    /// Cancellation registry, coalescing and `snapshot_changed` subscribers.
    pub(crate) hub: Hub,
    /// Engine-wide LRU of CAP-09 base snapshots.
    pub(crate) snap_lru: SnapCache,
    /// Number of base snapshots built (cache misses).
    pub(crate) snap_builds: AtomicU64,
}

/// The JSON id of a request (`None` for a notification), echoed by `progress`.
fn req_id(req: &RpcRequest) -> Option<Value> {
    req.id.as_ref().and_then(|i| serde_json::to_value(i).ok())
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, ErrorObject> {
    serde_json::to_value(v).map_err(|e| ErrorObject::new(ErrorCode::Internal, format!("serialization failed: {e}")))
}

impl Engine {
    pub fn new(pack: Arc<Pack>, opts: EngineOptions) -> Engine {
        #[cfg(not(target_arch = "wasm32"))]
        let boot_ms = opts.started.elapsed().as_secs_f64() * 1000.0;
        #[cfg(target_arch = "wasm32")]
        let boot_ms = 0.0;
        Engine {
            pack,
            opts,
            boot_ms,
            wasm_mode: false,
            preloaded_calc: None,
            selftest_hook: None,
            state: RwLock::new(State::default()),
            shutdown: (Mutex::new(false), Condvar::new()),
            layouts: Mutex::new(BTreeMap::new()),
            hub: Hub::default(),
            snap_lru: SnapCache::with_capacity(ENGINE_SNAP_CAP),
            snap_builds: AtomicU64::new(0),
        }
    }

    /// Initialize an in-memory WASM-mode [`Engine`] from the bytes of a Data Pack
    /// (zero filesystem, zero threads, `wasm32`-safe; CAP-11 §5.4).
    pub fn from_bytes(pack_bytes: Vec<u8>) -> Result<Engine, ErrorObject> {
        let pack = Pack::from_bytes(pack_bytes).map_err(|e| {
            ErrorObject::new(ErrorCode::Pack, format!("{}: {}", e.code, e.message)).with_data(json!({
                "diagnostic": Diagnostic::error(e.code, "CAP-01", "pack", e.message),
            }))
        })?;
        let calc = CalcData::load(&pack)?;
        Ok(Engine {
            pack: Arc::new(pack),
            opts: EngineOptions::default(),
            boot_ms: 0.0,
            wasm_mode: true,
            preloaded_calc: Some(Arc::new(calc)),
            selftest_hook: None,
            state: RwLock::new(State::default()),
            shutdown: (Mutex::new(false), Condvar::new()),
            layouts: Mutex::new(BTreeMap::new()),
            hub: Hub::default(),
            snap_lru: SnapCache::with_capacity(ENGINE_SNAP_CAP),
            snap_builds: AtomicU64::new(0),
        })
    }

    /// Calculate with `calc` instead of the pack's shared calculation data.
    pub fn with_calc(mut self, calc: Arc<CalcData>) -> Engine {
        self.preloaded_calc = Some(calc);
        self
    }

    /// Install a custom RPC `selftest` check provider (used by native `pob2-cli`).
    pub fn with_selftest(mut self, hook: SelftestHook) -> Self {
        self.selftest_hook = Some(hook);
        self
    }

    /// `true` when constructed in pure in-memory WASM mode ([`Engine::from_bytes`]).
    pub fn is_wasm_mode(&self) -> bool {
        self.wasm_mode
    }

    /// Sweep worker threads (`--workers N`, reported by `ping.workers`).
    pub fn workers(&self) -> u32 {
        self.opts.workers
    }

    /// Connection-level state shared by the streaming transports.
    pub fn hub(&self) -> &Hub {
        &self.hub
    }

    /// Calculation data (parser rules, game data, trees), loaded on first use and shared
    /// process-wide; `pack` error with `pack.rules_missing` / `pack.unsupported_game` when the pack
    /// cannot be used.
    pub fn calc(&self) -> Result<Arc<CalcData>, ErrorObject> {
        if let Some(c) = &self.preloaded_calc {
            return Ok(Arc::clone(c));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            CalcData::shared(&self.pack)
        }
        #[cfg(target_arch = "wasm32")]
        {
            CalcData::load(&self.pack).map(Arc::new)
        }
    }

    /// Start loading the calculation data and the latest tree on a background thread so the first
    /// Phase 1 request does not pay for it; boot itself stays I/O-free.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn warm_up(self: &Arc<Self>) {
        let e = Arc::clone(self);
        let _ = std::thread::Builder::new().name("pob2-warm-up".into()).spawn(move || {
            if let Ok(c) = e.calc() {
                let _ = c.tree(&e.pack, &e.pack.header().latest_tree_version);
            }
        });
    }

    pub fn pack(&self) -> &Pack {
        &self.pack
    }

    pub fn options(&self) -> &EngineOptions {
        &self.opts
    }

    /// Ready record for a listener (CAP-11 §7.1).
    pub fn ready_record(&self, transport: &str, endpoint: Option<String>, token: Option<String>, url: Option<String>) -> ReadyRecord {
        #[cfg(not(target_arch = "wasm32"))]
        let boot_s = self.opts.started.elapsed().as_secs_f64();
        #[cfg(target_arch = "wasm32")]
        let boot_s = 0.0;
        ReadyRecord {
            ready: true,
            workers: self.opts.workers,
            boot_s,
            version: Some(VERSION.to_owned()),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            endpoint,
            transport: Some(transport.to_owned()),
            token,
            url,
        }
    }

    // -- shutdown -------------------------------------------------------------

    pub fn request_shutdown(&self) {
        let (m, cv) = &self.shutdown;
        *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    pub fn is_shutdown(&self) -> bool {
        *self.shutdown.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Block until [`Engine::request_shutdown`] is called.
    pub fn wait_shutdown(&self) {
        let (m, cv) = &self.shutdown;
        let mut down = m.lock().unwrap_or_else(|e| e.into_inner());
        while !*down {
            down = cv.wait(down).unwrap_or_else(|e| e.into_inner());
        }
    }

    // -- framing --------------------------------------------------------------

    /// Handle one JSON-lines request (or batch). Blank lines yield `None`.
    pub fn handle_text(&self, text: &str, transport: &str) -> Option<Outcome> {
        let ctx = CallCtx::detached();
        let o = self.handle_text_in(text, transport, &ctx);
        self.publish(&ctx);
        o
    }

    /// Deliver the `snapshot_changed` notifications queued on `ctx` (after its response).
    pub fn publish(&self, ctx: &CallCtx) {
        for n in ctx.take_pending() {
            self.hub.publish(&n);
        }
    }

    /// [`Engine::handle_text`] on a connection context: request ids are registered for
    /// `cancel` and notifications stay queued on `ctx` until [`Engine::publish`].
    pub fn handle_text_in(&self, text: &str, transport: &str, ctx: &CallCtx) -> Option<Outcome> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if t.len() as u64 > Limits::default().max_request_bytes {
            let e = ErrorObject::bad_args(format!("request of {} bytes exceeds max_request_bytes", t.len()));
            return Some(Outcome { response: error_value(None, None, e), shutdown: false });
        }
        Some(match serde_json::from_str::<Value>(t) {
            Ok(v) => self.handle_value_in(v, transport, ctx),
            Err(e) => Outcome {
                response: error_value(None, None, ErrorObject::new(ErrorCode::Parse, format!("invalid JSON: {e}"))),
                shutdown: false,
            },
        })
    }

    /// Handle one parsed request object or a batch array.
    pub fn handle_value(&self, v: Value, transport: &str) -> Outcome {
        let ctx = CallCtx::detached();
        let o = self.handle_value_in(v, transport, &ctx);
        self.publish(&ctx);
        o
    }

    /// [`Engine::handle_value`] on a connection context.
    pub fn handle_value_in(&self, v: Value, transport: &str, ctx: &CallCtx) -> Outcome {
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
                        let (r, s) = self.handle_one(item, transport, ctx);
                        shutdown |= s;
                        r
                    })
                    .collect();
                Outcome { response: Value::Array(out), shutdown }
            }
            other => {
                let (response, shutdown) = self.handle_one(other, transport, ctx);
                Outcome { response, shutdown }
            }
        }
    }

    /// One request of a line / batch: on a connection its id is registered as in flight (the
    /// token `preflight` created, if any) and unregistered once it has an answer.
    fn handle_one(&self, v: Value, transport: &str, ctx: &CallCtx) -> (Value, bool) {
        let raw_id = v.get("id").cloned().and_then(|id| serde_json::from_value::<RpcId>(id).ok());
        let key = v.get("id").filter(|i| !i.is_null()).map(id_key);
        let req: RpcRequest = match serde_json::from_value(v) {
            Ok(r) => r,
            Err(e) => return (error_value(None, raw_id, ErrorObject::new(ErrorCode::Parse, format!("invalid request: {e}"))), false),
        };
        match (ctx.conn, key) {
            (Some(conn), Some(key)) if req.method != "cancel" => {
                let token = self.hub.register(conn, &key);
                let rctx = ctx.with_token(Arc::clone(&token));
                let out = self.handle_request_in(&req, transport, &rctx);
                self.hub.finish(conn, &key, &token);
                ctx.absorb(rctx);
                out
            }
            _ => self.handle_request_in(&req, transport, ctx),
        }
    }

    /// Handle one typed request: `(response, shutdown_requested)`, on a request context (its token and notification queue).
    pub fn handle_request_in(&self, req: &RpcRequest, transport: &str, ctx: &CallCtx) -> (Value, bool) {
        let t0 = Timer::now();
        let result = self.dispatch(req, transport, ctx);
        let ms = if self.wasm_mode { 0.0 } else { t0.elapsed_ms() };
        match result {
            Ok(v) => (serde_json::to_value(req.respond(v, ms)).unwrap_or(Value::Null), req.method == "shutdown"),
            Err(e) => (serde_json::to_value(req.fail(e)).unwrap_or(Value::Null), false),
        }
    }

    /// Call `method` with `params` in-process (the transport-free API used by `pob2-parity` and
    /// `pob2-wasm` tests).
    pub fn call(&self, method: &str, params: Value) -> Result<Value, ErrorObject> {
        let req = RpcRequest { jsonrpc: None, id: None, method: method.to_owned(), params };
        let ctx = CallCtx::detached();
        let transport = if self.wasm_mode { "wasm" } else { "in-process" };
        let r = self.dispatch(&req, transport, &ctx);
        self.publish(&ctx);
        r
    }

    // -- methods --------------------------------------------------------------

    fn dispatch(&self, req: &RpcRequest, transport: &str, ctx: &CallCtx) -> Result<Value, ErrorObject> {
        if req.method != "cancel" {
            ctx.token.check(&req.method)?;
        }
        calc::check_rules_version(&req.params)?;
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
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
                to_value(&build::info_in(&b.doc, b.identity(), b.load_ms, &self.pack))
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
                let r = self.set_main(p.build.as_deref(), &p.group)?;
                if let Some(id) = r.identity.build_id.as_deref() {
                    self.announce(ctx, "set_main", id, None);
                }
                to_value(&r)
            }
            "config_schema" => {
                let p: ConfigSchemaParams = req.params_as()?;
                let c = self.calc()?;
                to_value(&calc::config_schema(&c, &p, None, self.pack.pack_hash()))
            }
            "config_get" => {
                let p: ConfigGetParams = req.params_as()?;
                let b = self.target(p.build.as_deref(), &req.params_as()?)?;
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
                    ErrorObject::not_found(msg.clone()).with_data(json!({ "diagnostic": pob2_data::Diagnostic::error("tree.unknown_node", "CAP-04", node.to_string(), msg) }))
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
                self.announce_ref(ctx, "set_fulldps", &b);
                to_value(&build::groups(&b.doc, b.identity(), Some(self.pack.pack_hash())))
            }
            "allocate" => {
                let p: AllocateParams = req.params_as()?;
                let b = self.mutate(p.build.as_deref(), false, |doc| sessions::allocate(doc, &self.pack, &p.ids, p.mode))?;
                self.announce_ref(ctx, "allocate", &b);
                to_value(&build::info_in(&b.doc, b.identity(), b.load_ms, &self.pack))
            }
            "deallocate" => {
                let p: DeallocateParams = req.params_as()?;
                let b = self.mutate(p.build.as_deref(), false, |doc| sessions::deallocate(doc, &self.pack, &p.ids))?;
                self.announce_ref(ctx, "deallocate", &b);
                to_value(&build::info_in(&b.doc, b.identity(), b.load_ms, &self.pack))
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
                let r = self.session_apply(&p)?;
                if let Some(id) = r.build_id.as_deref() {
                    self.announce(ctx, "session_apply", id, Some(&p.session));
                }
                to_value(&r)
            }
            "session_undo" | "session_redo" => {
                let p: SessionStepParams = req.params_as()?;
                let r = self.session_step(&p.session, req.method == "session_undo")?;
                if let Some(id) = r.build_id.as_deref() {
                    self.announce(ctx, &req.method, id, Some(&p.session));
                }
                to_value(&r)
            }
            "session_diff" => {
                let p: SessionDiffParams = req.params_as()?;
                to_value(&self.session_diff(&p)?)
            }
            "session_commit" => {
                let p: SessionCommitParams = req.params_as()?;
                let r = self.session_commit(&p.session)?;
                self.announce(ctx, "session_commit", &r.build_id, None);
                to_value(&r)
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
                st.sessions.map.retain(|_, s| s.build_id != p.build);
                if st.last == Some(key) {
                    st.last = st.builds.keys().next_back().copied();
                }
                to_value(&DropResult { schema: SCHEMA.to_owned(), dropped: p.build, diagnostics: Vec::new() })
            }
            "selftest" => {
                let _: EmptyParams = req.params_as()?;
                let checks = match &self.selftest_hook {
                    Some(hook) if !self.wasm_mode => hook(&self.pack, self.opts.pack_path.as_deref(), self.opts.pack_step.as_deref()),
                    _ => self.in_memory_selftest_checks(),
                };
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
            "whatif" => {
                let p: WhatifParams = req.params_as()?;
                to_value(&self.whatif(&p, &ctx.token)?)
            }
            "hover_delta" => {
                let p: HoverDeltaParams = req.params_as()?;
                to_value(&self.hover_delta(&p, &ctx.token)?)
            }
            "encyclopedia" => {
                let p: EncyclopediaParams = req.params_as()?;
                to_value(&encyclopedia(&p)?)
            }
            "combo" => {
                let p: ComboParams = req.params_as()?;
                to_value(&self.combo(&p, &ctx.token)?)
            }
            "optimize" => {
                let p: OptimizeParams = req.params_as()?;
                to_value(&self.optimize(&p, &ctx.token)?)
            }
            "search" => {
                let p: SearchParams = req.params_as()?;
                to_value(&self.search(&p)?)
            }
            "nodepower" => {
                let p: NodePowerParams = req.params_as()?;
                to_value(&self.nodepower(&p, ctx, req_id(req).as_ref())?)
            }
            "heatmap" => {
                let p: HeatmapParams = req.params_as()?;
                to_value(&self.heatmap(&p, ctx, req_id(req).as_ref())?)
            }
            "upgrade" => {
                let p: UpgradeParams = req.params_as()?;
                to_value(&self.upgrade(&p, ctx, req_id(req).as_ref())?)
            }
            "weights" => {
                let p: crate::weights::WeightsParams = req.params_as()?;
                Ok(self.weights(&p, &ctx.token)?)
            }
            "rank_listings" => {
                let p: crate::listings::RankListingsParams = req.params_as()?;
                to_value(&self.rank_listings(&p, &ctx.token)?)
            }
            "audit_gear" => {
                let p: crate::audit::AuditGearParams = req.params_as()?;
                to_value(&self.audit_gear(&p, &ctx.token)?)
            }
            "sockets" => Ok(self.sockets(&req.params)?),
            "gem_table" => {
                let p: crate::gems::GemTableParams = req.params_as()?;
                Ok(self.gem_table(&p)?)
            }
            "rank_gems" => {
                let p: crate::gems::RankGemsParams = req.params_as()?;
                Ok(self.rank_gems(&p)?)
            }
            "trade_slot_impacts" => {
                let p: crate::weights::TradeSlotImpactsParams = req.params_as()?;
                Ok(self.trade_slot_impacts(&p, &ctx.token)?)
            }
            "trade_slot_affixes" => {
                let p: crate::weights::TradeSlotAffixesParams = req.params_as()?;
                Ok(self.trade_slot_affixes(&p, &ctx.token)?)
            }
            "fallback_trade_link" => {
                let v = &req.params;
                Ok(crate::weights::fallback_trade_link(
                    v.get("slot").and_then(Value::as_str).unwrap_or("Weapon 1"),
                    v.get("category").and_then(Value::as_str).unwrap_or("weapon"),
                    v.get("league").and_then(Value::as_str).unwrap_or("Conquerors of Wraeclast"),
                    v.get("mode").and_then(Value::as_str).unwrap_or("balanced"),
                    v.get("max_price").and_then(Value::as_f64),
                    v.get("currency").and_then(Value::as_str).unwrap_or("divine"),
                    v.get("flux").and_then(Value::as_bool).unwrap_or(true),
                    v.get("item_name").and_then(Value::as_str).unwrap_or("Item"),
                    v.get("error").and_then(Value::as_str).map(str::to_string),
                ))
            }
            "subscribe" => {
                if self.wasm_mode {
                    return Err(ErrorObject::unsupported("subscribe", Some("subscribe")));
                }
                let p: SubscribeParams = req.params_as()?;
                to_value(&self.subscribe(&p, ctx)?)
            }
            "realism" => {
                let p: RealismParams = req.params_as()?;
                let b = self.target(
                    p.build.as_deref(),
                    &Target { session: p.session.clone(), revision: p.revision },
                )?;
                let c = self.calc()?;
                to_value(&calc::realism(&c, &self.pack, &b.doc, &p, b.identity())?)
            }
            "cancel" => {
                // Trips the token of a queued or running request of this connection; `ok: false`
                // when none is in flight (or without a connection).
                let p: CancelParams = req.params_as()?;
                let ok = match ctx.conn {
                    Some(conn) => self.hub.cancel(conn, &id_key(&to_value(&p.id)?)),
                    None => false,
                };
                to_value(&CancelResult { schema: SCHEMA.to_owned(), ok, diagnostics: Vec::new() })
            }
            "shutdown" => Ok(json!({ "schema": SCHEMA, "bye": true, "diagnostics": [] })),
            m => match method_feature(m) {
                Some(f) => Err(ErrorObject::unsupported(m, Some(f))),
                None if LATER_METHODS.contains(&m) => Err(ErrorObject::unsupported(m, None)),
                None => Err(ErrorObject::no_method(m)),
            },
        }
    }

    /// `capabilities` for `transport`: Phase 0, 1, 2 and 5 methods, every Phase 6 method
    /// (`whatif`, `hover_delta`, `nodepower`, `heatmap`, `upgrade`, `search`, `subscribe`), the
    /// Phase 5 features plus `hover_delta`, `heatmap`, `nodepower`, `upgrade` and `subscribe`, and
    /// `shutdown`.
    pub fn capabilities(&self, transport: &str) -> CapabilitiesResult {
        let t = if self.wasm_mode { "wasm" } else { transport };
        let mut caps = CapabilitiesResult::phase2(&self.pack, t);
        let p6_features: &[&str] = if self.wasm_mode { &WASM_PHASE6_FEATURES } else { &SERVED_PHASE6_FEATURES };
        let p6_methods: &[&str] = if self.wasm_mode { &WASM_PHASE6_METHODS } else { &SERVED_PHASE6_METHODS };
        let extra: &[&str] = if self.wasm_mode { &[] } else { &EXTRA_METHODS };
        for f in PHASE5_FEATURES.iter().chain(p6_features.iter()).chain(PHASE10_FEATURES.iter()) {
            if !caps.features.iter().any(|x| x == f) {
                caps.features.push((*f).to_owned());
            }
        }
        for m in PHASE5_METHODS
            .iter()
            .chain(p6_methods.iter())
            .chain(PHASE9_METHODS.iter())
            .chain(REALISM_METHODS.iter())
            .chain(PHASE10_METHODS.iter())
            .chain(extra.iter())
        {
            if !caps.methods.iter().any(|x| x == m) {
                caps.methods.push((*m).to_owned());
            }
        }
        caps.export_formats = Some(vec!["xml".to_owned(), "code".to_owned(), "build".to_owned()]);
        caps.load_formats = Some(vec!["xml".to_owned(), "code".to_owned(), "json".to_owned(), "build".to_owned()]);
        caps
    }

    /// Pure in-memory `selftest` checks (pack hash verification + micro-XML import; no filesystem).
    fn in_memory_selftest_checks(&self) -> Vec<SelftestCheck> {
        let mut checks = Vec::new();
        checks.push(match self.pack.verify() {
            Ok(()) => SelftestCheck::new("pack: hash verified", true, Some(json!({ "pack_hash": self.pack.pack_hash(), "tree_versions": self.pack.header().tree_versions }))),
            Err(e) => SelftestCheck::new("pack: hash verified", false, Some(json!({ "error": format!("{}: {}", e.code, e.message) }))),
        });
        checks.push(match pob2_model::import(MICRO_XML, Some(&self.pack), &Default::default()) {
            Ok(doc) => SelftestCheck::new("import: micro XML", true, Some(json!({ "level": doc.character.level, "groups": doc.groups().len() }))),
            Err(e) => SelftestCheck::new("import: micro XML", false, Some(json!({ "error": e.message }))),
        });
        checks
    }

    /// The build or edit-session revision a read method targets: `session` (+ `revision`,
    /// default the current one) reads that revision; otherwise the committed `build`.
    pub(crate) fn target(&self, build: Option<&str>, t: &Target) -> Result<BuildRef, ErrorObject> {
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
        let load_ms = st.key_of(&s.build_id).and_then(|k| st.builds.get(&k)).map(|b| b.load_ms).unwrap_or(0.0);
        Ok(rev_ref(&s.build_id, sid, r, load_ms))
    }

    /// Publish a new Snapshot of `build` whose BuildDoc is the committed one changed by `f`
    /// (CAP-11 §7.3: serialized under the state write lock; in-flight reads keep their
    /// Snapshot). `keep_tree` shares the EffectiveTree when `f` cannot change the allocation.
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
        Ok(BuildRef { identity: Identity::build(b.id.clone(), b.snapshot_id.clone()), doc: Arc::clone(&b.doc), load_ms: b.load_ms, tree: Arc::clone(&b.tree), snaps: Arc::clone(&b.snaps) })
    }

    /// [`Engine::announce`] of a mutated committed build.
    fn announce_ref(&self, ctx: &CallCtx, cause: &str, b: &BuildRef) {
        if let Some(id) = b.identity.build_id.as_deref() {
            self.announce(ctx, cause, id, None);
        }
    }

    /// `breakdown` / `breakdown_tree` of `stat` on `b` with the query's main group, weapon set,
    /// preset and config (never committed).
    fn breakdown(&self, b: &BuildRef, p: &BreakdownParams, x: &BreakdownExtra, tree: bool) -> Result<Value, ErrorObject> {
        if p.stat.trim().is_empty() {
            return Err(ErrorObject::bad_args("breakdown needs stat"));
        }
        if let Some(a) = p.actor.as_deref().filter(|a| !matches!(*a, "player" | "minion" | "il")) {
            return Err(ErrorObject::bad_args(format!("actor must be player, minion, or il, got {a:?}")));
        }
        if let Some(ws) = x.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("breakdown: weapon_set must be 1 or 2, got {ws}")));
        }
        let sp = SummaryParams { main: x.main.clone(), preset: p.preset.clone(), config: p.config.clone(), weapon_set: x.weapon_set, ..Default::default() };
        let overrides = calc::summary_overrides(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let c = self.calc()?;
        let opts = Phase2Options { build: BuildOptions { weapon_set: x.weapon_set, overrides, ..Default::default() }, main_socket_group: Some(main), main_active_skill: None };
        let e = c.evaluate_breakdown(&self.pack, &b.doc, &opts, p.stat.trim(), p.actor.as_deref())?;
        match tree {
            true => to_value(&calc::breakdown_tree_result(&e, b.identity(), self.pack.pack_hash())?),
            false => to_value(&calc::breakdown_result(&e, b.identity(), self.pack.pack_hash())?),
        }
    }

    /// `export` of `b` as PoB2 XML, a share code, or a GGG Build Planner `.build` JSON.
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

    /// [`sessions::DELTA_STATS`] of a session revision (saved config, the revision's own main
    /// group), computed once per revision.
    fn rev_stats(&self, build_id: &str, sid: &str, r: &SessionRev) -> Result<BTreeMap<String, Option<f64>>, ErrorObject> {
        if let Some(s) = r.stats.get() {
            return Ok(s.clone());
        }
        let p = SummaryParams { fields: Some(sessions::DELTA_STATS.iter().map(|s| (*s).to_owned()).collect()), ..Default::default() };
        let s = self.summary(&rev_ref(build_id, sid, r, 0.0), &p)?;
        let stats: BTreeMap<String, Option<f64>> = sessions::DELTA_STATS.iter().map(|k| ((*k).to_owned(), s.player.get(*k).copied().flatten())).collect();
        Ok(r.stats.get_or_init(|| stats).clone())
    }

    /// The innate item-skill notices (CAP-06 §8) of a `replace_item` session edit: the group bound
    /// to the swapped item's granted skill re-bound (supports kept, ineligible ones reported) or
    /// disabled. Empty when the calc rules are unavailable (`summary_delta` reports that).
    fn innate_swap_diagnostics(&self, before: &BuildDoc, after: &BuildDoc) -> Vec<pob2_data::Diagnostic> {
        let Ok(c) = self.calc() else { return Vec::new() };
        let eval = |d: &BuildDoc| c.evaluate_phase2(&self.pack, d, &Phase2Options::default()).map(|e| e.diagnostics);
        match (eval(before), eval(after)) {
            (Ok(b), Ok(a)) => pob2_calc::overlay::innate_swap_diagnostics(&b, &a),
            _ => Vec::new(),
        }
    }

    /// `session_open`: a new edit session whose revision 0 is `build`'s committed Snapshot.
    pub fn session_open(&self, build: Option<&str>) -> Result<SessionOpenResult, ErrorObject> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let key = st.key(build)?;
        let b = st.builds.get(&key).ok_or_else(ErrorObject::no_build)?;
        let (build_id, snapshot_id) = (b.id.clone(), b.snapshot_id.clone());
        let mut base = SessionRev::new(0, snapshot_id.clone(), Arc::clone(&b.doc), Vec::new(), Arc::clone(&b.tree));
        base.snaps = Arc::clone(&b.snaps);
        let session = st.sessions.open(build_id.clone(), base);
        Ok(SessionOpenResult { schema: SCHEMA.to_owned(), pack_hash: Some(self.pack.pack_hash().to_owned()), session, revision: 0, snapshot_id, build_id: Some(build_id), diagnostics: Vec::new() })
    }

    /// `session_apply`: apply `edits` to a clone of the current revision (`conflict` unless
    /// `base_revision` is current), append the result as the next revision (discarding the redo
    /// tail; evicting past the history limit) and report the default-stat `summary_delta`.
    pub fn session_apply(&self, p: &SessionApplyParams) -> Result<SessionApplyResult, ErrorObject> {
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
                diagnostics.push(pob2_data::Diagnostic::warning("cli.rules_unavailable", "CAP-11", "summary_delta", format!("summary_delta unavailable: {}", e.message)));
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

    /// `session_undo` (`back`) / `session_redo`: move the revision pointer (`not_found` at either
    /// end; `session.history_evicted` when undo reaches evicted history).
    pub fn session_step(&self, session: &str, back: bool) -> Result<SessionRevisionResult, ErrorObject> {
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

    /// `session_diff(from, to)`: the edits between the revisions in application order, the
    /// BuildDoc paths they change and the default-stat deltas.
    pub fn session_diff(&self, p: &SessionDiffParams) -> Result<SessionDiffResult, ErrorObject> {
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

    /// `session_commit`: atomically publish the session's current revision as its build's
    /// committed BuildDoc under a new `snapshot_id` (`not_found` when the build was dropped).
    pub fn session_commit(&self, session: &str) -> Result<SessionCommitResult, ErrorObject> {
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

    /// `sockets`: rank Jewel Sockets on the active passive tree by Notable / Small Passive density
    /// inside a chosen jewel radius (`Small`, `Medium`, `Large`, `Very Large`, etc.) together with
    /// exact shortest-path hop distance from the build's current allocation.
    pub fn sockets(&self, params: &Value) -> Result<Value, ErrorObject> {
        let build = params.get("build").and_then(Value::as_str);
        let target = Target {
            session: params.get("session").and_then(Value::as_str).map(str::to_owned),
            revision: params.get("revision").and_then(Value::as_u64),
        };
        let b = self.target(build, &target)?;
        let t = self.effective_tree(&b)?;
        let g = &t.ctx.graph;

        let req_radius = params.get("radius").and_then(Value::as_str).unwrap_or("Small").trim();
        let norm_req = req_radius.to_ascii_lowercase().replace(['-', '_'], " ");
        let r_idx = g
            .radii
            .iter()
            .position(|r| r.label.to_ascii_lowercase() == norm_req)
            .ok_or_else(|| {
                let avail: Vec<&str> = g.radii.iter().map(|r| r.label.as_str()).collect();
                ErrorObject::bad_args(format!("unknown radius {req_radius:?}; expected one of: {}", avail.join(", ")))
            })?;
        let rad = &g.radii[r_idx];
        let max_hops = params.get("max_hops").and_then(Value::as_u64).map(|v| v as u32);
        let limit = params.get("limit").and_then(Value::as_u64).map(|v| v as usize);

        struct Row {
            hash: u32,
            allocated: bool,
            hops: Option<u32>,
            path: Vec<u32>,
            notables_total: usize,
            notables_allocated: usize,
            smalls_total: usize,
            smalls_allocated: usize,
            notables: Vec<Value>,
        }

        let mut rows: Vec<Row> = Vec::new();
        for &s_idx in &g.sockets {
            if !g.has_radius(s_idx) {
                continue;
            }
            let allocated = t.is_allocated(s_idx);
            let dist = t.paths.dist[s_idx as usize];
            let hops = if allocated {
                Some(0)
            } else if dist == pob2_tree::UNREACHABLE {
                None
            } else {
                Some(u32::from(dist))
            };
            if let Some(mh) = max_hops {
                if hops.is_none_or(|h| h > mh) {
                    continue;
                }
            }
            let path = if allocated {
                Vec::new()
            } else {
                t.paths
                    .path_to(g, s_idx, 0)
                    .map(|p| p.nodes.into_iter().map(|ni| g.hash(ni)).collect())
                    .unwrap_or_default()
            };
            let mut notables_total = 0usize;
            let mut notables_allocated = 0usize;
            let mut smalls_total = 0usize;
            let mut smalls_allocated = 0usize;
            let mut notables: Vec<Value> = Vec::new();
            for &ni in g.in_radius(s_idx, r_idx) {
                let n = g.node(ni);
                let is_alloc = t.is_allocated(ni);
                match n.ntype {
                    pob2_tree::NodeType::Notable => {
                        notables_total += 1;
                        if is_alloc {
                            notables_allocated += 1;
                        }
                        notables.push(json!({
                            "id": g.hash(ni),
                            "name": n.name,
                            "allocated": is_alloc,
                        }));
                    }
                    pob2_tree::NodeType::Normal => {
                        smalls_total += 1;
                        if is_alloc {
                            smalls_allocated += 1;
                        }
                    }
                    _ => {}
                }
            }
            rows.push(Row {
                hash: g.hash(s_idx),
                allocated,
                hops,
                path,
                notables_total,
                notables_allocated,
                smalls_total,
                smalls_allocated,
                notables,
            });
        }

        rows.sort_by(|a, b| {
            b.notables_total
                .cmp(&a.notables_total)
                .then_with(|| b.notables_allocated.cmp(&a.notables_allocated))
                .then_with(|| a.hops.unwrap_or(u32::MAX).cmp(&b.hops.unwrap_or(u32::MAX)))
                .then_with(|| a.hash.cmp(&b.hash))
        });
        if let Some(lim) = limit {
            rows.truncate(lim);
        }

        let json_rows: Vec<Value> = rows
            .into_iter()
            .enumerate()
            .map(|(i, r)| {
                json!({
                    "rank": i + 1,
                    "id": r.hash,
                    "allocated": r.allocated,
                    "hops": r.hops,
                    "path": r.path,
                    "notables_total": r.notables_total,
                    "notables_allocated": r.notables_allocated,
                    "smalls_total": r.smalls_total,
                    "smalls_allocated": r.smalls_allocated,
                    "notables": r.notables,
                })
            })
            .collect();

        Ok(json!({
            "schema": SCHEMA,
            "pack_hash": self.pack.pack_hash(),
            "treeVersion": g.version,
            "radius": rad.label,
            "radius_outer": rad.outer,
            "count": json_rows.len(),
            "sockets": json_rows,
            "diagnostics": [],
        }))
    }

    /// A snapshot of one build (cheap clone of the shared parts); the state lock is released.
    pub(crate) fn build_ref(&self, build: Option<&str>) -> Result<BuildRef, ErrorObject> {
        self.with_build(build, |b| {
            Ok(BuildRef {
                identity: self.identity(b),
                doc: Arc::clone(&b.doc),
                load_ms: b.load_ms,
                tree: Arc::clone(&b.tree),
                snaps: Arc::clone(&b.snaps),
            })
        })
    }

    /// The build's EffectiveTree (its own weapon set), built once per snapshot.
    pub(crate) fn effective_tree(&self, b: &BuildRef) -> Result<Arc<EffectiveTree>, ErrorObject> {
        if let Some(t) = b.tree.get() {
            return Ok(Arc::clone(t));
        }
        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let t = Arc::new(EffectiveTree::from_doc(&td.ctx, &self.pack, &c.parser, &b.doc));
        Ok(Arc::clone(b.tree.get_or_init(|| t)))
    }

    /// `tree_layout` of a version (cached; `not_found` + `tree.unknown_version` when absent).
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
    fn inspect(&self, b: &BuildRef) -> InspectResult {
        let mut r = build::inspect(&b.doc, b.identity(), Some(self.pack.pack_hash()));
        match self.calc().and_then(|c| c.evaluate(&self.pack, &b.doc, &BuildOptions::default()).map(|e| calc::items_of(&c, &b.doc, &e))) {
            Ok(details) => calc::enrich_inspect(&mut r, &details),
            Err(e) => r.diagnostics.push(pob2_data::Diagnostic::warning("cli.rules_unavailable", "CAP-11", "inspect", format!("item lines and computed values unavailable: {}", e.message))),
        }
        r
    }

    /// CAP-11 §6.4 `summary` of a build with per-query overrides (never committed).
    pub fn summary_of(&self, build: Option<&str>, p: &SummaryParams) -> Result<SummaryResult, ErrorObject> {
        let b = self.build_ref(build)?;
        self.summary(&b, p)
    }

    /// The Phase 2 summary of one query: `main` picks the socket group (index or gem / label
    /// substring), `preset` / `config` override the config, `weapon_set` the active set,
    /// `fulldps` (or the build's own Full DPS flags) selects the Full DPS groups; the build
    /// itself is never changed (CAP-10 §6.7).
    fn summary(&self, b: &BuildRef, p: &SummaryParams) -> Result<SummaryResult, ErrorObject> {
        if let Some(ws) = p.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("summary: weapon_set must be 1 or 2, got {ws}")));
        }
        let overrides = calc::summary_overrides(p)?;
        let main = calc::summary_main(&b.doc, p)?;
        let selection = calc::summary_fulldps(&b.doc, p)?;
        let c = self.calc()?;
        let bopts = BuildOptions { weapon_set: p.weapon_set, overrides, ..Default::default() };
        let e1 = c.evaluate(&self.pack, &b.doc, &bopts)?;
        let full = match selection {
            Some(selection) => {
                let threads = if self.wasm_mode || cfg!(target_arch = "wasm32") {
                    1
                } else {
                    (self.opts.workers.max(1) as usize).min(MAX_FULL_DPS_THREADS)
                };
                Some(c.evaluate_full_dps(&self.pack, &b.doc, &FullDpsOptions { build: bopts.clone(), selection, threads })?)
            }
            None => None,
        };
        let e2 = c.evaluate_phase2(&self.pack, &b.doc, &Phase2Options { build: bopts.clone(), main_socket_group: Some(main), main_active_skill: None })?;
        let items = calc::items_of(&c, &b.doc, &e1);
        let info = build::info_in(&b.doc, b.identity(), b.load_ms, &self.pack);
        let mut bref = BuildSummaryRef::from(&info);
        if main != bref.main_socket_group {
            bref.main_socket_group = main;
            bref.main_skill = b.doc.groups().get(main as usize - 1).and_then(|g| g.gems.first()).map(|g| g.name_spec.clone());
        }
        let main_dps = e2.output("CombinedDPS").or_else(|| e2.output("TotalDPS")).filter(|v| v.is_finite()).unwrap_or(0.0)
            + e2.minion.as_ref().and_then(|m| m.get("CombinedDPS").or_else(|| m.get("TotalDPS"))).filter(|v| v.is_finite()).unwrap_or(0.0);
        let all_dealers = if main_dps <= 0.0 && full.as_ref().is_none_or(|f| f.skills.iter().all(|s| s.dps <= 0.0)) {
            let threads = if self.wasm_mode || cfg!(target_arch = "wasm32") {
                1
            } else {
                (self.opts.workers.max(1) as usize).min(MAX_FULL_DPS_THREADS)
            };
            c.evaluate_full_dps(&self.pack, &b.doc, &FullDpsOptions { build: bopts, selection: FullDpsSelection::All, threads }).ok()
        } else {
            None
        };
        let checks = calc::build_summary_checks(&b.doc, &e1, &e2, &items, bref.main_socket_group, bref.main_skill.as_deref(), full.as_ref(), all_dealers.as_ref());
        let mut res = calc::summary(&e1, &e2, &items, bref, b.identity(), self.pack.pack_hash(), p, full.as_ref());
        res.checks = Some(checks);
        Ok(res)
    }

    /// `set_main`: make `group` the main socket group of the build, publishing a new Snapshot
    /// (CAP-11 §7.3: serialized under the state write lock; in-flight reads keep their Snapshot).
    pub fn set_main(&self, build: Option<&str>, group: &GroupRef) -> Result<SetMainResult, ErrorObject> {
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

    fn identity(&self, b: &Build) -> Identity {
        Identity::build(b.id.clone(), b.snapshot_id.clone())
    }

    fn with_build<T>(&self, build: Option<&str>, f: impl FnOnce(&Build) -> Result<T, ErrorObject>) -> Result<T, ErrorObject> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let b = match build {
            Some(id) => st.key_of(id).and_then(|k| st.builds.get(&k)).ok_or_else(|| ErrorObject::not_found(format!("no build {id}")))?,
            None => st.last.and_then(|k| st.builds.get(&k)).ok_or_else(ErrorObject::no_build)?,
        };
        f(b)
    }

    /// Register an already-imported [`BuildDoc`] as the newest build (zero-IO, C1-safe).
    pub fn load_doc(&self, doc: BuildDoc, name: Option<String>, load_ms: f64) -> InfoResult {
        let name = name.filter(|n| !n.is_empty()).or_else(|| doc.character.name.clone());
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.next_build += 1;
        st.next_snap += 1;
        let key = st.next_build;
        let b = Build { id: format!("b{key}"), snapshot_id: format!("s{}", st.next_snap), name: name.clone(), doc: Arc::new(doc), load_ms, tree: Arc::new(OnceLock::new()), snaps: Arc::default() };
        let mut info = build::info_in(&b.doc, self.identity(&b), load_ms, &self.pack);
        if name.is_some() {
            info.name = name;
        }
        st.builds.insert(key, b);
        st.last = Some(key);
        info
    }

    /// Import `text` (format sniffed per CAP-02), optionally attach `squire-gear/1` JSON via
    /// [`pob2_model::attach_squire_gear_json`], and register it as the newest build (zero-IO,
    /// C1-safe).
    pub fn load_with_squire_gear(
        &self,
        text: &str,
        name: Option<String>,
        squire_gear_json: Option<&str>,
    ) -> Result<InfoResult, ErrorObject> {
        let t0 = Timer::now();
        let mut doc = pob2_model::import(text, Some(&self.pack), &Default::default())
            .map_err(|e| ErrorObject::from_import(&e))?;
        if let Some(sg) = squire_gear_json {
            pob2_model::attach_squire_gear_json(&mut doc, sg)
                .map_err(|e| ErrorObject::from_import(&e))?;
            pob2_model::resolve::resolve(&mut doc, &self.pack);
        }
        let load_ms = if self.wasm_mode { 0.0 } else { t0.elapsed_ms() };
        Ok(self.load_doc(doc, name, load_ms))
    }

    /// Import `text` (format sniffed per CAP-02) and register it as the newest build.
    pub fn load(&self, text: &str, name: Option<String>) -> Result<InfoResult, ErrorObject> {
        self.load_with_squire_gear(text, name, None)
    }
}

/// A build snapshot taken out of the state lock for a read (CAP-11 §7.3).
pub(crate) struct BuildRef {
    pub(crate) identity: Identity,
    pub(crate) doc: Arc<BuildDoc>,
    pub(crate) load_ms: f64,
    pub(crate) tree: Arc<OnceLock<Arc<EffectiveTree>>>,
    /// CAP-09 base snapshots of this build Snapshot / session revision.
    pub(crate) snaps: Arc<SnapCache>,
}

impl BuildRef {
    pub(crate) fn identity(&self) -> Identity {
        self.identity.clone()
    }
}

/// The read view of a session revision (identity carries `session` / `revision`).
fn rev_ref(build_id: &str, sid: &str, r: &SessionRev, load_ms: f64) -> BuildRef {
    BuildRef {
        identity: Identity { build_id: Some(build_id.to_owned()), snapshot_id: Some(r.snapshot_id.clone()), session: Some(sid.to_owned()), revision: Some(r.revision) },
        doc: Arc::clone(&r.doc),
        load_ms,
        tree: Arc::clone(&r.tree),
        snaps: Arc::clone(&r.snaps),
    }
}

/// `{id, error}` response value.
pub fn error_value(jsonrpc: Option<String>, id: Option<RpcId>, error: ErrorObject) -> Value {
    serde_json::to_value(RpcError { jsonrpc, id, error }).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack");
        let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
        Engine::new(Arc::new(pack), EngineOptions::default())
    }

    /// Phase 9: the `encyclopedia` RPC is advertised, schema-validated, byte-identical to the
    /// shared SDK handler (which the WASM engine also calls), and answers in under 5 ms.
    #[test]
    fn encyclopedia_rpc_matches_the_sdk_handler() {
        let e = engine();
        let caps = e.call("capabilities", json!({})).unwrap();
        assert!(caps["methods"].as_array().unwrap().iter().any(|m| m == "encyclopedia"));
        let cases = [
            json!({ "query": "energy shield", "limit": 5 }),
            json!({ "topic": "Runic Ward" }),
            json!({ "check_trap": "Old 10% Impale" }),
            json!({ "check_trap": "Grim Feast gives ES remnants" }),
            json!({ "status": "poe1-only", "limit": 0 }),
        ];
        for params in &cases {
            let got = serde_json::to_string(&e.call("encyclopedia", params.clone()).unwrap()).unwrap();
            let p: EncyclopediaParams = serde_json::from_value(params.clone()).unwrap();
            assert_eq!(got, serde_json::to_value(encyclopedia(&p).unwrap()).unwrap().to_string(), "{params}");
        }
        for bad in [json!({ "querry": "x" }), json!({ "query": 3 }), json!({ "query": "a", "check_trap": "b" }), json!({})] {
            assert_eq!(e.call("encyclopedia", bad.clone()).unwrap_err().code, ErrorCode::BadArgs, "{bad}");
        }
        assert_eq!(e.call("encyclopedia", json!({ "topic": "nope-nothing" })).unwrap_err().code, ErrorCode::NotFound);
        // Over the wire too (framing + envelope).
        let line = r#"{"id":7,"method":"encyclopedia","params":{"check_trap":"Chaos bypasses ES"}}"#;
        let out = e.handle_text(line, "stdio").expect("response");
        let v = out.response;
        assert_eq!((v["id"].as_i64(), v["result"]["ok"].as_bool(), v["result"]["traps"][0]["id"].as_str()), (Some(7), Some(false), Some("chaos-vs-es")));

        let started = std::time::Instant::now();
        let n = 200u32;
        for i in 0..n {
            e.call("encyclopedia", cases[i as usize % cases.len()].clone()).unwrap();
        }
        let per = started.elapsed() / n;
        println!("encyclopedia RPC: {per:?} per call");
        // Wall-clock limits flake on a busy machine: enforced only with POB2_PERF=1.
        let enforce = std::env::var_os("POB2_PERF").is_some_and(|v| v == "1");
        assert!(!enforce || per.as_micros() < 5000, "encyclopedia RPC took {per:?} per call");
    }

    #[test]
    fn in_process_call_uses_the_transport_dispatch() {
        let e = engine();
        let caps = e.call("capabilities", json!({})).unwrap();
        assert_eq!(caps["transport"], "in-process");
        assert!(caps["methods"].as_array().unwrap().iter().any(|m| m == "shutdown"));
        assert_eq!(e.call("ping", Value::Null).unwrap()["pong"], true);
        assert_eq!(e.call("info", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert!(caps["features"].as_array().unwrap().iter().any(|f| f == "tree_layout"));
        for f in PHASE5_FEATURES {
            assert!(caps["features"].as_array().unwrap().iter().any(|x| x == f), "{f}");
        }
        assert_eq!(e.call("breakdown", json!({ "stat": "Life" })).unwrap_err().code, ErrorCode::NoBuild);
        assert_eq!(e.call("nodepower", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert_eq!(e.call("set_config", json!({})).unwrap_err().code, ErrorCode::Unsupported);
        for m in PHASE6_METHODS {
            assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "{m}");
        }
        for f in PHASE6_FEATURES {
            assert!(caps["features"].as_array().unwrap().iter().any(|x| x == f), "{f}");
        }
        assert_eq!(e.call("whatif", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert!(caps["methods"].as_array().unwrap().iter().any(|m| m == "whatif"));
        assert_eq!(e.call("cancel", json!({ "id": 1 })).unwrap()["ok"], false);
        assert_eq!(e.call("summary", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert_eq!(e.call("tree_state", json!({})).unwrap_err().code, ErrorCode::NoBuild);
        assert_eq!(e.call("tree_state", json!({ "mode": 3 })).unwrap_err().code, ErrorCode::BadArgs);
        let layout = e.call("tree_layout", json!({ "tree_version": "1_0" })).unwrap();
        assert_eq!(layout["nodes"].as_array().map(Vec::len), Some(5459));
        assert_eq!(e.call("tree_layout", json!({ "tree_version": "9_9" })).unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(e.call("frobnicate", json!({})).unwrap_err().code, ErrorCode::NoMethod);
        let info = e.call("load", json!({ "xml": MICRO_XML, "name": "micro" })).unwrap();
        assert_eq!((info["build_id"].as_str(), info["snapshot_id"].as_str(), info["name"].as_str()), (Some("b1"), Some("s1"), Some("micro")));
        assert_eq!(e.call("info", json!({})).unwrap()["build_id"], "b1");
        assert_eq!(e.call("info", json!({ "build": "b9" })).unwrap_err().code, ErrorCode::NotFound);
    }

    /// An engine with the repo's rule files (Phase 1-2 methods).
    fn calc_engine() -> Engine {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let p = root.join("packs/poe2-1_0.pack");
        let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
        let opts = EngineOptions { pack_path: Some(p.display().to_string()), ..EngineOptions::default() };
        Engine::new(Arc::new(pack), opts)
    }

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
        assert_eq!(ev["player"]["CombinedDPS"].as_f64(), Some(162.36835664335663));
        assert_eq!((ev["build"]["mainSocketGroup"].as_u64(), ev["snapshot_id"].as_str()), (Some(5), Some("s1")));
        assert_eq!(e.call("info", json!({})).unwrap()["mainSocketGroup"], 4);
        let ov = e.call("evaluate", json!({ "main": "Frost Bomb", "overrides": { "enemyIsBoss": "None" } })).unwrap();
        assert_eq!(ov["player"]["CombinedDPS"].as_f64(), Some(905.3828671328672));
        assert_eq!(ov["config"]["overrides"]["enemyIsBoss"], "None");
        assert_eq!(e.call("evaluate", json!({ "preset": "nope" })).unwrap_err().code, ErrorCode::BadArgs);
        // set_main: a mutation publishing a new snapshot.
        let sm = e.call("set_main", json!({ "group": "frost bomb" })).unwrap();
        assert_eq!((sm["mainSocketGroup"].as_u64(), sm["snapshot_id"].as_str(), sm["mainSkill"].as_str()), (Some(5), Some("s2"), Some("Frost Bomb")));
        assert_eq!(e.call("info", json!({})).unwrap()["mainSocketGroup"], 5);
        let s = e.call("summary", json!({})).unwrap();
        assert_eq!((s["player"]["TotalDPS"].as_f64(), s["player"]["CombinedDPS"].as_f64()), (Some(541.2278554778554), Some(541.2278554778554)));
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

    #[test]
    fn summary_fields_supports_all_dps_and_minion_total_dps_without_unknown_warning() {
        let e = calc_engine();
        let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/moonlaif.char.json")).unwrap();
        e.load(&text, None).unwrap();
        let s = e
            .call(
                "summary",
                json!({ "main": 5, "fields": ["AllDPS", "MinionTotalDPS", "CombinedDPS", "Life"] }),
            )
            .unwrap();
        assert!(s["player"]["AllDPS"].as_f64().is_some(), "AllDPS missing: {s}");
        assert!(s["player"]["MinionTotalDPS"].as_f64().is_some(), "MinionTotalDPS missing: {s}");
        let unknown = s["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "output.field_unknown");
        assert!(!unknown, "unexpected output.field_unknown diagnostic: {}", s["diagnostics"]);
    }

    #[test]
    fn load_with_squire_gear_attaches_squire_item_set() {
        let e = engine();
        let sg = r#"{
            "schema": "squire-gear/1",
            "slots": {
                "weapon": { "name": "Test Staff", "base": "Gothic Quarterstaff", "phys_min": 100, "phys_max": 200, "aps": 1.4, "crit_chance": 10.0 },
                "gloves": { "name": "Test Gloves", "base": "Plated Gauntlets", "str": 25, "melee_skill_levels": 2 }
            }
        }"#;
        let info = e.load_with_squire_gear(MICRO_XML, Some("squire_test".into()), Some(sg)).unwrap();
        assert_eq!(info.name.as_deref(), Some("squire_test"));
        let b = e.build_ref(None).unwrap();
        let set = b.doc.squire_item_set().expect("Squire ItemSet attached");
        assert!(set.slot("Weapon 1").is_some());
        assert!(set.slot("Gloves").is_some());
    }

    #[test]
    fn summary_checks_detects_zero_damage_padding_flags_and_unread_lines() {
        let e = calc_engine();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="75" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Strange Hood
Kamasan Tiara
Implicits: 0
+50 to maximum Energy Shield
Completely Fictional Unparsed Line For Test</Item>
    <ItemSet id="1">
      <Slot name="Helmet" itemId="1"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem enabled="true" nameSpec="War Banner" level="10" quality="0"/>
    </Skill>
    <Skill enabled="true" mainActiveSkill="1">
      <Gem enabled="true" nameSpec="Spark" level="15" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes=""/></Tree>
  <Config activeConfigSet="1"><ConfigSet id="1">
    <Input name="multiplierRage" number="25"/>
    <Input name="conditionKilledRecently" boolean="true"/>
    <Input name="usePowerCharges" boolean="true"/>
  </ConfigSet></Config>
</PathOfBuilding2>"#;
        e.load(xml, None).unwrap();
        let s = e.call("summary", json!({ "main": 1 })).unwrap();
        let checks = &s["checks"];
        assert!(checks["zero_damage"].is_object(), "War Banner main skill must trigger zero_damage: {checks}");
        let dealers = checks["zero_damage"]["dealers"].as_array().unwrap();
        assert!(dealers.iter().any(|d| d["group"] == 2 && d["dps"].as_f64().unwrap_or(0.0) > 0.0), "Spark group 2 must appear in zero_damage.dealers: {dealers:?}");
        let pflags = checks["padding_flags"].as_array().unwrap();
        assert!(pflags.iter().any(|f| f["var"] == "multiplierRage"), "multiplierRage must be flagged: {pflags:?}");
        assert!(pflags.iter().any(|f| f["var"] == "conditionKilledRecently"), "conditionKilledRecently must be flagged: {pflags:?}");
        assert!(pflags.iter().any(|f| f["var"] == "usePowerCharges"), "usePowerCharges must be flagged: {pflags:?}");
        let unread = checks["unread_lines"].as_array().unwrap();
        assert!(unread.iter().any(|u| u["line"].as_str().unwrap_or("").contains("Completely Fictional Unparsed Line")), "unread_lines must surface unparsed item line: {unread:?}");
    }

    #[test]
    fn komaki_ally_rage_regen_propagates_to_minions_and_squire_and_clears_padding_flag() {
        let e = calc_engine();
        let base_build = |with_komaki: bool, extra_cfg: &str| {
            let komaki_line = if with_komaki {
                "\nAllies in your Presence Regenerate 3 Rage per second if you have gained Rage Recently"
            } else {
                ""
            };
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Blood Sceptre
Rattling Sceptre
Implicits: 0{komaki_line}</Item>
    <Item id="2">Rarity: RARE
Test Staff
Sinister Quarterstaff
Physical Damage: 250-400
Critical Hit Chance: 13%
Attacks per Second: 1.30
Implicits: 0</Item>
    <ItemSet id="1"><Slot name="Weapon 1" itemId="1"/></ItemSet>
    <ItemSet id="2" title="Squire"><Slot name="Weapon 1" itemId="2"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" nameSpec="Summon Squire" level="20" quality="0"/>
      <Gem enabled="true" nameSpec="Whirling Assault" level="20" quality="0"/>
    </Skill>
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" nameSpec="Skeletal Warrior" level="20" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes=""/></Tree>
  <Config activeConfigSet="1"><ConfigSet id="1">{extra_cfg}</ConfigSet></Config>
</PathOfBuilding2>"#
            )
        };

        // 1. Without GainedRageRecently, Komaki must NOT grant free Rage to Squire or minions.
        e.load(&base_build(false, ""), None).unwrap();
        let squire_base = e.call("summary", json!({ "main": 1 })).unwrap()["minion"]["CombinedDPS"].as_f64().unwrap();
        assert!(squire_base > 0.0);

        e.load(&base_build(true, ""), None).unwrap();
        let squire_komaki_idle = e.call("summary", json!({ "main": 1 })).unwrap()["minion"]["CombinedDPS"].as_f64().unwrap();
        assert!(
            (squire_komaki_idle - squire_base).abs() < 1e-6,
            "Komaki without GainedRageRecently must not grant Squire Rage: base={squire_base} idle={squire_komaki_idle}"
        );

        // 2. With GainedRageRecently active (explicit config OR player RageRegen), Komaki grants
        //    Squire full 30% MORE Rage damage.
        e.load(&base_build(true, r#"<Input name="conditionGainedRageRecently" boolean="true"/>"#), None).unwrap();
        let squire_komaki_active = e.call("summary", json!({ "main": 1 })).unwrap()["minion"]["CombinedDPS"].as_f64().unwrap();
        let squire_ratio = squire_komaki_active / squire_base;
        assert!(
            (squire_ratio - 1.30).abs() < 0.02,
            "Komaki with GainedRageRecently must grant Squire 30% MORE Rage DPS: ratio={squire_ratio:.4}"
        );

        let player_regen_xml = base_build(true, "").replace(
            "Allies in your Presence Regenerate 3 Rage per second if you have gained Rage Recently",
            "Regenerate 2 Rage per second\nAllies in your Presence Regenerate 3 Rage per second if you have gained Rage Recently",
        );
        e.load(&player_regen_xml, None).unwrap();
        let squire_via_player_regen = e.call("summary", json!({ "main": 1 })).unwrap()["minion"]["CombinedDPS"].as_f64().unwrap();
        let squire_regen_ratio = squire_via_player_regen / squire_base;
        assert!(
            (squire_regen_ratio - 1.30).abs() < 0.02,
            "Player RageRegen must satisfy GainedRageRecently for Komaki Squire Rage: ratio={squire_regen_ratio:.4}"
        );

        // 3. Regular attack minion (Skeletal Warrior) receives RageRegen & 30% MORE Rage hit damage
        //    (>=1.30x post-armour Phys DPS) when active, and 0 Rage bonus when Komaki is absent.
        let m_cfg = r#"<Input name="conditionGainedRageRecently" boolean="true"/><Input name="multiplierMinionRage" number="30"/>"#;
        e.load(&base_build(false, m_cfg), None).unwrap();
        let warrior_no_komaki = e.call("summary", json!({ "main": 2 })).unwrap()["minion"]["CombinedDPS"].as_f64().unwrap();
        assert!(warrior_no_komaki > 0.0);

        e.load(&base_build(true, m_cfg), None).unwrap();
        let warrior_with_komaki = e.call("summary", json!({ "main": 2 })).unwrap()["minion"]["CombinedDPS"].as_f64().unwrap();
        let warrior_ratio = warrior_with_komaki / warrior_no_komaki;
        assert!(
            (1.29..=1.36).contains(&warrior_ratio),
            "Komaki with GainedRageRecently + multiplierMinionRage=30 must grant Skeletal Warrior 30% MORE Rage DPS (plus Phys armour penetration): ratio={warrior_ratio:.4}"
        );

        // 4. `calc.rs` padding check recognizes `AllyRageRegen` (does not flag `multiplierRage`).
        e.load(&base_build(true, r#"<Input name="multiplierRage" number="20"/>"#), None).unwrap();
        let s = e.call("summary", json!({ "main": 1 })).unwrap();
        let pflags = s["checks"]["padding_flags"].as_array().unwrap();
        assert!(
            !pflags.iter().any(|f| f["var"] == "multiplierRage"),
            "Komaki AllyRageRegen must satisfy multiplierRage source check: {pflags:?}"
        );
    }

    #[test]
    fn rank_listings_ranks_builds_pareto_frontier_and_detects_better_but_break() {
        let e = calc_engine();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Starter Helm
Kamasan Tiara
Sockets: S
Rune: Iron Rune
Implicits: 0
+40 to maximum Energy Shield
+45% to Fire Resistance
+45% to Cold Resistance
+45% to Lightning Resistance</Item>
    <Item id="2">Rarity: RARE
Res Chest
Hexer's Robe
Implicits: 0
+200 to all Attributes
+100% to Fire Resistance
+100% to Cold Resistance
+100% to Lightning Resistance</Item>
    <ItemSet id="1">
      <Slot name="Helmet" itemId="1"/>
      <Slot name="Body Armour" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem enabled="true" nameSpec="Spark" level="15" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>"#;
        e.load(xml, None).unwrap();
        let listings = r#"Item Class: Helmets
Rarity: Rare
Cheap Upgrade
Kamasan Tiara
--------
Sockets: S
--------
Item Level: 80
--------
+10% to Fire Resistance (rune)
Bonded: +10 to Spirit (rune)
--------
+90 to maximum Energy Shield
+45% to Fire Resistance
+45% to Cold Resistance
+45% to Lightning Resistance
+20% to Critical Damage Bonus
--------
Note: ~b/o 1 divine

Item Class: Helmets
Rarity: Rare
Dominated Expensive
Kamasan Tiara
--------
Sockets: S
--------
Item Level: 80
--------
+60 to maximum Energy Shield
+45% to Fire Resistance
+45% to Cold Resistance
+45% to Lightning Resistance
--------
Note: ~b/o 5 divine

Item Class: Helmets
Rarity: Rare
Best Clean
Kamasan Tiara
--------
Sockets: S
--------
Item Level: 82
--------
+120 to maximum Energy Shield
+45% to Fire Resistance
+45% to Cold Resistance
+45% to Lightning Resistance
+45% to Critical Damage Bonus
Some Unparsed Experimental Line
--------
Note: ~b/o 8 divine
"#;
        let res = e
            .call(
                "rank_listings",
                json!({
                    "text": listings,
                    "slot": "Helmet",
                    "stat": "TotalEHP"
                }),
            )
            .unwrap();
        assert_eq!(res["total_parsed"], 3);
        assert_eq!(res["evaluated"], 3);
        let ranked = res["ranked"].as_array().unwrap();
        assert_eq!(ranked[0]["name"], "Best Clean, Kamasan Tiara");
        assert!(ranked[0]["not_counted"].as_array().unwrap().iter().any(|v| v.as_str().unwrap_or("").contains("Some Unparsed Experimental Line")));
        assert_eq!(ranked[0]["applied_runes"], json!(["Iron Rune"]));
        // Pareto frontier for "divine": Cheap Upgrade (1d) -> Best Clean (8d); Dominated Expensive (5d) is excluded!
        let div_steps = res["price_steps"]["divine"].as_array().unwrap();
        assert_eq!(div_steps.len(), 2, "dominated 5d listing must be pruned from Pareto frontier: {div_steps:?}");
        assert_eq!(div_steps[0]["price"], 1.0);
        assert_eq!(div_steps[1]["price"], 8.0);
    }

    #[test]
    fn audit_gear_detects_dead_mods_unparsed_mods_and_sorts_weakest_first() {
        let e = calc_engine();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Strong Wand
Withered Wand
Implicits: 0
+3 to Level of all Lightning Spell Skills
80% increased Spell Damage
25% increased Cast Speed
+40% to Critical Damage Bonus</Item>
    <Item id="2">Rarity: RARE
Weak Ring
Iron Ring
Implicits: 0
Adds 1 to 2 Physical Damage to Attacks
+10 to Accuracy Rating
Fictional Unparsed Ring Mechanic</Item>
    <ItemSet id="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Ring 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem enabled="true" nameSpec="Spark" level="15" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>"#;
        e.load(xml, None).unwrap();
        let res = e.call("audit_gear", json!({})).unwrap();
        assert_eq!(res["slots_audited"], 2);
        let slots = res["slots"].as_array().unwrap();
        // Weakest-first: Ring 1 (dead attack mods on a spell build) must rank weaker than Strong Wand!
        assert_eq!(slots[0]["slot"], "Ring 1", "weakest slot must come first: {slots:?}");
        assert!(
            slots[0]["dead_mods"].as_array().unwrap().len() >= 2,
            "Attack damage & Accuracy on a Spark spell build must be detected as dead_mods: {}",
            slots[0]
        );
        assert!(
            slots[0]["unparsed_mods"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().unwrap_or("").contains("Fictional Unparsed Ring Mechanic")),
            "Unparsed line must be reported in unparsed_mods, not dead_mods: {}",
            slots[0]
        );
        assert!(
            slots[0]["score"].as_f64().unwrap() < slots[1]["score"].as_f64().unwrap(),
            "Weak Ring score must be strictly lower than Strong Wand score"
        );
    }
}
