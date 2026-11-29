//! Loopback HTTP + WebSocket listener (CAP-11 §7.1, CAP-13 §6.6).
//!
//! - Binds loopback addresses only (`cli.non_loopback_bind` otherwise).
//! - Per-launch random session token: `Authorization: Bearer <token>` on `POST /rpc`,
//!   `GET /fixtures[/<id>]` and `GET /report.json`; `?token=` (or the header) on `GET /ws`.
//! - `Host` must be a loopback name (DNS-rebinding guard); `Origin` must be absent, same-origin
//!   or listed by `--allow-origin`. No wildcard CORS. Unauthorized ⇒ 401, rejected Host/Origin ⇒ 403.
//! - Static UI bundle (feature `ui`) is mounted at `/` by `pob2 ui`; it carries no data and
//!   needs no token (the token travels in the URL fragment, never sent to the server).
//! - Each WebSocket connection has a reader (control frames, `cancel`, coalescing) and an ordered
//!   worker (responses, then `snapshot_changed` notifications) sharing one writer.

use crate::corpus::Fixture;
use crate::engine::Engine;
use crate::server;
use crate::wire::{self, ReadError};
use pob2_data::Diagnostic;
use pob2_sdk::Limits;
use serde_json::{json, Value};
use std::io::{self, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// Listener configuration.
#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    pub token: String,
    /// Exact origins (`scheme://host[:port]`) granted CORS access.
    pub allow_origins: Vec<String>,
    /// `--corpus`: fixtures served at `/fixtures`.
    pub corpus: Option<Vec<Fixture>>,
    /// `--report`: file served at `/report.json`.
    pub report: Option<PathBuf>,
    /// Mount the embedded UI bundle at `/`.
    pub ui: bool,
}

/// Parse a `--http` value and refuse non-loopback addresses.
/// Accepts `127.0.0.1:PORT`, `[::1]:PORT`, `localhost:PORT` and a bare `PORT`.
// @spec CAP-11#7.1, CAP-11#12
pub fn parse_loopback_addr(s: &str) -> Result<SocketAddr, String> {
    let s = s.trim();
    if let Ok(port) = s.parse::<u16>() {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    if let Some(port) = s.strip_prefix("localhost:") {
        let port = port.parse::<u16>().map_err(|_| format!("bad port in {s:?}"))?;
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    let addr = SocketAddr::from_str(s).map_err(|_| format!("{s:?} is not a loopback IP:PORT (use 127.0.0.1:PORT or [::1]:PORT)"))?;
    if !addr.ip().is_loopback() {
        return Err(format!("{s:?} is not a loopback address; pob2 serves 127.0.0.1 / ::1 only"));
    }
    Ok(addr)
}

/// A fresh 256-bit session token from the OS CSPRNG, hex-encoded.
// @spec CAP-11#7.1
pub fn new_token() -> io::Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(format!("OS random source failed: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Start the accept loop on its own thread.
// @spec CAP-11#7.1
pub fn spawn(listener: TcpListener, engine: Arc<Engine>, opts: Arc<HttpOptions>) -> io::Result<SocketAddr> {
    let addr = listener.local_addr()?;
    std::thread::Builder::new().name("pob2-http".into()).spawn(move || {
        for conn in listener.incoming() {
            let Ok(stream) = conn else { continue };
            let (engine, opts) = (engine.clone(), opts.clone());
            let _ = std::thread::Builder::new().name("pob2-http-conn".into()).spawn(move || {
                let _ = handle_conn(stream, &engine, &opts, addr.port());
            });
        }
    })?;
    Ok(addr)
}

const LOOPBACK_NAMES: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// Hostname part of a `Host` header / origin authority (`[::1]:80` ⇒ `[::1]`).
// @spec CAP-11#7.1
fn host_name(authority: &str) -> &str {
    if authority.starts_with('[') {
        return authority.find(']').map(|i| &authority[..=i]).unwrap_or(authority);
    }
    authority.rsplit_once(':').map(|(h, _)| h).unwrap_or(authority)
}

// @spec CAP-11#7.1
fn host_port(authority: &str) -> Option<u16> {
    let rest = if authority.starts_with('[') { &authority[authority.find(']')? + 1..] } else { authority };
    rest.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).or(Some(80))
}

/// `Host` is a loopback name.
// @spec CAP-11#7.1
pub fn host_ok(host: Option<&str>) -> bool {
    host.is_some_and(|h| LOOPBACK_NAMES.iter().any(|n| host_name(h).eq_ignore_ascii_case(n)))
}

/// Origin verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginCheck {
    Absent,
    SameOrigin,
    /// Listed by `--allow-origin`: responses carry CORS headers for it.
    Allowed,
    Rejected,
}

// @spec CAP-11#7.1
pub fn check_origin(origin: Option<&str>, port: u16, allow: &[String]) -> OriginCheck {
    let Some(o) = origin else { return OriginCheck::Absent };
    if allow.iter().any(|a| a == o) {
        return OriginCheck::Allowed;
    }
    if let Some(auth) = o.strip_prefix("http://") {
        if !auth.contains('/') && LOOPBACK_NAMES.iter().any(|n| host_name(auth).eq_ignore_ascii_case(n)) && host_port(auth) == Some(port) {
            return OriginCheck::SameOrigin;
        }
    }
    OriginCheck::Rejected
}

// @spec CAP-11#7.1
fn bearer(m: &wire::Message) -> Option<&str> {
    let v = m.header("authorization")?;
    let (scheme, tok) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| tok.trim())
}

struct Reply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    extra: Vec<(&'static str, String)>,
    shutdown: bool,
    close: bool,
}

impl Reply {
    // @spec CAP-11#7.1
    fn json(status: u16, v: &Value) -> Reply {
        let mut body = serde_json::to_vec(v).unwrap_or_default();
        body.push(b'\n');
        Reply { status, content_type: "application/json", body, extra: Vec::new(), shutdown: false, close: false }
    }
    // @spec CAP-11#9
    fn error(status: u16, code: &str, message: &str, diag: Option<&str>) -> Reply {
        let mut e = json!({ "code": code, "message": message });
        if let Some(d) = diag {
            e["data"] = json!({ "diagnostic": Diagnostic::error(d, "CAP-11", "transport", message) });
        }
        Reply::json(status, &json!({ "error": e }))
    }
    // @spec CAP-11#9, CAP-11#13
    fn unauthorized() -> Reply {
        Reply::error(401, "unauthorized", "missing or wrong session token", Some("rpc.unauthorized"))
    }
    // @spec CAP-11#9
    fn not_found(what: &str) -> Reply {
        Reply::error(404, "not_found", what, None)
    }
}

// @spec CAP-11#7.1, CAP-11#9, CAP-13#6.6
fn handle_conn(stream: TcpStream, engine: &Engine, opts: &HttpOptions, port: u16) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let max = Limits::default().max_request_bytes;
    loop {
        let msg = match wire::read_message(&mut reader, max, false) {
            Ok(Some(m)) => m,
            Ok(None) | Err(ReadError::Io(_)) => return Ok(()),
            Err(ReadError::TooLarge(n)) => {
                let r = Reply::error(413, "bad_args", &format!("request body of {n} bytes exceeds max_request_bytes {max}"), None);
                return send(&mut writer, r, true, &[]);
            }
            Err(ReadError::Malformed(why)) => {
                return send(&mut writer, Reply::error(400, "parse", &why, Some("rpc.parse")), true, &[]);
            }
        };
        let keep_alive = !msg.header_has_token("connection", "close") && !msg.start[2].eq_ignore_ascii_case("HTTP/1.0");
        let (path, query) = wire::split_target(&msg.start[1]);
        let method = msg.start[0].as_str();

        if !host_ok(msg.header("host")) {
            let r = Reply::error(403, "unauthorized", "Host header is not a loopback name (DNS-rebinding guard)", Some("rpc.origin_rejected"));
            return send(&mut writer, r, true, &[]);
        }
        let origin = msg.header("origin").map(str::to_owned);
        let oc = check_origin(origin.as_deref(), port, &opts.allow_origins);
        if oc == OriginCheck::Rejected {
            let r = Reply::error(403, "unauthorized", "Origin is not same-origin or allowed by --allow-origin", Some("rpc.origin_rejected"));
            return send(&mut writer, r, true, &[]);
        }
        let cors: Vec<(&'static str, String)> = match (oc, origin) {
            (OriginCheck::Allowed, Some(o)) => vec![("Access-Control-Allow-Origin", o), ("Vary", "Origin".into())],
            _ => Vec::new(),
        };

        if path == "/ws" && method == "GET" && msg.header_has_token("upgrade", "websocket") {
            let token_ok = query.iter().any(|(k, v)| k == "token" && wire::ct_eq(v.as_bytes(), opts.token.as_bytes()))
                || bearer(&msg).is_some_and(|t| wire::ct_eq(t.as_bytes(), opts.token.as_bytes()));
            if !token_ok {
                return send(&mut writer, Reply::unauthorized(), true, &cors);
            }
            return websocket(msg, reader, writer, engine);
        }

        let authed = || bearer(&msg).is_some_and(|t| wire::ct_eq(t.as_bytes(), opts.token.as_bytes()));
        let reply = match (method, path.as_str()) {
            ("OPTIONS", _) if oc == OriginCheck::Allowed => Reply {
                status: 204,
                content_type: "text/plain",
                body: Vec::new(),
                extra: vec![
                    ("Access-Control-Allow-Methods", "GET, POST, OPTIONS".into()),
                    ("Access-Control-Allow-Headers", "Authorization, Content-Type".into()),
                    ("Access-Control-Max-Age", "600".into()),
                ],
                shutdown: false,
                close: false,
            },
            ("POST", "/rpc") if !authed() => Reply::unauthorized(),
            ("POST", "/rpc") => rpc(engine, &msg.body),
            (_, "/rpc") => Reply::error(405, "bad_args", "use POST /rpc", None),
            ("GET", "/ws") => Reply::error(426, "bad_args", "GET /ws needs a WebSocket upgrade", None),
            ("GET", "/report.json" | "/fixtures") if !authed() => Reply::unauthorized(),
            ("GET", p) if p.starts_with("/fixtures/") && !authed() => Reply::unauthorized(),
            ("GET", "/report.json") => report(opts),
            ("GET", "/fixtures") => fixtures_index(opts),
            ("GET", p) if p.starts_with("/fixtures/") => fixture(opts, &wire::percent_decode(&p["/fixtures/".len()..])),
            ("GET" | "HEAD", p) if opts.ui => match crate::assets::asset(p) {
                Some((ct, bytes)) => Reply {
                    status: 200,
                    content_type: ct,
                    body: if method == "HEAD" { Vec::new() } else { bytes.to_vec() },
                    extra: vec![("Referrer-Policy", "no-referrer".into()), ("Content-Security-Policy", "frame-ancestors 'none'".into())],
                    shutdown: false,
                    close: false,
                },
                None => Reply::not_found("not found"),
            },
            _ => Reply::not_found("not found"),
        };
        let shutdown = reply.shutdown;
        let close = reply.close || !keep_alive;
        send(&mut writer, reply, close, &cors)?;
        if shutdown {
            engine.request_shutdown();
            return Ok(());
        }
        if close {
            return Ok(());
        }
    }
}

// @spec CAP-11#7.1
fn send(w: &mut TcpStream, r: Reply, close: bool, cors: &[(&'static str, String)]) -> io::Result<()> {
    let mut headers: Vec<(&str, String)> = vec![
        ("Content-Type", r.content_type.to_owned()),
        ("Cache-Control", "no-store".into()),
        ("X-Content-Type-Options", "nosniff".into()),
        ("Connection", if close { "close".into() } else { "keep-alive".into() }),
    ];
    headers.extend(r.extra.iter().map(|(k, v)| (*k, v.clone())));
    headers.extend(cors.iter().map(|(k, v)| (*k, v.clone())));
    wire::write_response(w, r.status, &headers, &r.body)
}

// @spec CAP-11#7.1
fn rpc(engine: &Engine, body: &[u8]) -> Reply {
    let text = match std::str::from_utf8(body) {
        Ok(t) => t,
        Err(_) => return Reply::json(200, &json!({ "id": null, "error": { "code": "parse", "message": "body is not UTF-8" } })),
    };
    match engine.handle_text(text, "loopback-http") {
        Some(o) => {
            let mut r = Reply::json(200, &o.response);
            r.shutdown = o.shutdown;
            r.close = o.shutdown;
            r
        }
        None => Reply::json(200, &json!({ "id": null, "error": { "code": "parse", "message": "empty request body" } })),
    }
}

// @spec CAP-13#5
fn report(opts: &HttpOptions) -> Reply {
    let Some(p) = &opts.report else { return Reply::not_found("no report mounted (pob2 ui --report FILE)") };
    match std::fs::read(p) {
        Ok(bytes) => Reply { status: 200, content_type: "application/json", body: bytes, extra: Vec::new(), shutdown: false, close: false },
        Err(e) => Reply::error(500, "internal", &format!("cannot read report {}: {e}", p.display()), None),
    }
}

// @spec CAP-13#5
fn fixtures_index(opts: &HttpOptions) -> Reply {
    let Some(c) = &opts.corpus else { return Reply::not_found("no corpus mounted (--corpus DIR)") };
    let entries: Vec<Value> = c.iter().map(|f| json!({ "id": f.id, "label": f.label, "format": f.format })).collect();
    Reply::json(200, &json!({ "entries": entries }))
}

// @spec CAP-13#5
fn fixture(opts: &HttpOptions, id: &str) -> Reply {
    let Some(c) = &opts.corpus else { return Reply::not_found("no corpus mounted (--corpus DIR)") };
    // Only listed entries are served: the id never becomes a path.
    let Some(f) = c.iter().find(|f| f.id == id) else { return Reply::not_found(&format!("no fixture {id}")) };
    match std::fs::read(&f.path) {
        Ok(bytes) => Reply { status: 200, content_type: "text/plain; charset=utf-8", body: bytes, extra: Vec::new(), shutdown: false, close: false },
        Err(e) => Reply::error(500, "internal", &format!("cannot read fixture {id}: {e}"), None),
    }
}

/// Write one WebSocket frame through the connection's shared writer.
// @spec CAP-11#7.1
fn ws_send(w: &Mutex<TcpStream>, op: u8, payload: &[u8]) -> io::Result<()> {
    let mut w = w.lock().unwrap_or_else(|e| e.into_inner());
    w.write_all(&wire::encode_frame(op, payload, None))?;
    w.flush()
}

/// One WebSocket connection: the reader thread answers control frames, runs
/// [`server::preflight`] on every request (registering it for `cancel`, applying `hover_delta`
/// coalescing, answering a `cancel` at once) and queues the rest for an ordered worker that
/// writes the responses and then publishes the `snapshot_changed` notifications they caused.
// @spec CAP-11#7.1, CAP-11#7.2, CAP-11#5.3, CAP-11#12
fn websocket(msg: wire::Message, mut reader: BufReader<TcpStream>, mut w: TcpStream, engine: &Engine) -> io::Result<()> {
    if msg.header("sec-websocket-version") != Some("13") {
        let r = Reply { extra: vec![("Sec-WebSocket-Version", "13".into())], ..Reply::error(426, "bad_args", "WebSocket version 13 required", None) };
        return send(&mut w, r, true, &[]);
    }
    let Some(key) = msg.header("sec-websocket-key") else {
        return send(&mut w, Reply::error(400, "bad_args", "missing Sec-WebSocket-Key", None), true, &[]);
    };
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        wire::ws_accept_key(key)
    );
    w.write_all(head.as_bytes())?;
    w.flush()?;
    let _ = reader.get_ref().set_read_timeout(None);
    let hub = engine.hub();
    let conn = hub.new_conn();
    let writer = Arc::new(Mutex::new(w));
    let sink_writer = Arc::clone(&writer);
    let sink: server::Sink = Arc::new(move |v: &Value| ws_send(&sink_writer, wire::OP_TEXT, &serde_json::to_vec(v).unwrap_or_default()).is_ok());
    let (tx, rx) = mpsc::channel::<String>();
    let result = std::thread::scope(|scope| {
        let worker_writer = Arc::clone(&writer);
        let worker = std::thread::Builder::new().name("pob2-ws-worker".into()).spawn_scoped(scope, move || {
            for text in rx {
                let ctx = server::CallCtx::on(conn, Some(Arc::clone(&sink)));
                let Some(o) = engine.handle_text_in(&text, "loopback-ws", &ctx) else { continue };
                if ws_send(&worker_writer, wire::OP_TEXT, &serde_json::to_vec(&o.response).unwrap_or_default()).is_err() {
                    return;
                }
                engine.publish(&ctx);
                if o.shutdown {
                    let _ = ws_send(&worker_writer, wire::OP_CLOSE, &1001u16.to_be_bytes());
                    engine.request_shutdown();
                    let _ = worker_writer.lock().unwrap_or_else(|e| e.into_inner()).shutdown(std::net::Shutdown::Both);
                    return;
                }
            }
        });
        let r = ws_read_loop(&mut reader, &writer, hub, conn, &tx);
        drop(tx);
        hub.drop_conn(conn);
        if let Ok(h) = worker {
            let _ = h.join();
        }
        r
    });
    hub.drop_conn(conn);
    result
}

/// The reader half of [`websocket`]: frames in, requests queued on `tx`.
// @spec CAP-11#7.1, CAP-11#7.2
fn ws_read_loop(reader: &mut BufReader<TcpStream>, w: &Mutex<TcpStream>, hub: &server::Hub, conn: u64, tx: &mpsc::Sender<String>) -> io::Result<()> {
    let max = Limits::default().max_request_bytes;
    let mut partial: Vec<u8> = Vec::new();
    let mut partial_op = wire::OP_TEXT;
    let close = |code: u16| -> io::Result<()> { ws_send(w, wire::OP_CLOSE, &code.to_be_bytes()) };
    loop {
        let f = match wire::read_frame(reader, max) {
            Ok(Some(f)) => f,
            Ok(None) | Err(ReadError::Io(_)) => return Ok(()),
            Err(ReadError::TooLarge(_)) => return close(1009),
            Err(ReadError::Malformed(_)) => return close(1002),
        };
        match f.op {
            wire::OP_PING => ws_send(w, wire::OP_PONG, &f.payload)?,
            wire::OP_PONG => {}
            wire::OP_CLOSE => {
                let code = if f.payload.len() >= 2 { u16::from_be_bytes([f.payload[0], f.payload[1]]) } else { 1000 };
                return close(code);
            }
            wire::OP_TEXT | wire::OP_BINARY | wire::OP_CONT => {
                if f.op != wire::OP_CONT {
                    partial_op = f.op;
                    partial.clear();
                }
                partial.extend_from_slice(&f.payload);
                if partial.len() as u64 > max {
                    return close(1009);
                }
                if !f.fin {
                    continue;
                }
                if partial_op == wire::OP_BINARY {
                    return close(1003);
                }
                let Ok(text) = std::str::from_utf8(&partial) else { return close(1007) };
                match server::preflight(hub, conn, text) {
                    Some(answer) => ws_send(w, wire::OP_TEXT, &serde_json::to_vec(&answer).unwrap_or_default())?,
                    None => {
                        if tx.send(text.to_owned()).is_err() {
                            return Ok(());
                        }
                    }
                }
                partial.clear();
            }
            _ => return close(1002),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#7.1, CAP-11#12, CAP-11#15.8
    #[test]
    fn loopback_addresses_only() {
        assert_eq!(parse_loopback_addr("127.0.0.1:0").unwrap().port(), 0);
        assert!(parse_loopback_addr("[::1]:8080").unwrap().ip().is_loopback());
        assert!(parse_loopback_addr("localhost:9").unwrap().ip().is_loopback());
        assert_eq!(parse_loopback_addr("7777").unwrap(), "127.0.0.1:7777".parse().unwrap());
        for bad in ["0.0.0.0:0", "192.168.1.5:80", "[::]:80", "example.com:80", "10.0.0.1:1", "garbage"] {
            assert!(parse_loopback_addr(bad).is_err(), "{bad}");
        }
    }

    // @spec CAP-11#7.1, CAP-11#15.8
    #[test]
    fn host_and_origin_rules() {
        assert!(host_ok(Some("127.0.0.1:1234")));
        assert!(host_ok(Some("localhost")));
        assert!(host_ok(Some("[::1]:1")));
        assert!(!host_ok(Some("attacker.example")));
        assert!(!host_ok(Some("127.0.0.1.evil.com:1")));
        assert!(!host_ok(None));
        let allow = vec!["http://localhost:5173".to_owned()];
        assert_eq!(check_origin(None, 9, &allow), OriginCheck::Absent);
        assert_eq!(check_origin(Some("http://127.0.0.1:9"), 9, &allow), OriginCheck::SameOrigin);
        assert_eq!(check_origin(Some("http://localhost:9"), 9, &allow), OriginCheck::SameOrigin);
        assert_eq!(check_origin(Some("http://127.0.0.1:10"), 9, &allow), OriginCheck::Rejected);
        assert_eq!(check_origin(Some("http://localhost:5173"), 9, &allow), OriginCheck::Allowed);
        assert_eq!(check_origin(Some("https://evil.example"), 9, &allow), OriginCheck::Rejected);
        assert_eq!(check_origin(Some("null"), 9, &allow), OriginCheck::Rejected);
    }

    // @spec CAP-11#7.1, CAP-11#15.8
    #[test]
    fn tokens_are_random_hex() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
