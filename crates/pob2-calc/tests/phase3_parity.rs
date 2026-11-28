//! CAP-06 §6.1 / §6.6 / §6.8, CAP-08 §6.1–6.5 Phase 3 parity (`exact`, rel 1e-9): moonlaif and
//! every Phase 3 adversarial build (p3_01..p3_08), every variant and evaluated group, against
//! the PoB2 oracle — Phase 1 + Phase 3 player keys, the named Phase 3 keys (charges, curse /
//! mark limits, recovery, flasks / charms), reservation pools and per-group reservation,
//! flask max charges / SpiritReservedMod, and the main skill's offence.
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

// @spec CAP-10#6.4
fn options(variant: &J, group: u32) -> Phase2Options {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(J::as_str) {
        let v = match p { "mapping" => "None", "boss" => "Boss", "pinnacle" => "Pinnacle", "uber" => "Uber", o => panic!("{o}") };
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(v.to_string()));
    }
    Phase2Options { build, main_socket_group: Some(group), main_active_skill: None }
}

// @spec CAP-12#4
fn load_doc(input: &J) -> BuildDoc {
    let rel = input["path"].as_str().expect("input path");
    import(&String::from_utf8(bytes(rel)).unwrap(), Some(pack()), &ImportOptions::default()).unwrap()
}

// @spec CAP-08#10.2
fn close(got: f64, want: f64) -> bool {
    (got - want).abs() <= 1e-9 * f64::max(1.0, want.abs())
}

// @spec CAP-08#10.2
fn cmp(out: &mut Vec<String>, cat: &str, name: &str, k: &str, got: Option<f64>, want: f64) {
    match got {
        Some(g) if close(g, want) => {}
        g => out.push(format!("[{cat}] {name}: {k}: got {g:?}, oracle {want}")),
    }
}

// @spec CAP-08#10.2
fn mismatches(name: &str, r: &Phase2Evaluation, e: &J) -> Vec<String> {
    let mut out = Vec::new();
    for (k, w) in e["player"].as_object().into_iter().flatten() {
        let p3 = ["Reserved", "Unreserved", "RegenRecovery", "Recharge", "Recoverable", "FlaskRecovery"].iter().any(|x| k.contains(x));
        if let (true, Some(w)) = (PHASE1_KEYS.contains(&k.as_str()) || p3, w.as_f64()) {
            cmp(&mut out, "player", name, k, r.output(k), w);
        }
    }
    for (k, w) in e["offence"].as_object().into_iter().flatten() {
        if let Some(w) = w.as_f64() {
            cmp(&mut out, "offence", name, k, r.output(k), w);
        }
    }
    for k in ["LifeFlask1MaxCharges", "LifeFlask2MaxCharges", "ManaFlask1MaxCharges", "ManaFlask2MaxCharges", "SpiritReservedMod", "CurseEffectMod", "EnergyShieldRechargeDelay"] {
        match e["output"].get(k).and_then(J::as_f64) {
            Some(w) => cmp(&mut out, "output", name, k, r.output(k), w),
            None => {
                if let Some(g) = r.output(k) {
                    out.push(format!("[output] {name}: {k}: got {g}, oracle absent"));
                }
            }
        }
    }
    for k in e["offence_absent"].as_array().into_iter().flatten().filter_map(J::as_str) {
        if let Some(g) = r.output(k) {
            out.push(format!("[absent] {name}: {k}: got {g}, oracle absent"));
        }
    }
    let p3 = &e["phase3"];
    for (k, w) in p3["named"].as_object().into_iter().flatten() {
        if let Some(w) = w.as_f64() {
            cmp(&mut out, "named", name, k, r.output(k), w);
        }
    }
    for (pool, p) in p3["reservation"]["pools"].as_object().into_iter().flatten() {
        for (suf, w) in p.as_object().into_iter().flatten() {
            if suf.starts_with("actor") { continue; }
            let Some(w) = w.as_f64() else { continue };
            let k = if suf == "max" { pool.clone() } else { format!("{pool}{suf}") };
            cmp(&mut out, "pool", name, &k, r.output(&k), w);
        }
    }
    for pool in ["Life", "Mana", "Spirit"] {
        let got = pob2_calc::reservation::group_breakdown(&r.reservations, pool);
        for (g, gw) in p3["reservation"]["groups"].as_object().into_iter().flatten() {
            let gi: usize = g.parse().unwrap();
            let x = got.iter().find(|x| x.group == gi);
            let w = gw[pool].as_f64().unwrap_or(0.0);
            let wp = gw[format!("{pool}Percent")].as_f64().unwrap_or(0.0);
            cmp(&mut out, "group", name, &format!("g{gi}.{pool}"), Some(x.map_or(0.0, |x| x.flat)), w - if wp != 0.0 { (r.output(pool).unwrap_or(0.0) * wp / 100.0).ceil() } else { 0.0 });
            cmp(&mut out, "group", name, &format!("g{gi}.{pool}Percent"), Some(x.map_or(0.0, |x| x.percent)), wp);
        }
        for x in &got {
            if p3["reservation"]["groups"].get(x.group.to_string()).is_none() {
                out.push(format!("[group] {name}: g{} {pool} reserves {} but oracle does not count it", x.group, x.flat));
            }
        }
    }
    out
}

// @spec CAP-06#10.3, CAP-06#6.1, CAP-06#6.6, CAP-06#6.8, CAP-08#6.1, CAP-08#6.2, CAP-08#6.5, CAP-08#10.2, CAP-05#6.5
#[test]
fn phase3_oracle_builds_are_exact() {
    let mut builds: Vec<(String, J)> = vec![("moonlaif".into(), json("fixtures/snapshots/moonlaif.phase3.oracle.json"))];
    let a = json("fixtures/adversarial/phase3_adversarial.oracle.json");
    for k in a["build_order"].as_array().unwrap() {
        let k = k.as_str().unwrap();
        builds.push((k.into(), a["builds"][k].clone()));
    }
    let mut all = Vec::new();
    for (label, b) in &builds {
        let doc = load_doc(&b["input"]);
        for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
            let v = &b["variants"][vid];
            for g in v["evaluated_groups"].as_array().into_iter().flatten().filter_map(J::as_u64) {
                let e = &v["evaluations"][g.to_string()];
                let r = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(&v["variant"], g as u32));
                all.extend(mismatches(&format!("{label}/{vid}/g{g}"), &r, e));
            }
        }
    }
    assert!(all.is_empty(), "{} mismatches:\n{}", all.len(), all.join("\n"));
}

