//! The Phase 1 gate (README §3 Phase 1) on the real corpus and the 19 adversarial variants is
//! green, complete and schema-valid; injected faults in a player stat, a tree fact, an equipment
//! value or the movement multiplier turn it red with the right CAP-12 §14 codes (CAP-12 §16
//! items 2 and 5).

use pob2_parity::{run, Options, RunOutput};
use pob2_sdk::{validate_parity_report, MetricVerdict, ParityMetric, ToleranceClass, VerdictStatus};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

// @spec CAP-12#11
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

// @spec CAP-12#11
fn opts(snapshots: PathBuf, adversarial: Option<PathBuf>) -> Options {
    Options { phase: 1, corpus: repo().join("fixtures/corpus.json"), snapshots, pack: repo().join("packs/poe2-0_5.pack"), threads: 4, adversarial, adversarial2: None, adversarial3: None, adversarial4: None, templates4: None, adversarial5: None, adversarial6: None }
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

/// A snapshots dir with the Phase 0 snapshot and a mutated copy of the moonlaif Phase 1 probe.
// @spec CAP-12#16.2
fn mutated_snapshots(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-p1-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(repo().join("fixtures/snapshots/moonlaif.phase0.oracle.json"), dir.join("moonlaif.phase0.oracle.json")).unwrap();
    let mut s = read("fixtures/snapshots/moonlaif.phase1.oracle.json");
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase1.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

/// A mutated copy of the adversarial oracle (input paths stay corpus-relative).
// @spec CAP-12#16.2
fn mutated_adversarial(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pob2-parity-adv-{tag}-{}.json", std::process::id()));
    let mut a = read("fixtures/adversarial/phase1_adversarial.oracle.json");
    f(&mut a);
    std::fs::write(&p, serde_json::to_string(&a).unwrap()).unwrap();
    p
}

// @spec CAP-12#16.2
fn codes(out: &RunOutput) -> Vec<String> {
    match &out.report.verdict {
        pob2_sdk::ParityVerdict::Detail(d) => d.failing_codes.clone(),
        _ => panic!("detail verdict expected"),
    }
}

/// The metric at `path` of the entry `(corpus id, variant, query id)`.
// @spec CAP-12#12
fn metric<'a>(out: &'a RunOutput, corpus: &str, variant: &str, query: &str, path: &str) -> &'a ParityMetric {
    out.report
        .entries
        .iter()
        .filter(|e| e.corpus_id.as_deref() == Some(corpus) && e.variant.as_deref() == Some(variant) && e.query.as_ref().and_then(|q| q["id"].as_str()) == Some(query))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{corpus}/{variant} {query} {path} missing"))
}

/// Failing metrics of a run as `corpus/variant path`.
// @spec CAP-12#12
fn failures(out: &RunOutput) -> Vec<String> {
    out.report
        .entries
        .iter()
        .flat_map(|e| e.metrics.iter().filter(|m| matches!(m.verdict, MetricVerdict::Fail | MetricVerdict::OracleError)).map(move |m| format!("{}/{} {}", e.corpus_id.as_deref().unwrap_or("?"), e.variant.as_deref().unwrap_or("?"), m.path)))
        .collect()
}

// @spec CAP-12#11, CAP-12#12, CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-12#16.5, CAP-08#10.1, CAP-04#10.3, CAP-05#10.1
#[test]
fn phase1_gate_is_green_complete_and_schema_valid() {
    let a = green();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}\n{:?}", a.json["verdict"], failures(a));
    assert!(a.green());
    assert_eq!(a.json["header"]["phase"], 1);
    assert_eq!(a.json["header"]["schema"], "pob2-parity/1");
    let p1 = &a.json["coverage"]["phase1"];
    assert_eq!((p1["cases"].as_u64(), p1["builds"].as_u64(), p1["player_keys"].as_u64()), (Some(20), Some(13), Some(38)), "moonlaif + 19 adversarial variants of 12 builds");

    // moonlaif: Phase 0 structural metrics, then the Phase 1 player / tree / equipment facts.
    for p in ["info.class", "info.allocatedNodes", "groups.count", "groups[04].main"] {
        let q = if p.starts_with("info") { "info" } else { "groups" };
        assert_eq!(metric(a, "moonlaif", "saved", q, p).verdict, MetricVerdict::Pass, "{p}");
    }
    let m = |q: &str, p: &str| metric(a, "moonlaif", "saved", q, p);
    for (k, v) in [("Str", 82), ("Dex", 49), ("Int", 157), ("Life", 1747), ("Mana", 912), ("EnergyShield", 10404), ("Spirit", 451), ("Armour", 0), ("Evasion", 229),
        ("FireResist", 75), ("ColdResist", 75), ("LightningResist", 75), ("ChaosResist", 75), ("BlockChance", 0), ("SpellBlockChance", 0), ("FireResistTotal", 89), ("ChaosResistTotal", 88)]
    {
        let x = m("phase1.player", &format!("player.{k}"));
        assert_eq!((x.rust.clone(), x.verdict, x.class), (Some(v.into()), MetricVerdict::Pass, Some(ToleranceClass::Exact)), "{k}");
    }
    let ms = m("phase1.player", "player.EffectiveMovementSpeedMod");
    assert_eq!((ms.class, ms.verdict), (Some(ToleranceClass::Float), MetricVerdict::Pass));
    assert_eq!(m("phase1.tree", "tree.allocated_count").rust, Some(128.into()));
    assert_eq!(m("phase1.tree", "tree.granted").rust.as_ref().and_then(Value::as_array).map(Vec::len), Some(3));
    assert_eq!(m("phase1.tree", "tree.pathDist.count").rust, Some(3799.into()));
    assert_eq!(m("phase1.tree", "tree.pathDist.mismatches").rust, Some(0.into()));
    assert_eq!(m("phase1.tree", "tree.depends.count").rust, Some(128.into()));
    for k in ["normal", "ascendancy", "ws1", "ws2"] {
        assert_eq!(m("phase1.tree", &format!("tree.points.{k}")).verdict, MetricVerdict::Pass);
    }
    let depends = a.report.entries.iter().filter(|e| e.corpus_id.as_deref() == Some("moonlaif")).flat_map(|e| &e.metrics).filter(|x| x.path.starts_with("tree.depends[")).count();
    assert_eq!(depends, 128, "one exact metric per allocated node's depends set");
    assert_eq!(m("phase1.equipment", "equipment.slots").rust.as_ref().and_then(Value::as_array).map(Vec::len), Some(20), "15 slots + 5 jewels");
    assert_eq!(m("phase1.equipment", "equipment.Weapon 1.Spirit").rust, Some(180.into()));
    assert_eq!(m("phase1.equipment", "equipment.Weapon 2.EnergyShield").rust, Some(433.into()));
    assert_eq!(m("phase1.equipment", "equipment.Body Armour.ReqInt").rust, Some(121.into()));
    assert_eq!(m("phase1.equipment", "equipment.Weapon 2.IntRequirementsOn").rust, Some(115.into()));
    assert_eq!(m("phase1.equipment", "equipment.Belt.CharmLimit").rust, Some(2.into()));
    assert_eq!(m("phase1.coverage", "coverage.calc_errors").rust, Some(0.into()));

    // Every adversarial variant is evaluated with its own weapon set / config / custom mods.
    let players: Vec<(&str, &str)> = a.report.entries.iter().filter(|e| e.query.as_ref().and_then(|q| q["id"].as_str()) == Some("phase1.player")).map(|e| (e.corpus_id.as_deref().unwrap(), e.variant.as_deref().unwrap())).collect();
    assert_eq!(players.len(), 20);
    let ws2 = metric(a, "adv05_dual_weapon_sets", "ws2", "phase1.weapon_set", "equipment.weapon_set");
    assert_eq!(ws2.rust, Some(2.into()));
    assert_eq!(metric(a, "adv05_dual_weapon_sets", "ws2", "phase1.player", "player.Spirit").rust, Some(251.into()));
    assert_eq!(metric(a, "adv05_dual_weapon_sets", "ws1", "phase1.player", "player.Spirit").rust, Some(248.into()));
    let pen0 = metric(a, "adv06_resist_cap_stress", "penalty_0", "phase1.player", "player.FireResistTotal");
    let pen30 = metric(a, "adv06_resist_cap_stress", "penalty_30_no_override", "phase1.player", "player.FireResistTotal");
    assert_ne!(pen0.rust, pen30.rust, "the resistance-penalty override reaches the evaluation");
    assert_ne!(
        metric(a, "adv09_flasks_charms_limits", "saved", "phase1.player", "player.CharmLimit").rust,
        metric(a, "adv09_flasks_charms_limits", "charm_limit_3", "phase1.player", "player.CharmLimit").rust,
        "custom mods reach the evaluation"
    );
    for (b, v) in [("adv05_dual_weapon_sets", "ws1"), ("adv07_attributes_anoint_orphans", "saved"), ("adv12_jewels_from_nothing_timeless", "saved")] {
        assert_eq!(metric(a, b, v, "phase1.tree", "tree.pathDist.mismatches").rust, Some(0.into()), "{b}/{v}");
    }
    // Determinism: engine path (2 serial + 4 threads) and the end-to-end facts of all 20 cases.
    for p in ["determinism.serial_run2_sha256", "determinism.threads_4_sha256"] {
        assert_eq!(metric(a, "moonlaif", "saved", "determinism", p).verdict, MetricVerdict::Pass);
    }
    for p in ["determinism.phase1.serial_run2_sha256", "determinism.phase1.threads_4_sha256"] {
        assert_eq!(metric(a, "phase1", "all", "phase1.determinism", p).verdict, MetricVerdict::Pass);
    }
}

// @spec CAP-12#16.5, CAP-12#7.2, CAP-11#7.3
#[test]
fn phase1_reports_are_identical_outside_timing() {
    let a = green();
    let b = run(&opts(repo().join("fixtures/snapshots"), None)).unwrap();
    let strip = |v: &Value| {
        let mut v = v.clone();
        v.as_object_mut().unwrap().remove("timing");
        v
    };
    assert_eq!(strip(&a.json), strip(&b.json));
}

// @spec CAP-12#16.2, CAP-12#7.1, CAP-12#12, CAP-08#10.1
#[test]
fn mutated_player_stat_turns_the_gate_red() {
    let dir = mutated_snapshots("life", |s| s["probe"]["player"]["Life"] = 1748.into());
    let out = run(&opts(dir, None)).unwrap();
    assert!(out.validation.is_ok());
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(!out.green());
    assert!(codes(&out).contains(&"parity.value_mismatch".to_owned()), "{:?}", codes(&out));
    assert_eq!(failures(&out), vec!["moonlaif/saved player.Life"], "exactly the injected fault fails");
    let m = metric(&out, "moonlaif", "saved", "phase1.player", "player.Life");
    assert_eq!((m.verdict, m.abs_err), (MetricVerdict::Fail, Some(1.0)));
    assert_eq!(m.explain.as_ref().unwrap().build, "moonlaif/saved", "non-pass numeric metrics carry explain");
    assert_eq!(m.explain.as_ref().unwrap().stat, "player.Life");
}

// @spec CAP-12#16.2, CAP-12#7.1, README#5.5
#[test]
fn float_class_tolerates_1e10_and_fails_2e9() {
    let base = 1.484f64;
    let dir = mutated_snapshots("float-ok", |s| s["probe"]["player"]["EffectiveMovementSpeedMod"] = (base * (1.0 + 1e-10)).into());
    let out = run(&opts(dir, None)).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Green, "{:?}", failures(&out));
    let dir = mutated_snapshots("float-bad", |s| s["probe"]["player"]["EffectiveMovementSpeedMod"] = (base * (1.0 + 2e-9)).into());
    let out = run(&opts(dir, None)).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert_eq!(failures(&out), vec!["moonlaif/saved player.EffectiveMovementSpeedMod"]);
}

// @spec CAP-12#16.2, CAP-12#7.1, CAP-04#10.3, CAP-05#10.1
#[test]
fn tree_equipment_and_adversarial_faults_are_named() {
    let dir = mutated_snapshots("tree", |s| {
        let pd = s["probe"]["tree"]["pathDist"].as_object_mut().unwrap();
        let k = pd.keys().next().unwrap().clone();
        pd[&k] = (pd[&k].as_u64().unwrap() + 1).into();
        s["probe"]["tree"]["depends"]["116"] = serde_json::json!([116, 1]);
        s["probe"]["items"]["slots"][1]["item"]["armourData"]["EnergyShield"] = 434.into();
    });
    let out = run(&opts(dir, None)).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    let f = failures(&out);
    for want in ["moonlaif/saved tree.pathDist.mismatches", "moonlaif/saved tree.pathDist.sha256", "moonlaif/saved tree.depends[116]", "moonlaif/saved equipment.Weapon 2.EnergyShield"] {
        assert!(f.iter().any(|x| x == want), "{want} not in {f:?}");
    }
    assert_eq!(metric(&out, "moonlaif", "saved", "phase1.tree", "tree.pathDist.mismatches").rust, Some(1.into()));

    let adv = mutated_adversarial("res", |a| a["builds"]["adv06_resist_cap_stress"]["variants"]["penalty_0"]["probe"]["player"]["ColdResist"] = 1.into());
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv))).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert_eq!(failures(&out), vec!["adv06_resist_cap_stress/penalty_0 player.ColdResist"]);

    let adv = mutated_adversarial("commit", |a| a["fork_commit"] = "0000000000000000000000000000000000000000".into());
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv))).unwrap();
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(codes(&out).contains(&"parity.commit_mismatch".to_owned()), "{:?}", codes(&out));
}

// @spec CAP-12#11
#[test]
fn phase1_binary_exit_codes() {
    let exe = env!("CARGO_BIN_EXE_pob2-parity");
    let out = std::env::temp_dir().join(format!("pob2-parity-p1-bin-{}.json", std::process::id()));
    let base = |snap: &Path| {
        let mut c = Command::new(exe);
        c.current_dir(repo()).args(["--phase", "1", "--corpus", "fixtures/corpus.json", "--pack", "packs/poe2-0_5.pack", "--threads", "2"]).arg("--snapshots").arg(snap);
        c
    };
    let st = base(&repo().join("fixtures/snapshots")).arg("--out").arg(&out).status().unwrap();
    assert_eq!(st.code(), Some(0));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(v["verdict"]["status"], "green");
    assert_eq!(v["header"]["phase"], 1);
    assert!(validate_parity_report(&v).is_ok());
    let red = mutated_snapshots("bin", |s| s["probe"]["player"]["Spirit"] = 450.into());
    assert_eq!(base(&red).arg("--out").arg(&out).status().unwrap().code(), Some(1));
    // A missing Phase 1 probe or an unimplemented phase is a setup error.
    let partial = std::env::temp_dir().join(format!("pob2-parity-p1-partial-{}", std::process::id()));
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::copy(repo().join("fixtures/snapshots/moonlaif.phase0.oracle.json"), partial.join("moonlaif.phase0.oracle.json")).unwrap();
    assert_eq!(base(&partial).status().unwrap().code(), Some(2));
    let mut c = Command::new(exe);
    c.current_dir(repo()).args(["--phase", "7", "--corpus", "fixtures/corpus.json", "--snapshots", "fixtures/snapshots", "--pack", "packs/poe2-0_5.pack"]);
    assert_eq!(c.status().unwrap().code(), Some(2), "the Phase 7 gate is not implemented");
}
