//! CAP-08 Phase 5: Full DPS (`calcs.calcFullDPS`, §6.6) and its determinism (§6.8, §10.6).
//!
//! moonlaif runs through [`evaluate_full_dps`] in pure Rust: socket groups {4, 8} (the
//! TwilightOrderPlagueBringer and BogCorpseOneHandAxe spectres, each supported by Infernal
//! Legion) and every enabled group must equal the oracle's `FullDPS` anchors; the two IL
//! ignites compete for the single best ignite (207688.32 wins over 152753.664, never their sum).
//! 1, 2 and 4 worker threads must produce bit-identical results. The unit tests pin the merge
//! rules: `DotDpsCap`, the culling maximum, best-of ailments vs additive Impale / Decay, and the
//! group count multiplier. Only expected values come from the oracle; every compared number is
//! computed by the engine.

mod common;

use std::sync::OnceLock;

use common::*;
use pob2_calc::fulldps::{evaluate_full_dps, BestAilment, FullDpsOptions, FullDpsResult, FullDpsSelection, FullDpsTotals, Pass, PassActor, DOT_DPS_CAP};
use pob2_calc::SkillCatalog;
use pob2_data::Severity;

/// Oracle `FullDPS` of moonlaif with groups {4, 8} in Full DPS: PlagueBringer 58965.52393253295
/// + BogCorpse 22658.52425121861 + best ignite (PlagueBringer IL) 207688.32.
const MOONLAIF_4_8: f64 = 289312.36818375153;
/// Oracle `FullDPS` of moonlaif with every enabled group in Full DPS.
const MOONLAIF_ALL: f64 = 350997.65372848033;

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// The moonlaif Phase 1 case (BuildDoc, oracle tree, config) built once.
// @spec CAP-12#4
fn case() -> &'static Case {
    static C: OnceLock<Case> = OnceLock::new();
    C.get_or_init(moonlaif)
}

/// moonlaif Full DPS over `selection` on `threads` workers.
// @spec CAP-08#6.6
fn full_dps(selection: FullDpsSelection, threads: usize) -> FullDpsResult {
    evaluate_full_dps(pack(), game(), parser(), tree_data(), catalog(), &case().doc, &FullDpsOptions { selection, threads, ..Default::default() })
}

/// rel 1e-9 (abs 1e-9 near zero).
// @spec CAP-08#10.4, README#5.5
fn close(got: f64, want: f64) -> bool {
    (got - want).abs() <= 1e-9 * f64::max(1.0, want.abs())
}

/// Human-readable rows for failure messages.
// @spec CAP-08#6.6
fn rows(r: &FullDpsResult) -> String {
    let mut s: Vec<String> = r.skills.iter().map(|k| format!("g{} {} dps={} x{} part={:?} minion={} derived={}", k.group, k.name, k.dps, k.count, k.skill_part, k.is_minion, k.is_derived)).collect();
    s.extend(r.best_ailments.iter().map(|(k, b)| format!("best {k}={} ({})", b.dps, b.source)));
    s.push(format!("impale={} decay={} dot={} cull={}", r.impale_dps, r.decay_dps, r.dot_dps, r.cull_multiplier));
    s.join("\n")
}

/// One actor with the given harvested outputs.
// @spec CAP-08#6.6
fn actor(source: &str, count: f64, dot_scale: Option<f64>, out: &[(&str, f64)]) -> PassActor {
    PassActor { group: 1, name: source.into(), source: source.into(), count, dot_scale, out: out.iter().map(|(k, v)| (k.to_string(), *v)).collect(), ..Default::default() }
}

/// Merge `passes` (one actor each) and finish under `cap`.
// @spec CAP-08#6.6
fn merged(passes: Vec<PassActor>, cap: f64) -> FullDpsResult {
    let mut t = FullDpsTotals::default();
    for a in passes {
        t.merge_pass(&Pass { actors: vec![a] });
    }
    t.finish(cap)
}

// @spec CAP-08#6.6, CAP-08#7, CAP-08#10.4, CAP-07#4.4
#[test]
fn moonlaif_groups_4_8_take_the_best_infernal_legion_ignite() {
    let r = full_dps(FullDpsSelection::Groups(vec![4, 8]), 1);
    eprintln!("moonlaif Full DPS {{4, 8}} = {:?} (oracle {MOONLAIF_4_8})\n{}", r.full_dps, rows(&r));
    assert!(close(r.full_dps, MOONLAIF_4_8), "FullDPS {{4, 8}} = {} want {MOONLAIF_4_8}\n{}", r.full_dps, rows(&r));
    let ignite = &r.best_ailments["IgniteDPS"];
    assert!(close(ignite.dps, 207688.32), "best ignite {ignite:?}");
    assert!(ignite.source.ends_with("(Infernal Legion)"), "best ignite comes from an IL actor: {ignite:?}");
    assert!(r.skills.iter().all(|k| k.group == 4 || k.group == 8), "only groups 4 and 8 pass\n{}", rows(&r));
    assert!(close(r.full_dot_dps, 207688.32), "FullDotDPS = the single best ignite, not the sum with 152753.664: {}", r.full_dot_dps);
}

// @spec CAP-08#6.6, CAP-08#10.4
#[test]
fn moonlaif_all_groups_match_the_oracle() {
    let r = full_dps(FullDpsSelection::All, 1);
    eprintln!("moonlaif Full DPS all = {:?} (oracle {MOONLAIF_ALL})\n{}", r.full_dps, rows(&r));
    assert!(close(r.full_dps, MOONLAIF_ALL), "FullDPS all = {} want {MOONLAIF_ALL}\n{}", r.full_dps, rows(&r));
}

// @spec CAP-08#6.6, CAP-08#7
#[test]
fn moonlaif_none_and_saved_selections() {
    let r = full_dps(FullDpsSelection::None, 4);
    assert_eq!(r.full_dps, 0.0);
    assert!(r.skills.is_empty());
    assert!(r.best_ailments.is_empty());
    // The GGG import flags no group for Full DPS: the saved selection is empty too.
    assert!(case().doc.groups().iter().all(|g| !g.include_in_full_dps));
    let s = full_dps(FullDpsSelection::Saved, 1);
    assert_eq!(s.full_dps, 0.0);
    assert!(s.skills.is_empty());
}

// @spec CAP-08#6.8, CAP-08#10.6
#[test]
fn moonlaif_full_dps_is_bit_identical_across_thread_counts() {
    let one = full_dps(FullDpsSelection::All, 1);
    for threads in [2, 4] {
        let r = full_dps(FullDpsSelection::All, threads);
        assert_eq!(r.full_dps.to_bits(), one.full_dps.to_bits(), "FullDPS on {threads} threads");
        assert_eq!(r.full_dot_dps.to_bits(), one.full_dot_dps.to_bits(), "FullDotDPS on {threads} threads");
        assert_eq!(r.skills.len(), one.skills.len());
        for (a, b) in r.skills.iter().zip(&one.skills) {
            assert_eq!(a, b);
            assert_eq!(a.dps.to_bits(), b.dps.to_bits());
            assert_eq!(a.count.to_bits(), b.count.to_bits());
        }
        assert_eq!(r.best_ailments, one.best_ailments);
        assert_eq!(r.diagnostics, one.diagnostics);
    }
}

// @spec CAP-08#6.6, CAP-08#8
#[test]
fn dot_dps_cap_binds_and_reports() {
    assert_eq!(DOT_DPS_CAP, 35_791_394.0);
    assert_eq!(game().misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP), DOT_DPS_CAP, "pack DotDpsCap");
    let r = merged(vec![actor("A", 1.0, Some(1.0), &[("TotalDPS", 1000.0), ("IgniteDPS", 30_000_000.0), ("TotalDot", 10_000_000.0)])], DOT_DPS_CAP);
    assert_eq!(r.full_dot_dps, DOT_DPS_CAP);
    assert_eq!(r.total_dot_dps, DOT_DPS_CAP);
    assert_eq!(r.full_dps, 1000.0 + DOT_DPS_CAP);
    let d: Vec<_> = r.diagnostics.iter().filter(|d| d.code == "calc.dot_cap_reached").collect();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].severity, Severity::Info);
    let under = merged(vec![actor("A", 1.0, Some(1.0), &[("IgniteDPS", 1000.0)])], DOT_DPS_CAP);
    assert!(under.diagnostics.is_empty());
    assert_eq!(under.full_dot_dps, 1000.0);
}

// @spec CAP-08#6.6
#[test]
fn cull_multiplier_takes_the_maximum_above_one() {
    let r = merged(vec![actor("A", 1.0, Some(1.0), &[("TotalDPS", 100.0), ("CullMultiplier", 1.1)]), actor("B", 1.0, Some(1.0), &[("TotalDPS", 100.0), ("CullMultiplier", 1.25)]), actor("C", 1.0, Some(1.0), &[("CullMultiplier", 1.05)])], DOT_DPS_CAP);
    assert_eq!(r.cull_multiplier, 1.25);
    assert_eq!(r.full_dps, 200.0 + 200.0 * 0.25);
    let none = merged(vec![actor("A", 1.0, Some(1.0), &[("TotalDPS", 100.0), ("CullMultiplier", 1.0)])], DOT_DPS_CAP);
    assert_eq!(none.cull_multiplier, 0.0);
    assert_eq!(none.full_dps, 100.0);
}

// @spec CAP-08#6.6, CAP-07#4.4
#[test]
fn ailments_take_the_best_source_while_impale_and_decay_add() {
    let r = merged(
        vec![
            actor("A", 3.0, Some(1.0), &[("IgniteDPS", 200.0), ("BleedDPS", 10.0), ("ImpaleDPS", 5.0), ("DecayDPS", 7.0)]),
            actor("B", 2.0, Some(1.0), &[("IgniteDPS", 150.0), ("BleedDPS", 40.0), ("ImpaleDPS", 6.0), ("DecayDPS", 8.0)]),
            actor("C (Infernal Legion)", 1.0, None, &[("IgniteDPS", 200.0), ("TotalDot", 1000.0)]),
        ],
        DOT_DPS_CAP,
    );
    // Ties keep the first source (strictly greater replaces); counts never scale ailments.
    assert_eq!(r.best_ailments["IgniteDPS"], BestAilment { dps: 200.0, source: "A".into() });
    assert_eq!(r.best_ailments["BleedDPS"], BestAilment { dps: 40.0, source: "B".into() });
    assert_eq!(r.impale_dps, 5.0 * 3.0 + 6.0 * 2.0);
    assert_eq!(r.decay_dps, 15.0);
    // The IL actor has no dotScale: its TotalDot is not Full DoT.
    assert_eq!(r.dot_dps, 0.0);
    assert_eq!(r.full_dot_dps, 200.0 + 40.0 + 15.0);
    assert_eq!(r.full_dps, 27.0 + 255.0);
    assert!(r.skills.is_empty(), "no actor has TotalDPS > 0");
}

// @spec CAP-08#6.6
#[test]
fn group_count_multiplies_hit_dps_and_stacking_dot() {
    let r = merged(vec![actor("Skel", 4.0, Some(4.0), &[("TotalDPS", 250.0), ("TotalDot", 10.0)]), actor("Solo", 4.0, Some(1.0), &[("TotalDot", 10.0)])], DOT_DPS_CAP);
    assert_eq!(r.skills.len(), 1);
    assert_eq!(r.skills[0].dps, 250.0);
    assert_eq!(r.skills[0].count, 4.0);
    assert_eq!(r.dot_dps, 40.0 + 10.0);
    assert_eq!(r.full_dps, 1000.0 + 50.0);
}
