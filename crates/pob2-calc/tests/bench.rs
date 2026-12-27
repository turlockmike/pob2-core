//! Release-mode latency of the Phase 1 hot paths on the reference host (README §5.7: budgets
//! gate on the N150). The budgets are only enforced with `POB2_PERF=1`. Debug builds get a 20x allowance so order-of-magnitude regressions still
//! fail without flaking.

mod common;

use common::*;
use pob2_calc::equipment::{equipment_state_parsed, parse_build_items, slot_num};
use pob2_calc::item::resolve_item;
use pob2_calc::PerformOptions;

/// Serializes the timing tests: the cold-start test's rule / tree parsing must not share the
/// cores with the latency measurements (the budgets themselves are unchanged).
static TIMING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Best-of-n wall time in microseconds.
fn best_us<T>(n: usize, mut f: impl FnMut() -> T) -> f64 {
    (0..n).map(|_| { let t = std::time::Instant::now(); std::hint::black_box(f()); t.elapsed().as_secs_f64() * 1e6 }).fold(f64::INFINITY, f64::min)
}

#[test]
fn moonlaif_equipment_state_and_phase1_are_fast() {
    let _serial = TIMING.lock().unwrap_or_else(|e| e.into_inner());
    let slack = if cfg!(debug_assertions) { 20.0 } else { 1.0 };
    let c = moonlaif();
    let (g, p) = (game(), parser());
    // Pre-parsed path: the item table is built once per BuildDoc; every iteration recomputes the
    // whole equipment state from it (no result reuse across iterations).
    let table = parse_build_items(g, p, &c.doc);
    assert!(!table.is_empty());
    let _ = equipment_state_parsed(g, p, &c.doc, &table, &c.tree, &c.config, &c.eq_opts);
    let eq_us = best_us(200, || equipment_state_parsed(g, p, &c.doc, std::hint::black_box(&table), &c.tree, &c.config, &c.eq_opts));
    // resolve_item (parse + resolve of one item), worst equipped item of the build.
    let set = c.doc.active_item_set().expect("active item set");
    let mut resolve_us: f64 = 0.0;
    let mut worst = String::new();
    for s in set.slots.iter().filter(|s| s.item_id != 0) {
        let item = &c.doc.items[&s.item_id];
        let us = best_us(200, || resolve_item(g, p, item, slot_num(&s.name), false, c.doc.character.level).ok());
        if us > resolve_us {
            resolve_us = us;
            worst = s.name.clone();
        }
    }
    // Full path from the raw BuildDoc: item parse + equipment state + Phase 1 perform.
    let full_us = best_us(50, || {
        let eq = c.equipment();
        pob2_calc::evaluate_phase1(g, &c.doc, &c.tree, &c.config, &eq, &PerformOptions::default())
    });
    eprintln!("moonlaif equipment_state_parsed {eq_us:.1} us, resolve_item (worst: {worst}) {resolve_us:.1} us, from-raw equipment_state + phase1 perform {full_us:.1} us (slack {slack}x)");
    if !enforce_budgets() {
        return;
    }
    assert!(eq_us < 200.0 * slack, "equipment_state_parsed {eq_us:.1} us exceeds {} us", 200.0 * slack);
    assert!(resolve_us < 20.0 * slack, "resolve_item ({worst}) {resolve_us:.1} us exceeds {} us", 20.0 * slack);
    assert!(full_us < 5000.0 * slack, "equipment_state + phase 1 {full_us:.1} us exceeds {} us", 5000.0 * slack);
}

#[test]
fn end_to_end_phase1_and_cold_start_costs() {
    let _serial = TIMING.lock().unwrap_or_else(|e| e.into_inner());
    let slack = if cfg!(debug_assertions) { 20.0 } else { 1.0 };
    let t = std::time::Instant::now();
    let pk = pack();
    let parser = if pk.has_embedded_rules() {
        pob2_mods::ModParser::from_rules_bytes(pk.embedded_parser_rules().expect("embedded parser rules").expect("some")).expect("parser rules")
    } else {
        pob2_mods::ModParser::from_rules_json(&bytes("packs/parser-rules.json")).expect("parser rules")
    };
    let parser_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = std::time::Instant::now();
    let g = pob2_calc::GameData::from_pack(pk).expect("game data");
    let game = if pk.has_embedded_rules() {
        g.with_config_rules_bytes(pk.embedded_config_rules().expect("embedded config rules").expect("some")).expect("config rules")
    } else {
        g.with_config_rules(&bytes("packs/config-rules.json")).expect("config rules")
    };
    let game_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = std::time::Instant::now();
    let tree = pob2_calc::TreeData::new(pack(), "0_5", &parser).expect("tree 0_5");
    let tree_ms = t.elapsed().as_secs_f64() * 1e3;
    let c = moonlaif();
    let opts = pob2_calc::BuildOptions::default();
    let _ = pob2_calc::evaluate_build_phase1(pack(), &game, &parser, &tree, &c.doc, &opts);
    let e2e_us = best_us(20, || pob2_calc::evaluate_build_phase1(pack(), &game, &parser, &tree, &c.doc, &opts));
    eprintln!("cold start: parser rules {parser_ms:.1} ms, game data + config rules {game_ms:.1} ms, tree 0_5 context {tree_ms:.1} ms; moonlaif end-to-end evaluate_build_phase1 {e2e_us:.1} us (slack {slack}x)");
    if !enforce_budgets() {
        return;
    }
    assert!(e2e_us < 50_000.0 * slack, "end-to-end {e2e_us:.1} us exceeds {} us", 50_000.0 * slack);
}
