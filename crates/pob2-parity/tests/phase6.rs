//! The Phase 6 gate (README §3 Phase 6) on the real corpus (moonlaif's five Phase 6 units) and the
//! four Phase 6 adversarial builds (`p6_01`..`p6_04`) is green, complete, deterministic (2 serial +
//! N concurrent runs, 1- vs 4-thread sweeps byte-identical) and schema-valid; a what-if value
//! nudged in moonlaif's oracle, a Node Power value nudged in moonlaif's oracle and an upgrade-sweep
//! value nudged in the adversarial oracle each turn it red with the CAP-12 §14
//! `parity.value_mismatch` code (CAP-12 §16 items 2 and 5).

use pob2_parity::{run, Options, RunOutput};
use pob2_sdk::{validate_parity_report, MetricVerdict, ParityMetric, ParityVerdict, ToleranceClass, VerdictStatus};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MOONLAIF_UNITS: [&str; 5] = ["g4_whatif", "g4_full", "g4_sweeps", "g8", "g4_fd48"];
const P6_BUILDS: [&str; 4] = ["p6_01_radius_jewel_cache_key", "p6_02_dual_weapon_set_sweep", "p6_03_item_rune_support_upgrades", "p6_04_allocated_refund_and_orphans"];

// @spec CAP-12#11
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Gate options: 4 concurrent determinism runs for the green run, the minimum 2 for the
/// fault-injection runs (determinism still runs in full).
// @spec CAP-12#11
fn opts(snapshots: PathBuf, adversarial6: Option<PathBuf>, threads: usize) -> Options {
    Options {
        phase: 6,
        corpus: repo().join("fixtures/corpus.json"),
        snapshots,
        pack: repo().join("packs/poe2-0_5.pack"),
        threads,
        adversarial: None,
        adversarial2: None,
        adversarial3: None,
        adversarial4: None,
        templates4: None,
        adversarial5: None,
        adversarial6,
    }
}

// @spec CAP-12#16.2
fn read(rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo().join(rel)).unwrap()).unwrap()
}

/// The green run over the real fixtures.
// @spec CAP-12#11
fn green() -> &'static RunOutput {
    static G: OnceLock<RunOutput> = OnceLock::new();
    G.get_or_init(|| run(&opts(repo().join("fixtures/snapshots"), None, 4)).unwrap())
}

/// A temp copy of every snapshot with the moonlaif Phase 6 oracle mutated by `f`.
// @spec CAP-12#16.2
fn mutated_snapshots(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-p6-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(repo().join("fixtures/snapshots")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
    let mut s = read("fixtures/snapshots/moonlaif.phase6.oracle.json");
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase6.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

/// A temp mutated copy of the Phase 6 adversarial oracle (input paths stay corpus-relative).
// @spec CAP-12#16.2
fn mutated_adversarial(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pob2-parity-p6adv-{tag}-{}.json", std::process::id()));
    let mut a = read("fixtures/adversarial/phase6_adversarial.oracle.json");
    f(&mut a);
    std::fs::write(&p, serde_json::to_string(&a).unwrap()).unwrap();
    p
}

/// Multiply the number at `v` by `1 + rel`.
// @spec CAP-12#16.2
fn nudge(v: &mut Value, rel: f64) {
    *v = json!(v.as_f64().unwrap() * (1.0 + rel));
}

// @spec CAP-12#16.2
fn codes(out: &RunOutput) -> Vec<String> {
    match &out.report.verdict {
        ParityVerdict::Detail(d) => d.failing_codes.clone(),
        _ => panic!("detail verdict expected"),
    }
}

/// Entries whose query id is `id`.
// @spec CAP-12#12
fn entries_of<'a>(out: &'a RunOutput, id: &'a str) -> impl Iterator<Item = &'a pob2_sdk::ParityEntry> + 'a {
    out.report.entries.iter().filter(move |e| e.query.as_ref().is_some_and(|q| q["id"] == id))
}

/// The metric at `path` of the `id` entry of `(corpus id, unit)` whose query `op` is `op`.
// @spec CAP-12#12
fn metric<'a>(out: &'a RunOutput, id: &'a str, corpus: &str, unit: &str, op: &str, path: &str) -> &'a ParityMetric {
    entries_of(out, id)
        .filter(|e| e.corpus_id.as_deref() == Some(corpus) && e.variant.as_deref() == Some(unit))
        .filter(|e| op.is_empty() || e.query.as_ref().is_some_and(|q| q["op"] == op))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{id} {corpus}/{unit} op={op} {path} missing"))
}

/// Failing metrics of a run as `corpus/unit path`.
// @spec CAP-12#12
fn failures(out: &RunOutput) -> Vec<String> {
    out.report.entries.iter().flat_map(|e| e.metrics.iter().filter(|m| matches!(m.verdict, MetricVerdict::Fail | MetricVerdict::OracleError)).map(move |m| format!("{}/{} {}", e.corpus_id.as_deref().unwrap_or("?"), e.variant.as_deref().unwrap_or("?"), m.path))).collect()
}

/// A red, schema-valid run whose failing codes include `parity.value_mismatch`.
// @spec CAP-12#16.2, CAP-12#14
fn assert_red_value_mismatch(out: &RunOutput) {
    assert!(out.validation.is_ok(), "{:?}", out.validation);
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(!out.green());
    assert!(codes(out).contains(&"parity.value_mismatch".to_owned()), "{:?}", codes(out));
}

// @spec CAP-12#11, CAP-12#12, CAP-12#6.3, CAP-12#7.1, CAP-12#7.2, CAP-12#9, CAP-09#4, CAP-09#5, CAP-09#7.1, CAP-09#7.2, CAP-09#7.3, CAP-09#7.4, CAP-09#8, CAP-09#9, CAP-09#13, CAP-11#5.3
#[test]
fn phase6_gate_is_green_complete_deterministic_and_schema_valid() {
    let a = green();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}\n{:?}", a.json["verdict"], failures(a).into_iter().take(40).collect::<Vec<_>>());
    assert!(a.green());
    assert_eq!((a.json["header"]["phase"].as_u64(), a.json["header"]["schema"].as_str()), (Some(6), Some("pob2-parity/1")));

    // Coverage: every moonlaif unit and every unit of every p6_* build.
    let p6 = &a.json["coverage"]["phase6"];
    let mut ids = vec!["moonlaif"];
    ids.extend(P6_BUILDS);
    ids.sort_unstable();
    assert_eq!(p6["build_ids"], json!(ids), "{p6}");
    let adv = read("fixtures/adversarial/phase6_adversarial.oracle.json");
    let mut units: Vec<String> = MOONLAIF_UNITS.iter().map(|u| format!("moonlaif/{u}")).collect();
    for b in P6_BUILDS {
        units.extend(adv["builds"][b]["unit_order"].as_array().unwrap().iter().map(|u| format!("{b}/{}", u.as_str().unwrap())));
    }
    assert_eq!(p6["unit_ids"], json!(units), "{p6}");
    assert_eq!(entries_of(a, "phase6.coverage").count(), units.len());
    let covered: BTreeSet<String> = entries_of(a, "phase6.coverage").map(|e| format!("{}/{}", e.corpus_id.as_deref().unwrap(), e.variant.as_deref().unwrap())).collect();
    assert_eq!(covered, units.iter().cloned().collect::<BTreeSet<_>>());
    for op in ["candidates", "nodepower", "path_power", "whatif_batch", "anoint_sweep", "support_sweep", "config_sweep", "rune_sweep", "item_sweep", "errors", "invariants"] {
        assert!(p6["ops"][op].as_u64().unwrap_or(0) >= 1, "op {op} covered: {p6}");
    }
    for id in ["phase6.candidates", "phase6.nodepower", "phase6.path_power", "phase6.whatif", "phase6.upgrade", "phase6.errors", "phase6.invariants", "phase6.rpc"] {
        assert!(p6["comparisons"][id].as_u64().unwrap() >= 10, "{id}: {p6}");
    }
    assert!(p6["comparisons"]["phase6.nodepower"].as_u64().unwrap() > 50_000, "{p6}");

    // moonlaif anchors: 3,270 candidates / 1,439 modKeys / 1,453 cache keys; the depth-1 top
    // candidate 11376 with whatif == nodepower bit for bit; 0 cache.reuse_mismatch on the 45 rows.
    let m = metric(a, "phase6.candidates", "moonlaif", "g4_whatif", "candidates", "candidates.anchor");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!([3270, 1439, 1453])), MetricVerdict::Pass));
    let m = metric(a, "phase6.invariants", "moonlaif", "g4_sweeps", "invariants", "invariants.top");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!(11376)), MetricVerdict::Pass));
    assert_eq!(metric(a, "phase6.invariants", "moonlaif", "g4_sweeps", "invariants", "invariants.whatif_equals_nodepower").verdict, MetricVerdict::Pass);
    let m = metric(a, "phase6.nodepower", "moonlaif", "g4_full", "np_full", "nodepower.counts");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!([3270, 1439, 1453, 1453])), MetricVerdict::Pass));
    let m = metric(a, "phase6.whatif", "moonlaif", "g4_whatif", "whatif_unalloc", "whatif.cache.reuse_mismatch");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!(0)), MetricVerdict::Pass));
    let m = metric(a, "phase6.whatif", "moonlaif", "g4_whatif", "whatif_alloc", "whatif[116].EnergyShield.delta");
    assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(-311.0), MetricVerdict::Pass, Some(ToleranceClass::Float)));
    let m = metric(a, "phase6.errors", "moonlaif", "g4_sweeps", "errors", "errors.unknown_stat.code");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!("sweep.unknown_stat")), MetricVerdict::Pass));

    // Radius-jewel split keys (p6_01): 15 of 20 split effect keys differ, radius indices in keys.
    let m = metric(a, "phase6.nodepower", "p6_01_radius_jewel_cache_key", "spark", "np_full", "nodepower.split_counts");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!([20, 15])), MetricVerdict::Pass));
    assert_eq!(metric(a, "phase6.nodepower", "p6_01_radius_jewel_cache_key", "spark", "np_full", "nodepower.split_differs_min").verdict, MetricVerdict::Pass);
    assert_eq!(metric(a, "phase6.nodepower", "p6_01_radius_jewel_cache_key", "spark", "np_full", "nodepower.radius_cache_keys").verdict, MetricVerdict::Pass);

    // Every upgrade kind compared: anoint, support, config, rune and item sweeps.
    let upgrades: BTreeSet<String> = entries_of(a, "phase6.upgrade").filter(|e| !e.metrics.is_empty()).map(|e| e.query.as_ref().unwrap()["command"].as_str().unwrap().to_owned()).collect();
    assert_eq!(upgrades, ["anoint_sweep", "config_sweep", "item_sweep", "rune_sweep", "support_sweep"].iter().map(|s| s.to_string()).collect::<BTreeSet<_>>());

    // RPC surface: every method present and passing.
    let rpc = entries_of(a, "phase6.rpc").next().expect("phase6.rpc");
    assert!(rpc.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass));
    for p in ["rpc.whatif.scorecard.dimensions", "rpc.whatif.red_flags", "rpc.hover_delta.delta_equals_whatif", "rpc.nodepower.AllDPS.rows", "rpc.heatmap.scale.max", "rpc.upgrade.config.rows", "rpc.search.first_hit"] {
        assert!(rpc.metrics.iter().any(|m| m.path == p), "rpc metric {p}");
    }

    // Determinism: 2 serial + 4 concurrent runs, plus the 1- vs 4-thread sweep hash.
    let det = entries_of(a, "phase6.determinism").next().expect("phase6 determinism");
    assert_eq!(det.metrics.len(), 3);
    assert!(det.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass && m.kind.as_deref() == Some("hash")), "{:?}", det.metrics);
    let det_paths: Vec<&str> = det.metrics.iter().map(|m| m.path.as_str()).collect();
    assert_eq!(
        det_paths,
        vec![
            "determinism.phase6.serial_run2_sha256",
            "determinism.phase6.sweep_threads_1_vs_4_sha256",
            "determinism.phase6.threads_4_sha256",
        ]
    );
    assert_eq!(det.metrics[0].oracle, Some(p6["bounded_facts_sha256"].clone()));
    assert_eq!(det.metrics[2].oracle, Some(p6["bounded_facts_sha256"].clone()));
    assert!(det.query.as_ref().unwrap()["thread_checked_ops"].as_array().unwrap().iter().any(|o| o == "moonlaif/g4_sweeps/path_power"));
    assert_eq!(a.json["platforms"][0]["verdict"], "green");
}

// @spec CAP-12#16.2, CAP-12#14, CAP-09#4
#[test]
fn nudged_whatif_value_turns_the_gate_red() {
    let dir = mutated_snapshots("whatif", |s| {
        let row = &mut s["units"]["g4_whatif"]["results"]["whatif_unalloc"][0];
        assert_eq!(row["id"], "4");
        let v = &mut row["stats"]["AllDPS"]["after"];
        assert_eq!(v.as_f64(), Some(58965.52393253295));
        nudge(v, 1e-6);
    });
    let out = run(&opts(dir.clone(), None, 2)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["moonlaif/g4_whatif whatif[4].AllDPS.after"]);
    let m = metric(&out, "phase6.whatif", "moonlaif", "g4_whatif", "whatif_unalloc", "whatif[4].AllDPS.after");
    assert_eq!((m.verdict, m.class), (MetricVerdict::Fail, Some(ToleranceClass::Float)));
    assert!(m.rel_err.unwrap() > 1e-9);
}

// @spec CAP-12#16.2, CAP-12#14, CAP-09#7.3
#[test]
fn nudged_node_power_value_turns_the_gate_red() {
    let mut top = 0;
    let dir = mutated_snapshots("nodepower", |s| {
        let row = &mut s["units"]["g8"]["results"]["np_d2_alldps"]["tables"]["AllDPS"][0];
        top = row["id"].as_u64().unwrap();
        assert!(row["value"].as_f64().unwrap() > 0.0);
        nudge(&mut row["value"], 1e-6);
    });
    let out = run(&opts(dir.clone(), None, 2)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_red_value_mismatch(&out);
    let path = format!("nodepower.AllDPS[{top}].value");
    assert_eq!(failures(&out), vec![format!("moonlaif/g8 {path}")]);
    let m = metric(&out, "phase6.nodepower", "moonlaif", "g8", "np_d2_alldps", &path);
    assert_eq!((m.verdict, m.class), (MetricVerdict::Fail, Some(ToleranceClass::Float)));
}

// @spec CAP-12#16.2, CAP-12#14, CAP-09#9
#[test]
fn nudged_upgrade_value_turns_the_gate_red() {
    let adv = mutated_adversarial("upgrade", |a| {
        let row = &mut a["builds"]["p6_03_item_rune_support_upgrades"]["units"]["spark"]["results"]["support_sweep"]["rows"][0];
        assert_eq!(row["id"], "Rakiata's Flow");
        nudge(&mut row["stats"]["AllDPS"]["after"], 1e-6);
    });
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv.clone()), 2)).unwrap();
    std::fs::remove_file(&adv).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["p6_03_item_rune_support_upgrades/spark support_sweep[Rakiata's Flow].AllDPS.after"]);
    let m = metric(&out, "phase6.upgrade", "p6_03_item_rune_support_upgrades", "spark", "support_sweep", "support_sweep[Rakiata's Flow].AllDPS.after");
    assert_eq!((m.verdict, m.class), (MetricVerdict::Fail, Some(ToleranceClass::Float)));
}
