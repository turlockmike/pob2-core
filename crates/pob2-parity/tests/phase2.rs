//! The Phase 2 gate (README §3 Phase 2) on the real corpus (moonlaif, phase2_attack, phase2_dot)
//! and the eight Phase 2 adversarial builds is green, complete and schema-valid; a nudged Frost
//! Bomb DPS in the moonlaif oracle, a nudged ignite in the adversarial oracle and a wrong applied
//! support each turn it red with the right CAP-12 §14 codes (CAP-12 §16 items 2 and 5).

use pob2_parity::{run, Options, RunOutput};
use pob2_sdk::{validate_parity_report, MetricVerdict, ParityMetric, ParityVerdict, ToleranceClass, VerdictStatus};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

// @spec CAP-12#11
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

// @spec CAP-12#11
fn opts(snapshots: PathBuf, adversarial2: Option<PathBuf>) -> Options {
    Options { phase: 2, corpus: repo().join("fixtures/corpus.json"), snapshots, pack: repo().join("packs/poe2-0_5.pack"), threads: 4, adversarial: None, adversarial2, adversarial3: None, adversarial4: None, templates4: None, adversarial5: None, adversarial6: None }
}

// @spec CAP-12#16.2
fn read(rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo().join(rel)).unwrap()).unwrap()
}

/// The green run over the real fixtures (shared by the read-only tests).
// @spec CAP-12#11
fn green() -> &'static RunOutput {
    static G: OnceLock<RunOutput> = OnceLock::new();
    G.get_or_init(|| run(&opts(repo().join("fixtures/snapshots"), None)).unwrap())
}

/// A copy of every snapshot with the moonlaif Phase 2 oracle mutated by `f`.
// @spec CAP-12#16.2
fn mutated_snapshots(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-p2-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(repo().join("fixtures/snapshots")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
    let mut s = read("fixtures/snapshots/moonlaif.phase2.oracle.json");
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase2.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

/// A mutated copy of the Phase 2 adversarial oracle (input paths stay corpus-relative).
// @spec CAP-12#16.2
fn mutated_adversarial(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pob2-parity-adv2-{tag}-{}.json", std::process::id()));
    let mut a = read("fixtures/adversarial/phase2_adversarial.oracle.json");
    f(&mut a);
    std::fs::write(&p, serde_json::to_string(&a).unwrap()).unwrap();
    p
}

// @spec CAP-12#16.2
fn codes(out: &RunOutput) -> Vec<String> {
    match &out.report.verdict {
        ParityVerdict::Detail(d) => d.failing_codes.clone(),
        _ => panic!("detail verdict expected"),
    }
}

/// The metric at `path` of the `phase2.offence` entry of `(corpus id, variant, group)`.
// @spec CAP-12#12
fn offence<'a>(out: &'a RunOutput, corpus: &str, variant: &str, group: u64, path: &str) -> &'a ParityMetric {
    out.report
        .entries
        .iter()
        .filter(|e| e.corpus_id.as_deref() == Some(corpus) && e.variant.as_deref() == Some(variant))
        .filter(|e| e.query.as_ref().is_some_and(|q| q["id"] == "phase2.offence" && q["group"] == group))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{corpus}/{variant} g{group} {path} missing"))
}

/// Failing metrics of a run as `corpus/variant path`.
// @spec CAP-12#12
fn failures(out: &RunOutput) -> Vec<String> {
    out.report
        .entries
        .iter()
        .flat_map(|e| {
            let g = e.query.as_ref().and_then(|q| q.get("group")).map(|g| format!(" g{g}")).unwrap_or_default();
            e.metrics.iter().filter(|m| matches!(m.verdict, MetricVerdict::Fail | MetricVerdict::OracleError)).map(move |m| format!("{}/{}{g} {}", e.corpus_id.as_deref().unwrap_or("?"), e.variant.as_deref().unwrap_or("?"), m.path))
        })
        .collect()
}

// @spec CAP-12#11, CAP-12#12, CAP-12#6.3, CAP-12#7.1, CAP-12#7.2, CAP-12#9, CAP-12#16.5, CAP-08#10.2, CAP-06#10.4
#[test]
fn phase2_gate_is_green_complete_and_schema_valid() {
    let a = green();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}\n{:?}", a.json["verdict"], failures(a));
    assert!(a.green());
    assert_eq!((a.json["header"]["phase"].as_u64(), a.json["header"]["schema"].as_str()), (Some(2), Some("pob2-parity/1")));
    // Phase 1 still runs in full under the Phase 2 gate.
    assert_eq!(a.json["coverage"]["phase1"]["cases"], 20);
    let p2 = &a.json["coverage"]["phase2"];
    assert_eq!((p2["evaluations"].as_u64(), p2["cases"].as_u64(), p2["builds"].as_u64()), (Some(148), Some(54), Some(11)), "{p2}");
    let mut per_build = std::collections::BTreeMap::<String, usize>::new();
    for e in a.report.entries.iter().filter(|e| e.query.as_ref().is_some_and(|q| q["id"] == "phase2.offence")) {
        *per_build.entry(e.corpus_id.clone().unwrap()).or_default() += 1;
    }
    let want: Vec<(&str, usize)> = vec![
        ("moonlaif", 16), ("p2_01_2h_melee_phys", 12), ("p2_02_bow_conversion", 12), ("p2_03_dual_wield", 8), ("p2_04_spell_crit_pen_exposure", 12),
        ("p2_05_ignite", 15), ("p2_06_bleed_poison", 18), ("p2_07_ailment_buildup", 15), ("p2_08_support_traps", 20), ("phase2_attack", 8), ("phase2_dot", 12),
    ];
    assert_eq!(per_build.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(), want);

    // moonlaif Frost Bomb (group 5) under every preset; the oracle's numbers, compared as float.
    for (v, dps) in [("saved", 575.6031666666668), ("mapping", 986.6171250000001), ("pinnacle", 575.6031666666668), ("uber", 172.68095000000002)] {
        for k in ["TotalDPS", "CombinedDPS"] {
            let m = offence(a, "moonlaif", v, 5, &format!("offence.{k}"));
            assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(dps), MetricVerdict::Pass, Some(ToleranceClass::Float)), "{v} {k}");
        }
        assert_eq!(offence(a, "moonlaif", v, 5, "main_skill.id").rust, Some(json!("FrostBombPlayer")));
        for g in [2, 6, 9] {
            assert_eq!(offence(a, "moonlaif", v, g, "offence.CombinedDPS").rust, Some(json!(0)), "{v} g{g}");
        }
    }
    assert_eq!(offence(a, "moonlaif", "saved", 5, "main_skill.level").rust, Some(json!(23)));
    assert_eq!(offence(a, "moonlaif", "saved", 5, "offence.absent_keys_present").rust, Some(json!([])));
    // Determinism of the Phase 2 facts (2 serial + 4 concurrent runs).
    let det = a.report.entries.iter().find(|e| e.query.as_ref().is_some_and(|q| q["id"] == "phase2.determinism")).expect("phase2 determinism");
    assert_eq!(det.metrics.len(), 2);
    assert!(det.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass && m.kind.as_deref() == Some("hash")));
    assert!(det.metrics.iter().any(|m| m.path == "determinism.phase2.threads_4_sha256"));
    assert_eq!(det.metrics[0].oracle, Some(p2["facts_sha256"].clone()));
    // Corpus entries gating at Phase 2 get coverage and determinism from their Phase 2 snapshot.
    for id in ["phase2_attack", "phase2_dot"] {
        for q in ["coverage", "determinism"] {
            assert!(a.report.entries.iter().any(|e| e.corpus_id.as_deref() == Some(id) && e.query.as_ref().is_some_and(|x| x["id"] == q)), "{id} {q}");
        }
    }
}

// @spec CAP-12#16.2, CAP-12#14, CAP-08#10.2
#[test]
fn nudged_frost_bomb_dps_turns_the_gate_red() {
    let dir = mutated_snapshots("frostbomb", |s| {
        let v = &mut s["variants"]["saved"]["evaluations"]["5"]["offence"]["TotalDPS"];
        *v = json!(v.as_f64().unwrap() * (1.0 + 1e-6));
    });
    let out = run(&opts(dir.clone(), None)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert!(out.validation.is_ok());
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(!out.green());
    assert!(codes(&out).contains(&"parity.value_mismatch".to_owned()), "{:?}", codes(&out));
    assert_eq!(failures(&out), vec!["moonlaif/saved g5 offence.TotalDPS"]);
    let m = offence(&out, "moonlaif", "saved", 5, "offence.TotalDPS");
    assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64)), (MetricVerdict::Fail, Some(575.6031666666668)));
    assert!(m.rel_err.unwrap() > 1e-9);
    assert_eq!(m.explain.as_ref().map(|x| x.build.as_str()), Some("moonlaif/saved"));
}

// @spec CAP-12#16.2, CAP-12#14, CAP-08#10.2, CAP-08#6.4, CAP-06#10.4
#[test]
fn nudged_adversarial_ignite_and_wrong_support_turn_the_gate_red() {
    let adv = mutated_adversarial("ignite", |a| {
        let ev = &mut a["builds"]["p2_05_ignite"]["variants"]["saved"]["evaluations"];
        let (g, key) = ev
            .as_object()
            .unwrap()
            .iter()
            .find_map(|(g, e)| e["offence"].get("IgniteDPS").and_then(Value::as_f64).filter(|v| *v > 0.0).map(|_| (g.clone(), "IgniteDPS")))
            .expect("p2_05_ignite saved has a non-zero IgniteDPS");
        let v = &mut ev[&g]["offence"][key];
        *v = json!(v.as_f64().unwrap() + 0.5);
        let sup = &mut a["builds"]["p2_08_support_traps"]["variants"]["saved"]["evaluations"]["1"]["main_skill"]["supports"];
        sup.as_array_mut().unwrap().push(json!({ "id": "SupportNotReallyApplied", "accepted": true }));
    });
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv.clone()))).unwrap();
    std::fs::remove_file(&adv).ok();
    assert!(out.validation.is_ok());
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    let f = failures(&out);
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f[0].starts_with("p2_05_ignite/saved g") && f[0].ends_with("offence.IgniteDPS"), "{f:?}");
    assert_eq!(f[1], "p2_08_support_traps/saved g1 main_skill.supports");
    assert!(codes(&out).contains(&"parity.value_mismatch".to_owned()));
}

// @spec CAP-12#11
#[test]
fn phase2_binary_exit_codes() {
    let exe = env!("CARGO_BIN_EXE_pob2-parity");
    let out = std::env::temp_dir().join(format!("pob2-parity-p2-bin-{}.json", std::process::id()));
    let base = |snap: &Path| {
        let mut c = Command::new(exe);
        c.current_dir(repo()).args(["--phase", "2", "--corpus", "fixtures/corpus.json", "--pack", "packs/poe2-0_5.pack", "--threads", "2"]).arg("--snapshots").arg(snap);
        c
    };
    let st = base(&repo().join("fixtures/snapshots")).arg("--out").arg(&out).status().unwrap();
    assert_eq!(st.code(), Some(0));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    std::fs::remove_file(&out).ok();
    assert_eq!((v["verdict"]["status"].as_str(), v["header"]["phase"].as_u64()), (Some("green"), Some(2)));
    assert!(validate_parity_report(&v).is_ok());
    // A corpus entry gating at Phase 2 without its Phase 2 snapshot is a setup error.
    let partial = std::env::temp_dir().join(format!("pob2-parity-p2-partial-{}", std::process::id()));
    std::fs::create_dir_all(&partial).unwrap();
    for f in ["moonlaif.phase0.oracle.json", "moonlaif.phase1.oracle.json", "moonlaif.phase2.oracle.json"] {
        std::fs::copy(repo().join("fixtures/snapshots").join(f), partial.join(f)).unwrap();
    }
    assert_eq!(base(&partial).status().unwrap().code(), Some(2));
    std::fs::remove_dir_all(&partial).ok();
}
