//! The Rust wire contract matches the TypeScript SDK (sdk/ts) and the shapes its mock server
//! and the M0 UI consume: constants, method/feature tables, error codes, Phase 0 result shapes.

mod common;

use common::*;
use pob2_sdk::*;
use serde_json::{json, Value};

/// Quoted strings between `start` and the next `end` in `text`.
// @spec CAP-11#15.4
fn quoted_between(text: &str, start: &str, end: &str) -> Vec<String> {
    let from = text.find(start).unwrap_or_else(|| panic!("{start} not found")) + start.len();
    let body = &text[from..from + text[from..].find(end).unwrap()];
    body.split('\'').skip(1).step_by(2).map(str::to_owned).collect()
}

// @spec CAP-11#15.4
fn ts_const(text: &str, name: &str) -> String {
    let line = text.lines().find(|l| l.starts_with(&format!("export const {name} = '"))).unwrap_or_else(|| panic!("{name}"));
    line.split('\'').nth(1).unwrap().to_owned()
}

// @spec CAP-11#5.2, CAP-11#15.4
#[test]
fn version_tags_match_ts() {
    let js = read("sdk/ts/src/index.js");
    assert_eq!(ts_const(&js, "SDK_SCHEMA"), SCHEMA);
    assert_eq!(ts_const(&js, "SDK_PROTOCOL"), PROTOCOL);
    assert_eq!(ts_const(&js, "PARITY_SCHEMA"), PARITY_SCHEMA);
}

// @spec CAP-11#5.2, CAP-11#15.4
#[test]
fn feature_tables_match_ts() {
    let js = read("sdk/ts/src/index.js");
    assert_eq!(quoted_between(&js, "export const KNOWN_FEATURES = Object.freeze([", "]);"), KNOWN_FEATURES);
    let pairs: Vec<(String, String)> = {
        let from = js.find("export const METHOD_FEATURES = Object.freeze({").unwrap();
        let body = &js[from..from + js[from..].find("});").unwrap()];
        body.lines()
            .filter_map(|l| {
                let (k, v) = l.trim().trim_end_matches(',').split_once(": ")?;
                Some((k.to_owned(), v.trim_matches('\'').to_owned()))
            })
            .collect()
    };
    let ours: Vec<(String, String)> = METHOD_FEATURES.iter().map(|(m, f)| ((*m).to_owned(), (*f).to_owned())).collect();
    assert_eq!(pairs, ours);
    let mutations = quoted_between(&js, "const MUTATIONS = new Set([", "]);");
    assert_eq!(mutations, MUTATIONS);
}

// @spec CAP-11#5.1, CAP-11#5.2, CAP-11#15.4
#[test]
fn phase0_methods_cover_the_mock_server() {
    let mock = read("sdk/ts/test/mock-server.js");
    let methods = quoted_between(&mock, "export const PHASE0_METHODS = [", "];");
    assert!(!methods.is_empty());
    for m in &methods {
        assert!(PHASE0_METHODS.contains(&m.as_str()), "mock method {m} missing from PHASE0_METHODS");
        assert!(generate_schema(Some(m)).is_object(), "no schema for method {m}");
    }
}

// @spec CAP-11#9, CAP-11#15.3
#[test]
fn error_codes_cover_ts_and_cap11() {
    let dts = read("sdk/ts/src/index.d.ts");
    let from = dts.find("export type ErrorCode =").unwrap();
    let body = &dts[from..from + dts[from..].find(';').unwrap()];
    let ts: Vec<&str> = body.split('\'').skip(1).step_by(2).collect();
    // `transport` and `stale` are raised by the SDK itself, never sent by a server.
    for code in ts.iter().filter(|c| !matches!(**c, "transport" | "stale")) {
        let parsed = ErrorCode::parse(code).unwrap_or_else(|| panic!("TS error code {code} has no ErrorCode"));
        assert_eq!(serde_json::to_value(parsed).unwrap(), json!(code));
    }
    for c in ErrorCode::ALL {
        assert_eq!(serde_json::to_value(c).unwrap(), json!(c.as_str()));
        assert_eq!(serde_json::from_value::<ErrorCode>(json!(c.as_str())).unwrap(), c);
        assert_eq!(ErrorCode::parse(c.as_str()), Some(c));
    }
    for c in ["bad_args", "not_found", "no_build", "no_method", "parse", "unsupported", "conflict", "cancelled", "engine", "internal"] {
        assert!(ErrorCode::parse(c).is_some(), "{c}");
    }
}

/// The mock server's Phase 0 results (sdk/ts/test/mock-server.js `DEFAULT_HANDLERS`, with the
/// `schema` member the mock adds to every object result), as JSON.
// @spec CAP-11#15.4
fn mock_results() -> Vec<(&'static str, Value)> {
    vec![
        (
            "CapabilitiesResult",
            json!({
                "schema": "pob2/1", "protocol": "pob2-rpc/1", "schemas": ["pob2/1"],
                "methods": ["capabilities", "hello", "ping", "load", "info", "inspect", "groups", "builds", "drop", "selftest", "cancel"],
                "features": [], "version": "0.0.0-mock", "pack_hash": "packmock0001", "tree_versions": ["0_4", "0_5"],
                "platform": {"os": "linux", "arch": "x86_64", "target": "x86_64-unknown-linux-gnu"},
                "transport": "loopback-http", "limits": {"max_request_bytes": 67108864, "max_batch": 64}
            }),
        ),
        ("PingResult", json!({"schema": "pob2/1", "pong": true, "version": "0.0.0-mock", "boot_ms": 3, "workers": 4})),
        (
            "InfoResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1", "name": "build-xml", "class": "Witch", "ascendancy": "Lich",
                "level": 97, "treeVersion": "0_5", "allocatedNodes": 128, "mainSocketGroup": 8, "source": "xml", "load_ms": 12.5,
                "diagnostics": [
                    {"code": "tree.unknown_node", "severity": "warning", "cap": "CAP-04", "subject": "node:99999", "message": "node 99999 is not in tree 0_5", "location": "passives.hashes[3]"},
                    {"code": "import.unknown_base", "severity": "error", "cap": "CAP-02", "subject": "item:Weapon 1", "message": "unknown base \"Mystery Sceptre\"", "location": "items[0]"},
                    {"code": "parse.unparsed_line", "severity": "info", "cap": "CAP-03", "subject": "item:Helmet", "message": "line not parsed: \"+1 to nothing\""}
                ]
            }),
        ),
        (
            "InspectResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1",
                "items": [
                    {"slot": "Weapon 1", "name": "Mystery Sceptre", "base": "Mystery Sceptre", "status": "unresolved"},
                    {"slot": "Helmet", "name": "Doom Crown", "base": "Hubris Circlet", "status": "resolved"}
                ],
                "runes": [{"slot": "Helmet", "index": 0, "name": "Greater Iron Rune", "status": "resolved"}],
                "gems": [{"group": 8, "id": "Metadata/Items/Gems/SkillGemInfernalLegionSupportThree", "name": "Infernal Legion", "status": "resolved"}],
                "tree": {"version": "0_5", "allocated": 128, "ws1": 4, "ws2": 3, "unknown": [99999]},
                "config": [{"var": "enemyIsBoss", "value": "Pinnacle", "status": "resolved"}],
                "diagnostics": [{"code": "import.unknown_base", "severity": "error", "cap": "CAP-02", "subject": "item:Weapon 1", "message": "unknown base \"Mystery Sceptre\"", "location": "items[0]"}]
            }),
        ),
        (
            "GroupsResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1",
                "groups": [
                    {"index": 1, "label": "Raise Spectre", "slot": "Body Armour", "enabled": true, "includeInFullDPS": true, "gems": ["Raise Spectre", "Infernal Legion"], "main": false},
                    {"index": 8, "label": "Contagion", "slot": "Gloves", "enabled": true, "includeInFullDPS": true, "gems": ["Contagion"], "main": true}
                ]
            }),
        ),
        ("BuildsResult", json!({"schema": "pob2/1", "builds": [{"build_id": "b1", "snapshot_id": "s1", "name": "build-xml"}]})),
        ("DropResult", json!({"schema": "pob2/1", "dropped": "b1"})),
        ("CancelResult", json!({"schema": "pob2/1", "ok": true})),
        (
            "SelftestResult",
            json!({
                "schema": "pob2/1", "passed": 2, "failed": 0, "platform": {"os": "linux", "arch": "x86_64", "target": "x86_64-unknown-linux-gnu"},
                "checks": [{"name": "format sniffing", "ok": true, "detail": "xml/json/code"}, {"name": "loopback round trip", "ok": true}]
            }),
        ),
        ("RpcError", json!({"id": 3, "error": {"code": "not_found", "message": "no build b9"}})),
        ("RpcError", json!({"id": null, "error": {"code": "parse", "message": "invalid JSON"}})),
        ("RpcResponse", json!({"jsonrpc": "2.0", "id": 1, "result": {"pong": true}, "ms": 0.1})),
        ("RpcRequest", json!({"id": 7, "method": "load", "params": {"xml": "<PathOfBuilding2/>", "name": "x"}})),
        ("RpcNotification", json!({"method": "snapshot_changed", "params": {"build_id": "b1", "snapshot_id": "s2", "cause": "load"}})),
        ("SnapshotChanged", json!({"build_id": "b1", "snapshot_id": "s2", "cause": "load"})),
        ("ProgressParams", json!({"id": 5, "done": 3, "total": 10, "partial_rows": [{"id": 1}]})),
    ]
}

/// Deserialize `v` as `T`, re-serialize, and require the mock's members to survive unchanged
/// (the typed side may add defaulted `schema` / `diagnostics`).
// @spec CAP-11#15.4
fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) -> Value {
    let typed: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("deserialize {v}: {e}"));
    let back = serde_json::to_value(&typed).unwrap();
    for (k, want) in v.as_object().unwrap() {
        let got = back.get(k).unwrap_or_else(|| panic!("member {k} dropped in round trip"));
        // JSON numbers compare by value (`3` and `3.0` are the same number).
        let same = got == want || matches!((got.as_f64(), want.as_f64()), (Some(a), Some(b)) if a == b);
        assert!(same, "member {k} changed in round trip: {got} vs {want}");
    }
    back
}

// @spec CAP-11#5.1, CAP-11#5.2, CAP-11#15.4
#[test]
fn mock_server_results_validate_and_round_trip() {
    for (def, v) in mock_results() {
        assert_valid(def, &v);
        let back = match def {
            "CapabilitiesResult" => round_trip::<CapabilitiesResult>(&v),
            "PingResult" => round_trip::<PingResult>(&v),
            "InfoResult" => round_trip::<InfoResult>(&v),
            "InspectResult" => round_trip::<InspectResult>(&v),
            "GroupsResult" => round_trip::<GroupsResult>(&v),
            "BuildsResult" => round_trip::<BuildsResult>(&v),
            "DropResult" => round_trip::<DropResult>(&v),
            "CancelResult" => round_trip::<CancelResult>(&v),
            "SelftestResult" => round_trip::<SelftestResult>(&v),
            "RpcError" => round_trip::<RpcError>(&v),
            "RpcResponse" => round_trip::<RpcResponse>(&v),
            "RpcRequest" => round_trip::<RpcRequest>(&v),
            "RpcNotification" => round_trip::<RpcNotification>(&v),
            "SnapshotChanged" => round_trip::<SnapshotChanged>(&v),
            "ProgressParams" => round_trip::<ProgressParams>(&v),
            other => panic!("no round trip for {other}"),
        };
        assert_valid(def, &back);
    }
    // The mock capabilities pass the TS compatibility check's Rust twin.
    let caps: CapabilitiesResult = serde_json::from_value(mock_results()[0].1.clone()).unwrap();
    assert!(caps.check_compatibility().is_none());
    assert!(caps.supports("inspect") && caps.supports("hello") && !caps.supports("breakdown") && !caps.supports("summary"));
}

// @spec CAP-11#5.2, CAP-11#6.3, CAP-11#11, CAP-11#15.4
#[test]
fn every_rust_result_carries_schema() {
    let doc = moonlaif();
    let id = Identity::build("b1", "s1");
    let values = [
        serde_json::to_value(CapabilitiesResult::for_pack(pack(), "in-process")).unwrap(),
        serde_json::to_value(build::info(doc, id.clone(), 1.0, Some(pack().pack_hash()))).unwrap(),
        serde_json::to_value(build::inspect(doc, id.clone(), Some(pack().pack_hash()))).unwrap(),
        serde_json::to_value(build::groups(doc, id, Some(pack().pack_hash()))).unwrap(),
        serde_json::to_value(SelftestResult::from_checks(vec![SelftestCheck::new("x", true, None)], None)).unwrap(),
    ];
    for v in &values {
        assert_eq!(v["schema"], SCHEMA, "{v}");
        assert!(v["diagnostics"].is_array(), "{v}");
    }
    for v in &values[1..4] {
        assert_eq!(v["build_id"], "b1");
        assert_eq!(v["snapshot_id"], "s1");
        assert_eq!(v["pack_hash"], pack().pack_hash());
    }
}

// @spec CAP-11#6.2, CAP-13#5
#[test]
fn ui_info_keys_are_emitted() {
    // ui/src/app.js INFO_KEYS: the Info panel's ordered keys.
    let app = read("ui/src/app.js");
    let keys = quoted_between(&app, "const INFO_KEYS = [", "];");
    let v = serde_json::to_value(build::info(moonlaif(), Identity::build("b1", "s1"), 1.0, Some(pack().pack_hash()))).unwrap();
    for k in &keys {
        assert!(v.get(k).is_some(), "info lacks UI key {k}: {v}");
    }
}
