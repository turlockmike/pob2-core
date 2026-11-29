//! Phase 12 Track B: the calc-pipeline optimizations (shared pass 1 per weapon set, parallel
//! snapshot build, overlay pass reuse, shared player pass 2, minion pre-filters) must be
//! bit-identical (`f64::to_bits`, compared through `Debug`, which prints every `f64` exactly) to
//! the reference pipeline that evaluates every Full DPS pass from scratch.
//!
//! Corpus: moonlaif, every archetype and adversarial XML fixture, the Phase 2 fixtures, plus
//! moonlaif variants that exercise the fallbacks (disabled BuildDoc main group, forced weapon
//! set II).

mod common;

use std::sync::OnceLock;

use common::*;
use pob2_calc::fulldps::{evaluate_full_dps, evaluate_full_dps_reference, shared_pass1_mismatches, FullDpsOptions, FullDpsResult, FullDpsSelection};
use pob2_calc::phase1::BuildOptions;
use pob2_calc::SkillCatalog;
use pob2_model::{import, BuildDoc, ImportOptions};

// @spec CAP-06#4.1
fn cat() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// Every fixture BuildDoc of the corpus, by relative path.
// @spec CAP-12#4
fn corpus() -> &'static Vec<(String, BuildDoc)> {
    static C: OnceLock<Vec<(String, BuildDoc)>> = OnceLock::new();
    C.get_or_init(|| {
        let mut rels = vec!["fixtures/moonlaif.char.json".to_string(), "fixtures/phase2_attack.xml".to_string(), "fixtures/phase2_dot.xml".to_string()];
        for dir in ["fixtures/archetypes", "fixtures/adversarial"] {
            let mut v: Vec<String> = std::fs::read_dir(repo().join(dir)).expect("fixture dir").filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".xml")).map(|n| format!("{dir}/{n}")).collect();
            v.sort();
            rels.extend(v);
        }
        rels.into_iter()
            .map(|rel| {
                let raw = String::from_utf8(bytes(&rel)).expect("utf8 fixture");
                let doc = import(&raw, Some(pack()), &ImportOptions::default()).unwrap_or_else(|e| panic!("import {rel}: {e:?}"));
                (rel, doc)
            })
            .collect()
    })
}

/// moonlaif with its BuildDoc main group disabled (the shared pass 1 must fall back for every
/// other group).
// @spec CAP-08#6.6
fn moonlaif_main_disabled() -> BuildDoc {
    let mut doc = corpus()[0].1.clone();
    let main = doc.selection.main_socket_group as usize;
    let active = doc.selection.active_skill_set;
    let idx = doc.skill_sets.iter().position(|s| s.id == active).unwrap_or(0);
    doc.skill_sets[idx].groups[main.max(1) - 1].enabled = false;
    doc
}

// @spec CAP-08#6.6
fn fd(doc: &BuildDoc, opts: &FullDpsOptions) -> FullDpsResult {
    evaluate_full_dps(pack(), game(), parser(), tree_data(), cat(), doc, opts)
}

// @spec CAP-08#6.6
fn fd_ref(doc: &BuildDoc, opts: &FullDpsOptions) -> FullDpsResult {
    evaluate_full_dps_reference(pack(), game(), parser(), tree_data(), cat(), doc, opts, None)
}

/// Every option set the corpus is checked under.
// @spec CAP-08#6.6
fn option_sets() -> Vec<(&'static str, FullDpsOptions)> {
    vec![
        ("all", FullDpsOptions { selection: FullDpsSelection::All, threads: 1, ..Default::default() }),
        ("saved", FullDpsOptions { selection: FullDpsSelection::Saved, threads: 1, ..Default::default() }),
        ("all-ws2", FullDpsOptions { selection: FullDpsSelection::All, threads: 1, build: BuildOptions { weapon_set: Some(2), ..Default::default() } }),
    ]
}

/// P1: the projected pass 1 of every pass (and its read trace) equals a fresh `run_pass1`, and
/// the shared skill list equals `full_dps_skill_list`, over the whole corpus.
// @spec CAP-08#6.6, CAP-09#6.2
#[test]
fn shared_pass1_projects_every_pass_bit_identically() {
    let mut docs: Vec<(String, BuildDoc)> = corpus().clone();
    docs.push(("moonlaif-main-disabled".into(), moonlaif_main_disabled()));
    let (mut projected, mut fallback) = (0, 0);
    let mut bad = Vec::new();
    for (name, doc) in &docs {
        for (oname, opts) in option_sets() {
            let (b, p, f) = shared_pass1_mismatches(pack(), game(), parser(), tree_data(), cat(), doc, &opts);
            projected += p;
            fallback += f;
            bad.extend(b.into_iter().map(|m| format!("{name} [{oname}]: {m}")));
        }
    }
    assert!(bad.is_empty(), "{} shared pass-1 mismatches:\n{}", bad.len(), bad.join("\n"));
    assert!(projected > 100, "projected passes {projected}");
    assert!(fallback > 0, "the disabled-main variant must exercise the fallback");
    eprintln!("shared pass 1: {projected} projected, {fallback} fallback passes");
}

/// P1: `evaluate_full_dps` (shared config / inputs / pass 1) equals the from-scratch reference,
/// every output and diagnostic, on 1 and 4 threads.
// @spec CAP-08#6.6, CAP-08#6.8, CAP-08#10.6
#[test]
fn full_dps_equals_the_reference_on_the_corpus() {
    let mut docs: Vec<(String, BuildDoc)> = corpus().clone();
    docs.push(("moonlaif-main-disabled".into(), moonlaif_main_disabled()));
    let mut bad = Vec::new();
    for (name, doc) in &docs {
        for (oname, opts) in option_sets() {
            let want = format!("{:?}", fd_ref(doc, &opts));
            for threads in [1, 4] {
                let got = format!("{:?}", fd(doc, &FullDpsOptions { threads, ..opts.clone() }));
                if got != want {
                    bad.push(format!("{name} [{oname}] threads={threads}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "Full DPS differs from the reference:\n{}", bad.join("\n"));
}

/// The moonlaif headline number stays `f64::to_bits`-identical to the Phase 12 profile baseline.
// @spec CAP-08#6.6, CAP-08#10.4
#[test]
fn moonlaif_full_dps_is_bit_identical_to_the_baseline() {
    let doc = &corpus()[0].1;
    let opts = FullDpsOptions { selection: FullDpsSelection::All, threads: 1, ..Default::default() };
    let got = fd(doc, &opts).full_dps;
    let want = fd_ref(doc, &opts).full_dps;
    assert_eq!(got.to_bits(), want.to_bits());
    assert!((got - 350_997.653_728_480_33).abs() < 1e-6, "FullDPS {got}");
}
