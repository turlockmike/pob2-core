//! Minimal HTTP/1.1 message framing and RFC 6455 WebSocket frames over `std::io`, shared by the
//! loopback server ([`crate::http`]) and the self-test client ([`crate::client`]). No TLS: the
//! server binds loopback only (CAP-11 §7.1).

use base64::Engine as _;
use sha1::{Digest, Sha1};
use std::io::{self, BufRead, Read, Write};

/// RFC 6455 §1.3 GUID.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Header block limit (request line + headers).
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

/// A parsed HTTP request or response head plus body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    /// Request: `[method, target, version]`; response: `[version, status, reason]`.
    pub start: [String; 3],
    /// Header names lower-cased, in arrival order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Message {
    // @spec CAP-11#7.1
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    /// Comma-separated header tokens contain `token` (case-insensitive).
    // @spec CAP-11#7.1
    pub fn header_has_token(&self, name: &str, token: &str) -> bool {
        self.headers.iter().filter(|(k, _)| k == name).any(|(_, v)| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
    }
}

/// Body-size failure while reading a message.
#[derive(Debug)]
pub enum ReadError {
    Io(io::Error),
    /// Malformed start line or headers.
    Malformed(String),
    /// Declared or streamed body larger than the limit.
    TooLarge(u64),
}

impl From<io::Error> for ReadError {
    // @spec CAP-11#7.1
    fn from(e: io::Error) -> ReadError {
        ReadError::Io(e)
    }
}

// @spec CAP-11#7.1
fn read_line_limited<R: BufRead>(r: &mut R, budget: &mut usize) -> Result<Option<String>, ReadError> {
    let mut buf = Vec::new();
    let n = r.by_ref().take(*budget as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if n > *budget {
        return Err(ReadError::Malformed("header block too large".into()));
    }
    *budget -= n;
    while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        buf.pop();
    }
    String::from_utf8(buf).map(Some).map_err(|_| ReadError::Malformed("non-UTF-8 header".into()))
}

/// Read one message head + body. `Ok(None)` on clean EOF before any byte. With `read_to_eof`
/// (responses without length), the body runs to EOF.
// @spec CAP-11#7.1
pub fn read_message<R: BufRead>(r: &mut R, max_body: u64, read_to_eof: bool) -> Result<Option<Message>, ReadError> {
    let mut budget = MAX_HEADER_BYTES;
    // Tolerate leading blank lines between keep-alive requests (RFC 9112 §2.2).
    let start = loop {
        match read_line_limited(r, &mut budget)? {
            None => return Ok(None),
            Some(l) if l.is_empty() => continue,
            Some(l) => break l,
        }
    };
    let mut parts = start.splitn(3, ' ');
    let start = [
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    ];
    if start[1].is_empty() {
        return Err(ReadError::Malformed("bad start line".into()));
    }
    let mut headers = Vec::new();
    loop {
        let line = read_line_limited(r, &mut budget)?.ok_or_else(|| ReadError::Malformed("EOF in headers".into()))?;
        if line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':').ok_or_else(|| ReadError::Malformed(format!("bad header line {line:?}")))?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
    }
    let mut m = Message { start, headers, body: Vec::new() };
    if m.header_has_token("transfer-encoding", "chunked") {
        m.body = read_chunked(r, max_body)?;
    } else if let Some(len) = m.header("content-length") {
        let len: u64 = len.parse().map_err(|_| ReadError::Malformed("bad content-length".into()))?;
        if len > max_body {
            return Err(ReadError::TooLarge(len));
        }
        let mut body = vec![0u8; len as usize];
        r.read_exact(&mut body)?;
        m.body = body;
    } else if read_to_eof {
        r.take(max_body + 1).read_to_end(&mut m.body)?;
        if m.body.len() as u64 > max_body {
            return Err(ReadError::TooLarge(m.body.len() as u64));
        }
    }
    Ok(Some(m))
}

// @spec CAP-11#7.1
fn read_chunked<R: BufRead>(r: &mut R, max_body: u64) -> Result<Vec<u8>, ReadError> {
    let mut body = Vec::new();
    loop {
        let mut budget = MAX_HEADER_BYTES;
        let line = read_line_limited(r, &mut budget)?.ok_or_else(|| ReadError::Malformed("EOF in chunk".into()))?;
        let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| ReadError::Malformed("bad chunk size".into()))?;
        if size == 0 {
            // Trailers until the blank line.
            loop {
                let mut b = MAX_HEADER_BYTES;
                match read_line_limited(r, &mut b)? {
                    None => return Ok(body),
                    Some(l) if l.is_empty() => return Ok(body),
                    Some(_) => {}
                }
            }
        }
        if body.len() as u64 + size > max_body {
            return Err(ReadError::TooLarge(body.len() as u64 + size));
        }
        let start = body.len();
        body.resize(start + size as usize, 0);
        r.read_exact(&mut body[start..])?;
        let mut crlf = [0u8; 2];
        r.read_exact(&mut crlf)?;
    }
}

/// Reason phrase for the statuses the server uses.
// @spec CAP-11#7.1
pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        426 => "Upgrade Required",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

/// Write a complete response with `Content-Length`.
// @spec CAP-11#7.1
pub fn write_response<W: Write>(w: &mut W, status: u16, headers: &[(&str, String)], body: &[u8]) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    w.write_all(head.as_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// `Sec-WebSocket-Accept` for a client key (RFC 6455 §4.2.2).
// @spec CAP-11#7.1
pub fn ws_accept_key(key: &str) -> String {
    let mut h = Sha1::new();
    h.update(key.trim().as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

pub const OP_CONT: u8 = 0x0;
pub const OP_TEXT: u8 = 0x1;
pub const OP_BINARY: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;
pub const OP_PING: u8 = 0x9;
pub const OP_PONG: u8 = 0xA;

/// One WebSocket frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub fin: bool,
    pub op: u8,
    pub payload: Vec<u8>,
}

/// Encode a frame; `mask` is required for client → server frames.
// @spec CAP-11#7.1
pub fn encode_frame(op: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | (op & 0x0f));
    let m = if mask.is_some() { 0x80 } else { 0 };
    let n = payload.len();
    if n < 126 {
        out.push(m | n as u8);
    } else if n < 65536 {
        out.push(m | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(m | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    match mask {
        Some(k) => {
            out.extend_from_slice(&k);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ k[i & 3]));
        }
        None => out.extend_from_slice(payload),
    }
    out
}

/// Read one frame (unmasking client frames). `Ok(None)` on EOF at a frame boundary.
// @spec CAP-11#7.1
pub fn read_frame<R: Read>(r: &mut R, max_payload: u64) -> Result<Option<Frame>, ReadError> {
    let mut h = [0u8; 2];
    match r.read(&mut h[..1])? {
        0 => return Ok(None),
        _ => r.read_exact(&mut h[1..])?,
    }
    let fin = h[0] & 0x80 != 0;
    let op = h[0] & 0x0f;
    let masked = h[1] & 0x80 != 0;
    let mut len = (h[1] & 0x7f) as u64;
    if len == 126 {
        let mut b = [0u8; 2];
        r.read_exact(&mut b)?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        r.read_exact(&mut b)?;
        len = u64::from_be_bytes(b);
    }
    if len > max_payload {
        return Err(ReadError::TooLarge(len));
    }
    let mut key = [0u8; 4];
    if masked {
        r.read_exact(&mut key)?;
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= key[i & 3];
        }
    }
    Ok(Some(Frame { fin, op, payload }))
}

/// Percent-decode a URL component (`+` is kept literally; invalid escapes are kept as-is).
// @spec CAP-11#7.1
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Split a request target into `(path, query pairs)`.
// @spec CAP-11#7.1
pub fn split_target(target: &str) -> (String, Vec<(String, String)>) {
    let target = target.split('#').next().unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let pairs = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(&k.replace('+', " ")), percent_decode(&v.replace('+', " ")))
        })
        .collect();
    (path.to_owned(), pairs)
}

/// Constant-time byte equality (token checks).
// @spec CAP-11#7.1
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    // @spec CAP-11#7.1
    #[test]
    fn rfc6455_accept_key_example() {
        assert_eq!(ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    // @spec CAP-11#7.1
    #[test]
    fn frames_round_trip_all_length_forms() {
        for n in [0usize, 5, 125, 126, 65535, 65536, 70000] {
            let payload: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
            for mask in [None, Some([1, 2, 3, 4])] {
                let bytes = encode_frame(OP_TEXT, &payload, mask);
                let f = read_frame(&mut &bytes[..], 1 << 20).unwrap().unwrap();
                assert_eq!(f, Frame { fin: true, op: OP_TEXT, payload: payload.clone() });
            }
        }
        assert!(matches!(read_frame(&mut &encode_frame(OP_TEXT, &[0; 200], None)[..], 100), Err(ReadError::TooLarge(200))));
        assert!(read_frame(&mut &[][..], 10).unwrap().is_none());
    }

    // @spec CAP-11#7.1
    #[test]
    fn parses_requests_with_length_and_chunked_bodies() {
        let raw = b"POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:1\r\nContent-Length: 4\r\n\r\nabcdGET /x?token=a%2Fb&q=1 HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        let mut r = BufReader::new(&raw[..]);
        let m = read_message(&mut r, 100, false).unwrap().unwrap();
        assert_eq!(m.start[0], "POST");
        assert_eq!(m.header("host"), Some("127.0.0.1:1"));
        assert_eq!(m.body, b"abcd");
        let m = read_message(&mut r, 100, false).unwrap().unwrap();
        assert_eq!(m.body, b"abcde");
        let (path, q) = split_target(&m.start[1]);
        assert_eq!(path, "/x");
        assert_eq!(q, vec![("token".into(), "a/b".into()), ("q".into(), "1".into())]);
        assert!(read_message(&mut r, 100, false).unwrap().is_none());
        let big = b"POST / HTTP/1.1\r\nContent-Length: 1000\r\n\r\n";
        assert!(matches!(read_message(&mut BufReader::new(&big[..]), 10, false), Err(ReadError::TooLarge(1000))));
    }

    // @spec CAP-11#7.1
    #[test]
    fn percent_decoding_and_ct_eq() {
        assert_eq!(percent_decode("moonlaif.char.json"), "moonlaif.char.json");
        assert_eq!(percent_decode("a%20b%2"), "a b%2");
        assert_eq!(percent_decode("%E2%9C%93"), "\u{2713}");
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }
}
