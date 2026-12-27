//! CAP-06 §6.6 / §6.8, CAP-08 §6.1–6.5 Phase 3 parity: Spirit / Mana / Life reservation,
//! charges, curse / mark limits, Nightguard and regeneration recovery outputs of every Phase 2
//! oracle evaluation, plus the exact moonlaif Spirit reservation.

mod common;

use std::sync::OnceLock;

use common::*;
use pob2_calc::{evaluate_build_phase2, Phase2Evaluation, Phase2Options, SkillCatalog};
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use serde_json::Value as J;

fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

fn options(variant: &J, group: u32) -> Phase2Options {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(J::as_str) {
        let v = match p { "mapping" => "None", "boss" => "Boss", "pinnacle" => "Pinnacle", "uber" => "Uber", o => panic!("{o}") };
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(v.to_string()));
    }
    Phase2Options { build, main_socket_group: Some(group), main_active_skill: None }
}

fn load_doc(input: &J) -> BuildDoc {
    let rel = input["path"].as_str().expect("input path");
    import(&String::from_utf8(bytes(rel)).unwrap(), Some(pack()), &ImportOptions::default()).unwrap()
}

fn is_p3(k: &str) -> bool {
    ["Reserv", "reserved", "Charges", "RegenRecovery", "CurseLimit", "MarkLimit", "Nightguard"].iter().any(|s| k.contains(s))
}

#[test]
fn phase3_outputs_match_oracle_for_every_phase2_evaluation() {
    let mut all = Vec::new();
    let mut builds: Vec<(String, J)> = Vec::new();
    for f in ["moonlaif", "phase2_attack", "phase2_dot"] {
        builds.push((f.into(), json(&format!("fixtures/snapshots/{f}.phase2.oracle.json"))));
    }
    let a = json("fixtures/adversarial/phase2_adversarial.oracle.json");
    for (k, b) in a["builds"].as_object().unwrap() {
        builds.push((k.clone(), b.clone()));
    }
    for (label, b) in &builds {
        let doc = load_doc(&b["input"]);
        for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
            let v = &b["variants"][vid];
            for g in v["evaluated_groups"].as_array().into_iter().flatten().filter_map(J::as_u64) {
                let want = &v["evaluations"][g.to_string()]["output"];
                let r: Phase2Evaluation = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(&v["variant"], g as u32));
                for (k, w) in want.as_object().into_iter().flatten() {
                    if !is_p3(k) { continue; }
                    let Some(w) = w.as_f64() else { continue };
                    match r.output(k) {
                        Some(x) if (x - w).abs() <= 1e-9 * f64::max(1.0, w.abs()) => {}
                        x => all.push(format!("{label}/{vid}/g{g}: {k}: got {x:?}, oracle {w}")),
                    }
                }
            }
        }
    }
    assert!(all.is_empty(), "{} mismatches:\n{}", all.len(), all.join("\n"));
}

#[test]
fn moonlaif_spirit_reservation_is_exact() {
    let b = json("fixtures/snapshots/moonlaif.phase2.oracle.json");
    let doc = load_doc(&b["input"]);
    let r = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(&b["variants"]["saved"]["variant"], 5));
    assert_eq!((r.output("Spirit"), r.output("SpiritReserved"), r.output("SpiritUnreserved")), (Some(462.0), Some(207.0), Some(255.0)));
    let g = pob2_calc::reservation::group_breakdown(&r.reservations, "Spirit");
    assert_eq!(g.iter().map(|x| (x.group, x.flat)).collect::<Vec<_>>(), vec![(3, 12.0), (4, 54.0), (7, 26.0), (8, 23.0), (9, 74.0), (10, 18.0)]);
    assert!(!r.diagnostics.iter().any(|d| d.code == "skill.over_reserved"));
}


/// `Req<Attr>` (item + gem + "Support Gems" rows of `env.requirementsTable`) and every
/// `<Res>PerSecondCost` (the link-skill cost-per-second pass of `calcs.offence`).
fn is_req_or_per_second(k: &str) -> bool {
    matches!(k, "ReqStr" | "ReqDex" | "ReqInt") || k.ends_with("PerSecondCost")
}

#[test]
fn requirements_and_per_second_costs_match_oracle_for_every_phase2_evaluation() {
    let mut all = Vec::new();
    let mut compared = 0usize;
    let mut builds: Vec<(String, J)> = Vec::new();
    for f in ["moonlaif", "phase2_attack", "phase2_dot"] {
        builds.push((f.into(), json(&format!("fixtures/snapshots/{f}.phase2.oracle.json"))));
    }
    let a = json("fixtures/adversarial/phase2_adversarial.oracle.json");
    for (k, b) in a["builds"].as_object().unwrap() {
        builds.push((k.clone(), b.clone()));
    }
    for (label, b) in &builds {
        let doc = load_doc(&b["input"]);
        for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
            let v = &b["variants"][vid];
            for g in v["evaluated_groups"].as_array().into_iter().flatten().filter_map(J::as_u64) {
                let want = &v["evaluations"][g.to_string()]["output"];
                let r: Phase2Evaluation = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(&v["variant"], g as u32));
                for (k, w) in want.as_object().into_iter().flatten() {
                    if !is_req_or_per_second(k) {
                        continue;
                    }
                    let Some(w) = w.as_f64() else { continue };
                    compared += 1;
                    match r.output(k) {
                        Some(x) if (x - w).abs() <= 1e-9 * f64::max(1.0, w.abs()) => {}
                        x => all.push(format!("{label}/{vid}/g{g}: {k}: got {x:?}, oracle {w}")),
                    }
                }
            }
        }
    }
    assert!(compared > 500, "only {compared} values compared");
    assert!(all.is_empty(), "{} mismatches of {compared}:\n{}", all.len(), all.join("\n"));
}
