//! Python scanner: a line parser (no Python runtime) that tracks triple-quoted strings, finds every
//! `def` / `async def` and reads the `#` comments directly above it (decorators skipped).

use crate::tags::{parse_tags, strip_comment_markers};
use crate::{FnRecord, Kind, Lang};

/// Advance the triple-quote state over one line. `state` is the open triple quote, if any.
// @spec README#5.8.3, README#5.8.4
fn advance(line: &str, mut state: Option<&'static str>) -> Option<&'static str> {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if let Some(q) = state {
            if b[i..].starts_with(q.as_bytes()) {
                state = None;
                i += 3;
            } else {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            continue;
        }
        match b[i] {
            b'#' => break,
            b'\'' | b'"' => {
                let triple = if b[i] == b'"' { "\"\"\"" } else { "'''" };
                if b[i..].starts_with(triple.as_bytes()) {
                    state = Some(triple);
                    i += 3;
                } else {
                    let q = b[i];
                    i += 1;
                    while i < b.len() && b[i] != q {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    state
}

/// Function name of a `def` line, if the line is one.
// @spec README#5.8.3, README#5.8.4
fn def_name(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let t = t.strip_prefix("async ").map(str::trim_start).unwrap_or(t);
    let rest = t.strip_prefix("def ")?.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    (end > 0 && rest[end..].trim_start().starts_with('(')).then(|| &rest[..end])
}

/// Kind of a Python function: `test_*`/`check_*` in `selftest.py` (or `test_*` in `test_*.py`)
/// are tests; other functions in those files are test helpers; everything else is code.
// @spec README#5.8.3, README#5.8.4
fn kind_of(rel: &str, name: &str) -> Kind {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    let selftest = file == "selftest.py";
    let test_file = file.starts_with("test_") || file.ends_with("_test.py");
    if (selftest && (name.starts_with("test_") || name.starts_with("check_"))) || (test_file && name.starts_with("test_"))
    {
        Kind::Test
    } else if selftest || test_file {
        Kind::TestHelper
    } else {
        Kind::Code
    }
}

/// Scan one Python file.
// @spec README#5.8.3, README#5.8.4
pub fn scan(rel: &str, src: &str) -> Vec<FnRecord> {
    let lines: Vec<&str> = src.lines().collect();
    let mut in_string_at_start = Vec::with_capacity(lines.len());
    let mut state = None;
    for l in &lines {
        in_string_at_start.push(state.is_some());
        state = advance(l, state);
    }
    let mut out = Vec::new();
    for (idx, l) in lines.iter().enumerate() {
        if in_string_at_start[idx] {
            continue;
        }
        let Some(name) = def_name(l) else { continue };
        let mut comments = Vec::new();
        let mut k = idx;
        while k > 0 {
            k -= 1;
            let t = lines[k].trim();
            if in_string_at_start[k] {
                break;
            }
            if t.starts_with('@') {
                continue;
            }
            if !t.starts_with('#') || t.starts_with("#!") {
                break;
            }
            comments.push((k + 1, strip_comment_markers(t)));
        }
        comments.reverse();
        out.push(FnRecord {
            file: rel.to_string(),
            line: idx + 1,
            name: name.to_string(),
            kind: kind_of(rel, name),
            lang: Lang::Python,
            tags: parse_tags(&comments),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "#!/usr/bin/env python3\n\"\"\"doc\ndef not_a_function():\n\"\"\"\n# @spec CAP-12#4\n@decorator\ndef load(x):\n    # @spec CAP-12#5, README#5.4\n    async def inner():\n        s = '# def fake(): \"\"\"'\n\ndef check(name):\n    pass\n\n# @spec CAP-12#16.1\ndef test_layout(corpus):\n    pass\ndef check_x(): pass\n";

    // @spec README#5.8.3, README#5.8.4, README#5.8
    #[test]
    fn finds_defs_skips_docstrings_and_classifies_selftest() {
        let fns = scan("tools/oracle/selftest.py", SRC);
        let got: Vec<(String, Kind, usize, Vec<String>)> = fns
            .iter()
            .map(|f| (f.name.clone(), f.kind, f.line, f.tags.iter().map(|t| t.id.clone()).collect()))
            .collect();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                ("load".to_string(), Kind::TestHelper, 7, s(&["CAP-12#4"])),
                ("inner".to_string(), Kind::TestHelper, 9, s(&["CAP-12#5", "README#5.4"])),
                ("check".to_string(), Kind::TestHelper, 12, s(&[])),
                ("test_layout".to_string(), Kind::Test, 16, s(&["CAP-12#16.1"])),
                ("check_x".to_string(), Kind::Test, 18, s(&[])),
            ]
        );
        assert_eq!(kind_of("tools/oracle/capture_snapshot.py", "test_x"), Kind::Code);
    }
}
