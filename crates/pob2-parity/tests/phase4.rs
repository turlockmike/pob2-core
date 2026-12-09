//! The Phase 4 gate (README §3 Phase 4) on the real corpus (moonlaif's Phase 4 snapshot), the
//! eight Phase 4 adversarial builds (`p4_01`..`p4_08`) and the CAP-07 §10.4 template sweep is
//! green, complete, deterministic and schema-valid; a minion Life nudged beyond rel 1e-9 in
//! moonlaif's oracle, an Infernal Legion `IL_IgniteDPS` nudged in the adversarial oracle and a
//! swept template output nudged in the template oracle each turn it red with the CAP-12 §14
//! `parity.value_mismatch` code (CAP-12 §16 items 2 and 5).

use pob2_parity::{run, Options, RunOutput};
use pob2_sdk::{validate_parity_report, MetricVerdict, ParityMetric, ParityVerdict, ToleranceClass, VerdictStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const P4_BUILDS: [&str; 8] = [
    "p4_01_skeletons_supports_levels",
    "p4_02_spectres_templates_skills",
    "p4_03_infernal_legion_tiers",
    "p4_04_minion_inheritance",
    "p4_05_companion_and_totem",
    "p4_06_multi_minion_weapon_sets",
    "p4_07_minion_debuffs_offerings",
    "p4_08_minion_level_sources",
];

// @spec CAP-12#11
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Gate options. `threads` = concurrent determinism runs: 4 for the green run; the fault-injection
/// runs use the minimum 2 (determinism still runs in full, 2 serial + 2 concurrent).
// @spec CAP-12#11
fn opts(snapshots: PathBuf, adversarial4: Option<PathBuf>, templates4: Option<PathBuf>, threads: usize) -> Options {
    Options {
        phase: 4,
        corpus: repo().join("fixtures/corpus.json"),
        snapshots,
        pack: repo().join("packs/poe2-0_5.pack"),
        threads,
        adversarial: None,
        adversarial2: None,
        adversarial3: None,
        adversarial4,
        templates4,
        adversarial5: None,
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
    G.get_or_init(|| run(&opts(repo().join("fixtures/snapshots"), None, None, 4)).unwrap())
}

/// A temp copy of every snapshot with the moonlaif Phase 4 oracle mutated by `f`.
// @spec CAP-12#16.2
fn mutated_snapshots(tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pob2-parity-p4-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(repo().join("fixtures/snapshots")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
    let mut s = read("fixtures/snapshots/moonlaif.phase4.oracle.json");
    f(&mut s);
    std::fs::write(dir.join("moonlaif.phase4.oracle.json"), serde_json::to_string(&s).unwrap()).unwrap();
    dir
}

/// A temp mutated copy of a Phase 4 oracle file (input paths stay corpus-relative).
// @spec CAP-12#16.2
fn mutated_file(rel: &str, tag: &str, f: impl FnOnce(&mut Value)) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pob2-parity-p4file-{tag}-{}.json", std::process::id()));
    let mut a = read(rel);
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

/// The metric at `path` of the `phase4.minions` entry of `(corpus id, variant, group)`.
// @spec CAP-12#12
fn minion_metric<'a>(out: &'a RunOutput, corpus: &str, variant: &str, group: u64, path: &str) -> &'a ParityMetric {
    entries_of(out, "phase4.minions")
        .filter(|e| e.corpus_id.as_deref() == Some(corpus) && e.variant.as_deref() == Some(variant))
        .filter(|e| e.query.as_ref().is_some_and(|q| q["group"] == group))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{corpus}/{variant} g{group} {path} missing"))
}

/// The metric at `path` of the `phase4.templates` entry of swept template `template`.
// @spec CAP-12#12, CAP-07#10.4
fn template_metric<'a>(out: &'a RunOutput, section: &str, template: &str, path: &str) -> &'a ParityMetric {
    entries_of(out, "phase4.templates")
        .filter(|e| e.query.as_ref().is_some_and(|q| q["section"] == section && q["template"] == template))
        .flat_map(|e| &e.metrics)
        .find(|m| m.path == path)
        .unwrap_or_else(|| panic!("{section}/{template} {path} missing"))
}

/// Failing metrics of a run as `corpus/variant[ gN][ template] path`.
// @spec CAP-12#12
fn failures(out: &RunOutput) -> Vec<String> {
    out.report
        .entries
        .iter()
        .flat_map(|e| {
            let q = e.query.clone().unwrap_or(Value::Null);
            let g = q.get("group").map(|g| format!(" g{g}")).unwrap_or_default();
            let t = q.get("template").and_then(Value::as_str).map(|t| format!(" {t}")).unwrap_or_default();
            e.metrics.iter().filter(|m| matches!(m.verdict, MetricVerdict::Fail | MetricVerdict::OracleError)).map(move |m| format!("{}/{}{g}{t} {}", e.corpus_id.as_deref().unwrap_or("?"), e.variant.as_deref().unwrap_or("?"), m.path))
        })
        .collect()
}

/// A red, schema-valid run whose failing codes include `parity.value_mismatch`.
// @spec CAP-12#16.2, CAP-12#14
fn assert_red_value_mismatch(out: &RunOutput) {
    assert!(out.validation.is_ok(), "{:?}", out.validation);
    assert_eq!(out.report.verdict.status(), VerdictStatus::Red);
    assert!(!out.green());
    assert!(codes(out).contains(&"parity.value_mismatch".to_owned()), "{:?}", codes(out));
}

// @spec CAP-12#11, CAP-12#12, CAP-12#6.3, CAP-12#7.1, CAP-12#7.2, CAP-12#9, CAP-12#16.5, CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-07#10.4, CAP-08#10.2
#[test]
fn phase4_gate_is_green_complete_deterministic_and_schema_valid() {
    let a = green();
    assert!(a.validation.is_ok(), "{:?}", a.validation);
    assert!(validate_parity_report(&a.json).is_ok());
    assert_eq!(a.report.verdict.status(), VerdictStatus::Green, "{:#}\n{:?}", a.json["verdict"], failures(a));
    assert!(a.green());
    assert_eq!((a.json["header"]["phase"].as_u64(), a.json["header"]["schema"].as_str()), (Some(4), Some("pob2-parity/1")));
    // Phases 1 to 3 still run in full under the Phase 4 gate.
    assert_eq!(a.json["coverage"]["phase1"]["cases"], 20);
    let p2 = &a.json["coverage"]["phase2"];
    assert_eq!((p2["evaluations"].as_u64(), p2["cases"].as_u64(), p2["builds"].as_u64()), (Some(148), Some(54), Some(11)), "{p2}");
    let p3 = &a.json["coverage"]["phase3"];
    assert_eq!((p3["evaluations"].as_u64(), p3["cases"].as_u64(), p3["builds"].as_u64()), (Some(108), Some(60), Some(9)), "{p3}");

    // Coverage: moonlaif (4 presets × groups 1/3/4/7/8/10) and every p4_* build and variant.
    let p4 = &a.json["coverage"]["phase4"];
    let mut ids = vec!["moonlaif"];
    ids.extend(P4_BUILDS);
    ids.sort_unstable();
    assert_eq!(p4["build_ids"], json!(ids), "{p4}");
    assert_eq!(p4["builds"].as_u64(), Some(9));
    let adv = read("fixtures/adversarial/phase4_adversarial.oracle.json");
    let mut want_entries: BTreeMap<String, usize> = BTreeMap::new();
    want_entries.insert("moonlaif".into(), 4 * 6);
    for b in P4_BUILDS {
        let bd = &adv["builds"][b];
        let n: usize = bd["variant_order"].as_array().unwrap().iter().map(|v| bd["variants"][v.as_str().unwrap()]["evaluated_groups"].as_array().unwrap().len()).sum();
        want_entries.insert(b.to_owned(), n);
    }
    let mut per_build: BTreeMap<String, usize> = BTreeMap::new();
    for e in entries_of(a, "phase4.minions") {
        *per_build.entry(e.corpus_id.clone().unwrap()).or_default() += 1;
    }
    assert_eq!(per_build, want_entries);
    assert_eq!(p4["evaluations"].as_u64(), Some(want_entries.values().sum::<usize>() as u64), "{p4}");
    for id in &ids {
        assert!(entries_of(a, "phase4.coverage").any(|e| e.corpus_id.as_deref() == Some(*id)), "{id} coverage");
    }
    assert!(p4["oracle_values"].as_u64().unwrap() > 10_000, "{p4}");

    // The template sweep: 701 templates, 3,317 swept (template, level) evaluations.
    let t = &p4["templates"];
    assert_eq!((t["templates"].as_u64(), t["evaluations"].as_u64()), (Some(701), Some(3317)), "{t}");
    for (sec, n, e) in [("minion", 32, 160), ("spectre", 617, 3085), ("companion", 20, 40), ("minion_exhausted", 32, 32)] {
        assert_eq!(t["sections"][sec], json!({ "templates": n, "evaluations": e }), "{sec}");
    }
    assert_eq!(entries_of(a, "phase4.templates").count(), 701);
    let cov = entries_of(a, "phase4.templates_coverage").next().expect("templates coverage");
    assert!(cov.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass));
    assert!(p4["comparisons"].as_u64().unwrap() > 200_000, "{p4}");

    // moonlaif: the PlagueBringer spectre (g4) with its Infernal Legion actor, the BogCorpse
    // spectre (g8) and the skeleton groups, all compared as floats.
    let m = minion_metric(a, "moonlaif", "saved", 4, "minion.type");
    assert_eq!(m.rust, Some(json!("Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer")));
    let m = minion_metric(a, "moonlaif", "saved", 4, "minion.output.Life");
    assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict, m.class), (Some(81173.0), MetricVerdict::Pass, Some(ToleranceClass::Float)));
    let m = minion_metric(a, "moonlaif", "saved", 4, "derived[0].IL_IgniteDPS");
    assert_eq!((m.oracle.as_ref().and_then(Value::as_f64), m.verdict), (Some(207688.31999999998), MetricVerdict::Pass));
    assert_eq!(minion_metric(a, "moonlaif", "saved", 8, "minion.type").rust, Some(json!("Metadata/Monsters/BogBodies/BogCorpseOneHandAxe")));
    assert_eq!(minion_metric(a, "moonlaif", "saved", 8, "minion.output.Life").rust.as_ref().and_then(Value::as_f64), Some(38144.0));
    for (g, ty) in [(1, "RaisedSkeletonWarriors"), (3, "RaisedSkeletonCleric"), (7, "RaisedSkeletonStormMage"), (10, "RaisedSkeletonReaver")] {
        assert_eq!(minion_metric(a, "moonlaif", "uber", g, "minion.type").rust, Some(json!(ty)), "g{g}");
    }
    // p4_03: the Infernal Legion tiers of a skeleton, a spectre and a companion owner.
    for (g, id) in [(2, "Skeletal Warrior Minion (Infernal Legion)"), (5, "Spectre: Lightless Moray (Infernal Legion)"), (8, "Companion: Brine Maiden (Infernal Legion)")] {
        assert_eq!(minion_metric(a, "p4_03_infernal_legion_tiers", "saved", g, "derived[0].id").rust, Some(json!(id)), "g{g}");
    }
    // Phase 5 keys are never compared.
    assert!(!a.report.entries.iter().flat_map(|e| &e.metrics).any(|m| m.path.ends_with(".FullDPS") || m.path.ends_with(".TotalEHP") || m.path.ends_with(".FullDotDPS")));
    // A swept spectre level record.
    let m = template_metric(a, "spectre", "Metadata/Monsters/Anchorite/AnchoriteFlathead", "@1.output.Life");
    assert_eq!((m.rust.as_ref().and_then(Value::as_f64), m.verdict), (Some(48.0), MetricVerdict::Pass));

    // Determinism of every case and every swept template (2 serial + 4 concurrent runs).
    let det = entries_of(a, "phase4.determinism").next().expect("phase4 determinism");
    assert_eq!(det.metrics.len(), 2);
    assert!(det.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass && m.kind.as_deref() == Some("hash")), "{:?}", det.metrics);
    assert_eq!(det.metrics[0].oracle, Some(p4["facts_sha256"].clone()));
    let q = det.query.as_ref().unwrap();
    assert_eq!((q["evaluations"].as_u64(), q["threads"].as_u64()), (Some(p4["evaluations"].as_u64().unwrap() + 3317), Some(4)), "{q}");
    assert_eq!(a.json["platforms"][0]["verdict"], "green");
}

// @spec CAP-12#16.2, CAP-12#14, CAP-07#10.1, CAP-07#10.2
#[test]
fn nudged_minion_life_turns_the_gate_red() {
    let dir = mutated_snapshots("life", |s| {
        let m = &mut s["variants"]["saved"]["evaluations"]["4"]["minion"];
        assert_eq!(m["named"]["Life"], json!(81173));
        nudge(&mut m["named"]["Life"], 1e-6);
    });
    let out = run(&opts(dir.clone(), None, None, 2)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["moonlaif/saved g4 minion.output.Life"]);
    let m = minion_metric(&out, "moonlaif", "saved", 4, "minion.output.Life");
    assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64), m.class), (MetricVerdict::Fail, Some(81173.0), Some(ToleranceClass::Float)));
    assert!(m.rel_err.unwrap() > 1e-9);
    assert_eq!(m.explain.as_ref().map(|x| x.build.as_str()), Some("moonlaif/saved"));
}

// @spec CAP-12#16.2, CAP-12#14, CAP-07#4.4, CAP-07#10.3
#[test]
fn nudged_infernal_legion_ignite_dps_turns_the_gate_red() {
    let adv = mutated_file("fixtures/adversarial/phase4_adversarial.oracle.json", "il", |a| {
        let actor = &mut a["builds"]["p4_03_infernal_legion_tiers"]["variants"]["saved"]["evaluations"]["2"]["derived_actors"]["actors"][0];
        assert_eq!(actor["id"], json!("Skeletal Warrior Minion (Infernal Legion)"));
        nudge(&mut actor["IL_IgniteDPS"], 1e-6);
    });
    let out = run(&opts(repo().join("fixtures/snapshots"), Some(adv.clone()), None, 2)).unwrap();
    std::fs::remove_file(&adv).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec!["p4_03_infernal_legion_tiers/saved g2 derived[0].IL_IgniteDPS"]);
    let m = minion_metric(&out, "p4_03_infernal_legion_tiers", "saved", 2, "derived[0].IL_IgniteDPS");
    assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64), m.class), (MetricVerdict::Fail, Some(21.900000000000002), Some(ToleranceClass::Float)));
}

// @spec CAP-12#16.2, CAP-12#14, CAP-07#10.4
#[test]
fn nudged_template_sweep_row_turns_the_gate_red() {
    let id = "Metadata/Monsters/Anchorite/AnchoriteFlathead";
    let tpl = mutated_file("fixtures/adversarial/phase4_templates.oracle.json", "tpl", |t| {
        let l = &mut t["sections"]["spectre"]["templates"][id]["levels"][0];
        assert_eq!((l["level"].as_u64(), l["output"]["Life"].as_f64()), (Some(1), Some(48.0)));
        nudge(&mut l["output"]["Life"], 1e-6);
    });
    let out = run(&opts(repo().join("fixtures/snapshots"), None, Some(tpl.clone()), 2)).unwrap();
    std::fs::remove_file(&tpl).ok();
    assert_red_value_mismatch(&out);
    assert_eq!(failures(&out), vec![format!("phase4_sweep_host/templates {id} @1.output.Life")]);
    let m = template_metric(&out, "spectre", id, "@1.output.Life");
    assert_eq!((m.verdict, m.rust.as_ref().and_then(Value::as_f64), m.class), (MetricVerdict::Fail, Some(48.0), Some(ToleranceClass::Float)));
}
