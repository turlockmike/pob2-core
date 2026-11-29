//! Version tags, feature and method tables, RPC envelopes and the error taxonomy
//! (CAP-11 §5.2, §7.1, §9). Mirrors `sdk/ts/src/index.js`.

use pob2_data::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Wire schema major of every result (`result.schema`).
pub const SCHEMA: &str = "pob2/1";
/// RPC protocol major (`capabilities.protocol`).
pub const PROTOCOL: &str = "pob2-rpc/1";
/// CAP-12 §12 parity report schema (`header.schema`).
pub const PARITY_SCHEMA: &str = "pob2-parity/1";
/// Version of this crate (`capabilities.version`, `ping.version`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Optional features a server may advertise in `capabilities.features` (open set).
pub const KNOWN_FEATURES: [&str; 11] =
    ["breakdown", "tree_layout", "edit_session", "hover_delta", "heatmap", "nodepower", "upgrade", "subscribe", "export", "combo", "optimize"];

/// Method → feature that must be advertised before a client may call it.
pub const METHOD_FEATURES: [(&str, &str); 19] = [
    ("breakdown", "breakdown"),
    ("breakdown_tree", "breakdown"),
    ("tree_layout", "tree_layout"),
    ("tree_state", "tree_layout"),
    ("node_detail", "tree_layout"),
    ("hover_delta", "hover_delta"),
    ("heatmap", "heatmap"),
    ("nodepower", "nodepower"),
    ("upgrade", "upgrade"),
    ("subscribe", "subscribe"),
    ("export", "export"),
    ("session_open", "edit_session"),
    ("session_apply", "edit_session"),
    ("session_undo", "edit_session"),
    ("session_redo", "edit_session"),
    ("session_diff", "edit_session"),
    ("session_commit", "edit_session"),
    ("combo", "combo"),
    ("optimize", "optimize"),
];

/// Methods a Phase 0 server implements (`capabilities.methods`).
pub const PHASE0_METHODS: [&str; 12] =
    ["capabilities", "hello", "ping", "load", "info", "inspect", "groups", "builds", "drop", "selftest", "cancel", "schema"];

/// Methods a Phase 1 server adds (CAP-11 §5.3 UI primitives, §6.4 summary).
pub const PHASE1_METHODS: [&str; 4] = ["summary", "tree_layout", "tree_state", "node_detail"];

/// Methods a Phase 2 server adds (CAP-11 §7.2: main group, per-query evaluation, config). They
/// need no optional feature.
pub const PHASE2_METHODS: [&str; 4] = ["set_main", "evaluate", "config_schema", "config_get"];

/// Optional features a Phase 1 server advertises.
pub const PHASE1_FEATURES: [&str; 1] = ["tree_layout"];

/// Methods whose response publishes a new build Snapshot or session revision (CAP-11 §7.3).
pub const MUTATIONS: [&str; 11] = [
    "load",
    "set_main",
    "set_fulldps",
    "set_config",
    "allocate",
    "deallocate",
    "session_open",
    "session_apply",
    "session_undo",
    "session_redo",
    "session_commit",
];

/// Feature gating `method`, if any.
// @spec CAP-11#5.2
pub fn method_feature(method: &str) -> Option<&'static str> {
    METHOD_FEATURES.iter().find(|(m, _)| *m == method).map(|(_, f)| *f)
}

/// Parse `"name/MAJOR[.minor…]"` (e.g. `pob2/1`) into `(name, major)`; same grammar as the TS SDK.
// @spec CAP-11#5.2
pub fn parse_version_tag(tag: &str) -> Option<(&str, u64)> {
    let (name, ver) = tag.split_once('/')?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return None;
    }
    let mut parts = ver.split('.');
    let major = parts.next()?;
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if !digits(major) || !parts.all(digits) {
        return None;
    }
    Some((name, major.parse().ok()?))
}

/// True when `tag` and `want` name the same schema with the same major.
// @spec CAP-11#5.2
pub fn same_major(tag: &str, want: &str) -> bool {
    matches!((parse_version_tag(tag), parse_version_tag(want)), (Some(a), Some(b)) if a == b)
}

// ---------------------------------------------------------------------------
// Errors (CAP-11 §9)
// ---------------------------------------------------------------------------

/// Error code of a failed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Request line is not valid JSON.
    Parse,
    /// Missing/ill-typed params, unknown stat selector, request over limits.
    BadArgs,
    /// Unknown node, socket group, gem, item, build id, session or revision.
    NotFound,
    /// Method needs a loaded build.
    NoBuild,
    /// Unknown method name.
    NoMethod,
    /// Known method or feature not available in this binary or on this transport.
    Unsupported,
    /// Loopback token missing or wrong; `Origin` or `Host` rejected.
    Unauthorized,
    /// `session_apply` against a stale `base_revision`.
    Conflict,
    /// Client schema/protocol major not supported.
    Version,
    /// Input could not be imported; `data.diagnostics` carries the CAP-02 diagnostics.
    Import,
    /// Pack missing, schema/hash mismatch, or not discoverable.
    Pack,
    /// Request cancelled, coalesced or deadline hit; `data.partial` holds completed rows.
    Cancelled,
    /// Internal invariant violation; `data.trace_id` is stable.
    Engine,
    /// Unexpected failure outside the engine (I/O, serialization).
    Internal,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 14] = [
        ErrorCode::Parse,
        ErrorCode::BadArgs,
        ErrorCode::NotFound,
        ErrorCode::NoBuild,
        ErrorCode::NoMethod,
        ErrorCode::Unsupported,
        ErrorCode::Unauthorized,
        ErrorCode::Conflict,
        ErrorCode::Version,
        ErrorCode::Import,
        ErrorCode::Pack,
        ErrorCode::Cancelled,
        ErrorCode::Engine,
        ErrorCode::Internal,
    ];

    // @spec CAP-11#9
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Parse => "parse",
            ErrorCode::BadArgs => "bad_args",
            ErrorCode::NotFound => "not_found",
            ErrorCode::NoBuild => "no_build",
            ErrorCode::NoMethod => "no_method",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::Conflict => "conflict",
            ErrorCode::Version => "version",
            ErrorCode::Import => "import",
            ErrorCode::Pack => "pack",
            ErrorCode::Cancelled => "cancelled",
            ErrorCode::Engine => "engine",
            ErrorCode::Internal => "internal",
        }
    }

    // @spec CAP-11#9
    pub fn parse(s: &str) -> Option<ErrorCode> {
        ErrorCode::ALL.into_iter().find(|c| c.as_str() == s)
    }

    /// HTTP status on `POST /rpc`: errors travel in a 200 body except `unauthorized` (401).
    /// (403 for a rejected `Origin`/`Host` and 413 for oversized bodies are transport decisions.)
    // @spec CAP-11#9
    pub fn http_status(self) -> u16 {
        match self {
            ErrorCode::Unauthorized => 401,
            _ => 200,
        }
    }
}

impl fmt::Display for ErrorCode {
    // @spec CAP-11#9
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `{code, message, data?}`: the `error` member of a failed response and of the CLI's
/// structured error output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorObject {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl ErrorObject {
    // @spec CAP-11#9
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ErrorObject {
        ErrorObject { code, message: message.into(), data: None }
    }
    // @spec CAP-11#9
    pub fn with_data(mut self, data: serde_json::Value) -> ErrorObject {
        self.data = Some(data);
        self
    }
    // @spec CAP-11#9
    pub fn bad_args(message: impl Into<String>) -> ErrorObject {
        ErrorObject::new(ErrorCode::BadArgs, message)
    }
    // @spec CAP-11#9
    pub fn not_found(message: impl Into<String>) -> ErrorObject {
        ErrorObject::new(ErrorCode::NotFound, message)
    }
    /// v0 `need_build()`.
    // @spec CAP-11#9
    pub fn no_build() -> ErrorObject {
        ErrorObject::new(ErrorCode::NoBuild, "no build loaded")
    }
    // @spec CAP-11#9
    pub fn no_method(method: &str) -> ErrorObject {
        ErrorObject::new(ErrorCode::NoMethod, format!("unknown method {method}"))
            .with_data(serde_json::json!({ "method": method }))
    }
    /// A known method that needs `feature`, or a method this binary does not implement.
    // @spec CAP-11#9, CAP-11#5.2
    pub fn unsupported(method: &str, feature: Option<&str>) -> ErrorObject {
        match feature {
            Some(f) => ErrorObject::new(ErrorCode::Unsupported, format!("{method} needs feature \"{f}\", which this server does not advertise"))
                .with_data(serde_json::json!({ "method": method, "feature": f })),
            None => ErrorObject::new(ErrorCode::Unsupported, format!("{method} is not in capabilities.methods"))
                .with_data(serde_json::json!({ "method": method })),
        }
    }
    /// `engine` error carrying a stable `trace_id` (never a bare panic message).
    // @spec CAP-11#9
    pub fn engine(message: impl Into<String>, trace_id: impl Into<String>) -> ErrorObject {
        ErrorObject::new(ErrorCode::Engine, message).with_data(serde_json::json!({ "trace_id": trace_id.into() }))
    }
    /// `cancelled` with the rows completed before cancellation.
    // @spec CAP-11#9
    pub fn cancelled(message: impl Into<String>, partial: Vec<serde_json::Value>) -> ErrorObject {
        ErrorObject::new(ErrorCode::Cancelled, message).with_data(serde_json::json!({ "partial": partial }))
    }
    /// `import` error from a CAP-02 import failure: `data = {code, diagnostics}`.
    // @spec CAP-11#9, README#5.3
    pub fn from_import(e: &pob2_model::ImportError) -> ErrorObject {
        ErrorObject::new(ErrorCode::Import, e.message.clone())
            .with_data(serde_json::json!({ "code": e.code, "diagnostics": e.diagnostics }))
    }
    /// Diagnostics carried in `data.diagnostics` (import errors), if any.
    // @spec CAP-11#9, README#5.3
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.data
            .as_ref()
            .and_then(|d| d.get("diagnostics"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }
}

impl fmt::Display for ErrorObject {
    // @spec CAP-11#9
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ErrorObject {}

// ---------------------------------------------------------------------------
// RPC envelopes (CAP-11 §5.2, §7.1)
// ---------------------------------------------------------------------------

/// Request / response correlation id (the SDKs use integers; JSON-RPC 2.0 allows strings).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RpcId {
    Number(i64),
    String(String),
}

impl From<i64> for RpcId {
    // @spec CAP-11#5.2
    fn from(n: i64) -> RpcId {
        RpcId::Number(n)
    }
}

// @spec CAP-11#5.2
fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

/// `{"id", "method", "params"}`; an optional `"jsonrpc": "2.0"` is accepted and echoed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonrpc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<RpcId>,
    pub method: String,
    /// Method params object (`{}` when absent).
    #[serde(default = "empty_object")]
    pub params: serde_json::Value,
}

impl RpcRequest {
    // @spec CAP-11#5.2
    pub fn new(id: impl Into<RpcId>, method: impl Into<String>, params: serde_json::Value) -> RpcRequest {
        RpcRequest { jsonrpc: None, id: Some(id.into()), method: method.into(), params }
    }
    /// Typed params, or a `bad_args` error naming the method.
    // @spec CAP-11#5.2
    pub fn params_as<T: serde::de::DeserializeOwned>(&self) -> Result<T, ErrorObject> {
        let p = if self.params.is_null() { empty_object() } else { self.params.clone() };
        serde_json::from_value(p).map_err(|e| ErrorObject::bad_args(format!("{}: invalid params: {e}", self.method)))
    }
    /// Success response echoing this request's `id` and `jsonrpc`.
    // @spec CAP-11#5.2
    pub fn respond(&self, result: serde_json::Value, ms: f64) -> RpcResponse {
        RpcResponse { jsonrpc: self.jsonrpc.clone(), id: self.id.clone(), result, ms }
    }
    /// Error response echoing this request's `id` and `jsonrpc`.
    // @spec CAP-11#5.2
    pub fn fail(&self, error: ErrorObject) -> RpcError {
        RpcError { jsonrpc: self.jsonrpc.clone(), id: self.id.clone(), error }
    }
}

/// `{"id", "result", "ms"}`; `ms` is engine time (v0 semantics).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonrpc: Option<String>,
    pub id: Option<RpcId>,
    pub result: serde_json::Value,
    #[serde(default)]
    pub ms: f64,
}

/// `{"id", "error": {code, message, data?}}`; `id` is `null` when the request could not be parsed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcError {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonrpc: Option<String>,
    pub id: Option<RpcId>,
    pub error: ErrorObject,
}

/// Either response form (what a client reads back for one request).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RpcReply {
    Error(RpcError),
    Ok(RpcResponse),
}

/// Server → client notification (no `id`): `progress`, `snapshot_changed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RpcNotification {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonrpc: Option<String>,
    pub method: String,
    pub params: serde_json::Value,
}

// ---------------------------------------------------------------------------
// CLI output (CAP-11 §6.3)
// ---------------------------------------------------------------------------

/// CLI exit codes, identical on every platform.
pub mod exit {
    pub const SUCCESS: i32 = 0;
    /// Structured error: `{"error": {code, message, …}}` on stdout.
    pub const STRUCTURED_ERROR: i32 = 1;
    /// Usage error: message on stderr.
    pub const USAGE: i32 = 2;
}

/// The CLI's structured error object: `{"error": {code, message, data?}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CliError {
    pub error: ErrorObject,
}

/// One CLI invocation's stdout object: a result object plus `wall_ms` (as v0), or a
/// structured error. Non-object results are wrapped as `{"result": …, "wall_ms": …}`.
// @spec CAP-11#6.3
pub fn cli_envelope<T: Serialize>(result: &Result<T, ErrorObject>, wall_ms: f64) -> serde_json::Value {
    match result {
        Ok(r) => {
            let v = serde_json::to_value(r).unwrap_or(serde_json::Value::Null);
            let mut obj = match v {
                serde_json::Value::Object(m) => m,
                other => {
                    let mut m = serde_json::Map::new();
                    m.insert("result".into(), other);
                    m
                }
            };
            obj.insert("wall_ms".into(), serde_json::json!(wall_ms));
            serde_json::Value::Object(obj)
        }
        Err(e) => serde_json::to_value(CliError { error: e.clone() }).unwrap_or(serde_json::Value::Null),
    }
}

/// Exit code for a CLI result.
// @spec CAP-11#6.3
pub fn cli_exit_code<T>(result: &Result<T, ErrorObject>) -> i32 {
    if result.is_ok() {
        exit::SUCCESS
    } else {
        exit::STRUCTURED_ERROR
    }
}

/// Serialize as one compact UTF-8 JSON line terminated by `\n` (CLI stdout / JSON-lines framing).
// @spec CAP-11#6.3
pub fn to_json_line<T: Serialize>(value: &T) -> String {
    let mut s = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    s.push('\n');
    s
}
