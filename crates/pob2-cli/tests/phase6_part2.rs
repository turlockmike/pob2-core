//! Phase 6 Part 2 contract tests (CAP-09 §6–§9, CAP-11 §6.2 / §7.1 / §7.2 / §11): `nodepower`
//! (CLI + RPC: depth, per-point, allocated, shard), `power-report` (pathValue / path /
//! path_steps), `heatmap` (HeatmapScale), `upgrade` (anoint / support / item with Scorecard and
//! red flags), streamed `progress` over a real loopback WebSocket, every Phase 6 method on a live
//! `pob2 serve --http 127.0.0.1:0` validated against `pob2_sdk::phase6`, and `--selftest` 13/13.

use pob2_cli::{client, Engine, EngineOptions};
use pob2_data::Pack;
use pob2_sdk::{DeltaResult, HeatmapResult, HoverDeltaResult, SearchResult, SubscribeResult, SweepResult, UpgradeResult};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Helmet swap candidate: a rare circlet with +80 Life (Life 1747 → 1832 on moonlaif).
const HELMET: &str = "Rarity: Rare\nDoom Crown\nTwig Circlet\n--------\n+80 to maximum Life";
/// Allocated moonlaif node whose removal leaves the gear's Int requirement unmet.
const INT_NODE: u32 = 1433;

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

// @spec CAP-11#7.1
fn result(r: &Value) -> &Value {
    assert!(r.get("error").is_none(), "unexpected error: {r}");
    &r["result"]
}

/// Ranks are 1..=n in order and `value` never increases down the table.
// @spec CAP-09#6.2
fn assert_ranked(rows: &[Value]) {
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r["rank"].as_u64(), Some(i as u64 + 1), "{r}");
    }
    for w in rows.windows(2) {
        assert!(w[0]["value"].as_f64().unwrap_or(f64::NEG_INFINITY) >= w[1]["value"].as_f64().unwrap_or(f64::NEG_INFINITY), "{} vs {}", w[0], w[1]);
    }
}

// ---------------------------------------------------------------------------
// nodepower / power-report
// ---------------------------------------------------------------------------

// @spec CAP-09#6, CAP-09#6.2, CAP-11#7.2
#[test]
fn nodepower_rpc_depth_per_point_allocated_and_shard() {
    let e = engine();
    let d1: SweepResult = serde_json::from_value(e.call("nodepower", json!({ "stat": "Life", "max_depth": 1, "fulldps": false })).unwrap()).unwrap();
    assert_eq!(d1.stat, "Life");
    assert!(!d1.rows.is_empty() && d1.rows.iter().all(|r| !r.alloc && r.dist == 1), "depth 1 = unallocated neighbours");
    let d2: SweepResult = serde_json::from_value(e.call("nodepower", json!({ "stat": "Life", "max_depth": 2, "fulldps": false, "limit": 500 })).unwrap()).unwrap();
    assert!(d2.candidates > d1.candidates && d2.rows.iter().any(|r| r.dist == 2), "depth 2 reaches further");
    // Per-point + allocated: Enhanced Barrier (allocated, Life +92) tops the table.
    let v = e.call("nodepower", json!({ "stat": "Life", "max_depth": 1, "per_point": true, "allocated": true, "fulldps": false, "limit": 3 })).unwrap();
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_ranked(rows);
    assert_eq!((rows[0]["id"].as_u64(), rows[0]["alloc"].as_bool(), rows[0]["value"].as_f64(), rows[0]["perPoint"].as_f64()), (Some(44299), Some(true), Some(92.0), Some(92.0)), "{v}");
    // Shards partition the candidates.
    let full = e.call("nodepower", json!({ "stat": "Life", "max_depth": 1, "fulldps": false, "limit": 1000 })).unwrap();
    let ids = |v: &Value| v["rows"].as_array().unwrap().iter().map(|r| r["id"].as_u64().unwrap()).collect::<std::collections::BTreeSet<_>>();
    let s0 = e.call("nodepower", json!({ "stat": "Life", "max_depth": 1, "fulldps": false, "limit": 1000, "shard": [0, 2] })).unwrap();
    let s1 = e.call("nodepower", json!({ "stat": "Life", "max_depth": 1, "fulldps": false, "limit": 1000, "shard": [1, 2] })).unwrap();
    assert!(ids(&s0).is_disjoint(&ids(&s1)));
    assert_eq!(ids(&s0).union(&ids(&s1)).copied().collect::<std::collections::BTreeSet<_>>(), ids(&full));
}

// @spec CAP-09#6, CAP-09#7, CAP-11#6.2
#[test]
fn nodepower_and_power_report_cli_one_shot() {
    let (c, v) = pob2(&["nodepower", "fixtures/moonlaif.char.json", "--stat", "Life", "--max-depth", "1", "--per-point", "--allocated", "--limit", "3", "--fulldps", "none"]);
    assert_eq!(c, 0, "{v}");
    let sw: SweepResult = serde_json::from_value(v.clone()).unwrap();
    assert_eq!((sw.rows.len(), sw.rows[0].id, sw.rows[0].per_point), (3, 44299, Some(92.0)));
    assert!(v.get("build_id").is_none(), "one-shot output has no server identity");
    let (c, v) = pob2(&["nodepower", "fixtures/moonlaif.char.json", "--stat", "Life", "--max-depth", "1", "--shard", "1/2", "--limit", "2", "--fulldps", "none"]);
    assert_eq!((c, v["rows"].as_array().map(Vec::len)), (0, Some(2)), "{v}");

    let (c, v) = pob2(&["power-report", "fixtures/moonlaif.char.json", "--stat", "Life", "--max-depth", "2", "--limit", "2", "--fulldps", "none"]);
    assert_eq!(c, 0, "{v}");
    let sw: SweepResult = serde_json::from_value(v.clone()).unwrap();
    for r in &sw.rows {
        let path = r.path.as_ref().expect("power-report rows carry path");
        let steps = r.path_steps.as_ref().expect("and path_steps");
        assert_eq!(path.len(), steps.len());
        assert_eq!(path.last(), Some(&r.id));
        assert!(matches!(r.path_value, Some(Some(_))), "pathValue present");
        assert_eq!(steps.last().and_then(|s| s.cumulative), r.path_value.flatten());
    }
    assert!(v["rows"][0].get("pathValue").is_some(), "camelCase on the wire");
    // A multi-stat sweep is a usage error (exit 2, stderr).
    let out = Command::new(env!("CARGO_BIN_EXE_pob2")).current_dir(repo()).args(["nodepower", "fixtures/moonlaif.char.json", "--stat", "Life,Mana"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("sweeps take one --stat"));
}

// @spec CAP-09#7, CAP-11#7.2
#[test]
fn power_report_rpc_path_steps() {
    let e = engine();
    let v = e.call("nodepower", json!({ "stat": "Life", "max_depth": 2, "path": true, "fulldps": false, "limit": 50 })).unwrap();
    let sw: SweepResult = serde_json::from_value(v).unwrap();
    let two = sw.rows.iter().find(|r| r.dist == 2).expect("a depth-2 row");
    let steps = two.path_steps.as_ref().unwrap();
    assert_eq!((two.path.as_ref().unwrap().len(), steps.len()), (2, 2));
    assert_eq!(steps[1].cumulative, two.path_value.flatten());
}

// ---------------------------------------------------------------------------
// heatmap
// ---------------------------------------------------------------------------

// @spec CAP-09#8, CAP-11#7.2
#[test]
fn heatmap_scale_quantiles() {
    let e = engine();
    let v = e.call("heatmap", json!({ "stat": "Life", "max_depth": 1, "allocated": true, "fulldps": false, "limit": 1000 })).unwrap();
    let h: HeatmapResult = serde_json::from_value(v.clone()).unwrap();
    let s = &h.scale;
    assert_eq!(s.field.as_deref(), Some("value"));
    let vals: Vec<f64> = h.sweep.rows.iter().filter_map(|r| r.value).collect();
    let (min, max) = vals.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| (a.min(x), b.max(x)));
    assert_eq!((s.min, s.max), (Some(min), Some(max)), "{}", v["scale"]);
    assert!(s.min <= s.p50 && s.p50 <= s.p95 && s.p95 <= s.max, "{:?}", s);
    assert_eq!(max, 92.0, "Enhanced Barrier");
    let pp: HeatmapResult = serde_json::from_value(e.call("heatmap", json!({ "stat": "Life", "max_depth": 1, "per_point": true, "fulldps": false })).unwrap()).unwrap();
    assert_eq!(pp.scale.field.as_deref(), Some("perPoint"));
}

// ---------------------------------------------------------------------------
// upgrade
// ---------------------------------------------------------------------------

/// Every row carries the 5-dimension scorecard and a red-flag list.
// @spec CAP-09#9, CAP-09#4, CAP-09#5
fn assert_upgrade(u: &UpgradeResult, kind: &str) {
    assert_eq!((u.kind.as_str(), u.stat.as_str()), (kind, "Life"));
    assert!(!u.rows.is_empty(), "{kind}");
    for r in &u.rows {
        let dims: Vec<&str> = r.scorecard.as_ref().expect("scorecard").dimensions.iter().map(|d| d.dimension.as_str()).collect();
        assert_eq!(dims, pob2_sdk::SCORECARD_DIMENSIONS.to_vec());
        assert!(r.red_flags.is_some() && !r.edits.is_empty());
    }
}

// @spec CAP-09#9, CAP-09#4, CAP-09#5, CAP-11#7.2
#[test]
fn upgrade_rpc_anoint_support_item() {
    let e = engine();
    let a: UpgradeResult = serde_json::from_value(e.call("upgrade", json!({ "kind": "anoint", "stat": "Life", "limit": 2, "sample": 3, "fulldps": false, "scorecard": true })).unwrap()).unwrap();
    assert_upgrade(&a, "anoint");
    assert_eq!((a.candidates, a.rows.len()), (3, 2));
    assert_eq!(a.rows[0].recipe.as_ref().map(Vec::len), Some(3), "anoints carry their oil recipe");
    let s: UpgradeResult = serde_json::from_value(e.call("upgrade", json!({ "kind": "support", "group": 5, "stat": "Life", "limit": 2, "fulldps": false, "scorecard": true })).unwrap()).unwrap();
    assert_upgrade(&s, "support");
    assert!(s.skipped.unwrap_or(0) > 0, "ineligible supports are skipped, not scored as zero");
    let v = e.call("upgrade", json!({ "kind": "item", "slot": "Helmet", "stat": "Life", "fulldps": false, "scorecard": true, "candidates": [HELMET] })).unwrap();
    let i: UpgradeResult = serde_json::from_value(v.clone()).unwrap();
    assert_upgrade(&i, "item");
    let r = &i.rows[0];
    assert_eq!((r.label.as_str(), r.value, r.delta["Life"]), ("Doom Crown", Some(85.0), Some(85.0)), "{v}");
    assert_eq!(v["rows"][0]["edits"][0]["kind"], "replace_item");
    // Red flags fire through the same pipeline (whatif shares the row builder).
    let w: DeltaResult = serde_json::from_value(e.call("whatif", json!({ "remove": [INT_NODE], "fulldps": false, "stats": ["Life", "Mana"] })).unwrap()).unwrap();
    assert_eq!(w.red_flags.unwrap()[0].code, "attribute_unmet");
}

// @spec CAP-09#9, CAP-11#6.2
#[test]
fn upgrade_cli_item_swap() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let f = dir.join("phase6_part2_helmet.txt");
    std::fs::write(&f, HELMET).unwrap();
    let fs = f.display().to_string();
    let (c, v) = pob2(&["upgrade", "fixtures/moonlaif.char.json", "--kind", "item", "--slot", "Helmet", "--item", &fs, "--stat", "Life", "--scorecard", "--fulldps", "none"]);
    assert_eq!(c, 0, "{v}");
    let u: UpgradeResult = serde_json::from_value(v).unwrap();
    assert_upgrade(&u, "item");
    assert_eq!(u.rows[0].delta["Life"], Some(85.0));
    let (c, v) = pob2(&["upgrade", "anoint", "fixtures/moonlaif.char.json", "--stat", "Life", "--sample", "2", "--limit", "1", "--scorecard", "--fulldps", "none"]);
    assert_eq!(c, 0, "{v}");
    assert_eq!((v["kind"].as_str(), v["rows"].as_array().map(Vec::len)), (Some("anoint"), Some(1)));
}

// ---------------------------------------------------------------------------
// live `pob2 serve --http`: capabilities, every Phase 6 method, streamed progress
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

/// Shut the server down over WebSocket and wait for exit.
// @spec CAP-11#7.1
fn shutdown(w: &mut client::WsClient, child: &mut Child) {
    assert_eq!(result(&w.call(&json!({ "id": 999, "method": "shutdown" })).unwrap())["bye"], true);
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "server did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Typed decode of a successful response.
// @spec CAP-11#7.1
fn typed<T: serde::de::DeserializeOwned>(r: &Value) -> T {
    serde_json::from_value(result(r).clone()).unwrap_or_else(|e| panic!("{e}: {r}"))
}

// @spec CAP-11#7.1, CAP-11#7.2, CAP-11#7.3, CAP-11#5.3, CAP-11#8, CAP-09#6, CAP-09#8, CAP-09#9
#[test]
fn live_http_capabilities_and_every_phase6_method() {
    let (mut child, addr, token) = http_server();
    let caps = client::post_rpc(addr, Some(&token), &json!({ "id": 1, "method": "capabilities" })).unwrap().json().unwrap();
    let caps = result(&caps);
    for m in ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search", "subscribe"] {
        assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "method {m}: {caps}");
    }
    for f in ["hover_delta", "heatmap", "nodepower", "upgrade", "subscribe"] {
        assert!(caps["features"].as_array().unwrap().iter().any(|x| x == f), "feature {f}: {caps}");
    }
    let mut w = ws(addr, &token);
    assert_eq!(result(&w.call(&json!({ "id": 2, "method": "load", "params": { "json": moonlaif() } })).unwrap())["build_id"], "b1");

    let d: DeltaResult = typed(&w.call(&json!({ "id": 3, "method": "whatif", "params": { "remove": [INT_NODE], "fulldps": false, "stats": ["Life", "Mana"] } })).unwrap());
    assert_eq!((d.delta["Mana"], d.scorecard.unwrap().dimensions.len(), d.red_flags.unwrap()[0].code.as_str()), (Some(-9.0), 5, "attribute_unmet"));
    let h: HoverDeltaResult = typed(&w.call(&json!({ "id": 4, "method": "hover_delta", "params": { "node": 752, "fulldps": false, "stats": ["Life"] } })).unwrap());
    assert_eq!((h.action.as_deref(), h.path), (Some("add"), vec![752, 9065]));
    let n: SweepResult = typed(&w.call(&json!({ "id": 5, "method": "nodepower", "params": { "stat": "Life", "max_depth": 1, "fulldps": false, "limit": 3 } })).unwrap());
    assert_eq!(n.rows.len(), 3);
    let hm: HeatmapResult = typed(&w.call(&json!({ "id": 6, "method": "heatmap", "params": { "stat": "Life", "max_depth": 1, "fulldps": false, "limit": 3 } })).unwrap());
    assert_eq!(hm.scale.field.as_deref(), Some("value"));
    let u: UpgradeResult = typed(&w.call(&json!({ "id": 7, "method": "upgrade", "params": { "kind": "item", "slot": "Helmet", "stat": "Life", "fulldps": false, "scorecard": true, "candidates": [HELMET] } })).unwrap());
    assert_upgrade(&u, "item");
    let s: SearchResult = typed(&w.call(&json!({ "id": 8, "method": "search", "params": { "query": "fire", "in": "gems", "limit": 1 } })).unwrap());
    assert_eq!(serde_json::to_value(&s).unwrap()["results"][0]["name"], "Fire Attunement");
    let sub: SubscribeResult = typed(&w.call(&json!({ "id": 9, "method": "subscribe", "params": { "build": "b1" } })).unwrap());
    assert_eq!(serde_json::to_value(&sub).unwrap()["subscribed"], true);
    shutdown(&mut w, &mut child);
}

// @spec CAP-11#7.1, CAP-11#7.3, CAP-09#6, CAP-09#9
#[test]
fn streamed_progress_over_websocket() {
    let (mut child, addr, token) = http_server();
    let mut w = ws(addr, &token);
    result(&w.call(&json!({ "id": 1, "method": "load", "params": { "json": moonlaif() } })).unwrap());
    for (id, method, params) in [
        (10, "nodepower", json!({ "stat": "Life", "max_depth": 2, "fulldps": false, "limit": 5, "stream": true })),
        (11, "upgrade", json!({ "kind": "anoint", "stat": "Life", "sample": 4, "limit": 2, "fulldps": false, "stream": true })),
    ] {
        w.send_text(&json!({ "id": id, "method": method, "params": params }).to_string()).unwrap();
        let mut progress = Vec::new();
        let resp = loop {
            let m = recv(&mut w);
            if m["method"] == "progress" {
                assert_eq!(m["params"]["id"], json!(id), "{m}");
                progress.push((m["params"]["done"].as_u64().unwrap(), m["params"]["total"].as_u64().unwrap()));
            } else {
                break m;
            }
        };
        assert_eq!(resp["id"], json!(id));
        result(&resp);
        assert!(!progress.is_empty(), "{method} streamed progress");
        assert!(progress.windows(2).all(|p| p[0].0 <= p[1].0), "monotonic: {progress:?}");
        let (done, total) = *progress.last().unwrap();
        assert_eq!(done, total, "final done = total: {progress:?}");
    }
    // Without `stream` no progress precedes the response.
    let r = w.call(&json!({ "id": 12, "method": "nodepower", "params": { "stat": "Life", "max_depth": 1, "fulldps": false, "limit": 1 } })).unwrap();
    assert_eq!(r["id"], 12, "{r}");
    shutdown(&mut w, &mut child);
}

// ---------------------------------------------------------------------------
// --selftest
// ---------------------------------------------------------------------------

// @spec CAP-11#11
#[test]
fn selftest_reports_13_of_13() {
    let pp = pack_path();
    let out = Command::new(env!("CARGO_BIN_EXE_pob2")).current_dir(repo()).args(["--selftest", "--pack", pp.as_str()]).env_remove("POB2_PACK").output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{v:#}");
    assert_eq!((v["passed"].as_u64(), v["failed"].as_u64(), v["checks"].as_array().map(Vec::len)), (Some(13), Some(0), Some(13)), "{v:#}");
    let p6 = v["checks"].as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().starts_with("phase 6:")).expect("phase 6 check");
    let d = &p6["detail"];
    assert_eq!((p6["ok"].as_bool(), d["scorecard_dimensions"].as_u64(), d["red_flag"].as_str(), d["search_top"].as_str()), (Some(true), Some(5), Some("attribute_unmet"), Some("Fire Attunement")), "{p6}");
}
