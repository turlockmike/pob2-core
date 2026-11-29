//! Connection-level server state shared by every transport (CAP-11 §5.3, §7.2, §7.3, §9):
//!
//! - the in-flight **cancellation registry**: one [`CancelToken`] per `(connection, request id)`
//!   registered when a request arrives (queued or running) and removed when it finishes;
//!   `cancel {id}` trips it and answers `ok: true` only when the request was still in flight;
//! - **latest-wins coalescing**: a `hover_delta` with `coalesce: K` supersedes the previous
//!   request of the same connection with the same key (`cancelled`, `reason: "coalesced"`);
//! - **subscribers** of `snapshot_changed` (streaming transports only): per build, per session
//!   or everything (`"*"` / no filter), fed after the mutating response is written.
//!
//! Engine reads check their token before they start and again before they answer, so a
//! cancelled or superseded request never returns a result (CAP-11 §12: no out-of-order delta).

use pob2_sdk::{ErrorObject, RpcRequest};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// Writes one notification object to a subscriber's connection; `false` when it is gone.
pub type Sink = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

/// `CancelledData.reason` codes a token records.
const REASON_NONE: u8 = 0;
const REASON_CANCELLED: u8 = 1;
const REASON_COALESCED: u8 = 2;

/// Cancellation flag of one request (the registry's `Arc<AtomicBool>` plus the reason).
#[derive(Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    reason: AtomicU8,
}

impl CancelToken {
    /// A fresh, untripped token.
    // @spec CAP-11#7.2
    pub fn new() -> Arc<CancelToken> {
        Arc::new(CancelToken::default())
    }

    /// `true` once cancelled or superseded.
    // @spec CAP-11#7.2, CAP-11#9
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// The shared flag itself, for engine loops that poll an `Arc<AtomicBool>` (CAP-09
    /// `SweepControl::cancel`).
    // @spec CAP-11#7.2, CAP-09#5
    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }

    /// Trip the token; the first reason wins.
    // @spec CAP-11#7.2, CAP-11#9
    fn trip(&self, reason: u8) {
        let _ = self.reason.compare_exchange(REASON_NONE, reason, Ordering::SeqCst, Ordering::SeqCst);
        self.flag.store(true, Ordering::SeqCst);
    }

    /// `CancelledData.reason` of a tripped token (`cancelled` | `coalesced`).
    // @spec CAP-11#9
    pub fn reason(&self) -> &'static str {
        match self.reason.load(Ordering::SeqCst) {
            REASON_COALESCED => "coalesced",
            _ => "cancelled",
        }
    }

    /// `Err(cancelled)` once tripped: the request must not return a result.
    // @spec CAP-11#7.2, CAP-11#9
    pub fn check(&self, method: &str) -> Result<(), ErrorObject> {
        if !self.is_cancelled() {
            return Ok(());
        }
        let reason = self.reason();
        let msg = if reason == "coalesced" { format!("{method} superseded by a newer request with the same coalesce key") } else { format!("{method} cancelled") };
        Err(ErrorObject::new(pob2_sdk::ErrorCode::Cancelled, msg).with_data(json!({ "reason": reason })))
    }
}

/// One `subscribe` registration.
struct Subscriber {
    conn: u64,
    build: Option<String>,
    session: Option<String>,
    sink: Sink,
}

impl Subscriber {
    /// `true` when this subscriber wants a `snapshot_changed` for (`build_id`, `session`).
    // @spec CAP-11#5.3, CAP-13#6.4
    fn wants(&self, build_id: &str, session: Option<&str>) -> bool {
        let wild = |f: &Option<String>| f.as_deref().is_none_or(|s| s == "*");
        match (&self.build, &self.session) {
            (_, Some(s)) if s != "*" => session == Some(s.as_str()),
            (Some(b), _) if b != "*" => b == build_id && session.is_none(),
            _ => wild(&self.build) && wild(&self.session),
        }
    }
}

/// The registry key of a request id (its canonical JSON text).
// @spec CAP-11#7.2
pub fn id_key(id: &Value) -> String {
    id.to_string()
}

/// `(connection, coalesce key) → (request id, token)` of the latest request per key.
type CoalesceMap = BTreeMap<(u64, String), (String, Arc<CancelToken>)>;

/// Shared connection state (one per [`crate::Engine`]).
#[derive(Default)]
pub struct Hub {
    next_conn: AtomicU64,
    /// `(connection, request id) → token` of every queued or running request.
    inflight: Mutex<BTreeMap<(u64, String), Arc<CancelToken>>>,
    /// `(connection, coalesce key) → (request id, token)` of the latest request per key.
    coalesce: Mutex<CoalesceMap>,
    subs: Mutex<Vec<Subscriber>>,
}

// @spec CAP-11#7.3
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    /// A fresh connection id.
    // @spec CAP-11#7.1
    pub fn new_conn(&self) -> u64 {
        self.next_conn.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Register request `id` of `conn` as in flight (idempotent: an existing token is kept).
    // @spec CAP-11#7.2
    pub fn register(&self, conn: u64, id: &str) -> Arc<CancelToken> {
        Arc::clone(lock(&self.inflight).entry((conn, id.to_owned())).or_default())
    }

    /// Latest-wins: make request `id` the owner of coalesce `key` on `conn`, superseding the
    /// previous owner (its token trips with `reason: "coalesced"`).
    // @spec CAP-11#5.3, CAP-11#7.2, CAP-11#12
    pub fn coalesce(&self, conn: u64, key: &str, id: &str) {
        let token = self.register(conn, id);
        let prev = lock(&self.coalesce).insert((conn, key.to_owned()), (id.to_owned(), token));
        if let Some((_, pt)) = prev.filter(|(pid, _)| pid != id) {
            pt.trip(REASON_COALESCED);
        }
    }

    /// `cancel {id}` on `conn`: trips the token of a queued or running request. `true` when
    /// one was in flight.
    // @spec CAP-11#7.2, CAP-11#9
    pub fn cancel(&self, conn: u64, id: &str) -> bool {
        match lock(&self.inflight).get(&(conn, id.to_owned())) {
            Some(t) => {
                t.trip(REASON_CANCELLED);
                true
            }
            None => false,
        }
    }

    /// Request `id` of `conn` finished: drop its registry entries (only if they still hold
    /// `token`, so a reused id is never unregistered by an older request).
    // @spec CAP-11#7.2
    pub fn finish(&self, conn: u64, id: &str, token: &Arc<CancelToken>) {
        let mut m = lock(&self.inflight);
        if m.get(&(conn, id.to_owned())).is_some_and(|t| Arc::ptr_eq(t, token)) {
            m.remove(&(conn, id.to_owned()));
        }
        drop(m);
        lock(&self.coalesce).retain(|(c, _), (_, t)| !(*c == conn && Arc::ptr_eq(t, token)));
    }

    /// Number of in-flight requests (all connections).
    // @spec CAP-11#7.2
    pub fn inflight_len(&self) -> usize {
        lock(&self.inflight).len()
    }

    /// Add a `snapshot_changed` subscriber.
    // @spec CAP-11#5.3, CAP-13#6.4
    pub fn subscribe(&self, conn: u64, build: Option<String>, session: Option<String>, sink: Sink) {
        lock(&self.subs).push(Subscriber { conn, build, session, sink });
    }

    /// `true` when anyone listens for (`build_id`, `session`).
    // @spec CAP-11#5.3
    pub fn has_subscribers(&self, build_id: &str, session: Option<&str>) -> bool {
        lock(&self.subs).iter().any(|s| s.wants(build_id, session))
    }

    /// Number of subscribers (all connections).
    // @spec CAP-11#5.3
    pub fn subscriber_count(&self) -> usize {
        lock(&self.subs).len()
    }

    /// Forget everything of a closed connection (tokens trip so queued work stops).
    // @spec CAP-11#7.1, CAP-11#7.2
    pub fn drop_conn(&self, conn: u64) {
        lock(&self.subs).retain(|s| s.conn != conn);
        lock(&self.inflight).retain(|(c, _), t| {
            if *c == conn {
                t.trip(REASON_CANCELLED);
            }
            *c != conn
        });
        lock(&self.coalesce).retain(|(c, _), _| *c != conn);
    }

    /// Deliver one `snapshot_changed` notification (`params` carries `build_id` and optional
    /// `session`) to every matching subscriber; dead sinks are dropped.
    // @spec CAP-11#5.3, CAP-11#7.1, CAP-13#6.4
    pub fn publish(&self, params: &Value) {
        let build_id = params.get("build_id").and_then(Value::as_str).unwrap_or("");
        let session = params.get("session").and_then(Value::as_str);
        let note = json!({ "jsonrpc": "2.0", "method": "snapshot_changed", "params": params });
        let targets: Vec<(u64, Sink)> = lock(&self.subs).iter().filter(|s| s.wants(build_id, session)).map(|s| (s.conn, Arc::clone(&s.sink))).collect();
        let mut dead = Vec::new();
        for (conn, sink) in targets {
            if !sink(&note) {
                dead.push(conn);
            }
        }
        if !dead.is_empty() {
            lock(&self.subs).retain(|s| !dead.contains(&s.conn));
        }
    }
}

/// Per-request context: connection, cancellation token, notification sink and the
/// notifications queued until the response has been written.
pub struct CallCtx {
    pub conn: Option<u64>,
    pub token: Arc<CancelToken>,
    pub sink: Option<Sink>,
    pending: Mutex<Vec<Value>>,
}

impl CallCtx {
    /// Context of a transport-free or sequential call.
    // @spec CAP-11#4, CAP-11#7.2
    pub fn detached() -> CallCtx {
        CallCtx { conn: None, token: CancelToken::new(), sink: None, pending: Mutex::new(Vec::new()) }
    }

    /// Context of a request on connection `conn` (streaming transports pass their `sink`).
    // @spec CAP-11#7.1, CAP-11#7.2
    pub fn on(conn: u64, sink: Option<Sink>) -> CallCtx {
        CallCtx { conn: Some(conn), token: CancelToken::new(), sink, pending: Mutex::new(Vec::new()) }
    }

    /// The same connection / sink / pending queue with another request's token.
    // @spec CAP-11#7.2
    pub fn with_token(&self, token: Arc<CancelToken>) -> CallCtx {
        CallCtx { conn: self.conn, token, sink: self.sink.clone(), pending: Mutex::new(Vec::new()) }
    }

    /// Queue a `snapshot_changed` payload (published after the response).
    // @spec CAP-11#5.3
    pub fn notify(&self, params: Value) {
        lock(&self.pending).push(params);
    }

    /// Move the queued notifications of `other` into this context.
    // @spec CAP-11#5.3
    pub fn absorb(&self, other: CallCtx) {
        let v = other.pending.into_inner().unwrap_or_else(|e| e.into_inner());
        lock(&self.pending).extend(v);
    }

    /// Take the queued notifications.
    // @spec CAP-11#5.3
    pub fn take_pending(&self) -> Vec<Value> {
        std::mem::take(&mut *lock(&self.pending))
    }
}

/// Arrival-time handling of one raw request on a streaming connection, before it is queued:
/// registers every request id as in flight, applies `hover_delta` coalescing and answers a
/// single `cancel` immediately (its response is returned to be written in request order).
// @spec CAP-11#5.3, CAP-11#7.2, CAP-11#12
pub fn preflight(hub: &Hub, conn: u64, text: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let items: Vec<&Value> = match &v {
        Value::Array(a) => a.iter().collect(),
        o => vec![o],
    };
    for it in &items {
        let Some(id) = it.get("id").filter(|i| !i.is_null()) else { continue };
        let key = id_key(id);
        let method = it.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "cancel" {
            continue;
        }
        match it.get("params").and_then(|p| p.get("coalesce")).and_then(Value::as_str) {
            Some(k) if method == "hover_delta" => hub.coalesce(conn, k, &key),
            _ => {
                hub.register(conn, &key);
            }
        }
    }
    let Value::Object(_) = &v else { return None };
    if v.get("method").and_then(Value::as_str) != Some("cancel") {
        return None;
    }
    let req: RpcRequest = serde_json::from_value(v).ok()?;
    let target = req.params.get("id")?;
    let ok = hub.cancel(conn, &id_key(target));
    let result = json!({ "schema": pob2_sdk::SCHEMA, "ok": ok, "diagnostics": [] });
    serde_json::to_value(req.respond(result, 0.0)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#7.2, CAP-11#9, CAP-11#12
    #[test]
    fn cancel_and_coalesce_trip_tokens_with_reasons() {
        let hub = Hub::default();
        let c = hub.new_conn();
        let t1 = hub.register(c, "1");
        assert!(hub.cancel(c, "1"));
        assert!(t1.is_cancelled());
        assert_eq!(t1.check("whatif").unwrap_err().data.unwrap()["reason"], "cancelled");
        hub.finish(c, "1", &t1);
        assert!(!hub.cancel(c, "1"), "finished requests are not in flight");
        hub.coalesce(c, "hover", "2");
        hub.coalesce(c, "hover", "3");
        let t2 = hub.register(c, "2");
        let t3 = hub.register(c, "3");
        assert_eq!((t2.is_cancelled(), t2.reason()), (true, "coalesced"));
        assert!(!t3.is_cancelled());
        // Another connection's key is independent.
        let d = hub.new_conn();
        hub.coalesce(d, "hover", "3");
        assert!(!t3.is_cancelled());
        hub.drop_conn(c);
        assert!(t3.is_cancelled());
        assert_eq!(hub.inflight_len(), 1);
    }

    // @spec CAP-11#5.3, CAP-13#6.4
    #[test]
    fn subscribers_filter_by_build_and_session() {
        let hub = Hub::default();
        let got: Arc<Mutex<Vec<(u64, Value)>>> = Arc::default();
        for (conn, b, s) in [(1, Some("b1"), None), (2, None, Some("x1")), (3, None, None), (4, Some("b2"), None)] {
            let g = Arc::clone(&got);
            hub.subscribe(conn, b.map(str::to_owned), s.map(str::to_owned), Arc::new(move |v: &Value| {
                lock(&g).push((conn, v.clone()));
                true
            }));
        }
        hub.publish(&json!({ "build_id": "b1", "snapshot_id": "s2", "cause": "set_main" }));
        hub.publish(&json!({ "build_id": "b1", "session": "x1", "revision": 1 }));
        let seen: Vec<u64> = lock(&got).iter().map(|(c, _)| *c).collect();
        assert_eq!(seen, vec![1, 3, 2, 3]);
        assert_eq!(lock(&got)[0].1["method"], "snapshot_changed");
        assert!(hub.has_subscribers("b2", None));
        assert_eq!(hub.subscriber_count(), 4);
    }

    // @spec CAP-11#7.2, CAP-11#12
    #[test]
    fn preflight_registers_coalesces_and_answers_cancel() {
        let hub = Hub::default();
        let c = hub.new_conn();
        assert!(preflight(&hub, c, r#"{"id":1,"method":"hover_delta","params":{"node":5,"coalesce":"hover"}}"#).is_none());
        assert!(preflight(&hub, c, r#"{"id":2,"method":"hover_delta","params":{"node":6,"coalesce":"hover"}}"#).is_none());
        assert!(hub.register(c, "1").is_cancelled());
        let r = preflight(&hub, c, r#"{"id":9,"method":"cancel","params":{"id":2}}"#).unwrap();
        assert_eq!((r["id"].as_u64(), r["result"]["ok"].as_bool()), (Some(9), Some(true)));
        let r = preflight(&hub, c, r#"{"id":10,"method":"cancel","params":{"id":77}}"#).unwrap();
        assert_eq!(r["result"]["ok"], false);
        assert!(preflight(&hub, c, "not json").is_none());
    }
}
