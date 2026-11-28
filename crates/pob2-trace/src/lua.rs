//! Lua scanner: a line parser that tracks long brackets (`--[[ ]]` comments, `[[ ]]` strings),
//! finds `function name(` / `local function name(` / `function a.b:c(` declarations and reads the
//! `--` comments directly above them.

use crate::tags::{parse_tags, strip_comment_markers};
use crate::{FnRecord, Kind, Lang};

/// Open long-bracket state at a line boundary: `(is_comment, level)`.
type Long = Option<(bool, usize)>;

/// Level of a long bracket opening `[==[` at the start of `b`, if it is one.
// @spec README#5.8.3, README#5.8.4
fn long_open_bytes(b: &[u8]) -> Option<usize> {
    let rest = b.strip_prefix(b"[")?;
    let eq = rest.iter().take_while(|&&c| c == b'=').count();
    rest[eq..].starts_with(b"[").then_some(eq)
}

/// Advance the long-bracket state over one line.
// @spec README#5.8.3, README#5.8.4
fn advance(line: &str, mut state: Long) -> Long {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if let Some((_, level)) = state {
            let close = format!("]{}]", "=".repeat(level));
            let Some(p) = b[i..].windows(close.len()).position(|w| w == close.as_bytes()) else {
                return state;
            };
            i += p + close.len();
            state = None;
            continue;
        }
        if b[i..].starts_with(b"--") {
            // A line comment ends the line; a long comment opens a multi-line state.
            let lvl = long_open_bytes(&b[i + 2..])?;
            state = Some((true, lvl));
            i += 2 + lvl + 2;
            continue;
        }
        match b[i] {
            b'\'' | b'"' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'[' => match long_open_bytes(&b[i..]) {
                Some(lvl) => {
                    state = Some((false, lvl));
                    i += lvl + 2;
                }
                None => i += 1,
            },
            _ => i += 1,
        }
    }
    state
}

/// Function name of a declaration line (`function M.f(`, `local function g(`), if it is one.
// @spec README#5.8.3, README#5.8.4
fn decl_name(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let t = t.strip_prefix("local ").map(str::trim_start).unwrap_or(t);
    let rest = t.strip_prefix("function")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == ':'))?;
    (end > 0 && rest[end..].trim_start().starts_with('(')).then(|| &rest[..end])
}

/// Lua tests are functions named `test_*`; other functions in selftest/test files are helpers.
// @spec README#5.8.3, README#5.8.4
fn kind_of(rel: &str, name: &str) -> Kind {
    let short = name.rsplit(['.', ':']).next().unwrap_or(name);
    let file = rel.rsplit('/').next().unwrap_or(rel);
    if short.starts_with("test_") {
        Kind::Test
    } else if file.contains("selftest") || file.ends_with("_test.lua") || rel.split('/').any(|c| c == "test") {
        Kind::TestHelper
    } else {
        Kind::Code
    }
}

/// Scan one Lua file.
// @spec README#5.8.3, README#5.8.4
pub fn scan(rel: &str, src: &str) -> Vec<FnRecord> {
    let lines: Vec<&str> = src.lines().collect();
    let mut at_start: Vec<Long> = Vec::with_capacity(lines.len());
    let mut state: Long = None;
    for l in &lines {
        at_start.push(state);
        state = advance(l, state);
    }
    let mut out = Vec::new();
    for (idx, l) in lines.iter().enumerate() {
        if at_start[idx].is_some() {
            continue;
        }
        let Some(name) = decl_name(l) else { continue };
        let mut comments = Vec::new();
        let mut k = idx;
        while k > 0 {
            k -= 1;
            let t = lines[k].trim();
            let in_long_comment = matches!(at_start[k], Some((true, _)));
            let is_comment = match at_start[k] {
                None => t.starts_with("--"),
                Some((true, _)) => true,
                Some((false, _)) => false,
            };
            if !is_comment || (t.is_empty() && !in_long_comment) {
                break;
            }
            comments.push((k + 1, strip_comment_markers(t.trim_start_matches("--[[").trim_end_matches("]]"))));
        }
        comments.reverse();
        out.push(FnRecord {
            file: rel.to_string(),
            line: idx + 1,
            name: name.to_string(),
            kind: kind_of(rel, name),
            lang: Lang::Lua,
            tags: parse_tags(&comments),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "local M = {}\n-- @spec CAP-01#5\nlocal function helper(x)\n  return x\nend\n\n--[[\nfunction not_real()\n@spec CAP-01#6\n]]\nfunction M.load(path)\n  local s = [==[\nfunction in_string()\n]==]\nend\n-- @spec CAP-01#12.1\nfunction M:test_counts() end\nfunctional = 1\nlocal t = { f = function() end }\n";

    // @spec README#5.8.3, README#5.8.4, README#5.8
    #[test]
    fn finds_declarations_and_skips_long_brackets() {
        let fns = scan("tools/pack-exporter/export.lua", SRC);
        let got: Vec<(String, Kind, usize, Vec<String>)> = fns
            .iter()
            .map(|f| (f.name.clone(), f.kind, f.line, f.tags.iter().map(|t| t.id.clone()).collect()))
            .collect();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                ("helper".to_string(), Kind::Code, 3, s(&["CAP-01#5"])),
                ("M.load".to_string(), Kind::Code, 11, s(&["CAP-01#6"])),
                ("M:test_counts".to_string(), Kind::Test, 17, s(&["CAP-01#12.1"])),
            ]
        );
        assert_eq!(kind_of("tools/oracle/lua/selftest.lua", "run"), Kind::TestHelper);
    }
}
