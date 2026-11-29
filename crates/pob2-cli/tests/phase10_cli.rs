//! Phase 10 contract tests (CAP-08 §6.10, CAP-09 §14, CAP-11 §6.2 / §7.2): `combo` and
//! `optimize` over in-process RPC and the `pob2 combo` / `pob2 optimize` commands on moonlaif,
//! validated against `pob2_sdk::phase10`.

use pob2_cli::{Engine, EngineOptions};
use pob2_data::Pack;
use pob2_sdk::{ComboResult, OptimizeResult};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

// @spec CAP-12#6.4
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// An in-process engine with the repo pack, moonlaif loaded.
// @spec CAP-11#4, CAP-12#6.4
fn engine() -> Engine {
    let p = repo().join("packs/poe2-0_5.pack");
    let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
    let opts = EngineOptions { pack_path: Some(p.display().to_string()), rules_dir: Some(repo().join("packs")), ..EngineOptions::default() };
    let e = Engine::new(Arc::new(pack), opts);
    e.load(&std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap(), None).unwrap();
    e
}

/// Run the `pob2` binary with the repo pack: `(exit code, stdout JSON)`.
// @spec CAP-11#6.2, CAP-11#6.3
fn pob2(args: &[&str]) -> (i32, Value) {
    let pp = repo().join("packs/poe2-0_5.pack").display().to_string();
    let out = Command::new(env!("CARGO_BIN_EXE_pob2")).current_dir(repo()).args(args).args(["--pack", pp.as_str()]).env_remove("POB2_PACK").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let v = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?} / {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), v)
}

// @spec CAP-08#6.10, CAP-11#7.2
#[test]
fn combo_rpc_reports_frost_bomb_exposure_and_custom_apl() {
    let e = engine();
    let caps = e.call("capabilities", json!({})).unwrap();
    for m in ["combo", "optimize"] {
        assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "{m}");
        assert!(caps["features"].as_array().unwrap().iter().any(|x| x == m), "{m}");
    }
    let q = json!({ "main": 4, "fulldps_groups": [4, 8], "config": { "enemyIsBoss": "Pinnacle" } });
    let v = e.call("combo", q.clone()).unwrap();
    let r: ComboResult = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(r.schema, pob2_sdk::SCHEMA);
    let exp = r.report.states.iter().find(|s| s.id == "exposure").expect("exposure");
    assert_eq!(exp.group, 5);
    assert!(exp.enabled_dps_static > 50_000.0, "{}", exp.enabled_dps_static);
    assert!(r.report.graph.edges.iter().any(|x| x.from == "state:exposure" && x.to == "g4:1"));
    assert!(!r.report.timeline.is_empty());
    // Custom DSL APL: never Pain Offering, lazy Frost Bomb → lower uptime, deterministic.
    let mut c = q.clone();
    c["apl"] = json!("cast \"Frost Bomb\" if exposure.remaining < 0.001");
    c["timeline"] = json!(false);
    let a: ComboResult = serde_json::from_value(e.call("combo", c.clone()).unwrap()).unwrap();
    assert_eq!(a.report.apl_source, "custom");
    assert!(a.report.timeline.is_empty());
    let up = |r: &ComboResult, id: &str| r.report.states.iter().find(|s| s.id == id).unwrap().uptime;
    assert!(up(&a, "exposure") < up(&r, "exposure"));
    assert_eq!(up(&a, "pain_offering"), 0.0);
    let b: ComboResult = serde_json::from_value(e.call("combo", c).unwrap()).unwrap();
    assert_eq!(a.report.sustained_dps.to_bits(), b.report.sustained_dps.to_bits());
    // Bad DSL is bad_args; combo-aware what-if carries the deltas.
    let mut bad = q.clone();
    bad["apl"] = json!("cast Frost Bomb");
    assert!(e.call("combo", bad).is_err());
    let mut w = q;
    w["edits"] = json!([{ "kind": "set_gem", "group": 5, "index": 1, "enabled": false }]);
    w["timeline"] = json!(false);
    let wr: ComboResult = serde_json::from_value(e.call("combo", w).unwrap()).unwrap();
    let cw = wr.whatif.expect("whatif");
    assert!(cw.delta_sustained < 0.0 && cw.after.states.iter().all(|s| s.id != "exposure"));
}

// @spec CAP-09#14.1, CAP-09#14.2, CAP-11#7.2
#[test]
fn optimize_rpc_links_and_respec() {
    let e = engine();
    let q = json!({ "main": 4, "fulldps_groups": [4, 8], "config": { "enemyIsBoss": "Pinnacle" } });
    let mut l = q.clone();
    l["kind"] = json!("links");
    l["group"] = json!(4);
    let r: OptimizeResult = serde_json::from_value(e.call("optimize", l).unwrap()).unwrap();
    let links = r.links.as_ref().unwrap();
    assert!(r.after >= r.before);
    assert!(links.best.iter().all(|b| !links.lineage_elsewhere.contains(b)));
    if r.improved {
        assert!(!r.edits.is_empty() && r.after > r.before);
    }
    let mut s = q;
    s["kind"] = json!("respec");
    s["points"] = json!(2);
    s["stat"] = json!("Life");
    let r: OptimizeResult = serde_json::from_value(e.call("optimize", s).unwrap()).unwrap();
    let rs = r.respec.as_ref().unwrap();
    assert!(rs.connected && rs.points_before == rs.points_after);
    assert!(r.improved && r.after > r.before, "{} -> {}", r.before, r.after);
    assert!(e.call("optimize", json!({ "kind": "bogus" })).is_err());
}

// @spec CAP-11#6.2, CAP-08#6.10, CAP-09#14
#[test]
fn combo_and_optimize_commands() {
    let (c, v) = pob2(&["combo", "fixtures/moonlaif.char.json", "--window", "20", "--main", "4", "--fulldps", "4,8"]);
    assert_eq!(c, 0, "{v}");
    let r: ComboResult = serde_json::from_value(v["result"].clone()).or_else(|_| serde_json::from_value(v.clone())).unwrap();
    assert_eq!(r.report.window, 20.0);
    assert!(r.report.skills.iter().any(|s| s.name == "Frost Bomb"));
    let (c, v) = pob2(&["optimize", "fixtures/moonlaif.char.json", "--kind", "respec", "--points", "2", "--stat", "Life", "--fulldps", "4,8"]);
    assert_eq!(c, 0, "{v}");
    let body = if v.get("result").is_some() { v["result"].clone() } else { v };
    assert_eq!(body["kind"], "respec");
    assert!(body["respec"]["connected"].as_bool().unwrap());
}
