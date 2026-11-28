//! The RPC dispatcher shared by every transport (stdio, Unix socket, loopback HTTP/WebSocket) and
//! by in-process callers such as `pob2-parity` (CAP-11 §7). One [`Engine`] holds the Data Pack
//! and the loaded builds; listeners in the same process share it.

use pob2_data::Pack;
use pob2_model::BuildDoc;
use pob2_sdk::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

/// Methods the Phase 0 server answers in addition to [`PHASE0_METHODS`] (v0 `shutdown`).
pub const EXTRA_METHODS: [&str; 1] = ["shutdown"];

/// Known later-phase methods without a gating feature: calling them is `unsupported`, not
/// `no_method` (CAP-11 §7.2).
pub const LATER_METHODS: [&str; 16] = [
    "summary",
    "set_main",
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
    "config_schema",
    "config_get",
    "evaluate",
    "upgrade",
];

struct Build {
    id: String,
    snapshot_id: String,
    name: Option<String>,
    doc: Arc<BuildDoc>,
    load_ms: f64,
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
}

impl Default for EngineOptions {
    // @spec CAP-11#7.1
    fn default() -> EngineOptions {
        EngineOptions { pack_path: None, pack_step: None, started: Instant::now(), workers: 1 }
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
        let boot_ms = ms_since(opts.started);
        Engine { pack, opts, boot_ms, state: RwLock::new(State::default()), shutdown: (Mutex::new(false), Condvar::new()) }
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
                    to_value(&build::info(&b.doc, self.identity(b), b.load_ms, Some(self.pack.pack_hash())))
                })
            }
            "inspect" => {
                let p: BuildParams = req.params_as()?;
                self.with_build(p.build.as_deref(), |b| to_value(&build::inspect(&b.doc, self.identity(b), Some(self.pack.pack_hash()))))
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

    /// `capabilities` for `transport`: Phase 0 methods plus `shutdown`.
    // @spec CAP-11#5.2
    pub fn capabilities(&self, transport: &str) -> CapabilitiesResult {
        let mut caps = CapabilitiesResult::for_pack(&self.pack, transport);
        caps.methods.extend(EXTRA_METHODS.iter().map(|m| (*m).to_owned()));
        caps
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
        let b = Build { id: format!("b{key}"), snapshot_id: format!("s{}", st.next_snap), name: name.clone(), doc: Arc::new(doc), load_ms };
        let mut info = build::info(&b.doc, self.identity(&b), load_ms, Some(self.pack.pack_hash()));
        if name.is_some() {
            info.name = name;
        }
        st.builds.insert(key, b);
        st.last = Some(key);
        Ok(info)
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
        let gated = e.call("tree_layout", json!({})).unwrap_err();
        assert_eq!((gated.code, gated.data.unwrap()["feature"].clone()), (ErrorCode::Unsupported, json!("tree_layout")));
        assert_eq!(e.call("summary", json!({})).unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(e.call("frobnicate", json!({})).unwrap_err().code, ErrorCode::NoMethod);
        let info = e.call("load", json!({ "xml": crate::selftest::MICRO_XML, "name": "micro" })).unwrap();
        assert_eq!((info["build_id"].as_str(), info["snapshot_id"].as_str(), info["name"].as_str()), (Some("b1"), Some("s1"), Some("micro")));
        assert_eq!(e.call("info", json!({})).unwrap()["build_id"], "b1");
        assert_eq!(e.call("info", json!({ "build": "b9" })).unwrap_err().code, ErrorCode::NotFound);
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
