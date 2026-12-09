//! The Phase 3 gate (README §3 Phase 3) on the real corpus (moonlaif's Phase 3 snapshot) and the
//! eight Phase 3 adversarial builds (`p3_01`..`p3_08`) is green, complete and schema-valid; a
//! Phase 3 float output nudged beyond rel 1e-9 (a named regeneration output and the enemy stun
//! duration of moonlaif) and a per-group Spirit reservation nudged in the adversarial oracle each
//! turn it red with the CAP-12 §14 `parity.value_mismatch` code (CAP-12 §16 items 2 and 5).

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
fn opts(snapshots: PathBuf, adversarial3: Option<PathBuf>) -> Options {
    Options { phase: 3, corpus: repo().join("fixtures/corpus.json"), snapshots, pack: repo().join("packs/poe2-0_5.pack"), threads: 4, adversarial: None, adversarial2: None, adversarial3, adversarial4: None, templates4: None, adversarial5: None, adversarial6: None }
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

/// A temp copy of every snapshot with the moonlaif Phase 3 oracle mutated by `f`.
// @spec CAP-12#16.2
fn mutated_snapshots(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-p3-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(repo().join("fixtures/snapshots")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
    let mut s = read("fixtures/snapshots/moonlaif.phase3.oracle.json");
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase3.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

/// A temp mutated copy of the Phase 3 adversarial oracle (input paths stay corpus-relative).
// @spec CAP-12#16.2
fn mutated_adversarial(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pob2-parity-adv3-{tag}-{}.json", std::process::id()));
    let mut a = read("fixtures/adversarial/phase3_adversarial.oracle.json");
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

/// The metric at `path` of the `phase3.outputs` entry of `(corpus id, variant, group)`.
// @spec CAP-12#12
fn output<'a>(out: &'a RunOutput, corpus: &str, variant: &str, group: u64, path: &str) -> &'a ParityMetric {
    out.report
        .entries
        .iter()
        .filter(|e| e.corpus_id.as_deref() == Some(corpus) && e.variant.as_deref() == Some(variant))
        .filter(|e| e.query.as_ref().is_some_and(|q| q["id"] == "phase3.outputs" && q["group"] == group))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{corpus}/{variant} g{group} {path} missing"))
}

/// Failing metrics of a run as `corpus/variant[ gN] path`.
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

// @spec CAP-12#11, CAP-12#12, CAP-12#6.3, CAP-12#7.1, CAP-12#7.2, CAP-12#9, CAP-12#16.5, CAP-06#6.6, CAP-06#6.8, CAP-06#10.3, CAP-08#6.2, CAP-08#6.5
#[test]
fn phase3_gate_is_green_complete_and_schema_valid() {
    let a = green();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}\n{:?}", a.json["verdict"], failures(a));
    assert!(a.green());
    assert_eq!((a.json["header"]["phase"].as_u64(), a.json["header"]["schema"].as_str()), (Some(3), Some("pob2-parity/1")));
    // Phases 1 and 2 still run in full under the Phase 3 gate.
    assert_eq!(a.json["coverage"]["phase1"]["cases"], 20);
    let p2 = &a.json["coverage"]["phase2"];
    assert_eq!((p2["evaluations"].as_u64(), p2["cases"].as_u64(), p2["builds"].as_u64()), (Some(148), Some(54), Some(11)), "{p2}");
    let p3 = &a.json["coverage"]["phase3"];
    assert_eq!((p3["evaluations"].as_u64(), p3["cases"].as_u64(), p3["builds"].as_u64()), (Some(108), Some(60), Some(9)), "{p3}");
    assert!(p3["oracle_values"].as_u64().unwrap() > 14_000, "{p3}");
    let mut per_build = std::collections::BTreeMap::<String, usize>::new();
    for e in a.report.entries.iter().filter(|e| e.query.as_ref().is_some_and(|q| q["id"] == "phase3.outputs")) {
        *per_build.entry(e.corpus_id.clone().unwrap()).or_default() += 1;
    }
    let want: Vec<(&str, usize)> = vec![
        ("moonlaif", 12), ("p3_01_spirit_reservation_stacking", 14), ("p3_02_blasphemy_multi_curse", 14), ("p3_03_selfcast_curses_marks", 14), ("p3_04_heralds_cross_weapon_set", 18),
        ("p3_05_power_frenzy_endurance_charges", 8), ("p3_06_flasks_charms_in_combat", 7), ("p3_07_life_reservation_rounding", 7), ("p3_08_full_debuff_stack", 14),
    ];
    assert_eq!(per_build.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(), want);

    // moonlaif: Spirit 451 / reserved 219 / unreserved 232 on every evaluated group and preset,
    // seven Spirit-reserving groups as the oracle counts them.
    for v in ["saved", "mapping", "pinnacle", "uber"] {
        for (g, skill) in [(2, "ElementalWeaknessPlayer"), (5, "FrostBombPlayer"), (9, "BlasphemyPlayer")] {
            for (k, want) in [("player.Spirit", 451.0), ("player.SpiritReserved", 219.0), ("player.SpiritUnreserved", 232.0), ("pool.Spirit", 451.0)] {
                let m = output(a, "moonlaif", v, g, k);
                assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(want), MetricVerdict::Pass, Some(ToleranceClass::Float)), "{v} g{g} {k}");
            }
            assert_eq!(output(a, "moonlaif", v, g, "main_skill.id").rust, Some(json!(skill)), "{v} g{g}");
        }
    }
    let spirit: f64 = [(1, 0.0), (3, 12.0), (4, 54.0), (7, 26.0), (8, 35.0), (9, 74.0), (10, 18.0)]
        .iter()
        .map(|&(g, s)| {
            let m = output(a, "moonlaif", "saved", 5, &format!("reservation.g{g}.Spirit"));
            assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict), (Some(s), MetricVerdict::Pass), "g{g}");
            s
        })
        .sum();
    assert_eq!(spirit, 219.0);
    assert_eq!(output(a, "moonlaif", "saved", 5, "reservation.Spirit.groups_not_in_oracle").rust, Some(json!([])));
    // The enemy regeneration and stun duration outputs (CalcOffence.lua:4558-4561, 5867-5896) and
    // the incoming enemy hit's crit chance / effect (CalcDefence.lua:2283-2289) are compared.
    for (k, want) in [("EnemyLifeRegen", 0.0), ("EnemyManaRegen", 0.0), ("EnemyEnergyShieldRegen", 0.0), ("EnemyStunDuration", 0.35), ("EnemyStunThresholdMod", 1.0), ("EnemyCritChance", 4.85), ("EnemyCritEffect", 1.01455)] {
        let m = output(a, "moonlaif", "saved", 5, &format!("enemy.{k}"));
        assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(want), MetricVerdict::Pass, Some(ToleranceClass::Float)), "{k}");
    }
    // Every oracle evaluation reporting enemy crit has both metrics, all passing.
    let crit: Vec<&ParityMetric> = a.report.entries.iter().flat_map(|e| &e.metrics).filter(|m| m.path == "enemy.EnemyCritChance" || m.path == "enemy.EnemyCritEffect").collect();
    assert!(crit.len() >= 2 * 96, "enemy crit metrics: {}", crit.len());
    assert!(crit.iter().all(|m| m.verdict == MetricVerdict::Pass), "{crit:?}");
    // Every Phase 3 build has a coverage entry; the Phase 3 facts are deterministic.
    for (id, _) in &want {
        assert!(a.report.entries.iter().any(|e| e.corpus_id.as_deref() == Some(*id) && e.query.as_ref().is_some_and(|q| q["id"] == "phase3.coverage")), "{id} coverage");
    }
    let det = a.report.entries.iter().find(|e| e.query.as_ref().is_some_and(|q| q["id"] == "phase3.determinism")).expect("phase3 determinism");
    assert_eq!(det.metrics.len(), 2);
    assert!(det.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass && m.kind.as_deref() == Some("hash")));
    assert_eq!(det.metrics[0].oracle, Some(p3["facts_sha256"].clone()));
}

// @spec CAP-12#16.2, CAP-12#14, CAP-08#6.2, CAP-08#6.4, CAP-08#6.5
#[test]
fn nudged_phase3_float_outputs_turn_the_gate_red() {
    let dir = mutated_snapshots("float", |s| {
        let e = &mut s["variants"]["saved"]["evaluations"]["5"]["phase3"];
        nudge(&mut e["named"]["ManaRegenRecovery"], 1e-6);
        nudge(&mut e["enemy"]["output_enemy_keys"]["EnemyStunDuration"], 1e-6);
    });
    let out = run(&opts(dir.clone(), None)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert!(out.validation.is_ok());
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(!out.green());
    assert!(codes(&out).contains(&"parity.value_mismatch".to_owned()), "{:?}", codes(&out));
    assert_eq!(failures(&out), vec!["moonlaif/saved g5 enemy.EnemyStunDuration", "moonlaif/saved g5 named.ManaRegenRecovery"]);
    for (path, rust) in [("named.ManaRegenRecovery", 110.9), ("enemy.EnemyStunDuration", 0.35)] {
        let m = output(&out, "moonlaif", "saved", 5, path);
        assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64)), (MetricVerdict::Fail, Some(rust)), "{path}");
        assert!(m.rel_err.unwrap() > 1e-9);
        assert_eq!(m.explain.as_ref().map(|x| x.build.as_str()), Some("moonlaif/saved"));
    }
}

// @spec CAP-12#16.2, CAP-12#14, CAP-06#6.6, CAP-06#10.3
#[test]
fn nudged_group_spirit_reservation_turns_the_gate_red() {
    let adv = mutated_adversarial("spirit", |a| {
        let g = &mut a["builds"]["p3_01_spirit_reservation_stacking"]["variants"]["saved"]["evaluations"]["2"]["phase3"]["reservation"]["groups"]["6"];
        assert_eq!(g["skills"], json!(["ArchmagePlayer"]));
        assert_eq!(g["Spirit"], json!(89));
        g["Spirit"] = json!(90);
    });
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv.clone()))).unwrap();
    std::fs::remove_file(&adv).ok();
    assert!(out.validation.is_ok());
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(!out.green());
    assert!(codes(&out).contains(&"parity.value_mismatch".to_owned()), "{:?}", codes(&out));
    assert_eq!(failures(&out), vec!["p3_01_spirit_reservation_stacking/saved g2 reservation.g6.Spirit"]);
    let m = output(&out, "p3_01_spirit_reservation_stacking", "saved", 2, "reservation.g6.Spirit");
    assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64), m.class), (MetricVerdict::Fail, Some(89.0), Some(ToleranceClass::Float)));
}

// @spec CAP-12#11
#[test]
fn phase3_binary_exit_codes() {
    let exe = env!("CARGO_BIN_EXE_pob2-parity");
    let out = std::env::temp_dir().join(format!("pob2-parity-p3-bin-{}.json", std::process::id()));
    let st = Command::new(exe)
        .current_dir(repo())
        .args(["--phase", "3", "--corpus", "fixtures/corpus.json", "--snapshots", "fixtures/snapshots", "--pack", "packs/poe2-0_5.pack", "--threads", "2"])
        .arg("--out")
        .arg(&out)
        .status()
        .unwrap();
    assert_eq!(st.code(), Some(0));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    std::fs::remove_file(&out).ok();
    assert_eq!((v["verdict"]["status"].as_str(), v["header"]["phase"].as_u64()), (Some("green"), Some(3)));
    assert!(validate_parity_report(&v).is_ok());
}
