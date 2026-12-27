//! Phase 10: Auto-Combo / APL engine (CAP-08 §6.10) and the multi-slot optimizers (CAP-09 §14)
//! on the moonlaif fixture (Pinnacle boss, main group 4, Full DPS groups 4 + 8).

mod common;
use common::*;

use std::collections::BTreeSet;

use pob2_calc::fulldps::FullDpsSelection;
use pob2_calc::model::{import, ConfigValue, ImportOptions};
use pob2_calc::sweep::SweepControl;
use pob2_calc::tree_crate::{EffectiveTree, TreeItems};
use pob2_calc::{
    combo_whatif, evaluate_combo, optimize_links, optimize_respec, parse_apl, whatif, BaseSnapshot, BuildOptions, ComboOptions, ComboResult, Engine, LinkOptions, OverlayEdit, Phase2Options, RespecOptions,
    SkillCatalog, WhatifOptions,
};

/// The moonlaif snapshot used by every test here.
fn moonlaif(cat: &SkillCatalog) -> std::sync::Arc<BaseSnapshot> {
    let text = String::from_utf8(bytes("fixtures/moonlaif.char.json")).unwrap();
    let doc = import(&text, Some(pack()), &ImportOptions::default()).unwrap();
    let mut build = BuildOptions::default();
    build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String("Pinnacle".into()));
    let opts = Phase2Options { main_socket_group: Some(4), build, ..Default::default() };
    BaseSnapshot::build(pack(), game(), parser(), tree_data(), cat, &doc, &opts, FullDpsSelection::Groups(vec![4, 8]))
}

fn engine(cat: &SkillCatalog) -> Engine<'_> {
    Engine { pack: pack(), game: game(), parser: parser(), tree: tree_data(), cat }
}

/// Serialized result without the wall-clock timings (the only non-deterministic fields).
fn stable_json(r: &ComboResult) -> String {
    let mut v = serde_json::to_value(r).unwrap();
    v["memo"]["cold_ms"] = serde_json::Value::Null;
    v["memo"]["timeline_ms"] = serde_json::Value::Null;
    serde_json::to_string(&v).unwrap()
}

#[test]
fn moonlaif_auto_combo_detects_frost_bomb_exposure_and_minion_uptime() {
    let cat = SkillCatalog::from_pack(pack()).unwrap();
    let eng = engine(&cat);
    let snap = moonlaif(&cat);
    let r = evaluate_combo(&eng, &snap, &ComboOptions { threads: 4, ..Default::default() }).unwrap();
    assert_eq!(r.window, 30.0);
    // Frost Bomb (group 5) produces Cold Exposure; its enabled DPS is the all-on minus FB-off
    // Full DPS delta, all of it on the Infernal Legion ailment of the Gargantuan Wasp (group 4).
    let exp = r.states.iter().find(|s| s.id == "exposure").expect("exposure state");
    assert_eq!(exp.kind, "exposure");
    assert_eq!(exp.group, 5);
    assert!(!exp.persistent);
    assert!((exp.enabled_dps_static - 780.6435).abs() < 1e-6, "exposure enabled {}", exp.enabled_dps_static);
    assert!((exp.enabled_il_static - exp.enabled_dps_static).abs() < 1e-6);
    assert!(exp.uptime > 0.9 && exp.uptime < 1.0, "exposure uptime {}", exp.uptime);
    // Joint-mask weighting (with Pain Offering), so close to but not exactly static × uptime.
    assert!(exp.enabled_dps > 0.9 * exp.enabled_dps_static * exp.uptime && exp.enabled_dps <= exp.enabled_dps_static);
    let fb_off = [OverlayEdit::SetGem { group: 5, index: 1, gem: None, level: None, quality: None, enabled: Some(false) }];
    let w = whatif(&eng, &snap, &fb_off, &WhatifOptions { stats: vec!["FullDPS".into()], ..Default::default() }).unwrap();
    let (on, off) = (w.before["FullDPS"].unwrap(), w.after["FullDPS"].unwrap());
    assert!((on - off - exp.enabled_dps_static).abs() < 1.0, "on {on} off {off}");
    assert!(r.graph.edges.iter().any(|e| e.from == "g5:1" && e.to == "state:exposure" && e.kind == "applies"));
    assert!(r.graph.edges.iter().any(|e| e.from == "state:exposure" && e.to == "g4:1" && e.kind == "enables" && (e.dps - exp.enabled_dps_static).abs() < 1e-6));
    // Frost Bomb is cast and its enabled DPS dwarfs its direct DPS.
    let fb = r.skills.iter().find(|s| s.group == 5 && s.index == 1).unwrap();
    assert_eq!(fb.name, "Frost Bomb");
    assert!(fb.casts >= 2 && fb.enabled_dps > 100.0 * fb.direct_dps.max(1.0));
    // Spectres (Gargantuan Wasp = Infernal Legion carrier, Bogfelled Commoner) and every other
    // persistent minion: 100% uptime.
    let minions: Vec<_> = r.skills.iter().filter(|s| s.roles.iter().any(|x| x == "persistent_minion")).collect();
    assert!(minions.len() >= 6);
    assert!(minions.iter().all(|s| s.persistent && s.uptime == 1.0));
    let wasp = minions.iter().find(|s| s.name == "Spectre: Gargantuan Wasp").unwrap();
    assert!((wasp.actor_dps - 58_789.596).abs() < 0.001, "{}", wasp.actor_dps);
    // Curse-slot contention is reported, and the default APL only casts producers that pay off.
    assert!(r.diagnostics.iter().any(|d| d.code == "combo.curse_slot_contention"));
    assert!(r.apl_text.contains("cast \"Frost Bomb\" if exposure.remaining <="));
    assert!(!r.apl_text.contains("Elemental Weakness"));
    assert!(r.sustained_dps > 0.9 * r.static_full_dps && r.sustained_dps <= r.static_full_dps + 1e-6);
    assert!(r.burst_dps >= r.sustained_dps);
    assert!(!enforce_budgets() || r.memo.timeline_ms < 5.0, "timeline {} ms", r.memo.timeline_ms);
}

#[test]
fn custom_apl_changes_rotation_deterministically() {
    let cat = SkillCatalog::from_pack(pack()).unwrap();
    let eng = engine(&cat);
    let snap = moonlaif(&cat);
    let base = evaluate_combo(&eng, &snap, &ComboOptions { threads: 1, ..Default::default() }).unwrap();
    // Text DSL: only refresh Frost Bomb when exposure has fully expired, never Pain Offering.
    let apl = parse_apl("# lazy\ncast \"Frost Bomb\" if exposure.remaining < 0.001\n").unwrap();
    let opts = ComboOptions { apl: Some(apl.clone()), threads: 1, ..Default::default() };
    let a = evaluate_combo(&eng, &snap, &opts).unwrap();
    assert_eq!(a.apl_source, "custom");
    let exp = |r: &ComboResult, id: &str| r.states.iter().find(|s| s.id == id).unwrap().uptime;
    assert!(exp(&a, "exposure") < exp(&base, "exposure"), "custom {} default {}", exp(&a, "exposure"), exp(&base, "exposure"));
    assert_eq!(exp(&a, "pain_offering"), 0.0);
    assert!(a.sustained_dps < base.sustained_dps);
    // Bit-identical across runs and thread counts; the structured form gives the same result.
    let b = evaluate_combo(&eng, &snap, &ComboOptions { threads: 4, ..opts.clone() }).unwrap();
    assert_eq!(a.sustained_dps.to_bits(), b.sustained_dps.to_bits());
    assert_eq!(stable_json(&a), stable_json(&b));
    let structured: Vec<pob2_calc::AplRule> = serde_json::from_value(serde_json::to_value(&apl).unwrap()).unwrap();
    let c = evaluate_combo(&eng, &snap, &ComboOptions { apl: Some(structured), threads: 2, ..Default::default() }).unwrap();
    assert_eq!(stable_json(&a), stable_json(&c));
    let d = evaluate_combo(&eng, &snap, &ComboOptions { threads: 4, ..Default::default() }).unwrap();
    assert_eq!(stable_json(&base), stable_json(&d));
}

#[test]
fn combo_whatif_reports_rotation_deltas() {
    let cat = SkillCatalog::from_pack(pack()).unwrap();
    let eng = engine(&cat);
    let snap = moonlaif(&cat);
    // Removing Frost Bomb loses the exposure it enables. The casts it frees keep Pain Offering up
    // for longer, which wins most of that back.
    let edits = [OverlayEdit::SetGem { group: 5, index: 1, gem: None, level: None, quality: None, enabled: Some(false) }];
    let w = combo_whatif(&eng, &snap, &edits, &ComboOptions { threads: 4, ..Default::default() }).unwrap();
    assert!((w.before.static_full_dps - w.after.static_full_dps - 780.6435).abs() < 1e-6, "static {} -> {}", w.before.static_full_dps, w.after.static_full_dps);
    let pain = |r: &ComboResult| r.states.iter().find(|s| s.id == "pain_offering").unwrap().uptime;
    assert!(pain(&w.after) > pain(&w.before));
    assert!(w.delta_sustained < 0.0 && w.delta_sustained > -780.6435, "delta {}", w.delta_sustained);
    assert!(w.after.states.iter().all(|s| s.id != "exposure"));
    assert!((w.delta_sustained - (w.after.sustained_dps - w.before.sustained_dps)).abs() < 1e-9);
}

#[test]
fn links_solver_finds_a_strictly_better_legal_set() {
    let cat = SkillCatalog::from_pack(pack()).unwrap();
    let eng = engine(&cat);
    let snap = moonlaif(&cat);
    let ctl = SweepControl::default();
    let opts = LinkOptions { group: 4, threads: 4, ..Default::default() };
    let r = optimize_links(&eng, &snap, &opts, &ctl).unwrap();
    assert!(r.improved && r.after > r.before + 1.0, "{} -> {}", r.before, r.after);
    assert_eq!(r.best.len(), r.original.len());
    assert_eq!(r.slots.len(), r.original.len());
    // Lineage: never a Lineage support already socketed in another group, and ≤ 1 Lineage
    // support per Lineage name in the whole build.
    assert!(r.lineage_elsewhere.iter().any(|n| n == "Amanamu's Tithe"));
    assert!(r.best.iter().all(|b| !r.lineage_elsewhere.contains(b)));
    assert_eq!(r.best.iter().collect::<BTreeSet<_>>().len(), r.best.len());
    // Re-applying the edits reproduces the value (the overlay is the source of truth).
    let w = whatif(&eng, &snap, &r.edits, &WhatifOptions { stats: vec!["FullDPS".into()], ..Default::default() }).unwrap();
    assert_eq!(w.after["FullDPS"].unwrap().to_bits(), r.after.to_bits());
    assert!(r.red_flags.iter().all(|f| f.code != "spirit_over_reserved"));
    // Deterministic across thread counts.
    let r1 = optimize_links(&eng, &snap, &LinkOptions { threads: 1, ..opts.clone() }, &ctl).unwrap();
    assert_eq!(r1, r);
}

#[test]
fn links_solver_never_returns_a_worse_set() {
    let cat = SkillCatalog::from_pack(pack()).unwrap();
    let eng = engine(&cat);
    let snap = moonlaif(&cat);
    // Group 5 (Frost Bomb) adds nothing to Full DPS groups 4 + 8 through its supports.
    let r = optimize_links(&eng, &snap, &LinkOptions { group: 5, threads: 4, top: 4, beam: 2, ..Default::default() }, &SweepControl::default());
    if let Ok(r) = r {
        assert!(r.after >= r.before);
        if !r.improved {
            assert_eq!(r.best, r.original);
            assert!(r.edits.is_empty());
        }
    }
    assert!(optimize_links(&eng, &snap, &LinkOptions { group: 99, ..Default::default() }, &SweepControl::default()).is_err());
}

#[test]
fn respec_solver_is_strictly_better_connected_and_deterministic() {
    let cat = SkillCatalog::from_pack(pack()).unwrap();
    let eng = engine(&cat);
    let snap = moonlaif(&cat);
    let ctl = SweepControl::default();
    let opts = RespecOptions { points: 2, stat: "EnergyShield".into(), threads: 4, ..Default::default() };
    let r = optimize_respec(&eng, &snap, &opts, &ctl).unwrap();
    assert!(r.improved && r.after > r.before, "{} -> {}", r.before, r.after);
    assert_eq!(r.removed.len(), 2);
    assert_eq!(r.added.len(), 2);
    assert!(r.connected);
    assert_eq!(r.points_before, r.points_after);
    // Independent pob2-tree check: the final allocation keeps every node (nothing orphaned).
    let base: &EffectiveTree = &snap.sets[usize::from(snap.weapon_set.clamp(1, 2) - 1)].effective;
    let g = &base.ctx.graph;
    let mut alloc = base.alloc.clone();
    for n in &r.removed {
        assert!(base.is_allocated(g.index(n.id).unwrap()));
        alloc.nodes.remove(&n.id);
    }
    for n in &r.added {
        assert!(!base.is_allocated(g.index(n.id).unwrap()));
        alloc.nodes.insert(n.id, 0);
    }
    let items = TreeItems::from_doc(pack(), g, parser(), &snap.doc);
    let t = EffectiveTree::build(&base.ctx, parser(), alloc.clone(), &items, base.options.clone());
    let got: BTreeSet<u32> = t.allocated().into_iter().map(|i| g.hash(i)).collect();
    assert!(alloc.nodes.keys().all(|h| got.contains(h)));
    assert_eq!(t.points.allocated, base.points.allocated);
    let w = whatif(&eng, &snap, &r.edits, &WhatifOptions { stats: vec!["EnergyShield".into()], ..Default::default() }).unwrap();
    assert_eq!(w.after["EnergyShield"].unwrap().to_bits(), r.after.to_bits());
    let r1 = optimize_respec(&eng, &snap, &RespecOptions { threads: 1, ..opts }, &ctl).unwrap();
    assert_eq!(r1, r);

    // K=2 Life respec on moonlaif: only the 1st swap strictly improves Life (+92 from refunding
    // Enhanced Barrier); the solver must keep the strictly-improving 1-point prefix instead of
    // padding with a 2nd 0-gain arbitrary-hash swap.
    let life_opts = RespecOptions { points: 2, stat: "Life".into(), threads: 4, ..Default::default() };
    let r_life = optimize_respec(&eng, &snap, &life_opts, &ctl).unwrap();
    assert!(r_life.improved && r_life.after > r_life.before, "{} -> {}", r_life.before, r_life.after);
    assert_eq!(r_life.removed.len(), 1, "must not pad with 0-gain 2nd swap: {:?}", r_life.removed);
    assert_eq!(r_life.added.len(), 1, "must not pad with 0-gain 2nd swap: {:?}", r_life.added);
    assert!(r_life.connected && r_life.points_before == r_life.points_after);
    // EHP stat selector (TotalEHP) must evaluate EHP instead of returning 0.0.
    let ehp_opts = RespecOptions { points: 2, stat: "TotalEHP".into(), threads: 4, ..Default::default() };
    let r_ehp = optimize_respec(&eng, &snap, &ehp_opts, &ctl).unwrap();
    assert!(r_ehp.before > 0.0, "TotalEHP before must be positive, got {}", r_ehp.before);
    assert!(r_ehp.improved && r_ehp.after > r_ehp.before, "TotalEHP {} -> {}", r_ehp.before, r_ehp.after);
    assert!(r_ehp.connected && r_ehp.points_before == r_ehp.points_after);
    assert!(optimize_respec(&eng, &snap, &RespecOptions { points: 0, ..Default::default() }, &ctl).is_err());
}
