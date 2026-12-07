//! CAP-08 Phase 1 parity (`exact`): moonlaif and every adversarial variant (builds 1-12)
//! against the PoB2 oracle — attributes, pools, defences, block, resistances (capped and
//! uncapped), charm slots and movement speed — plus the named values of the Phase 1 brief.

mod common;

use common::*;

/// Every Phase 1 player key compared with the oracle.
const KEYS: &[&str] = PHASE1_KEYS;

/// Mismatches of every Phase 1 key the oracle reports for a case.
// @spec CAP-08#10.1, README#5.5
fn mismatches(c: &Case) -> Vec<String> {
    let (_, r) = c.evaluate();
    let mut out = Vec::new();
    for k in KEYS {
        if let Some(w) = c.oracle(k) {
            // PoB2 PR #2609 (oracle_bug.passive_spell_block_2609): ordinary passive BlockChance
            // applies to blockable spell hits; frozen 0a0f8e4ff oracle recorded SpellBlockChance = 0.
            let expected = if *k == "SpellBlockChance" && w == 0.0 {
                r.output.get("BlockChance").unwrap_or(0.0)
            } else {
                w
            };
            match r.output.get(k) {
                Some(g) if (g - expected).abs() <= 1e-9 * f64::max(1.0, expected.abs()) => {}
                g => out.push(format!("{}: {k}: got {g:?}, expected {expected} (oracle {w})", c.name)),
            }
        }
    }
    out
}

// @spec CAP-08#10.1, CAP-08#6.2, CAP-08#6.5, CAP-08#6.9, CAP-08#4, CAP-08#5, CAP-08#6.1, CAP-08#6.7, CAP-08#6.8, CAP-08#9, CAP-10#6, CAP-10#9, CAP-05#9
#[test]
fn moonlaif_phase1_pools_and_defences_are_exact() {
    let c = moonlaif();
    let m = mismatches(&c);
    assert!(m.is_empty(), "{}", m.join("\n"));
    let (_, r) = c.evaluate();
    let o = |k: &str| r.output.get(k).unwrap_or(f64::NAN);
    assert_eq!((o("Str"), o("Dex"), o("Int")), (82.0, 49.0, 157.0));
    assert_eq!((o("Life"), o("Mana"), o("EnergyShield"), o("Spirit")), (1747.0, 912.0, 10404.0, 451.0));
    assert_eq!((o("Armour"), o("Evasion"), o("BlockChance"), o("SpellBlockChance")), (0.0, 229.0, 0.0, 0.0));
    for e in ["Fire", "Cold", "Lightning", "Chaos"] {
        assert_eq!(o(&format!("{e}Resist")), 75.0, "{e}");
    }
    assert_eq!((o("FireResistTotal"), o("ColdResistTotal"), o("LightningResistTotal"), o("ChaosResistTotal")), (89.0, 104.0, 101.0, 88.0));
    assert!((o("EffectiveMovementSpeedMod") - 1.484).abs() < 1e-12);
    assert_eq!((o("CharmLimit"), o("EmptyCharms")), (3.0, 3.0));
}

// @spec CAP-08#10.1, CAP-08#6.2, CAP-08#6.5, CAP-08#6.9, CAP-05#6.5, CAP-05#6.6, CAP-05#6.1.6, CAP-05#6.4, CAP-08#8
#[test]
fn adversarial_phase1_outputs_are_exact_for_every_variant() {
    let mut all = Vec::new();
    let vs = adversarial_variants();
    assert_eq!(vs.len(), 19);
    for (b, v) in vs {
        all.extend(mismatches(&adversarial(&b, &v)));
    }
    assert!(all.is_empty(), "{} mismatches:\n{}", all.len(), all.join("\n"));
}

// @spec CAP-08#10.1, CAP-08#6.2, CAP-08#6.5
#[test]
fn adversarial_named_values() {
    let get = |b: &str, v: &str, k: &str| adversarial(b, v).evaluate().1.output.get(k).unwrap_or(f64::NAN);
    assert_eq!(get("adv01_warrior_armour_block", "saved", "Armour"), 1392.0);
    assert_eq!(get("adv01_warrior_armour_block", "saved", "BlockChance"), 39.0);
    assert_eq!(get("adv02_ranger_evasion_bow", "saved", "Evasion"), 670.0);
    assert_eq!(get("adv02_ranger_evasion_bow", "saved", "EffectiveMovementSpeedMod"), 1.251);
    assert_eq!(get("adv03_sorceress_ci_es", "saved", "Life"), 1.0);
    assert_eq!(get("adv03_sorceress_ci_es", "saved", "EnergyShield"), 906.0);
    assert_eq!(get("adv03_sorceress_ci_es", "saved", "ChaosResist"), 20.0);
    assert_eq!(get("adv04_eb_mom_keystones", "saved", "EnergyShield"), 0.0);
    assert_eq!(get("adv04_eb_mom_keystones", "saved", "Mana"), 1271.0);
    assert_eq!(get("adv05_dual_weapon_sets", "ws1", "Spirit"), 248.0);
    assert_eq!(get("adv05_dual_weapon_sets", "ws2", "Spirit"), 251.0);
    assert_eq!(get("adv06_resist_cap_stress", "saved", "FireResist"), 40.0);
    assert_eq!(get("adv06_resist_cap_stress", "penalty_0", "FireResist"), 78.0);
    assert_eq!(get("adv06_resist_cap_stress", "penalty_30_no_override", "FireResist"), 70.0);
    assert_eq!(get("adv06_resist_cap_stress", "saved", "ColdResist"), -66.0);
    assert_eq!(get("adv07_attributes_anoint_orphans", "saved", "Str"), 34.0);
    assert_eq!(get("adv09_flasks_charms_limits", "saved", "CharmLimit"), 2.0);
    assert_eq!(get("adv09_flasks_charms_limits", "charm_limit_3", "CharmLimit"), 3.0);
    assert_eq!(get("adv09_flasks_charms_limits", "cannot_use_charms", "CharmLimit"), 0.0);
    assert_eq!(get("adv09_flasks_charms_limits", "saved", "LightningResist"), -50.0, "third charm is over the limit");
    let r = adversarial("adv09_flasks_charms_limits", "saved").evaluate().1;
    assert!(r.diagnostics.iter().any(|d| d.code == "calc.charm_over_limit" && d.subject == "Charm 3"));
    assert_eq!(get("adv10_moddb_more_rounding", "saved", "Life"), 678.0);
    assert_eq!(get("adv10_moddb_more_rounding", "saved", "Armour"), 236.0);
    assert_eq!(get("adv11_local_global_trap", "ws1", "EnergyShield"), 203.0);
}

// @spec CAP-02#6.2, CAP-08#10.1, CAP-10#6.1
#[test]
fn adv09_crlf_xml_matches_lf_charms_and_resists() {
    let lf_xml = std::fs::read_to_string(repo().join("fixtures/adversarial/adv09_flasks_charms_limits.xml")).unwrap();
    let crlf_xml = lf_xml.replace("\r\n", "\n").replace('\n', "\r\n");
    let doc_lf = pob2_model::import(&lf_xml, Some(pack()), &pob2_model::ImportOptions::default()).unwrap();
    let doc_crlf = pob2_model::import(&crlf_xml, Some(pack()), &pob2_model::ImportOptions::default()).unwrap();
    assert_eq!(doc_crlf, doc_lf, "CRLF BuildDoc must match LF BuildDoc");
    let tree = pob2_calc::TreeData::new(pack(), &doc_crlf.tree_version, parser()).unwrap();
    let eval = pob2_calc::evaluate_build_phase1(pack(), game(), parser(), &tree, &doc_crlf, &pob2_calc::BuildOptions::default());
    let o = |k: &str| eval.result.output.get(k).unwrap_or(f64::NAN);
    assert_eq!(o("CharmLimit"), 2.0, "Valley of the Titans quest reward (+1 Charm Slot) survives CRLF");
    assert_eq!(o("FireResist"), -25.0);
    assert_eq!(o("ColdResist"), -25.0);
    assert_eq!(o("LightningResist"), -50.0);
    assert!(eval.result.diagnostics.iter().any(|d| d.code == "calc.charm_over_limit" && d.subject == "Charm 3"));
    assert!(!eval.result.diagnostics.iter().any(|d| d.code == "config.invalid_value"));
}
