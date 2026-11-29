//! Phase 6 Part 1 contract tests (CAP-11 §5.3 / §6.2 / §7.2 / §8, CAP-09 §4 / §5 / §6.2):
//! `whatif` (CLI + RPC, Scorecard, Red Flags, BaseSnapshot reuse), `hover_delta` (path, orphans,
//! Edit swap, latest-wins coalescing), `search` (CLI + RPC, exact match spans), `subscribe` with
//! `snapshot_changed` over a real loopback WebSocket, and `cancel`.

use pob2_cli::server::{preflight, CallCtx, CancelToken};
use pob2_cli::{client, Engine, EngineOptions};
use pob2_data::Pack;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

/// Unallocated node two steps from the moonlaif tree (path `[752, 9065]`).
const UNALLOC: u32 = 752;
/// Allocated moonlaif node whose removal orphans six others.
const ALLOC: u32 = 11672;
const ALLOC_ORPHANS: [u32; 6] = [116, 3215, 6715, 41372, 48030, 62436];
/// Allocated moonlaif node whose removal leaves the gear's Int requirement unmet.
const INT_NODE: u32 = 1433;
/// An allocated leaf (no orphans).
const LEAF: u32 = 17229;

// @spec CAP-12#6.4
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

// @spec CAP-12#6.4
fn pack_path() -> String {
    repo().join("packs/poe2-0_5.pack").display().to_string()
}

// @spec CAP-12#6.4
fn moonlaif() -> String {
    std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap()
}

/// An in-process engine with the repo pack and rule files, moonlaif loaded as `b1`.
// @spec CAP-11#4, CAP-12#6.4
fn engine() -> Engine {
    let p = repo().join("packs/poe2-0_5.pack");
    let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
    let opts = EngineOptions { pack_path: Some(p.display().to_string()), rules_dir: Some(repo().join("packs")), ..EngineOptions::default() };
    let e = Engine::new(Arc::new(pack), opts);
    e.load(&moonlaif(), None).unwrap();
    e
}

/// Run the `pob2` binary with the repo pack: `(exit code, stdout JSON)`.
// @spec CAP-11#6.2, CAP-11#6.3
fn pob2(args: &[&str]) -> (i32, Value) {
    let pp = pack_path();
    let out = Command::new(env!("CARGO_BIN_EXE_pob2")).current_dir(repo()).args(args).args(["--pack", pp.as_str()]).env_remove("POB2_PACK").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let v = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?} / {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), v)
}

// @spec CAP-11#9
fn code(r: &Result<Value, pob2_sdk::ErrorObject>) -> String {
    serde_json::to_value(r.as_ref().unwrap_err().code).unwrap().as_str().unwrap().to_owned()
}

// @spec CAP-11#7.1
fn result(r: &Value) -> &Value {
    assert!(r.get("error").is_none(), "unexpected error: {r}");
    &r["result"]
}

// ---------------------------------------------------------------------------
// whatif
// ---------------------------------------------------------------------------

// @spec CAP-11#7.2, CAP-09#4, CAP-09#5, CAP-09#6.2, CAP-11#7.3
#[test]
fn whatif_rpc_scorecard_red_flags_and_snapshot_reuse() {
    let e = engine();
    assert_eq!(e.snapshot_builds(), 0, "snapshots are lazy");
    let caps = e.call("capabilities", json!({})).unwrap();
    for m in ["whatif", "hover_delta", "search", "subscribe"] {
        assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "{m} advertised");
    }
    for f in ["hover_delta", "subscribe"] {
        assert!(caps["features"].as_array().unwrap().iter().any(|x| x == f), "feature {f}");
    }
    assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == "nodepower"), "Part 2 serves the sweeps");
    assert_eq!(code(&e.call("nodepower", json!({ "build": "b99" }))), "not_found");
    assert_eq!(code(&e.call("whatif", json!({}))), "bad_args", "no edits");

    // v0 `remove`: the scorecard (5 dimensions) and the attribute red flag, verbatim.
    let w = e.call("whatif", json!({ "remove": [INT_NODE], "fulldps": false, "stats": ["Life", "Mana"] })).unwrap();
    assert_eq!((w["build_id"].as_str(), w["snapshot_id"].as_str()), (Some("b1"), Some("s1")));
    assert_eq!(w["stats"], json!(["Life", "Mana"]));
    assert_eq!((w["before"]["Mana"].as_f64(), w["after"]["Mana"].as_f64(), w["delta"]["Mana"].as_f64()), (Some(912.0), Some(903.0), Some(-9.0)), "{w}");
    assert_eq!(w["delta"]["Life"].as_f64(), Some(0.0));
    assert!((w["pct"]["Mana"].as_f64().unwrap() - (-9.0 / 912.0 * 100.0)).abs() < 1e-9, "{w}");
    let dims: Vec<&str> = w["scorecard"]["dimensions"].as_array().unwrap().iter().map(|d| d["dimension"].as_str().unwrap()).collect();
    assert_eq!(dims, pob2_sdk::SCORECARD_DIMENSIONS.to_vec());
    assert_eq!(w["red_flags"], json!([{ "code": "attribute_unmet", "severity": "error", "message": "Int 152 is below the 157 required by equipped gear", "subject": "Int", "stat": "Int", "value": 152.0, "limit": 157.0 }]));
    assert_eq!(w["edits"], json!([{ "kind": "remove_nodes", "ids": [INT_NODE] }]));
    assert_eq!(e.snapshot_builds(), 1);

    // The same base answers every later query: other stats, other edits, no scorecard, a
    // session revision 0 (shares the build's cache).
    let w2 = e.call("whatif", json!({ "edits": [{ "kind": "remove_nodes", "ids": [ALLOC] }], "fulldps": false, "stats": ["Life"], "scorecard": false })).unwrap();
    assert_eq!(w2["delta"]["Life"].as_f64(), Some(-10.0), "{w2}");
    assert!(w2.get("scorecard").is_none() && w2["red_flags"] == json!([]), "{w2}");
    let open = e.call("session_open", json!({})).unwrap();
    let sid = open["session"].as_str().unwrap().to_owned();
    let w3 = e.call("whatif", json!({ "session": sid, "remove": [ALLOC], "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!((w3["session"].as_str(), w3["revision"].as_u64(), w3["delta"]["Life"].as_f64()), (Some(sid.as_str()), Some(0), Some(-10.0)));
    assert_eq!(e.snapshot_builds(), 1, "base snapshot reused across repeated queries");

    // Default stats without Full DPS skip the Full DPS selectors; an explicit one errors.
    let d = e.call("whatif", json!({ "remove": [ALLOC], "fulldps": false })).unwrap();
    assert!(!d["stats"].as_array().unwrap().iter().any(|s| s == "FullDPS" || s == "IL"), "{d}");
    assert_eq!(d["delta"]["TotalEHP"].as_f64().map(|x| x < 0.0), Some(true), "{d}");
    let err = e.call("whatif", json!({ "remove": [ALLOC], "fulldps": false, "stats": ["FullDPS"] })).unwrap_err();
    assert_eq!(err.data.unwrap()["diagnostic"]["code"], "sweep.stat_needs_fulldps");
    assert_eq!(e.snapshot_builds(), 1);

    // A Full DPS base is another snapshot; a mutation publishes a new Snapshot (and cache).
    let f = e.call("whatif", json!({ "remove": [ALLOC] })).unwrap();
    assert!(f["stats"].as_array().unwrap().iter().any(|s| s == "FullDPS"), "{f}");
    assert_eq!(e.snapshot_builds(), 2);
    e.call("whatif", json!({ "remove": [ALLOC], "stats": ["Life"] })).unwrap();
    assert_eq!(e.snapshot_builds(), 2);
    e.call("set_main", json!({ "group": 5 })).unwrap();
    let m = e.call("whatif", json!({ "remove": [ALLOC], "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!(m["snapshot_id"], "s2");
    assert_eq!(e.snapshot_builds(), 3);

    // Session edits: a new revision needs its own base; commit carries it over to the build.
    let ap = e.call("session_apply", json!({ "session": sid, "base_revision": 0, "edits": [{ "kind": "remove_nodes", "ids": [LEAF] }] })).unwrap();
    assert_eq!(ap["revision"], 1);
    let n = e.snapshot_builds();
    e.call("whatif", json!({ "session": sid, "remove": [ALLOC], "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!(e.snapshot_builds(), n + 1);
    let c = e.call("session_commit", json!({ "session": sid })).unwrap();
    let after = e.call("whatif", json!({ "remove": [ALLOC], "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!(after["snapshot_id"], c["snapshot_id"]);
    assert_eq!(e.snapshot_builds(), n + 1, "the committed revision's base snapshot is reused");

    // Errors: unknown node, bad weapon set, revision without session.
    assert_eq!(code(&e.call("whatif", json!({ "remove": [999999], "fulldps": false }))), "not_found");
    assert_eq!(code(&e.call("whatif", json!({ "remove": [ALLOC], "weapon_set": 3 }))), "bad_args");
    assert_eq!(code(&e.call("whatif", json!({ "remove": [ALLOC], "revision": 1 }))), "bad_args");
}

// @spec CAP-11#7.2, CAP-11#9, CAP-11#12
#[test]
fn whatif_and_cancel_honour_tokens() {
    let e = engine();
    let p: pob2_sdk::WhatifParams = serde_json::from_value(json!({ "remove": [ALLOC], "fulldps": false, "stats": ["Life"] })).unwrap();
    let live = CancelToken::new();
    assert_eq!(e.whatif(&p, &live).unwrap().delta["Life"], Some(-10.0));
    // A request whose token is tripped never returns a result.
    let hub = e.hub();
    let conn = hub.new_conn();
    let token = hub.register(conn, "7");
    assert!(hub.cancel(conn, "7"));
    let err = e.whatif(&p, &token).unwrap_err();
    assert_eq!((serde_json::to_value(err.code).unwrap(), err.data.unwrap()["reason"].clone()), (json!("cancelled"), json!("cancelled")));
    hub.finish(conn, "7", &token);
    // `cancel` over a connection context: CancelResult { ok } for in-flight / unknown ids.
    let ctx = CallCtx::on(conn, None);
    hub.register(conn, "42");
    let o = e.handle_text_in(r#"{"id":1,"method":"cancel","params":{"id":42}}"#, "test", &ctx).unwrap();
    assert_eq!((o.response["result"]["ok"].as_bool(), o.response["result"]["schema"].as_str()), (Some(true), Some("pob2/1")));
    let o = e.handle_text_in(r#"{"id":2,"method":"cancel","params":{"id":43}}"#, "test", &ctx).unwrap();
    assert_eq!(o.response["result"]["ok"], false);
    // The cancelled request 42 then answers `cancelled` without running.
    let o = e.handle_text_in(r#"{"id":42,"method":"whatif","params":{"remove":[11672],"fulldps":false}}"#, "test", &ctx).unwrap();
    assert_eq!((o.response["error"]["code"].as_str(), o.response["error"]["data"]["reason"].as_str()), (Some("cancelled"), Some("cancelled")));
    assert_eq!(hub.inflight_len(), 0, "finished requests leave the registry");
    // Without a connection nothing is in flight.
    assert_eq!(e.call("cancel", json!({ "id": 42 })).unwrap()["ok"], false);
}

// @spec CAP-11#6.2, CAP-11#6.3, CAP-09#5
#[test]
fn whatif_cli_one_shot() {
    let (c, v) = pob2(&["whatif", "fixtures/moonlaif.char.json", "--remove", &INT_NODE.to_string(), "--stat", "Life,Mana", "--no-fulldps", "--scorecard"]);
    assert_eq!(c, 0, "{v}");
    assert_eq!(v["delta"], json!({ "Life": 0.0, "Mana": -9.0 }));
    assert_eq!(v["red_flags"][0]["code"], "attribute_unmet");
    assert_eq!(v["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5));
    assert!(v.get("build_id").is_none() && v.get("snapshot_id").is_none(), "one-shot output has no server identity");
    assert!(v["wall_ms"].as_f64().unwrap() > 0.0);
    // Without --scorecard the CLI omits it; --add takes comma lists and node names compose too.
    let (c, v) = pob2(&["whatif", "fixtures/moonlaif.char.json", "--add", "752,9065", "--stat", "Life", "--fulldps", "none"]);
    assert_eq!(c, 0, "{v}");
    assert!(v.get("scorecard").is_none(), "{v}");
    assert_eq!(v["edits"], json!([{ "kind": "add_nodes", "ids": [752, 9065] }]));
    // Structured errors exit 1; a missing overlay is a usage error (exit 2, stderr).
    let (c, v) = pob2(&["whatif", "fixtures/moonlaif.char.json", "--remove", "999999", "--no-fulldps"]);
    assert_eq!((c, v["error"]["code"].as_str()), (1, Some("not_found")), "{v}");
    let out = Command::new(env!("CARGO_BIN_EXE_pob2")).current_dir(repo()).args(["whatif", "fixtures/moonlaif.char.json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("whatif needs at least one of"));
}

// ---------------------------------------------------------------------------
// hover_delta
// ---------------------------------------------------------------------------

// @spec CAP-11#5.3, CAP-09#5, CAP-04#5, CAP-09#6.2
#[test]
fn hover_delta_path_orphans_and_swap() {
    let e = engine();
    // Unallocated: the shortest path is evaluated as `add`.
    let h = e.call("hover_delta", json!({ "node": UNALLOC, "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!((h["node"].as_u64(), h["action"].as_str(), h["path"].clone(), h["path_cost"].as_u64()), (Some(752), Some("add"), json!([752, 9065]), Some(2)), "{h}");
    assert_eq!(h["orphans"], json!([]));
    assert_eq!(h["edits"], json!([{ "kind": "add_nodes", "ids": [752, 9065], "mode": 0 }]));
    // Allocated: the node and its orphans are evaluated as `remove`.
    let r = e.call("hover_delta", json!({ "node": ALLOC, "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!((r["action"].as_str(), r["path"].clone(), r["path_cost"].as_u64(), r["orphans"].clone()), (Some("remove"), json!([ALLOC]), Some(7), json!(ALLOC_ORPHANS)), "{r}");
    assert_eq!(r["delta"]["Life"].as_f64(), Some(-10.0));
    let mut ids = vec![ALLOC];
    ids.extend(ALLOC_ORPHANS);
    assert_eq!(r["edits"], json!([{ "kind": "remove_nodes", "ids": ids }]));
    // An Edit list previews a swap (`path_cost: null`).
    let s = e.call("hover_delta", json!({ "edits": [{ "kind": "remove_nodes", "ids": [LEAF] }, { "kind": "add_nodes", "ids": [752, 9065] }], "fulldps": false, "stats": ["Life"] })).unwrap();
    assert_eq!((s["action"].as_str(), s["path"].clone(), s["path_cost"].clone()), (Some("edits"), json!([]), Value::Null), "{s}");
    assert!(s.get("node").is_none());
    assert_eq!(s["edits"].as_array().map(Vec::len), Some(2));
    assert_eq!(e.snapshot_builds(), 1, "every hover reuses one base snapshot");
    // Errors: granted / class-start nodes, bad mode, nothing to hover.
    let g = e.call("hover_delta", json!({ "node": 1546, "fulldps": false }));
    assert_eq!(code(&g), "bad_args");
    assert_eq!(g.unwrap_err().data.unwrap()["diagnostic"]["code"], "tree.not_removable");
    assert_eq!(code(&e.call("hover_delta", json!({ "node": UNALLOC, "mode": 3 }))), "bad_args");
    assert_eq!(code(&e.call("hover_delta", json!({}))), "bad_args");
    assert_eq!(code(&e.call("hover_delta", json!({ "edits": [] }))), "bad_args");
}

// @spec CAP-11#5.3, CAP-11#7.2, CAP-11#12
#[test]
fn hover_delta_latest_wins_coalescing() {
    let e = engine();
    let hub = e.hub();
    let conn = hub.new_conn();
    // Three hovers with one coalesce key arrive before any runs: only the newest answers.
    let reqs: Vec<String> = [(1, 752), (2, ALLOC), (3, LEAF)]
        .iter()
        .map(|(id, node)| json!({ "id": id, "method": "hover_delta", "params": { "node": node, "coalesce": "hover", "fulldps": false, "stats": ["Life"] } }).to_string())
        .collect();
    for r in &reqs {
        assert!(preflight(hub, conn, r).is_none());
    }
    let ctx = CallCtx::on(conn, None);
    let out: Vec<Value> = reqs.iter().map(|r| e.handle_text_in(r, "test", &ctx).unwrap().response).collect();
    for o in &out[..2] {
        assert_eq!((o["error"]["code"].as_str(), o["error"]["data"]["reason"].as_str()), (Some("cancelled"), Some("coalesced")), "{o}");
    }
    assert_eq!((out[2]["result"]["node"].as_u64(), out[2]["result"]["action"].as_str()), (Some(u64::from(LEAF)), Some("remove")), "{}", out[2]);
    assert_eq!(e.snapshot_builds(), 1, "superseded hovers never built anything extra");
    // Another key, or no key, is independent.
    let other = json!({ "id": 4, "method": "hover_delta", "params": { "node": 752, "coalesce": "other", "fulldps": false, "stats": ["Life"] } }).to_string();
    preflight(hub, conn, &other);
    assert_eq!(e.handle_text_in(&other, "test", &ctx).unwrap().response["result"]["action"], "add");
    assert_eq!(hub.inflight_len(), 0);
}

// ---------------------------------------------------------------------------
// search
// ---------------------------------------------------------------------------

// @spec CAP-11#8, CAP-11#7.2
#[test]
fn search_rpc_domains_and_spans() {
    let e = engine();
    let g = e.call("search", json!({ "query": "fire", "in": "gems", "limit": 2 })).unwrap();
    assert_eq!((g["in"].as_str(), g["query"].as_str()), (Some("gems"), Some("fire")));
    assert_eq!(g["results"][0]["name"], "Fire Attunement");
    assert_eq!(g["results"][0]["match_spans"], json!([{ "field": "name", "start": 0, "end": 4 }]));
    assert_eq!(g["results"].as_array().map(Vec::len), Some(2));
    let u = e.call("search", json!({ "query": "FIRE", "in": "uniques", "limit": 1 })).unwrap();
    assert_eq!((u["results"][0]["name"].as_str(), u["results"][0]["domain"].as_str()), (Some("Fireflower"), Some("uniques")));
    assert_eq!(u["results"][0]["match_spans"][0], json!({ "field": "name", "start": 0, "end": 4 }));
    let b = e.call("search", json!({ "query": "fire", "in": "bases", "limit": 2 })).unwrap();
    assert_eq!(b["results"][1]["name"], "Blackfire Crossbow");
    assert_eq!(b["results"][1]["match_spans"], json!([{ "field": "name", "start": 5, "end": 9 }]), "substring span in code points");
    let r = e.call("search", json!({ "query": "fire", "in": "runes", "limit": 1 })).unwrap();
    assert_eq!((r["results"][0]["domain"].as_str(), r["results"][0]["match_spans"][0]["field"].as_str()), (Some("runes"), Some("lines.0")));
    // Nodes: name + stat-line spans; with a build, hits carry alloc / dist.
    let n = e.call("search", json!({ "query": "fire damage", "build": "b1", "limit": 2 })).unwrap();
    let hit = &n["results"][0];
    assert_eq!((hit["name"].as_str(), hit["type"].as_str(), hit["alloc"].as_bool(), hit["dist"].as_u64()), (Some("Fire Damage"), Some("normal"), Some(false), Some(1)), "{hit}");
    assert_eq!(hit["match_spans"], json!([{ "field": "name", "start": 0, "end": 11 }, { "field": "stats.0", "start": 14, "end": 25 }]));
    let plain = e.call("search", json!({ "query": "fire damage", "limit": 2 })).unwrap();
    assert!(plain["results"][0].get("alloc").is_none(), "no build, no annotation");
    let all = e.call("search", json!({ "query": "fire", "in": "all", "limit": 50 })).unwrap();
    let domains: std::collections::BTreeSet<&str> = all["results"].as_array().unwrap().iter().map(|h| h["domain"].as_str().unwrap()).collect();
    assert!(domains.contains("nodes") && domains.contains("gems"), "{domains:?}");
    assert_eq!(code(&e.call("search", json!({ "query": " " }))), "bad_args");
    assert_eq!(code(&e.call("search", json!({ "query": "x", "in": "mods" }))), "bad_args");
}

// @spec CAP-11#6.2, CAP-11#8
#[test]
fn search_cli_one_shot() {
    let (c, v) = pob2(&["search", "fire", "--in", "gems", "--limit", "1"]);
    assert_eq!(c, 0, "{v}");
    assert_eq!(v["results"].as_array().map(Vec::len), Some(1));
    assert_eq!(v["results"][0]["match_spans"], json!([{ "field": "name", "start": 0, "end": 4 }]));
    let (c, v) = pob2(&["search", "fixtures/moonlaif.char.json", "fire damage", "--limit", "2"]);
    assert_eq!(c, 0, "{v}");
    assert_eq!((v["results"][0]["alloc"].as_bool(), v["results"][0]["dist"].as_u64()), (Some(false), Some(1)), "{v}");
    let (c, v) = pob2(&["search", "x", "--in", "mods"]);
    assert_eq!((c, v["error"]["code"].as_str()), (1, Some("bad_args")));
}

// ---------------------------------------------------------------------------
// subscribe + snapshot_changed + cancel over a real loopback WebSocket
// ---------------------------------------------------------------------------

/// A `pob2 serve --http 127.0.0.1:0` child: `(child, addr, token)`.
// @spec CAP-11#7.1
fn http_server() -> (Child, SocketAddr, String) {
    let pp = pack_path();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pob2"))
        .current_dir(repo())
        .args(["serve", "--http", "127.0.0.1:0", "--pack", pp.as_str()])
        .env_remove("POB2_PACK")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap()).read_line(&mut line).unwrap();
    let r: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
    assert_eq!(r["transport"], "loopback-http", "{r}");
    (child, r["endpoint"].as_str().unwrap().parse().unwrap(), r["token"].as_str().unwrap().to_owned())
}

// @spec CAP-11#7.1
fn ws(addr: SocketAddr, token: &str) -> client::WsClient {
    client::ws_connect(addr, &format!("/ws?token={token}"), &[]).unwrap().unwrap()
}

// @spec CAP-11#7.1
fn recv(w: &mut client::WsClient) -> Value {
    serde_json::from_str(&w.recv_text().unwrap()).unwrap()
}

// @spec CAP-11#5.3, CAP-11#7.1, CAP-11#7.2, CAP-11#7.3, CAP-11#9, CAP-11#12, CAP-13#6.4
#[test]
fn subscribe_snapshot_changed_and_cancel_over_websocket() {
    let (mut child, addr, token) = http_server();
    let mut a = ws(addr, &token);
    let mut b = ws(addr, &token);
    assert_eq!(result(&b.call(&json!({ "id": 1, "method": "load", "params": { "json": moonlaif() } })).unwrap())["build_id"], "b1");
    // `subscribe` needs a streaming transport: POST /rpc answers `unsupported`.
    let r = client::post_rpc(addr, Some(&token), &json!({ "id": 2, "method": "subscribe", "params": { "build": "b1" } })).unwrap().json().unwrap();
    assert_eq!(r["error"]["code"], "unsupported", "{r}");
    assert_eq!(a.call(&json!({ "id": 3, "method": "subscribe", "params": { "build": "b9" } })).unwrap()["error"]["code"], "not_found");
    assert_eq!(a.call(&json!({ "id": 4, "method": "subscribe", "params": { "events": ["nope"] } })).unwrap()["error"]["code"], "bad_args");
    let s = a.call(&json!({ "id": 5, "method": "subscribe", "params": { "build": "b1" } })).unwrap();
    assert_eq!((result(&s)["subscribed"].as_bool(), result(&s)["events"].clone()), (Some(true), json!(["snapshot_changed"])), "{s}");

    // A mutation on another connection notifies A; B gets its response.
    let sm = b.call(&json!({ "id": 6, "method": "set_main", "params": { "group": 5 } })).unwrap();
    assert_eq!(result(&sm)["snapshot_id"], "s2");
    let n = recv(&mut a);
    assert_eq!((n["method"].as_str(), n["params"]["build_id"].as_str(), n["params"]["snapshot_id"].as_str(), n["params"]["cause"].as_str()), (Some("snapshot_changed"), Some("b1"), Some("s2"), Some("set_main")), "{n}");
    assert_eq!(n["params"]["build_hash"].as_str().map(str::len), Some(40), "SHA-1 of the XML export");
    // A mutation over POST /rpc reaches the WebSocket subscriber too.
    let al = client::post_rpc(addr, Some(&token), &json!({ "id": 7, "method": "deallocate", "params": { "ids": [LEAF] } })).unwrap().json().unwrap();
    assert_eq!(result(&al)["snapshot_id"], "s3");
    let n = recv(&mut a);
    assert_eq!((n["params"]["cause"].as_str(), n["params"]["snapshot_id"].as_str()), (Some("deallocate"), Some("s3")), "{n}");
    // On the subscriber's own connection the response comes first, then the notification.
    let sf = a.call(&json!({ "id": 8, "method": "set_fulldps", "params": { "groups": [4] } })).unwrap();
    assert_eq!(result(&sf)["snapshot_id"], "s4");
    assert_eq!(recv(&mut a)["params"]["cause"], "set_fulldps");
    // Session subscribers see revisions.
    let open = b.call(&json!({ "id": 9, "method": "session_open" })).unwrap();
    let sid = result(&open)["session"].as_str().unwrap().to_owned();
    assert_eq!(result(&a.call(&json!({ "id": 10, "method": "subscribe", "params": { "session": sid } })).unwrap())["session"], json!(sid));
    let ap = b.call(&json!({ "id": 11, "method": "session_apply", "params": { "session": sid, "base_revision": 0, "edits": [{ "kind": "set_main", "group": 4 }] } })).unwrap();
    assert_eq!(result(&ap)["revision"], 1);
    let n = recv(&mut a);
    assert_eq!((n["params"]["cause"].as_str(), n["params"]["session"].as_str(), n["params"]["revision"].as_u64()), (Some("session_apply"), Some(sid.as_str()), Some(1)), "{n}");

    // `cancel`: a heavy full-tree `nodepower` Power Report sweep on 1 worker thread is cancelled
    // while it runs (takes >500ms even on fast 16-core CPUs, aborts in milliseconds on cancel);
    // the cancel answers first, the request answers `cancelled`; an unknown id is `ok: false`.
    b.send_text(&json!({ "id": 50, "method": "nodepower", "params": { "stat": "FullDPS", "path": true, "preset": "uber", "threads": 1 } }).to_string()).unwrap();
    std::thread::sleep(Duration::from_millis(25));
    b.send_text(&json!({ "id": 51, "method": "cancel", "params": { "id": 50 } }).to_string()).unwrap();
    let c = recv(&mut b);
    assert_eq!((c["id"].as_u64(), c["result"]["ok"].as_bool()), (Some(51), Some(true)), "{c}");
    let w = recv(&mut b);
    assert_eq!((w["id"].as_u64(), w["error"]["code"].as_str(), w["error"]["data"]["reason"].as_str()), (Some(50), Some("cancelled"), Some("cancelled")), "{w}");
    assert_eq!(b.call(&json!({ "id": 52, "method": "cancel", "params": { "id": 50 } })).unwrap()["result"]["ok"], false, "finished requests are not in flight");

    // Latest-wins over the wire: a batch of hovers with one coalesce key answers only the last.
    let batch = b
        .call(&json!([
            { "id": 60, "method": "hover_delta", "params": { "node": UNALLOC, "coalesce": "hover", "fulldps": false, "stats": ["Life"] } },
            { "id": 61, "method": "hover_delta", "params": { "node": ALLOC, "coalesce": "hover", "fulldps": false, "stats": ["Life"] } }
        ]))
        .unwrap();
    assert_eq!((batch[0]["error"]["code"].as_str(), batch[0]["error"]["data"]["reason"].as_str()), (Some("cancelled"), Some("coalesced")), "{batch}");
    assert_eq!(result(&batch[1])["action"], "remove");

    // Closing A drops its subscriptions; the server keeps serving B.
    a.close().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(result(&b.call(&json!({ "id": 70, "method": "set_main", "params": { "group": 4 } })).unwrap())["snapshot_id"], "s5");
    assert_eq!(result(&b.call(&json!({ "id": 99, "method": "shutdown" })).unwrap())["bye"], true);
    let _ = child.stdin.take().map(|mut s| s.flush());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "server did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// @spec CAP-09#3, CAP-09#5, CAP-11#5.3, CAP-11#9
#[test]
fn red2_b1_b3_w6_session_and_whatif_regressions() {
    let e = engine();

    // B3: whatif with scorecard: false still populates red_flags while omitting scorecard.
    let w = e.call("whatif", json!({ "remove": [INT_NODE], "fulldps": false, "stats": ["Life", "Mana"], "scorecard": false })).unwrap();
    assert!(w.get("scorecard").is_none(), "scorecard omitted when scorecard=false: {w}");
    assert_eq!(w["red_flags"][0]["code"], "attribute_unmet", "{w}");
    assert_eq!(w["red_flags"][0]["subject"], "Int", "{w}");

    // B1: session_apply replace_rune index is 1-based (index 0 rejected as bad_args, index 1 succeeds).
    let sid = e.call("session_open", json!({})).unwrap()["session"].as_str().unwrap().to_owned();
    let err = e.call("session_apply", json!({ "session": sid, "base_revision": 0, "edits": [{ "kind": "replace_rune", "slot": "Body Armour", "index": 0, "rune": "Desert Rune" }] })).unwrap_err();
    assert_eq!(err.code, pob2_sdk::ErrorCode::BadArgs, "index 0 must fail with bad_args: {err:?}");
    let ok = e.call("session_apply", json!({ "session": sid, "base_revision": 0, "edits": [{ "kind": "replace_rune", "slot": "Body Armour", "index": 1, "rune": "Desert Rune" }] })).unwrap();
    assert_eq!(ok["revision"], 1);

    // W6: session_apply add_support defaults to natural_max_level.max(1) (no gem_level_out_of_range).
    let sup = e.call("session_apply", json!({ "session": sid, "base_revision": 1, "edits": [{ "kind": "add_support", "group": 4, "gem": "Rapid Attacks I" }] })).unwrap();
    assert_eq!(sup["revision"], 2);
    let diags = sup["diagnostics"].as_array().cloned().unwrap_or_default();
    assert!(!diags.iter().any(|d| d["code"] == "import.gem_level_out_of_range"), "support level should use natural_max_level: {diags:?}");
}
