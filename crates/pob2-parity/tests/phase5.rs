//! The Phase 5 gate (README §3 Phase 5) on the real corpus (moonlaif's Phase 5 snapshot) and the
//! six Phase 5 adversarial builds (`p5_01`..`p5_06`) is green, complete, deterministic and
//! schema-valid; a `FullDPS` nudged in moonlaif's oracle, a `TotalEHP` nudged beyond rel 1e-6 in
//! the adversarial oracle and a breakdown bucket nudged in moonlaif's oracle each turn it red with
//! the CAP-12 §14 `parity.value_mismatch` code (CAP-12 §16 items 2 and 5).

use pob2_parity::{run, Options, RunOutput};
use pob2_sdk::{validate_parity_report, MetricVerdict, ParityMetric, ParityVerdict, ToleranceClass, VerdictStatus};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const P5_BUILDS: [&str; 6] = [
    "p5_01_fulldps_player_ailments",
    "p5_02_fulldps_minions_il_weaponsets",
    "p5_03_ehp_armour_evasion_block_deflect",
    "p5_04_ehp_es_ci_mom_eb_spectre",
    "p5_05_ehp_edge_cases",
    "p5_06_breakdowns_multi_source",
];

// @spec CAP-12#11
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Gate options: 4 concurrent determinism runs for the green run, the minimum 2 for the
/// fault-injection runs (determinism still runs in full).
// @spec CAP-12#11
fn opts(snapshots: PathBuf, adversarial5: Option<PathBuf>, threads: usize) -> Options {
    Options {
        phase: 5,
        corpus: repo().join("fixtures/corpus.json"),
        snapshots,
        pack: repo().join("packs/poe2-0_5.pack"),
        threads,
        adversarial: None,
        adversarial2: None,
        adversarial3: None,
        adversarial4: None,
        templates4: None,
        adversarial5,
        adversarial6: None,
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

/// A temp copy of every snapshot with the moonlaif Phase 5 oracle mutated by `f`.
// @spec CAP-12#16.2
fn mutated_snapshots(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-p5-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(repo().join("fixtures/snapshots")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
    let mut s = read("fixtures/snapshots/moonlaif.phase5.oracle.json");
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase5.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

/// A temp mutated copy of the Phase 5 adversarial oracle (input paths stay corpus-relative).
// @spec CAP-12#16.2
fn mutated_adversarial(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pob2-parity-p5adv-{tag}-{}.json", std::process::id()));
    let mut a = read("fixtures/adversarial/phase5_adversarial.oracle.json");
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

/// The metric at `path` of the `id` entry of `(corpus id, variant)` whose query has `key = val`
/// (`key` empty = any).
// @spec CAP-12#12
fn metric<'a>(out: &'a RunOutput, id: &'a str, corpus: &str, variant: &str, key: &str, val: &str, path: &str) -> &'a ParityMetric {
    entries_of(out, id)
        .filter(|e| e.corpus_id.as_deref() == Some(corpus) && e.variant.as_deref() == Some(variant))
        .filter(|e| key.is_empty() || e.query.as_ref().is_some_and(|q| q[key] == val))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{id} {corpus}/{variant} {key}={val} {path} missing"))
}

/// Failing metrics of a run as `corpus/variant path`.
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

// @spec CAP-12#11, CAP-12#12, CAP-12#6.3, CAP-12#7.1, CAP-12#7.2, CAP-12#9, CAP-08#6.5, CAP-08#6.6, CAP-08#6.7, CAP-08#10.2, CAP-08#10.4, CAP-08#10.7
#[test]
fn phase5_gate_is_green_complete_deterministic_and_schema_valid() {
    let a = green();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}\n{:?}", a.json["verdict"], failures(a));
    assert!(a.green());
    assert_eq!((a.json["header"]["phase"].as_u64(), a.json["header"]["schema"].as_str()), (Some(5), Some("pob2-parity/1")));

    // Coverage: moonlaif (4 variants) and every p5_* build and variant.
    let p5 = &a.json["coverage"]["phase5"];
    let mut ids = vec!["moonlaif"];
    ids.extend(P5_BUILDS);
    ids.sort_unstable();
    assert_eq!(p5["build_ids"], json!(ids), "{p5}");
    let adv = read("fixtures/adversarial/phase5_adversarial.oracle.json");
    let variants: usize = 4 + P5_BUILDS.iter().map(|b| adv["builds"][b]["variant_order"].as_array().unwrap().len()).sum::<usize>();
    assert_eq!(p5["cases"].as_u64(), Some(variants as u64), "{p5}");
    assert_eq!(entries_of(a, "phase5.defence").count(), variants);
    assert_eq!(entries_of(a, "phase5.coverage").count(), variants);
    assert_eq!(entries_of(a, "phase5.fulldps").count() as u64, p5["evaluations"]["fulldps"].as_u64().unwrap());
    assert_eq!(entries_of(a, "phase5.breakdown").count() as u64, p5["evaluations"]["breakdowns"].as_u64().unwrap());
    let built: BTreeSet<&str> = entries_of(a, "phase5.defence").filter_map(|e| e.corpus_id.as_deref()).collect();
    assert_eq!(built, ids.iter().copied().collect::<BTreeSet<_>>());
    for id in ["phase5.defence", "phase5.fulldps", "phase5.breakdown"] {
        assert!(p5["comparisons"][id].as_u64().unwrap() > 100, "{id}: {p5}");
    }

    // moonlaif anchors: Full DPS {4, 8} (float), TotalEHP and the physical maximum hit (iterative),
    // the Life breakdown with its reconstruct and BASE bucket.
    let m = metric(a, "phase5.fulldps", "moonlaif", "saved", "selection", "il_4_8", "fulldps.FullDPS");
    assert_eq!((m.oracle.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(289312.36818375153), MetricVerdict::Pass, Some(ToleranceClass::Float)));
    let m = metric(a, "phase5.fulldps", "moonlaif", "saved", "selection", "il_4_8", "fulldps.best.IgniteDPS.source");
    assert_eq!((m.rust.clone(), m.verdict), (Some(json!("Spectre: Gargantuan Wasp (Infernal Legion)")), MetricVerdict::Pass));
    let m = metric(a, "phase5.defence", "moonlaif", "saved", "", "", "defence.named.TotalEHP");
    assert_eq!((m.oracle.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(30655.75203249933), MetricVerdict::Pass, Some(ToleranceClass::Iterative)));
    let m = metric(a, "phase5.defence", "moonlaif", "uber", "", "", "defence.maximum_hit.PhysicalMaximumHitTaken");
    assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict), (Some(13987.0), MetricVerdict::Pass));
    for p in ["breakdown.value", "breakdown.reconstruct", "breakdown.Life.BASE", "breakdown.Life.rows.BASE", "breakdown.Life.sources.BASE"] {
        let m = metric(a, "phase5.breakdown", "moonlaif", "saved", "breakdown", "Life", p);
        assert_eq!(m.verdict, MetricVerdict::Pass, "{p}");
    }
    assert_eq!(metric(a, "phase5.breakdown", "moonlaif", "saved", "breakdown", "Life", "breakdown.reconstruct").rust, Some(json!(1747)));
    // Every breakdown anchor of p5_06 is compared.
    for id in ["Life", "Spirit", "EnergyShield", "CombinedDPS", "IgniteDPS"] {
        assert_eq!(metric(a, "phase5.breakdown", "p5_06_breakdowns_multi_source", "saved", "breakdown", id, "breakdown.reconstruct").verdict, MetricVerdict::Pass, "{id}");
    }

    // Determinism: 2 serial + 4 concurrent runs, plus the 1- vs 4-thread Full DPS hash.
    // Note: `ParityReport::normalize` sorts metrics alphabetically by path.
    let det = entries_of(a, "phase5.determinism").next().expect("phase5 determinism");
    assert_eq!(det.metrics.len(), 3);
    assert!(det.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass && m.kind.as_deref() == Some("hash")), "{:?}", det.metrics);
    let by_path = |p: &str| det.metrics.iter().find(|m| m.path == p).unwrap_or_else(|| panic!("missing determinism metric {p}"));
    assert_eq!(by_path("determinism.phase5.serial_run2_sha256").oracle, Some(p5["facts_sha256"].clone()));
    assert_eq!(by_path("determinism.phase5.threads_4_sha256").oracle, Some(p5["facts_sha256"].clone()));
    assert_eq!(by_path("determinism.phase5.fulldps_threads_1_vs_4_sha256").oracle, Some(p5["fulldps_sha256"].clone()));
    assert_eq!(a.json["platforms"][0]["verdict"], "green");
}

// @spec CAP-12#16.2, CAP-12#14, CAP-08#6.6, CAP-08#10.4
#[test]
fn nudged_full_dps_turns_the_gate_red() {
    let dir = mutated_snapshots("fulldps", |s| {
        let f = &mut s["variants"]["saved"]["evaluation"]["fulldps"]["il_4_8"]["FullDPS"];
        assert_eq!(f.as_f64(), Some(289312.36818375153));
        nudge(f, 1e-6);
    });
    let out = run(&opts(dir.clone(), None, 2)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["moonlaif/saved fulldps.FullDPS"]);
    let m = metric(&out, "phase5.fulldps", "moonlaif", "saved", "selection", "il_4_8", "fulldps.FullDPS");
    assert_eq!((m.verdict, m.class), (MetricVerdict::Fail, Some(ToleranceClass::Float)));
    assert!(m.rel_err.unwrap() > 1e-9);
}

// @spec CAP-12#16.2, CAP-12#14, CAP-08#6.5, CAP-08#10.2
#[test]
fn nudged_total_ehp_turns_the_gate_red() {
    let adv = mutated_adversarial("ehp", |a| {
        let v = &mut a["builds"]["p5_04_ehp_es_ci_mom_eb_spectre"]["variants"]["pinnacle"]["evaluation"]["defence"]["named"]["TotalEHP"];
        assert!(v.is_number());
        nudge(v, 1e-5);
    });
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv.clone()), 2)).unwrap();
    std::fs::remove_file(&adv).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["p5_04_ehp_es_ci_mom_eb_spectre/pinnacle defence.named.TotalEHP"]);
    let m = metric(&out, "phase5.defence", "p5_04_ehp_es_ci_mom_eb_spectre", "pinnacle", "", "", "defence.named.TotalEHP");
    assert_eq!((m.verdict, m.class), (MetricVerdict::Fail, Some(ToleranceClass::Iterative)));
}

// @spec CAP-12#16.2, CAP-12#14, CAP-08#6.7, CAP-08#10.7
#[test]
fn nudged_breakdown_bucket_turns_the_gate_red() {
    let dir = mutated_snapshots("bucket", |s| {
        let q = &mut s["variants"]["saved"]["evaluation"]["breakdowns"]["Life"]["queries"][0];
        assert_eq!((q["label"].as_str(), q["sums"]["BASE"].as_f64()), (Some("Life"), Some(1657.0)));
        nudge(&mut q["sums"]["BASE"], 1e-6);
    });
    let out = run(&opts(dir.clone(), None, 2)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["moonlaif/saved breakdown.Life.BASE"]);
    let m = metric(&out, "phase5.breakdown", "moonlaif", "saved", "breakdown", "Life", "breakdown.Life.BASE");
    assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64), m.class), (MetricVerdict::Fail, Some(1657.0), Some(ToleranceClass::Float)));
}
