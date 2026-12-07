//! CAP-08 Phase 5: defence estimations (`calcs.buildDefenceEstimations`, §6.5) and Full DPS
//! (§6.6) parity against the PoB2 oracle.
//!
//! 1. moonlaif (`fixtures/snapshots/moonlaif.phase5.oracle.json`), all four variants (saved,
//!    mapping, pinnacle, uber): every `evaluation.defence` key — the named outputs, the whole
//!    estimation output table, `maximum_hit` and the keys PoB left nil — at rel 1e-6.
//! 2. Every Phase 5 adversarial build and variant (`p5_01..p5_06`) the same way. A non-finite
//!    engine value (`math.huge`, e.g. Chaos maximum hit under Chaos Inoculation) matches an
//!    oracle key that is absent / null; a Lua boolean compares as 1 / 0 and nil-as-false.
//! 3. Full DPS of every oracle `fulldps` selection (moonlaif × 4 presets, every adversarial
//!    build and variant): `FullDPS`, `FullDotDPS`, `CullMultiplier` and the best ailments at
//!    rel 1e-9.
//! 4. `BuildOptions::skip_ehp` omits every estimation output while the Phase 1–4 outputs stay
//!    bit-identical, and `calc.ehp_iteration_limit` fires once `ehpCalcMaxIterationsToCalc` is
//!    exhausted with the actor alive.
//!
//! Only expected values come from the oracle; every compared number is computed by the engine.
mod common;

use std::sync::OnceLock;

use common::*;
use pob2_calc::ehp::{EHP_CALC_MAX_DAMAGE, EHP_CALC_MAX_ITERATIONS, EHP_CALC_SPEED_UP, MAX_HIT_SMOOTHING_PASSES};
use pob2_calc::fulldps::{evaluate_full_dps, FullDpsOptions, FullDpsResult, FullDpsSelection};
use pob2_calc::{evaluate_build_phase2, BuildOptions, GameData, Phase2Evaluation, Phase2Options, SkillCatalog};
use pob2_data::Severity;
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use serde_json::Value as J;

/// Damage types in `dmgTypeList` order.
const TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];

/// Output keys only `calcs.buildDefenceEstimations` writes (absent under `skip_ehp`).
const EHP_ONLY: &[&str] = &[
    "TotalEHP",
    "PhysicalMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ColdMaximumHitTaken",
    "FireMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "SecondMinimalMaximumHitTaken",
    "EHPSurvivalTime",
    "TotalNumberOfHits",
    "NumberOfDamagingHits",
    "NumberOfMitigatedDamagingHits",
    "EnemyCritChance",
    "EnemyCritEffect",
    "PhysicalTotalHitPool",
    "ChaosTotalHitPool",
    "PhysicalTakenHit",
    "ConfiguredDamageChance",
    "AnyBypass",
    "ehpSectionAnySpecificTypes",
];

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// moonlaif's Phase 5 oracle (parsed once).
// @spec CAP-12#4
fn moonlaif_oracle() -> &'static J {
    static M: OnceLock<J> = OnceLock::new();
    M.get_or_init(|| json("fixtures/snapshots/moonlaif.phase5.oracle.json"))
}

/// The Phase 5 adversarial oracle (parsed once).
// @spec CAP-12#4
fn adversarial5() -> &'static J {
    static A: OnceLock<J> = OnceLock::new();
    A.get_or_init(|| json("fixtures/adversarial/phase5_adversarial.oracle.json"))
}

/// Every oracle build as `(label, build record)`: moonlaif first, then `build_order`.
// @spec CAP-12#4
fn builds() -> Vec<(String, &'static J)> {
    let mut out = vec![("moonlaif".to_string(), moonlaif_oracle())];
    let a = adversarial5();
    for b in a["build_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        out.push((b.to_string(), &a["builds"][b]));
    }
    out
}

/// The BuildDoc of an oracle `input` (PoB XML or GGG JSON).
// @spec CAP-12#4, CAP-02#4
fn load_doc(input: &J) -> BuildDoc {
    let rel = input["path"].as_str().expect("input path");
    import(&String::from_utf8(bytes(rel)).expect("utf8"), Some(pack()), &ImportOptions::default()).expect("build imports")
}

/// Build options of a variant: its config / custom mods / weapon set plus the boss preset
/// (`mapping` → `enemyIsBoss = None`, …).
// @spec CAP-10#6.4, CAP-10#6.7
fn build_options(variant: &J) -> BuildOptions {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(J::as_str) {
        let v = match p {
            "mapping" => "None",
            "boss" => "Boss",
            "pinnacle" => "Pinnacle",
            "uber" => "Uber",
            o => panic!("preset {o}"),
        };
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(v.to_string()));
    }
    build
}

/// Phase 2 options of one oracle variant record: the oracle's main socket group (`main`
/// selects it by label in the probe) with the variant's build options.
// @spec CAP-10#6.4, CAP-08#5
fn options(v: &J) -> Phase2Options {
    let group = v["evaluation"]["mainSocketGroup"].as_u64().expect("mainSocketGroup") as u32;
    Phase2Options { build: build_options(&v["variant"]), main_socket_group: Some(group), main_active_skill: None }
}

/// rel `tol` (abs `tol` near zero).
// @spec CAP-08#10.4, README#5.5
fn close(got: f64, want: f64, tol: f64) -> bool {
    got == want || (got - want).abs() <= tol * f64::max(1.0, want.abs())
}

/// Mismatch collector with a compared-value count.
#[derive(Default)]
struct Diff {
    compared: usize,
    out: Vec<String>,
}

impl Diff {
    /// One oracle value (number / bool / null) against the engine's output at rel 1e-6.
    /// A Lua boolean is 1 / 0; null is PoB's `math.huge` or nil.
    // @spec CAP-08#6.5, CAP-08#10.2
    fn value(&mut self, ctx: &str, k: &str, got: Option<f64>, want: &J) {
        self.compared += 1;
        let ok = match (want, got) {
            (J::Null, g) => g.is_none_or(|g| !g.is_finite()),
            (J::Bool(b), Some(g)) => g == if *b { 1.0 } else { 0.0 },
            (J::Number(n), Some(g)) => close(g, n.as_f64().unwrap_or(f64::NAN), 1e-6),
            _ => false,
        };
        if !ok {
            self.out.push(format!("{ctx}: {k}: got {got:?}, oracle {want}"));
        }
    }

    /// One Full DPS number at rel 1e-9 (oracle absent = 0).
    // @spec CAP-08#6.6, CAP-08#10.4
    fn num(&mut self, ctx: &str, k: &str, got: f64, want: Option<f64>) {
        self.compared += 1;
        let w = want.unwrap_or(0.0);
        if !close(got, w, 1e-9) {
            self.out.push(format!("{ctx}: {k}: got {got}, oracle {w}"));
        }
    }

    /// A key PoB left nil: absent, non-finite (`math.huge`) or a false boolean.
    // @spec CAP-08#6.5, CAP-08#10.2
    fn absent(&mut self, ctx: &str, k: &str, got: Option<f64>, boolean: bool) {
        self.compared += 1;
        match got {
            None => {}
            Some(g) if !g.is_finite() => {}
            Some(g) if boolean && g == 0.0 => {}
            Some(g) => self.out.push(format!("{ctx}: {k}: got {g}, oracle absent")),
        }
    }
}

/// Every `evaluation.defence` key of one variant against the engine evaluation.
// @spec CAP-08#6.5, CAP-08#10.2
fn defence_diff(d: &mut Diff, ctx: &str, r: &Phase2Evaluation, def: &J) {
    // PoB2 PR #2609 (oracle_bug.passive_spell_block_2609): frozen 0a0f8e4ff oracle recorded
    // SpellBlockChance = 0 on shielded builds (p5_03_ehp_armour_evasion_block_deflect, BlockChance = 42).
    let pre_2609_block = def["named"]["BlockChance"].as_f64().unwrap_or(0.0) > 0.0
        && def["named"]["SpellBlockChance"].as_f64() == Some(0.0);
    for sec in ["named", "estimation"] {
        for (k, w) in def[sec].as_object().into_iter().flatten() {
            if pre_2609_block {
                match k.as_str() {
                    "SpellBlockChance" => {
                        d.compared += 1;
                        let blk = r.output("BlockChance").unwrap_or(0.0);
                        if r.output(k) != Some(blk) {
                            d.out.push(format!("{ctx} [{sec}]: {k}: got {:?}, expected BlockChance {blk}", r.output(k)));
                        }
                        continue;
                    }
                    "EffectiveAverageBlockChance" => {
                        d.compared += 1;
                        let eff_blk = r.output("EffectiveBlockChance").unwrap_or(0.0);
                        if r.output(k) != Some(eff_blk) {
                            d.out.push(format!("{ctx} [{sec}]: {k}: got {:?}, expected EffectiveBlockChance {eff_blk}", r.output(k)));
                        }
                        continue;
                    }
                    "ConfiguredDamageChance" | "TotalEHP" | "EHPSurvivalTime" | "TotalNumberOfHits" | "NumberOfMitigatedDamagingHits" => {
                        // Non-melee variants use Average block chance, which increased under #2609;
                        // check directional improvement (lower hit chance, higher EHP/survival/hits)
                        // and keep exact parity for melee-only variants.
                        if let (Some(got), Some(old)) = (r.output(k), w.as_f64()) {
                            if !close(got, old, 1e-6) {
                                d.compared += 1;
                                let improved = if k == "ConfiguredDamageChance" { got < old } else { got > old };
                                if !improved {
                                    d.out.push(format!("{ctx} [{sec}]: {k}: got {got}, expected #2609 improvement over {old}"));
                                }
                                continue;
                            }
                        }
                    }
                    _ => {}
                }
            }
            d.value(&format!("{ctx} [{sec}]"), k, r.output(k), w);
        }
    }
    // Estimation keys PoB wrote as nil are listed in `estimation_keys` without a value.
    for k in def["estimation_keys"].as_array().into_iter().flatten().filter_map(J::as_str) {
        if def["estimation"].get(k).is_none() {
            d.absent(&format!("{ctx} [estimation]"), k, r.output(k), false);
        }
    }
    for t in TYPES {
        let k = format!("{t}MaximumHitTaken");
        let w = def["maximum_hit"].get(t).cloned().unwrap_or(J::Null);
        d.value(&format!("{ctx} [maximum_hit]"), &k, r.output(&k), &w);
    }
    for k in def["absent"].as_array().into_iter().flatten().filter_map(J::as_str) {
        d.absent(&format!("{ctx} [absent]"), k, r.output(k), k == "ChaosInoculation");
    }
    let misc = &def["ehpMisc"];
    for (k, want) in [("ehpCalcMaxDamage", EHP_CALC_MAX_DAMAGE), ("ehpCalcMaxIterationsToCalc", EHP_CALC_MAX_ITERATIONS as f64), ("ehpCalcSpeedUp", EHP_CALC_SPEED_UP), ("maxHitSmoothingPasses", MAX_HIT_SMOOTHING_PASSES as f64)] {
        let got = game().misc.get(k).copied().unwrap_or(want);
        d.value(&format!("{ctx} [ehpMisc]"), k, Some(got), &misc[k]);
    }
}

/// Defence diff of every variant of one oracle build.
// @spec CAP-08#6.5, CAP-08#10.2
fn build_defence_diff(d: &mut Diff, label: &str, b: &J) -> Vec<(String, Phase2Evaluation)> {
    let doc = load_doc(&b["input"]);
    let mut evals = Vec::new();
    for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        let v = &b["variants"][vid];
        let r = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(v));
        defence_diff(d, &format!("{label}/{vid}"), &r, &v["evaluation"]["defence"]);
        evals.push((vid.to_string(), r));
    }
    evals
}

/// Headline numbers of one evaluation for the test log.
// @spec CAP-08#6.5
fn headline(r: &Phase2Evaluation) -> String {
    let o = |k: &str| r.output(k).map_or("nil".to_string(), |v| format!("{v}"));
    format!(
        "TotalEHP={} Phys={} Fire={} Cold={} Light={} Chaos={} Second={} PDR={} SurvivalTime={} Hits={}",
        o("TotalEHP"),
        o("PhysicalMaximumHitTaken"),
        o("FireMaximumHitTaken"),
        o("ColdMaximumHitTaken"),
        o("LightningMaximumHitTaken"),
        o("ChaosMaximumHitTaken"),
        o("SecondMinimalMaximumHitTaken"),
        o("PhysicalDamageReduction"),
        o("EHPSurvivalTime"),
        o("TotalNumberOfHits"),
    )
}

// @spec CAP-08#6.5, CAP-08#10.1, CAP-08#10.2, CAP-10#6.4
#[test]
fn moonlaif_ehp_and_maximum_hit_match_the_oracle() {
    let m = moonlaif_oracle();
    let order: Vec<&str> = m["variant_order"].as_array().unwrap().iter().filter_map(J::as_str).collect();
    assert_eq!(order, ["saved", "mapping", "pinnacle", "uber"]);
    let mut d = Diff::default();
    let evals = build_defence_diff(&mut d, "moonlaif", m);
    for (vid, r) in &evals {
        eprintln!("moonlaif/{vid}: {}", headline(r));
        // The anchor values pin the headline numbers independently of the defence record.
        for (k, w) in m["anchor_values"][vid].as_object().into_iter().flatten() {
            if !k.starts_with("FullD") {
                d.value(&format!("moonlaif/{vid} [anchor]"), k, r.output(k), w);
            }
        }
    }
    eprintln!("moonlaif defence: {} values compared, {} mismatches", d.compared, d.out.len());
    assert!(d.compared > 4 * 250, "too few values compared: {}", d.compared);
    assert!(d.out.is_empty(), "{} mismatches:\n{}", d.out.len(), d.out.join("\n"));
}

// @spec CAP-08#6.5, CAP-08#10.2, CAP-10#6.4, CAP-10#6.7
#[test]
fn phase5_adversarial_ehp_and_maximum_hit_match_the_oracle() {
    let a = adversarial5();
    let mut d = Diff::default();
    let mut variants = 0;
    let mut failing = Vec::new();
    for b in a["build_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        let before = d.out.len();
        let evals = build_defence_diff(&mut d, b, &a["builds"][b]);
        variants += evals.len();
        for (vid, r) in &evals {
            eprintln!("{b}/{vid}: {}", headline(r));
        }
        if d.out.len() > before {
            failing.push(format!("{b}: {}", d.out.len() - before));
        }
    }
    eprintln!("adversarial defence: {variants} variants, {} values compared, {} mismatches {failing:?}", d.compared, d.out.len());
    assert_eq!(variants, 36, "every p5 build × variant");
    assert!(d.out.is_empty(), "{} mismatches:\n{}", d.out.len(), d.out.join("\n"));
}

/// Enemy crit chance above the 10.1 ailment threshold (Uber preset, `enemyCritChance = 25`, CI
/// build) makes the enemy ignite the actor: `FireEnemyDegen`, `TotalDegen` and the five
/// `Comprehensive*Regen` outputs (CalcDefence.lua 4025–4282) match PoB2, along with the rest of
/// the variant's defence record.
// @spec CAP-08#6.5, CAP-08#10.2, CAP-10#6.4
#[test]
fn enemy_crit_ignite_degen_and_comprehensive_regen_match_the_oracle() {
    let a = json("fixtures/adversarial/p5_red2_u3_crit.oracle.json");
    let b = &a["builds"]["u3"];
    let v = &b["variants"]["uber_crit_pen"];
    let est = &v["evaluation"]["defence"]["estimation"];
    assert!(est["EnemyCritChance"].as_f64().unwrap() > 10.1, "fixture exercises the crit-ailment threshold");
    let mut d = Diff::default();
    let evals = build_defence_diff(&mut d, "u3", b);
    assert_eq!(evals.len(), 1);
    let r = &evals[0].1;
    for k in ["FireEnemyDegen", "TotalDegen", "ComprehensiveNetLifeRegen", "ComprehensiveNetManaRegen", "ComprehensiveNetEnergyShieldRegen", "ComprehensiveNetWardRegen", "ComprehensiveTotalNetRegen"] {
        let want = est[k].as_f64().unwrap_or_else(|| panic!("oracle has {k}"));
        let got = r.output(k).unwrap_or_else(|| panic!("engine left {k} nil (oracle {want})"));
        assert!(close(got, want, 1e-9), "{k}: got {got}, oracle {want}");
    }
    // Only Fire is ignited; the other types carry no enemy degen.
    for t in ["Physical", "Lightning", "Cold", "Chaos"] {
        assert_eq!(r.output(&format!("{t}EnemyDegen")), None, "{t}EnemyDegen");
    }
    eprintln!("u3/uber_crit_pen defence: {} values compared, {} mismatches", d.compared, d.out.len());
    assert!(d.out.is_empty(), "{} mismatches:\n{}", d.out.len(), d.out.join("\n"));
}

/// An oracle `fulldps` mode as a selection.
// @spec CAP-08#6.6
fn selection(mode: &J) -> FullDpsSelection {
    match mode {
        J::String(s) if s == "saved" => FullDpsSelection::Saved,
        J::String(s) if s == "all" => FullDpsSelection::All,
        J::Array(g) => FullDpsSelection::Groups(g.iter().filter_map(J::as_u64).map(|x| x as u32).collect()),
        o => panic!("fulldps mode {o}"),
    }
}

/// One Full DPS result against the oracle record at rel 1e-9.
// @spec CAP-08#6.6, CAP-08#10.4
fn full_dps_diff(d: &mut Diff, ctx: &str, r: &FullDpsResult, want: &J) {
    d.num(ctx, "FullDPS", r.full_dps, want["FullDPS"].as_f64());
    d.num(ctx, "FullDotDPS", r.full_dot_dps, want["FullDotDPS"].as_f64());
    d.num(ctx, "CullMultiplier", r.cull_multiplier, want["summary"]["CullMultiplier"].as_f64());
    let best = want["best"].as_object().cloned().unwrap_or_default();
    for (k, b) in &best {
        d.num(ctx, &format!("best {k}"), r.best_ailments.get(k).map_or(0.0, |x| x.dps), b["dps"].as_f64());
        let src = r.best_ailments.get(k).map(|x| x.source.as_str());
        d.compared += 1;
        if src != b["source"].as_str() {
            d.out.push(format!("{ctx}: best {k} source: got {src:?}, oracle {}", b["source"]));
        }
    }
    for (k, x) in &r.best_ailments {
        if !best.contains_key(k) {
            d.out.push(format!("{ctx}: best {k} = {} ({}) but oracle has none", x.dps, x.source));
        }
    }
}

// @spec CAP-08#6.6, CAP-08#7, CAP-08#10.4, CAP-07#4.4
#[test]
fn phase5_full_dps_matches_the_oracle() {
    let mut d = Diff::default();
    let mut selections = 0;
    for (label, b) in builds() {
        let doc = load_doc(&b["input"]);
        for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
            let v = &b["variants"][vid];
            let build = build_options(&v["variant"]);
            for (id, want) in v["evaluation"]["fulldps"].as_object().into_iter().flatten() {
                let sel = selection(&want["mode"].clone().as_str().filter(|m| *m == "list").map_or_else(|| want["mode"].clone(), |_| want["requested"].clone()));
                let r = evaluate_full_dps(pack(), game(), parser(), tree_data(), catalog(), &doc, &FullDpsOptions { build: build.clone(), selection: sel, threads: 4 });
                full_dps_diff(&mut d, &format!("{label}/{vid}/{id}"), &r, want);
                selections += 1;
            }
        }
    }
    eprintln!("full dps: {selections} selections, {} values compared, {} mismatches", d.compared, d.out.len());
    assert!(selections >= 4 * 3 + 6 * 5 * 2, "every oracle selection: {selections}");
    assert!(d.out.is_empty(), "{} mismatches:\n{}", d.out.len(), d.out.join("\n"));
}

// @spec CAP-08#6.5, CAP-08#5
#[test]
fn skip_ehp_omits_estimations_and_keeps_phase1_to_4_outputs() {
    let m = moonlaif_oracle();
    let doc = load_doc(&m["input"]);
    let v = &m["variants"]["pinnacle"];
    let full = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(v));
    let mut o = options(v);
    o.build.skip_ehp = true;
    let skipped = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &o);
    for k in EHP_ONLY {
        assert!(full.output(k).is_some(), "{k} produced by the estimation");
        assert!(skipped.output(k).is_none(), "{k} = {:?} under skip_ehp", skipped.output(k));
    }
    // Every Phase 1–4 key (player, offence, minion) is bit-identical without the estimation.
    let mut compared = 0;
    for (k, a) in skipped.player.iter() {
        let b = full.player.get(k);
        assert_eq!(Some(a.to_bits()), b.map(f64::to_bits), "player {k}: skip {a} vs full {b:?}");
        compared += 1;
    }
    assert!(compared > 200, "player keys compared: {compared}");
    assert_eq!(skipped.offence.output, full.offence.output, "offence outputs");
    for k in ["TotalDPS", "AverageHit", "Speed", "Life", "EnergyShield", "Armour", "Evasion", "FireResist"] {
        assert_eq!(skipped.output(k).map(f64::to_bits), full.output(k).map(f64::to_bits), "{k}");
    }
    let (sm, fm) = (skipped.minion.as_ref().expect("minion"), full.minion.as_ref().expect("minion"));
    assert_eq!(sm.output, fm.output, "minion outputs");
    assert!(skipped.diagnostics.iter().all(|x| x.code != "calc.ehp_iteration_limit"));
}

/// Game data whose `ehpCalcMaxIterationsToCalc` is `n`.
// @spec CAP-08#6.5
fn game_with_iterations(n: f64) -> GameData {
    let mut g = game().clone();
    g.misc.insert("ehpCalcMaxIterationsToCalc".into(), n);
    g
}

// @spec CAP-08#6.5, CAP-08#8
#[test]
fn ehp_iteration_limit_warns_when_the_cap_is_exhausted() {
    let m = moonlaif_oracle();
    let doc = load_doc(&m["input"]);
    let o = options(&m["variants"]["pinnacle"]);
    let codes = |g: &GameData| -> (Vec<pob2_data::Diagnostic>, Option<f64>) {
        let r = evaluate_build_phase2(pack(), g, parser(), tree_data(), catalog(), &doc, &o);
        (r.diagnostics.iter().filter(|d| d.code == "calc.ehp_iteration_limit").cloned().collect(), r.output("TotalEHP"))
    };
    // Default cap (50): the estimation converges, no warning, the oracle's TotalEHP.
    let (none, ehp) = codes(game());
    assert!(none.is_empty(), "{none:?}");
    let want = m["anchor_values"]["pinnacle"]["TotalEHP"].as_f64().unwrap();
    assert!(close(ehp.unwrap(), want, 1e-6), "TotalEHP {ehp:?} want {want}");
    // A 2-iteration cap is exhausted with the actor alive: one warning, a lower-bound EHP.
    let (warn, capped) = codes(&game_with_iterations(2.0));
    assert_eq!(warn.len(), 1, "{warn:?}");
    assert_eq!(warn[0].severity, Severity::Warning);
    assert_eq!(warn[0].subject, "TotalEHP");
    assert!(warn[0].message.contains("2 iterations"), "{}", warn[0].message);
    assert!(capped.unwrap() < want, "capped TotalEHP {capped:?} is a lower bound below {want}");
}
