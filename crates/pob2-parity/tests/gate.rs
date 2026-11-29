//! The Phase 0 gate on the real corpus is green and schema-valid; injected faults turn it red with
//! the right CAP-12 §14 codes (CAP-12 §16 items 2 and 5).

use pob2_parity::{run, Options};
use pob2_sdk::{validate_parity_report, MetricVerdict, VerdictStatus};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

// @spec CAP-12#11
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

// @spec CAP-12#11
fn opts(snapshots: PathBuf) -> Options {
    Options { phase: 0, corpus: repo().join("fixtures/corpus.json"), snapshots, pack: repo().join("packs/poe2-0_5.pack"), threads: 4, adversarial: None, adversarial2: None, adversarial3: None, adversarial4: None, templates4: None, adversarial5: None, adversarial6: None }
}

// @spec CAP-12#16.2
fn snapshot() -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo().join("fixtures/snapshots/moonlaif.phase0.oracle.json")).unwrap()).unwrap()
}

/// A snapshots dir holding a mutated copy of the moonlaif snapshot.
// @spec CAP-12#16.2
fn mutated(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = snapshot();
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase0.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

// @spec CAP-12#16.2
fn query_mut<'a>(s: &'a mut Value, id: &str) -> &'a mut Value {
    s["queries"].as_array_mut().unwrap().iter_mut().find(|q| q["id"] == id).unwrap()
}

// @spec CAP-12#16.2
fn codes(out: &pob2_parity::RunOutput) -> Vec<String> {
    match &out.report.verdict {
        pob2_sdk::ParityVerdict::Detail(d) => d.failing_codes.clone(),
        _ => panic!("detail verdict expected"),
    }
}

// @spec CAP-12#11, CAP-12#12, CAP-12#5, CAP-12#6.1, CAP-12#7.1, CAP-12#7.2, CAP-12#9, CAP-12#16.5
#[test]
fn phase0_gate_is_green_valid_and_reproducible() {
    let a = run(&opts(repo().join("fixtures/snapshots"))).unwrap();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}", a.json["verdict"]);
    assert!(a.green());
    let paths: Vec<&str> = a.report.entries.iter().flat_map(|e| e.metrics.iter().map(|m| m.path.as_str())).collect();
    for p in ["info.class", "info.ascendancy", "info.level", "info.allocatedNodes", "groups.count", "groups[04].main",
        "coverage.import_errors", "coverage.pack_fork_commit", "determinism.serial_run2_sha256", "determinism.threads_4_sha256"] {
        assert!(paths.contains(&p), "{p} missing");
    }
    assert!(a.report.entries.iter().flat_map(|e| &e.metrics).all(|m| m.verdict == MetricVerdict::Pass));
    assert_eq!(a.json["header"]["schema"], "pob2-parity/1");
    assert_eq!(a.json["header"]["phase"], 0);
    assert_eq!(a.json["coverage"]["skipped_queries"].as_array().unwrap().len(), 3, "the three summary queries wait for Phase 2");
    // Two runs over the same inputs are identical outside `timing` (CAP-12 §16 item 5).
    let b = run(&opts(repo().join("fixtures/snapshots"))).unwrap();
    let strip = |v: &Value| {
        let mut v = v.clone();
        v.as_object_mut().unwrap().remove("timing");
        v
    };
    assert_eq!(strip(&a.json), strip(&b.json));
}

// @spec CAP-12#16.2, CAP-12#7.1, CAP-12#12
#[test]
fn value_fault_turns_the_gate_red() {
    let dir = mutated("value", |s| query_mut(s, "info")["outputs"]["level"] = 98.into());
    let out = run(&opts(dir)).unwrap();
    assert!(out.validation.is_ok());
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(codes(&out).contains(&"parity.value_mismatch".to_owned()));
    let m = out.report.entries.iter().flat_map(|e| &e.metrics).find(|m| m.path == "info.level").unwrap();
    assert_eq!(m.verdict, MetricVerdict::Fail);
    assert_eq!(m.abs_err, Some(1.0));
    assert_eq!(m.explain.as_ref().unwrap().build, "moonlaif/saved", "non-pass numeric metrics carry explain");
}

// @spec CAP-12#16.2, CAP-12#7.1, CAP-12#4
#[test]
fn missing_key_and_commit_faults_are_named() {
    let dir = mutated("missing", |s| {
        let g = &mut query_mut(s, "groups")["outputs"][3];
        g["oracle_only_field"] = true.into();
    });
    let out = run(&opts(dir)).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(codes(&out).contains(&"parity.missing_key".to_owned()), "{:?}", codes(&out));

    let dir = mutated("commit", |s| s["fork_commit"] = "0000000000000000000000000000000000000000".into());
    let out = run(&opts(dir)).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(codes(&out).contains(&"parity.commit_mismatch".to_owned()), "{:?}", codes(&out));
}

// @spec CAP-12#11
#[test]
fn binary_exit_codes() {
    let exe = env!("CARGO_BIN_EXE_pob2-parity");
    let out = std::env::temp_dir().join(format!("pob2-parity-bin-{}.json", std::process::id()));
    let base = |snap: &Path| {
        let mut c = Command::new(exe);
        c.current_dir(repo()).args(["--phase", "0", "--corpus", "fixtures/corpus.json", "--pack", "packs/poe2-0_5.pack"]).arg("--snapshots").arg(snap);
        c
    };
    let st = base(&repo().join("fixtures/snapshots")).arg("--out").arg(&out).status().unwrap();
    assert_eq!(st.code(), Some(0));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(v["verdict"]["status"], "green");
    let red = mutated("bin", |s| query_mut(s, "info")["outputs"]["class"] = "Ranger".into());
    assert_eq!(base(&red).arg("--out").arg(&out).status().unwrap().code(), Some(1));
    assert_eq!(Command::new(exe).arg("--phase").status().unwrap().code(), Some(2));
    assert_eq!(base(Path::new("/no/such/dir")).status().unwrap().code(), Some(2));
    assert_eq!(Command::new(exe).arg("--help").status().unwrap().code(), Some(0));
}
