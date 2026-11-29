//! Unit tests for combo cadence formulas, APL DSL round-trips, and deterministic timeline walks.

use std::collections::BTreeMap;

use super::apl::compile_apl;
use super::inventory::Raw;
use super::timeline::{best_window, run_timeline};
use super::*;

// @spec CAP-08#6.10
#[test]
fn cadence_formulas_match_the_audit() {
    assert_eq!(sustained_rate(2.0, 4.0, 1.0), 0.25);
    assert_eq!(sustained_rate(0.875, 4.615, 2.0), 0.875f64.min(2.0 / 4.615));
    assert_eq!(sustained_rate(1.5, 0.0, 1.0), 1.5);
    // 5 bolts at 5/s, 1 s reload: 5 / (1 + 1) = 2.5/s; ammo switch adds 0.3 s.
    assert!((crossbow_rate(5.0, 5.0, 1.0, false) - 2.5).abs() < 1e-12);
    assert!((crossbow_rate(5.0, 5.0, 1.0, true) - 5.0 / 2.3).abs() < 1e-12);
    assert_eq!(crossbow_rate(0.0, 5.0, 1.0, false), 0.0);
    // D(s) = 100 s^1.5, 0.2 s/stage, 0.3 s recovery, no cooldown.
    let d: Vec<f64> = (1..=10).map(|s| 100.0 * (s as f64).powf(1.5)).collect();
    let (s, v) = optimal_channel_stage(&d, 0.2, 0.3, 0.0);
    let brute = (1..=10).map(|s| (s, d[s - 1] / (s as f64 * 0.2 + 0.3))).fold((0, 0.0), |a: (usize, f64), b| if b.1 > a.1 { b } else { a });
    assert_eq!((s, v), brute);
    // A long cooldown makes the max stage best.
    assert_eq!(optimal_channel_stage(&d, 0.2, 0.3, 10.0).0, 10);
    assert_eq!(unleash_time(3.0, 0.5, 0.4), 1.2000000000000002);
    assert_eq!(unleash_time(1.0, 0.5, 0.4), 0.5);
    // 3 stacks at 2 stacks/s, 0.5 s spender: 2 / (3 + 1) = 0.5/s; a 4 s cooldown caps at 0.25.
    assert_eq!(combo_spender_rate(0.0, 2.0, 3.0, 0.5), 0.5);
    assert_eq!(combo_spender_rate(4.0, 2.0, 3.0, 0.5), 0.25);
}

// @spec CAP-08#6.10
#[test]
fn apl_dsl_parses_and_round_trips() {
    let text = "# opener\ncast \"Frost Bomb\" if exposure.remaining < 1.0\ncast \"Armour Breaker\" gain broken_armour 1\ncast Consume spend broken_armour all if broken_armour >= 1 and not (weapon_set == 2)\nswap 2 if time > 3 || cooldown.charges >= 1\nwait 0.25\n";
    let rules = parse_apl(text).unwrap();
    assert_eq!(rules.len(), 5);
    assert_eq!(rules[0].action, AplAction::Cast("Frost Bomb".into()));
    assert_eq!(rules[0].cond.as_deref(), Some("exposure.remaining < 1.0"));
    assert_eq!(rules[1].gain.get("broken_armour"), Some(&1.0));
    assert_eq!(rules[2].spend.get("broken_armour"), Some(&-1.0));
    assert_eq!(rules[3].action, AplAction::Swap(2));
    assert_eq!(rules[4].action, AplAction::Wait(0.25));
    let again = parse_apl(&apl_to_text(&rules)).unwrap();
    assert_eq!(again, rules);
    // Structured JSON form is the same rule list.
    let json = serde_json::to_string(&rules).unwrap();
    let back: Vec<AplRule> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, rules);
    let j: Vec<AplRule> = serde_json::from_str(r#"[{"cast":"Frost Bomb","if":"exposure.remaining < 1"},{"wait":0.5},{"swap":2}]"#).unwrap();
    assert_eq!(j[0].action, AplAction::Cast("Frost Bomb".into()));
    assert_eq!(j[2].action, AplAction::Swap(2));
    for bad in ["fire \"x\"", "cast", "swap 3", "wait 0", "cast \"x\" if (a < 1", "cast \"x\" gain combo", "cast \"x\" if a <"] {
        let e = parse_apl(bad).unwrap_err();
        assert_eq!(e.code, "combo.apl_parse", "{bad}");
    }
    assert_eq!(slug("Brutus' Brain"), "brutus_brain");
    assert_eq!(slug("Spectre: Gargantuan Wasp"), "spectre_gargantuan_wasp");
}

// @spec CAP-08#6.10
#[test]
fn timeline_refreshes_states_and_weighs_attribution() {
    // One producer (4 s state, 1 s cast, 3 s cooldown) and a constant 100 / 300 DPS actor.
    let skills = vec![ComboSkill { group: 1, index: 1, name: "Bomb".into(), slug: "bomb".into(), action_time: 1.0, cooldown: 3.0, uses: 1, state: Some("exposure".into()), ..Default::default() }];
    let states = vec![ComboState { id: "exposure".into(), kind: "exposure".into(), group: 1, index: 1, producer: "Bomb".into(), duration: 4.0, bit: Some(0), enabled_dps_static: 200.0, ..Default::default() }];
    let raws: Vec<Raw> = skills.iter().map(|s| Raw { skill: s.clone(), main_of_group: true, cat_cast_time: 1.0, cat_uses: 1.0, state_kind: Some("exposure".into()), detonation: 0.0, secondary_duration: 0.0, base_duration: 4.0, curse_delay: 0.0, counters_gain: BTreeMap::new(), counters_spend: BTreeMap::new() }).collect();
    let cont = |m: u64| if m & 1 != 0 { 300.0 } else { 100.0 };
    let opts = ComboOptions { window: 10.0, ..Default::default() };
    let rules = compile_apl(&default_apl(&skills, &states), &skills).unwrap();
    let tl = run_timeline(&opts, &skills, &states, &rules, &raws, &cont, 1);
    // Cast at 0 (state 1..5), recast at 4 (when remaining < 1; cd ready at 3): up 1..10.
    let up: f64 = tl.segments.iter().filter(|s| s.mask & 1 != 0).map(|s| s.t1 - s.t0).sum();
    assert!((up - 9.0).abs() < 1e-9, "uptime {up}");
    assert!((tl.continuous_damage - (100.0 + 9.0 * 300.0)).abs() < 1e-6);
    assert_eq!(tl.casts[0], 3);
    // Determinism: a second walk is bit-identical.
    let tl2 = run_timeline(&opts, &skills, &states, &rules, &raws, &cont, 1);
    assert_eq!(tl.continuous_damage.to_bits(), tl2.continuous_damage.to_bits());
    let (b, _) = best_window(&tl, 3.0, &cont);
    assert!((b - 300.0).abs() < 1e-9);
    // An APL that never casts leaves the state down.
    let idle = compile_apl(&[AplRule { action: AplAction::Wait(1.0), cond: None, gain: BTreeMap::new(), spend: BTreeMap::new() }], &skills).unwrap();
    let tl3 = run_timeline(&opts, &skills, &states, &idle, &raws, &cont, 1);
    assert!((tl3.continuous_damage - 1000.0).abs() < 1e-6);
    // Counters gate spenders.
    let spend = parse_apl("cast \"Bomb\" spend combo 1\nwait 1").unwrap();
    let c = compile_apl(&spend, &skills).unwrap();
    let tl4 = run_timeline(&opts, &skills, &states, &c, &raws, &cont, 1);
    assert_eq!(tl4.casts[0], 0);
    assert!(compile_apl(&parse_apl("cast \"Nope\"").unwrap(), &skills).is_err());
}
