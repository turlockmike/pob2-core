//! CAP-08 Phase 2 parity (`exact`, rel 1e-9): the main-skill offence and ailment outputs of
//! moonlaif, the phase2_attack / phase2_dot corpus builds and every Phase 2 adversarial build
//! (p2_01..p2_08), each variant (saved / boss presets / config / custom modifiers) and every
//! evaluated socket group against the PoB2 oracle — plus the resolved main skill (gem level,
//! quality, applied supports). Only inputs come from the oracle files; every compared value is
//! computed by the pure-Rust pipeline [`evaluate_build_phase2`].

mod common;

use std::sync::OnceLock;

use common::*;
use pob2_calc::{evaluate_build_phase2, Phase2Evaluation, Phase2Options, SkillCatalog};
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use serde_json::Value as J;

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// `PRESETS` of the oracle probe: variant preset → `enemyIsBoss` value.
// @spec CAP-10#6.4, CAP-12#6.2
fn preset_value(p: &str) -> &'static str {
    match p {
        "mapping" => "None",
        "boss" => "Boss",
        "pinnacle" => "Pinnacle",
        "uber" => "Uber",
        other => panic!("unknown preset {other}"),
    }
}

/// Phase 2 options of one variant and main group: config / custom mods, preset → `enemyIsBoss`.
// @spec CAP-10#6.4, CAP-10#6.7, CAP-06#5
fn options(variant: &J, group: u32) -> Phase2Options {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(J::as_str) {
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(preset_value(p).to_string()));
    }
    Phase2Options { build, main_socket_group: Some(group), main_active_skill: None }
}

/// BuildDoc of an oracle input (`ggg_json` or `pob_xml`).
// @spec CAP-12#4, CAP-02#5
fn load_doc(input: &J) -> BuildDoc {
    let rel = input["path"].as_str().expect("input path");
    let text = String::from_utf8(bytes(rel)).expect("utf8");
    import(&text, Some(pack()), &ImportOptions::default()).unwrap_or_else(|e| panic!("{rel} imports: {e:?}"))
}

/// Evaluate one group of one variant.
// @spec CAP-08#5, CAP-08#10.2
fn evaluate(doc: &BuildDoc, variant: &J, group: u32) -> Phase2Evaluation {
    evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), doc, &options(variant, group))
}

/// rel 1e-9 (abs 1e-9 near zero).
// @spec CAP-08#10.2, README#5.5
fn close(got: f64, want: f64) -> bool {
    (got - want).abs() <= 1e-9 * f64::max(1.0, want.abs())
}

/// Mismatches of one evaluation against its oracle entry: every `offence` key, every
/// `offence_absent` key, and the main skill's id / level / quality / applied supports.
// @spec CAP-08#10.2, CAP-06#10.4, CAP-06#10.5
fn mismatches(name: &str, r: &Phase2Evaluation, want: &J) -> Vec<String> {
    let mut out = Vec::new();
    for (k, w) in want["offence"].as_object().into_iter().flatten() {
        let Some(w) = w.as_f64() else { continue };
        match r.output(k) {
            Some(g) if close(g, w) => {}
            g => out.push(format!("{name}: {k}: got {g:?}, oracle {w}")),
        }
    }
    for k in want["offence_absent"].as_array().into_iter().flatten().filter_map(J::as_str) {
        if let Some(g) = r.output(k) {
            out.push(format!("{name}: {k}: got {g}, oracle absent"));
        }
    }
    let ms = &want["main_skill"];
    if let Some(id) = ms["id"].as_str() {
        match &r.main_skill {
            Some(s) => {
                if s.effect_id != id {
                    out.push(format!("{name}: main skill {} != {id}", s.effect_id));
                }
                if Some(s.level as u64) != ms["level"].as_u64() {
                    out.push(format!("{name}: gem level {} != {}", s.level, ms["level"]));
                }
                if Some(s.quality) != ms["quality"].as_f64() {
                    out.push(format!("{name}: gem quality {} != {}", s.quality, ms["quality"]));
                }
                let want_sup: Vec<&str> = ms["supports"].as_array().into_iter().flatten().filter(|s| s["accepted"].as_bool() == Some(true) && s["superseded"].as_bool() != Some(true)).filter_map(|s| s["id"].as_str()).collect();
                let mut got_sup: Vec<&str> = s.supports.iter().map(String::as_str).collect();
                let mut ws = want_sup.clone();
                got_sup.sort_unstable();
                ws.sort_unstable();
                if got_sup != ws {
                    out.push(format!("{name}: supports {got_sup:?} != {ws:?}"));
                }
            }
            None => out.push(format!("{name}: no main skill, oracle {id}")),
        }
    }
    out
}

/// Every `(variant, group)` mismatch of one oracle build (`variants` + `variant_order`).
// @spec CAP-08#10.2, CAP-12#4
fn build_mismatches(label: &str, b: &J) -> (usize, Vec<String>) {
    let doc = load_doc(&b["input"]);
    let mut out = Vec::new();
    let mut n = 0;
    for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        let v = &b["variants"][vid];
        for g in v["evaluated_groups"].as_array().into_iter().flatten().filter_map(J::as_u64) {
            let want = &v["evaluations"][g.to_string()];
            let r = evaluate(&doc, &v["variant"], g as u32);
            n += 1;
            out.extend(mismatches(&format!("{label}/{vid}/g{g}"), &r, want));
        }
    }
    (n, out)
}

/// Assert a build has no mismatches.
// @spec CAP-08#10.2
fn assert_build(label: &str, b: &J, cases: usize) {
    let (n, m) = build_mismatches(label, b);
    assert_eq!(n, cases, "{label}: evaluated (variant, group) cases");
    assert!(m.is_empty(), "{label}: {} mismatches:\n{}", m.len(), m.join("\n"));
}

// @spec CAP-08#10.2, CAP-08#6.3, CAP-08#6.4, CAP-08#6.6, CAP-08#6.9, CAP-06#10.4, CAP-10#6.4
#[test]
fn moonlaif_phase2_frost_bomb_and_zero_dps_groups_are_exact() {
    let s = json("fixtures/snapshots/moonlaif.phase2.oracle.json");
    assert_build("moonlaif", &s, 16);
    let doc = load_doc(&s["input"]);
    let want = [("saved", 575.6031666666668), ("mapping", 986.6171250000001), ("pinnacle", 575.6031666666668), ("uber", 172.68095000000002)];
    for (vid, dps) in want {
        let r = evaluate(&doc, &s["variants"][vid]["variant"], 5);
        assert_eq!(r.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("FrostBombPlayer"));
        let got = r.output("CombinedDPS").unwrap_or(f64::NAN);
        assert!(close(got, dps), "{vid}: Frost Bomb CombinedDPS {got} != {dps}");
        for g in [2, 6, 9] {
            let r = evaluate(&doc, &s["variants"][vid]["variant"], g);
            assert_eq!(r.output("CombinedDPS"), Some(0.0), "{vid}: group {g} deals no damage");
        }
    }
}

// @spec CAP-08#10.2, CAP-08#6.3, CAP-08#6.9, CAP-06#10.4
#[test]
fn phase2_attack_corpus_is_exact() {
    assert_build("phase2_attack", &json("fixtures/snapshots/phase2_attack.phase2.oracle.json"), 8);
}

// @spec CAP-08#10.2, CAP-08#6.4, CAP-08#6.3, CAP-06#10.4
#[test]
fn phase2_dot_corpus_is_exact() {
    assert_build("phase2_dot", &json("fixtures/snapshots/phase2_dot.phase2.oracle.json"), 12);
}

/// Phase 2 adversarial build by id.
// @spec CAP-12#4
fn adversarial2(id: &str, cases: usize) {
    static A: OnceLock<J> = OnceLock::new();
    let a = A.get_or_init(|| json("fixtures/adversarial/phase2_adversarial.oracle.json"));
    assert_build(id, &a["builds"][id], cases);
}

// @spec CAP-08#10.2, CAP-08#6.3, CAP-08#6.9
#[test]
fn p2_01_2h_melee_phys_is_exact() {
    adversarial2("p2_01_2h_melee_phys", 12);
}

// @spec CAP-08#10.2, CAP-08#6.3
#[test]
fn p2_02_bow_conversion_is_exact() {
    adversarial2("p2_02_bow_conversion", 12);
}

// @spec CAP-08#10.2, CAP-08#6.3
#[test]
fn p2_03_dual_wield_is_exact() {
    adversarial2("p2_03_dual_wield", 8);
}

// @spec CAP-08#10.2, CAP-08#6.3, CAP-10#6.4
#[test]
fn p2_04_spell_crit_pen_exposure_is_exact() {
    adversarial2("p2_04_spell_crit_pen_exposure", 12);
}

// @spec CAP-08#10.2, CAP-08#6.4
#[test]
fn p2_05_ignite_is_exact() {
    adversarial2("p2_05_ignite", 15);
}

// @spec CAP-08#10.2, CAP-08#6.4
#[test]
fn p2_06_bleed_poison_is_exact() {
    adversarial2("p2_06_bleed_poison", 18);
}

// @spec CAP-08#10.2, CAP-08#6.4
#[test]
fn p2_07_ailment_buildup_is_exact() {
    adversarial2("p2_07_ailment_buildup", 15);
}

// @spec CAP-08#10.2, CAP-06#6.3, CAP-06#6.4, CAP-06#10.4
#[test]
fn p2_08_support_traps_is_exact() {
    adversarial2("p2_08_support_traps", 20);
}
