//! CAP-08 §10.1 end-to-end Phase 1 parity: [`evaluate_build_phase1`] runs config → the real
//! `pob2_tree::EffectiveTree` → the CAP-04 adapter → equipment → pools / defences with no oracle
//! input. The oracle files supply only the expected values and the variant definitions (config
//! overrides, weapon set); the tree, its mods and every compared number come from the engine.

mod common;

use common::*;
use pob2_calc::tree::{NodeKind, TreeInput};
use pob2_calc::{evaluate_build_phase1, BuildEvaluation, BuildOptions};
use serde_json::Value as J;

/// End-to-end evaluation of a case's BuildDoc with its variant's options.
// @spec CAP-08#5, CAP-08#10.1
fn run(c: &Case) -> BuildEvaluation {
    evaluate_build_phase1(pack(), game(), parser(), tree_data(), &c.doc, &variant_options(&c.variant))
}

/// Mismatches of every Phase 1 key the oracle reports for a case (README §5.5 `exact`, `float`
/// 1e-9 for the movement multiplier).
// @spec CAP-08#10.1, README#5.5
fn mismatches(c: &Case, e: &BuildEvaluation) -> (Vec<String>, usize) {
    let mut out = Vec::new();
    let mut compared = 0;
    for k in PHASE1_KEYS {
        if let Some(w) = c.oracle(k) {
            compared += 1;
            // PoB2 PR #2609 (oracle_bug.passive_spell_block_2609): ordinary passive BlockChance
            // applies to blockable spell hits; frozen 0a0f8e4ff oracle recorded SpellBlockChance = 0.
            let expected = if *k == "SpellBlockChance" && w == 0.0 {
                e.output("BlockChance").unwrap_or(0.0)
            } else {
                w
            };
            match e.output(k) {
                Some(g) if (g - expected).abs() <= 1e-9 * f64::max(1.0, expected.abs()) => {}
                g => out.push(format!("{}: {k}: got {g:?}, expected {expected} (oracle {w})", c.name)),
            }
        }
    }
    (out, compared)
}

/// Tree-side facts of the adapter that must hold for every build: the spec allocation equals the
/// oracle's, granted passives are flagged, every node list is already weapon-set tagged
/// (re-tagging is a no-op) and the active weapon set is the oracle's.
// @spec CAP-08#6.1, CAP-04#4.3, CAP-04#6.2, CAP-04#6.4
fn adapter_mismatches(c: &Case, e: &BuildEvaluation) -> Vec<String> {
    let mut out = Vec::new();
    let t = &e.tree_input;
    let spec: Vec<u32> = t.nodes.iter().filter(|n| !n.granted && n.kind != NodeKind::Other).map(|n| n.id).collect();
    let want: Vec<u32> = c.probe.pointer("/tree/allocated").and_then(J::as_array).into_iter().flatten().filter_map(|v| v.as_u64().map(|x| x as u32)).collect();
    let mut spec_sorted = spec.clone();
    spec_sorted.sort_unstable();
    let mut want_sorted = want.clone();
    want_sorted.sort_unstable();
    if spec_sorted != want_sorted {
        out.push(format!("{}: allocated {} nodes, oracle {}", c.name, spec.len(), want.len()));
    }
    let granted: Vec<u32> = t.nodes.iter().filter(|n| n.granted).map(|n| n.id).collect();
    let want_g: Vec<u32> = c.probe.pointer("/tree/granted").and_then(J::as_array).into_iter().flatten().filter_map(|g| g["id"].as_u64().map(|x| x as u32)).collect();
    if granted != want_g {
        out.push(format!("{}: granted {granted:?}, oracle {want_g:?}", c.name));
    }
    for n in t.nodes.iter().filter(|n| n.kind != NodeKind::Keystone) {
        if TreeInput::node_mods(n, true) != n.mods {
            out.push(format!("{}: node {} mods change when re-tagged", c.name, n.id));
        }
    }
    let ws = c.probe.pointer("/items/envWeaponSet").and_then(J::as_u64).unwrap_or(1) as u8;
    if e.equipment.weapon_set != ws {
        out.push(format!("{}: weapon set {}, oracle {ws}", c.name, e.equipment.weapon_set));
    }
    out
}

// @spec CAP-08#10.1, CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-08#6.5, CAP-08#6.9, CAP-04#5, CAP-05#5, CAP-10#5
#[test]
fn moonlaif_end_to_end_is_exact_with_the_real_effective_tree() {
    let c = moonlaif();
    let e = run(&c);
    let (mut m, compared) = mismatches(&c, &e);
    assert_eq!(compared, PHASE1_KEYS.len(), "the oracle reports every Phase 1 key");
    m.extend(adapter_mismatches(&c, &e));
    assert!(m.is_empty(), "{}", m.join("\n"));
    let o = |k: &str| e.output(k).unwrap_or(f64::NAN);
    assert_eq!((o("Str"), o("Dex"), o("Int")), (82.0, 49.0, 157.0));
    assert_eq!((o("Life"), o("Mana"), o("EnergyShield"), o("Spirit")), (1747.0, 912.0, 10404.0, 451.0));
    assert_eq!((o("Armour"), o("Evasion")), (0.0, 229.0));
    for el in ["Fire", "Cold", "Lightning", "Chaos"] {
        assert_eq!(o(&format!("{el}Resist")), 75.0, "{el}");
    }
    assert!((o("EffectiveMovementSpeedMod") - 1.484).abs() <= 1e-9);
    assert_eq!(e.tree.allocated().len(), 128);
    assert_eq!(e.tree.granted().len(), 3);
    assert_eq!(e.tree_input.nodes.iter().filter(|n| n.granted).count(), 3);
    assert!(e.diagnostics().iter().all(|d| !d.is_error()), "{:?}", e.diagnostics().iter().filter(|d| d.is_error()).collect::<Vec<_>>());
}

// @spec CAP-08#10.1, CAP-08#6.2, CAP-08#6.5, CAP-08#6.9, CAP-05#6.5, CAP-05#6.6, CAP-05#6.1.6, CAP-05#6.4, CAP-04#6.2, CAP-04#6.5, CAP-10#6.7
#[test]
fn adversarial_end_to_end_is_exact_for_all_19_variants() {
    let vs = adversarial_variants();
    assert_eq!(vs.len(), 19);
    let builds: std::collections::BTreeSet<&str> = vs.iter().map(|(b, _)| b.as_str()).collect();
    assert_eq!(builds.len(), 12);
    let mut all = Vec::new();
    let mut compared = 0;
    for (b, v) in &vs {
        let c = adversarial(b, v);
        let e = run(&c);
        let (m, n) = mismatches(&c, &e);
        compared += n;
        all.extend(m);
        all.extend(adapter_mismatches(&c, &e));
    }
    assert_eq!(compared, 19 * PHASE1_KEYS.len(), "every variant reports every Phase 1 key");
    assert!(all.is_empty(), "{} mismatches:\n{}", all.len(), all.join("\n"));
}

// @spec CAP-08#10.1, CAP-08#7, CAP-04#6.7
#[test]
fn end_to_end_is_deterministic_and_never_mutates_the_build() {
    let c = adversarial("adv05_dual_weapon_sets", "ws2");
    let before = format!("{:?}", c.doc);
    let a = run(&c);
    let b = run(&c);
    let keys = |e: &BuildEvaluation| e.result.output.iter().map(|(k, v)| format!("{k}={v:?}")).collect::<Vec<_>>();
    assert_eq!(keys(&a), keys(&b));
    assert_eq!(format!("{:?}", c.doc), before, "evaluation leaves the BuildDoc untouched");
    // The default weapon set is the BuildDoc's own; an explicit one is honoured.
    let ws1 = evaluate_build_phase1(pack(), game(), parser(), tree_data(), &c.doc, &BuildOptions { weapon_set: Some(1), ..Default::default() });
    assert_eq!((ws1.equipment.weapon_set, a.equipment.weapon_set), (1, 2));
    assert_eq!((ws1.output("Spirit"), a.output("Spirit")), (Some(248.0), Some(251.0)));
}

// @spec CAP-11#6.2, CAP-05#4.2, CAP-05#4.4, CAP-03#6.4, CAP-13#5
#[test]
fn moonlaif_item_details_split_local_and_global_lines_with_computed_values() {
    let c = moonlaif();
    let e = run(&c);
    let d = pob2_calc::inspect::item_details(game(), parser(), &c.doc, &e.equipment);
    let slot = |s: &str| d.iter().find(|x| x.slot == s).unwrap_or_else(|| panic!("no {s}"));
    let w1 = slot("Weapon 1");
    assert_eq!((w1.weapon_set, w1.active, w1.computed.get("Spirit")), (1, true, Some(&180.0)));
    let spirit = w1.lines.iter().find(|l| l.text == "36% increased Spirit").expect("spirit line");
    assert_eq!((spirit.scope.as_str(), spirit.kind, spirit.parse_status), ("local", "explicit", "parsed"));
    let mana = w1.lines.iter().find(|l| l.text == "+42 to maximum Mana").expect("mana line");
    assert_eq!(mana.scope.as_str(), "global");
    assert!(w1.lines.iter().any(|l| l.kind == "rune"));
    assert_eq!(slot("Body Armour").computed.get("EnergyShield"), Some(&792.0));
    assert_eq!(slot("Body Armour").computed.get("ReqInt"), Some(&121.0));
    assert_eq!(slot("Weapon 2").computed.get("EnergyShield"), Some(&433.0));
    assert_eq!(slot("Belt").computed.get("CharmLimit"), Some(&2.0));
    // Flasks and charms are listed but inactive in the saved config; jewels come from the tree.
    assert!(d.iter().filter(|x| x.slot.starts_with("Charm ")).all(|x| !x.active));
    assert_eq!(d.iter().filter(|x| x.slot.starts_with("Jewel ")).count(), 5);
    let unparsed = pob2_calc::inspect::unparsed_line_count(&d);
    assert!(unparsed < d.iter().map(|x| x.lines.len()).sum::<usize>());
}
