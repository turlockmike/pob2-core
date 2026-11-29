//! `pob2 encyclopedia` agent-eval tests (Phase 9, CAP-11 §6.2 / §7.2). Pack-free: the binary
//! runs from an empty directory with `POB2_PACK` unset, so no pack can be discovered.
//!
//! The RPC (`Engine::call`) and WASM paths answer through the same `pob2_sdk::encyclopedia`
//! handler; their byte-identity and latency tests live next to the engines (they need a pack to
//! boot an engine): `pob2-cli` `engine::tests::encyclopedia_rpc_matches_the_sdk_handler` and
//! `pob2-wasm` `tests::wasm_encyclopedia_is_byte_identical_to_native`.

use pob2_sdk::{encyclopedia, EncyclopediaParams};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// An empty scratch directory (no `packs/` to discover).
// @spec CAP-11#6.2
fn scratch() -> PathBuf {
    let d = std::env::temp_dir().join(format!("pob2-encyc-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run `pob2 encyclopedia ARGS` without a pack: (exit code, stdout, stderr).
// @spec CAP-11#6.2, CAP-11#6.3
fn encyc(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_pob2"))
        .current_dir(scratch())
        .env_remove("POB2_PACK")
        .arg("encyclopedia")
        .args(args)
        .output()
        .expect("run pob2");
    (out.status.code().unwrap_or(-1), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

/// First path where two JSON values differ (for readable assertion messages).
// @spec CAP-11#7.2
fn first_diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            x.keys().chain(y.keys()).find_map(|k| match (x.get(k), y.get(k)) {
                (Some(u), Some(v)) => first_diff(u, v, &format!("{path}.{k}")),
                (u, v) => Some(format!("{path}.{k}: {u:?} vs {v:?}")),
            })
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x.iter().zip(y).enumerate().find_map(|(i, (u, v))| first_diff(u, v, &format!("{path}[{i}]"))),
        _ => (a != b).then(|| format!("{path}: {a} vs {b}")),
    }
}

/// Parse CLI JSON output, dropping the one-shot envelope's `wall_ms` timing.
// @spec CAP-11#6.3
fn json(s: &str) -> Value {
    let mut v: Value = serde_json::from_str(s).unwrap_or_else(|e| panic!("not JSON ({e}): {s}"));
    if let Some(o) = v.as_object_mut() {
        o.remove("wall_ms");
    }
    v
}

/// Agent-eval: the six PoE1 traps named in the Phase 9 brief are caught (exit 3, `ok: false`),
/// ranked first, and corrected with a patch-stamped citation and an engine stat key.
// @spec CAP-11#6.2, CAP-11#7.2, CAP-12#8
#[test]
fn check_trap_catches_and_corrects_the_named_poe1_traps() {
    let cases = [
        ("Chaos bypasses ES", "chaos-vs-es", "double", "EnergyShield"),
        ("Spell Block cap", "spell-block", "50%", "SpellBlockChanceMax"),
        ("Acrobatics dodges spells", "acrobatics", "every hit", "EvadeChance"),
        ("Grim Feast gives ES remnants", "grim-feast", "Minion Revival", "Spirit"),
        ("Ward breaks on hit", "runic-ward", "never breaks", "Ward"),
        ("Old 10% Impale", "impale", "30%", "ImpaleStacksMax"),
    ];
    for (text, id, fix, stat) in cases {
        let (code, out, err) = encyc(&["--check-trap", text, "--json"]);
        assert_eq!(code, 3, "{text:?}: exit {code}, stderr {err}");
        let r = json(&out);
        assert_eq!((r["mode"].as_str(), r["ok"].as_bool(), r["patch"].as_str()), (Some("check_trap"), Some(false), Some("0.5.5")), "{text:?}");
        let t = &r["traps"][0];
        assert_eq!(t["id"], id, "{text:?}: {r}");
        assert_eq!(t["matched"], "claim", "{text:?}");
        assert!(t["correction"].as_str().unwrap().contains(fix), "{text:?}: {}", t["correction"]);
        assert!(t["message"].as_str().unwrap().starts_with("WRONG FOR PoE2 0.5.5"), "{}", t["message"]);
        let cites = t["citations"].as_array().unwrap();
        assert!(!cites.is_empty() && cites.iter().all(|c| c.as_str().unwrap().starts_with("[PoE2 0.5.5] ")), "{text:?}: {cites:?}");
        assert!(t["engine_stats"].as_array().unwrap().iter().any(|s| s == stat), "{text:?}: {stat} not in {}", t["engine_stats"]);

        // Text mode prints the same correction and citations.
        let (code, out, _) = encyc(&["--check-trap", text]);
        assert_eq!(code, 3);
        assert!(out.starts_with("WRONG FOR PoE2 0.5.5") && out.contains("  cite: [PoE2 0.5.5] ") && out.contains(stat), "{out}");
    }
}

/// Refusal accuracy: correct statements exit 0 with `ok: true` and no traps.
// @spec CAP-11#6.2, CAP-12#8
#[test]
fn check_trap_passes_correct_statements() {
    for text in ["Chaos does not bypass ES in PoE2", "Runic Ward never breaks on hit", "Impale stores 30% per stack up to 60 stacks", "Deflect is live"] {
        let (code, out, err) = encyc(&["--check-trap", text, "--json"]);
        assert_eq!(code, 0, "{text:?}: {out} {err}");
        let r = json(&out);
        assert_eq!((r["ok"].as_bool(), r["traps"].as_array().map(Vec::len)), (Some(true), Some(0)), "{text:?}");
        let (code, out, _) = encyc(&["--check", text]);
        assert_eq!(code, 0);
        assert!(out.starts_with("OK: no PoE1 rule"), "{out}");
    }
}

/// The CLI `--json` output is exactly the shared SDK handler's result (the RPC result).
// @spec CAP-11#6.2, CAP-11#7.2
#[test]
fn json_output_is_the_rpc_result() {
    let cases: [(&[&str], EncyclopediaParams); 4] = [
        (&["evasion", "block", "--limit", "3"], EncyclopediaParams { query: Some("evasion block".into()), limit: Some(3), ..Default::default() }),
        (&["--topic", "Grim Resurrection"], EncyclopediaParams { topic: Some("Grim Resurrection".into()), ..Default::default() }),
        (&["--check-trap", "Ward breaks on hit"], EncyclopediaParams { check_trap: Some("Ward breaks on hit".into()), ..Default::default() }),
        (&["--status", "poe1-only", "--limit", "0"], EncyclopediaParams { status: Some("poe1-only".into()), limit: Some(0), ..Default::default() }),
    ];
    for (args, params) in cases {
        let mut a = args.to_vec();
        a.push("--json");
        let (_, out, err) = encyc(&a);
        let (got, want) = (json(&out), serde_json::to_value(encyclopedia(&params).unwrap()).unwrap());
        assert!(got == want, "{args:?}: {:?} {err}", first_diff(&got, &want, ""));
    }
}

// @spec CAP-11#6.2, CAP-11#6.3
#[test]
fn topic_status_and_search_modes() {
    let (code, out, _) = encyc(&["--topic", "grim feast", "--json"]);
    assert_eq!(code, 0);
    let e = &json(&out)["entry"];
    assert_eq!((e["id"].as_str(), e["status"].as_str()), (Some("grim-feast"), Some("Redesigned")));
    assert!(e["traps"].as_array().unwrap().iter().any(|t| t["claim"].as_str().unwrap().contains("Energy Shield")));
    let (code, out, _) = encyc(&["--topic", "Runic Ward"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("Runic Ward [runic-ward]") && out.contains("sources (PoE2 0.5.5)"), "{out}");

    let (code, out, err) = encyc(&["--topic", "defle"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("did you mean: deflect"), "{err}");

    let (code, out, _) = encyc(&["--status", "poe1-only", "--limit", "0", "--json"]);
    assert_eq!(code, 0);
    let r = json(&out);
    let hits = r["results"].as_array().unwrap();
    assert!(hits.len() >= 5 && hits.iter().all(|h| h["status"] == "PoE1Only"), "{r}");
    assert_eq!(r["total"].as_u64(), Some(hits.len() as u64));
    for s in ["live", "redesigned", "1.0"] {
        let (code, out, _) = encyc(&["--status", s, "--json"]);
        assert_eq!(code, 0, "{s}");
        assert!(!json(&out)["results"].as_array().unwrap().is_empty(), "{s}");
    }

    let (code, out, _) = encyc(&["block", "--limit", "2"]);
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("block ") && lines.len() == 3 && lines[2].contains("--limit 0"), "{out}");
}

// @spec CAP-11#6.2, CAP-11#6.3
#[test]
fn usage_errors() {
    for args in [&[][..], &["--status", "nope"], &["x", "--topic", "y"], &["--check-trap", "  "]] {
        let (code, out, err) = encyc(args);
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}: {err}");
        assert!(err.starts_with("pob2: "), "{err}");
    }
    let (code, out, _) = encyc(&["--status", "nope", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(json(&out)["error"]["code"], "bad_args");
}

/// `sdk/ts/test/fixtures/encyclopedia-*.json` (served by the TS SDK tests' mock) are the
/// current native results, so the TS client is tested against real payloads.
// @spec CAP-11#7.2
#[test]
fn ts_fixtures_match_the_native_results() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/ts/test/fixtures");
    for (file, params) in [
        ("encyclopedia-check-trap.json", EncyclopediaParams { check_trap: Some("Grim Feast gives ES remnants".into()), ..Default::default() }),
        ("encyclopedia-topic.json", EncyclopediaParams { topic: Some("runic-ward".into()), ..Default::default() }),
    ] {
        let text = std::fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        let want = serde_json::to_value(encyclopedia(&params).unwrap()).unwrap();
        let got = json(&text);
        assert!(got == want, "{file} is stale ({:?}): regenerate with `pob2 encyclopedia ... --json`", first_diff(&got, &want, ""));
    }
}
