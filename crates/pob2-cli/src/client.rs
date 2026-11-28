//! Tiny blocking HTTP/1.1 and WebSocket client over loopback TCP, used by `pob2 --selftest` and
//! the integration tests to drive the server exactly as the SDKs do.

use crate::wire;
use std::io::{self, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    // @spec CAP-11#7.1, CAP-11#11
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str())
    }
    // @spec CAP-11#7.1, CAP-11#11
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    // @spec CAP-11#7.1, CAP-11#11
    pub fn json(&self) -> io::Result<serde_json::Value> {
        serde_json::from_slice(&self.body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e}: {}", self.text())))
    }
}

// @spec CAP-11#7.1, CAP-11#11
fn connect(addr: SocketAddr) -> io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    s.set_read_timeout(Some(TIMEOUT))?;
    s.set_write_timeout(Some(TIMEOUT))?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

// @spec CAP-11#7.1, CAP-11#11
fn head(method: &str, path: &str, addr: SocketAddr, headers: &[(&str, &str)]) -> String {
    let mut h = format!("{method} {path} HTTP/1.1\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        h.push_str(&format!("Host: {addr}\r\n"));
    }
    for (k, v) in headers {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h
}

/// One request on a fresh connection (`Connection: close`). `headers` may override `Host`.
// @spec CAP-11#7.1, CAP-11#11
pub fn http(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<HttpResponse> {
    let mut s = connect(addr)?;
    let mut req = head(method, path, addr, headers);
    req.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()));
    s.write_all(req.as_bytes())?;
    s.write_all(body)?;
    s.flush()?;
    let mut r = BufReader::new(s);
    let m = wire::read_message(&mut r, u64::MAX >> 1, true)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}")))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no response"))?;
    let status = m.start[1].parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad status line"))?;
    Ok(HttpResponse { status, headers: m.headers, body: m.body })
}

/// `POST /rpc` with a bearer token and a JSON body.
// @spec CAP-11#7.1, CAP-11#11
pub fn post_rpc(addr: SocketAddr, token: Option<&str>, body: &serde_json::Value) -> io::Result<HttpResponse> {
    let auth = token.map(|t| format!("Bearer {t}"));
    let mut h = vec![("Content-Type", "application/json")];
    if let Some(a) = &auth {
        h.push(("Authorization", a.as_str()));
    }
    http(addr, "POST", "/rpc", &h, body.to_string().as_bytes())
}

/// A connected WebSocket.
pub struct WsClient {
    stream: TcpStream,
    reader: BufReader<TcpStream>,
}

/// Open `GET path` as a WebSocket. `Ok(Err(status))` when the server refuses the upgrade.
// @spec CAP-11#7.1, CAP-11#11
pub fn ws_connect(addr: SocketAddr, path: &str, headers: &[(&str, &str)]) -> io::Result<Result<WsClient, u16>> {
    let mut s = connect(addr)?;
    let mut key_bytes = [0u8; 16];
    getrandom::fill(&mut key_bytes).map_err(|e| io::Error::other(e.to_string()))?;
    use base64::Engine as _;
    let key = base64::engine::general_purpose::STANDARD.encode(key_bytes);
    let mut req = head("GET", path, addr, headers);
    req.push_str(&format!("Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"));
    s.write_all(req.as_bytes())?;
    s.flush()?;
    let mut reader = BufReader::new(s.try_clone()?);
    let m = wire::read_message(&mut reader, 1 << 20, false)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}")))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no upgrade response"))?;
    let status: u16 = m.start[1].parse().unwrap_or(0);
    if status != 101 {
        return Ok(Err(status));
    }
    if m.header("sec-websocket-accept") != Some(wire::ws_accept_key(&key).as_str()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad Sec-WebSocket-Accept"));
    }
    Ok(Ok(WsClient { stream: s, reader }))
}

impl WsClient {
    // @spec CAP-11#7.1, CAP-11#11
    fn mask() -> [u8; 4] {
        let mut k = [0u8; 4];
        let _ = getrandom::fill(&mut k);
        k
    }
    // @spec CAP-11#7.1, CAP-11#11
    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.stream.write_all(&wire::encode_frame(wire::OP_TEXT, text.as_bytes(), Some(Self::mask())))?;
        self.stream.flush()
    }
    /// Next text message (answers pings; `UnexpectedEof` on close).
    // @spec CAP-11#7.1, CAP-11#11
    pub fn recv_text(&mut self) -> io::Result<String> {
        loop {
            let f = wire::read_frame(&mut self.reader, 1 << 30)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}")))?
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "socket closed"))?;
            match f.op {
                wire::OP_TEXT => return String::from_utf8(f.payload).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 text")),
                wire::OP_CLOSE => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "close frame")),
                wire::OP_PING => {
                    self.stream.write_all(&wire::encode_frame(wire::OP_PONG, &f.payload, Some(Self::mask())))?;
                }
                _ => {}
            }
        }
    }
    /// Send a request object and parse the reply.
    // @spec CAP-11#7.1, CAP-11#11
    pub fn call(&mut self, req: &serde_json::Value) -> io::Result<serde_json::Value> {
        self.send_text(&req.to_string())?;
        let t = self.recv_text()?;
        serde_json::from_str(&t).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }
    // @spec CAP-11#7.1, CAP-11#11
    pub fn close(mut self) -> io::Result<()> {
        self.stream.write_all(&wire::encode_frame(wire::OP_CLOSE, &1000u16.to_be_bytes(), Some(Self::mask())))?;
        self.stream.flush()
    }
}
