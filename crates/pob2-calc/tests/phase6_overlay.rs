//! CAP-09 §4 / §5 overlays (`pob2_calc::overlay::whatif`) against the Lua oracle:
//!
//! 1. the empty overlay is an exact zero; request errors carry the oracle's codes / messages;
//! 2. the 45 moonlaif oracle what-if nodes (40 unallocated + 5 allocated) and every what-if row
//!    of `fixtures/adversarial/phase6_adversarial.oracle.json` match the oracle (`rel <= 1e-9`,
//!    `1e-6` for EHP selectors) **and** pass `debug_verify` (0 `cache.reuse_mismatch`);
//! 3. the 5-Dimension Scorecard and the Red Flags trigger on real constraint breaks;
//! 4. warm N150 item-swap latency (rare and unique replacement, full Scorecard + Red Flags).

mod common;

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use common::*;
use pob2_calc::fulldps::FullDpsSelection;
use pob2_calc::model::{import, BuildDoc, ConfigValue, ImportOptions};
use pob2_calc::overlay::{edits_from_json, overlay_full_dps, WhatifPath};
use pob2_calc::{whatif, BaseSnapshot, BuildOptions, Engine, OverlayEdit, Phase2Options, SkillCatalog, WhatifOptions, WhatifResult};
use serde_json::Value as J;

const MOONLAIF_ORACLE: &str = "fixtures/snapshots/moonlaif.phase6.oracle.json";
const ADV_ORACLE: &str = "fixtures/adversarial/phase6_adversarial.oracle.json";

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

// @spec CAP-09#5
fn engine() -> Engine<'static> {
    Engine { pack: pack(), game: game(), parser: parser(), tree: tree_data(), cat: catalog() }
}

// @spec CAP-12#4
fn moonlaif_oracle() -> &'static J {
    static O: OnceLock<J> = OnceLock::new();
    O.get_or_init(|| json(MOONLAIF_ORACLE))
}

// @spec CAP-12#4
fn adv_oracle() -> &'static J {
    static O: OnceLock<J> = OnceLock::new();
    O.get_or_init(|| json(ADV_ORACLE))
}

/// Oracle unit options: main group, `enemyIsBoss` preset (weapon set left to the BuildDoc).
// @spec CAP-09#6.2, CAP-10#6.7
fn unit_opts(main: u32, boss: &str) -> Phase2Options {
    let mut build = BuildOptions::default();
    build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(boss.to_string()));
    Phase2Options { main_socket_group: Some(main), build, ..Default::default() }
}

/// Snapshot of a BuildDoc with an oracle unit's `setup`.
// @spec CAP-09#6.2
fn snapshot_of(doc: &BuildDoc, setup: &J) -> Arc<BaseSnapshot> {
    let main = setup["main"].as_u64().expect("setup.main") as u32;
    let boss = setup["enemyIsBoss"].as_str().unwrap_or("Pinnacle");
    let groups: Vec<u32> = setup["fulldps"].as_array().expect("setup.fulldps").iter().map(|v| v.as_u64().unwrap() as u32).collect();
    BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), doc, &unit_opts(main, boss), FullDpsSelection::Groups(groups))
}

// @spec CAP-12#4
fn moonlaif_doc() -> &'static BuildDoc {
    static D: OnceLock<BuildDoc> = OnceLock::new();
    D.get_or_init(|| {
        let text = String::from_utf8(bytes("fixtures/moonlaif.char.json")).expect("utf8");
        import(&text, Some(pack()), &ImportOptions::default()).expect("moonlaif imports")
    })
}

/// Moonlaif snapshot: main group 4, `enemyIsBoss = Pinnacle`, Full DPS groups {4}.
// @spec CAP-09#6.2
fn moonlaif_snap() -> &'static BaseSnapshot {
    static S: OnceLock<Arc<BaseSnapshot>> = OnceLock::new();
    S.get_or_init(|| snapshot_of(moonlaif_doc(), &moonlaif_oracle()["units"]["g4_whatif"]["setup"]))
}

/// The BuildDoc of one adversarial Phase 6 build.
// @spec CAP-12#4
fn adv_doc(build: &str) -> BuildDoc {
    let rel = adv_oracle()["builds"][build]["input"]["path"].as_str().expect("input path");
    let text = String::from_utf8(bytes(rel)).expect("utf8");
    import(&text, Some(pack()), &ImportOptions::default()).expect("adversarial build imports")
}

/// The snapshot of one adversarial `(build, unit)`.
// @spec CAP-09#6.2
fn adv_snap(build: &str, unit: &str) -> Arc<BaseSnapshot> {
    snapshot_of(&adv_doc(build), &adv_oracle()["builds"][build]["units"][unit]["setup"])
}

/// The overlay edits of one oracle row (`edits` list or single `edit`).
// @spec CAP-09#4
fn row_edits(row: &J) -> Vec<OverlayEdit> {
    let list: Vec<&J> = match row.get("edits").and_then(J::as_array) {
        Some(a) => a.iter().collect(),
        None => vec![&row["edit"]],
    };
    list.into_iter().flat_map(|e| edits_from_json(e).unwrap_or_else(|d| panic!("oracle edit {e} rejected: {}", d.message))).collect()
}

/// Selector keys of one oracle row.
// @spec CAP-09#4
fn row_stats(row: &J) -> Vec<String> {
    row["stats"].as_object().expect("row stats").keys().cloned().collect()
}

/// `true` when `a` and `b` agree within `tol` relative to `scale` (absolute floor `tol`).
// @spec CAP-12#6.3
fn close(a: f64, b: f64, tol: f64, scale: f64) -> bool {
    (a - b).abs() <= tol * scale.abs().max(1.0)
}

/// Compare one whatif result against one oracle row; returns the mismatch descriptions.
/// `before` / `after` are relative to their own magnitude; `delta` / `pct` relative to the
/// magnitude of the values they are computed from.
// @spec CAP-09#4, CAP-12#6.3
fn compare_row(tag: &str, r: &WhatifResult, row: &J) -> Vec<String> {
    let mut bad = Vec::new();
    for (stat, o) in row["stats"].as_object().unwrap() {
        let tol = if stat.contains("EHP") || stat.ends_with("MaximumHitTaken") { 1e-6 } else { 1e-9 };
        let ob = o["before"].as_f64().unwrap_or(0.0);
        let oa = o["after"].as_f64().unwrap_or(0.0);
        let od = o["delta"].as_f64().unwrap_or(0.0);
        let (b, a, d) = (r.before[stat].unwrap_or(f64::NAN), r.after[stat].unwrap_or(f64::NAN), r.delta[stat].unwrap_or(f64::NAN));
        let scale = ob.abs().max(oa.abs());
        let mut chk = |what: &str, ours: f64, theirs: f64, sc: f64| {
            if !close(ours, theirs, tol, sc) {
                bad.push(format!("{tag} {stat}.{what}: rust {ours} oracle {theirs}"));
            }
        };
        chk("before", b, ob, ob);
        chk("after", a, oa, oa);
        chk("delta", d, od, scale);
        match (r.pct[stat], o["pct"].as_f64()) {
            (None, None) => {}
            (Some(p), Some(q)) => {
                let sc = if ob != 0.0 { 100.0 * scale / ob.abs() } else { 1.0 };
                if !close(p, q, tol, sc) {
                    bad.push(format!("{tag} {stat}.pct: rust {p} oracle {q}"));
                }
            }
            (p, q) => bad.push(format!("{tag} {stat}.pct presence: rust {p:?} oracle {q:?}")),
        }
    }
    bad
}

/// The `cache.reuse_mismatch` diagnostics of a result.
// @spec CAP-09#6.2
fn reuse_mismatches(r: &WhatifResult) -> Vec<String> {
    r.diagnostics.iter().filter(|d| d.code == "cache.reuse_mismatch").map(|d| format!("{} {:?}", d.message, d.data)).collect()
}

/// Run every row with `debug_verify`; returns `(rows, oracle diffs, reuse mismatches)`.
// @spec CAP-09#4, CAP-09#6.2, CAP-12#6.3
fn run_rows(label: &str, snap: &BaseSnapshot, rows: &[J]) -> (usize, Vec<String>, Vec<String>) {
    let eng = engine();
    let (mut diffs, mut mism) = (Vec::new(), Vec::new());
    for row in rows {
        let tag = format!("{label}/{}", row["id"]);
        let edits = row_edits(row);
        let opts = WhatifOptions { stats: row_stats(row), debug_verify: true, ..Default::default() };
        let r = whatif(&eng, snap, &edits, &opts).unwrap_or_else(|d| panic!("{tag}: whatif failed: {} {}", d.code, d.message));
        if let Ok(dir) = std::env::var("P12_SNAP_DUMP") {
            // Phase 12 golden dumps: the general-path Full DPS, every field (diagnostics too).
            use std::io::Write;
            let f = overlay_full_dps(&eng, snap, &edits).map(|f| format!("{f:?}")).unwrap_or_else(|d| format!("err {}", d.code));
            let mut out = std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/overlay_{}.txt", label.replace(['/', '.'], "_"))).expect("dump");
            writeln!(out, "{tag}: {f}").expect("dump");
        }
        diffs.extend(compare_row(&tag, &r, row));
        mism.extend(reuse_mismatches(&r).into_iter().map(|m| format!("{tag} [{:?}]: {m}", r.path)));
    }
    (rows.len(), diffs, mism)
}

/// What-if row lists of an adversarial unit's results (list-valued results and `rows` of
/// sweeps whose rows carry `stats` maps).
// @spec CAP-09#4, CAP-09#9
fn whatif_row_sets(results: &J) -> Vec<(String, Vec<J>)> {
    let mut out = Vec::new();
    for (k, v) in results.as_object().unwrap() {
        let rows = match v {
            J::Array(a) => a.clone(),
            J::Object(o) if k != "candidates" => o.get("rows").and_then(J::as_array).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        if rows.first().is_some_and(|r| r["stats"].is_object() && (r.get("edits").is_some() || r.get("edit").is_some())) {
            out.push((k.clone(), rows));
        }
    }
    out
}

// @spec CAP-09#4, CAP-09#11
fn err_of(r: Result<WhatifResult, pob2_calc::data::Diagnostic>) -> (String, String) {
    match r {
        Ok(_) => ("<ok>".into(), "no error raised".into()),
        Err(d) => (d.code, d.message),
    }
}

/// `whatif` from JSON edits (oracle request shape); an edit-parse error is returned as is.
// @spec CAP-09#4, CAP-09#11
#[allow(clippy::result_large_err)] // returns the engine's own `Diagnostic` error unchanged
fn whatif_json(snap: &BaseSnapshot, edits: J, stats: &[&str], fulldps: bool) -> Result<WhatifResult, pob2_calc::data::Diagnostic> {
    let mut list = Vec::new();
    for e in edits.as_array().unwrap() {
        list.extend(edits_from_json(e)?);
    }
    whatif(&engine(), snap, &list, &WhatifOptions { stats: stats.iter().map(|s| s.to_string()).collect(), fulldps, debug_verify: true, ..Default::default() })
}

// @spec CAP-09#4, CAP-09#5, CAP-09#11
#[test]
fn empty_overlay_is_exact_zero_and_unknown_stat_errors() {
    let eng = engine();
    let snap = moonlaif_snap();
    let r = whatif(&eng, snap, &[], &WhatifOptions { scorecard: true, debug_verify: true, ..Default::default() }).expect("empty overlay");
    assert_eq!(r.path, Some(WhatifPath::Base));
    assert_eq!(r.before.len(), 10);
    for (k, d) in &r.delta {
        assert_eq!(d.map(f64::to_bits), Some(0.0f64.to_bits()), "empty overlay delta of {k}");
        assert_eq!(r.before[k].map(f64::to_bits), r.after[k].map(f64::to_bits), "empty overlay before == after for {k}");
    }
    // The empty overlay equals the oracle's base row exactly as the oracle reports it.
    let base = &moonlaif_oracle()["units"]["g4_whatif"]["setup"]["base"];
    let diffs = compare_row("moonlaif/base", &r, &serde_json::json!({ "stats": base }));
    assert!(diffs.is_empty(), "base row vs oracle:\n{}", diffs.join("\n"));
    let sc = r.scorecard.as_ref().expect("scorecard");
    assert_eq!(sc.dimensions.len(), 5);
    for dim in &sc.dimensions {
        assert_eq!(dim.verdict.as_deref(), Some("same"), "empty overlay verdict of {}", dim.dimension);
        for m in &dim.metrics {
            if let Some(d) = m.delta {
                assert_eq!(d.to_bits(), 0.0f64.to_bits(), "scorecard delta of {}", m.stat);
            }
        }
    }
    assert!(reuse_mismatches(&r).is_empty());

    // Unknown selector.
    let (code, msg) = err_of(whatif(&eng, snap, &[], &WhatifOptions { stats: vec!["NotARealStat".into()], ..Default::default() }));
    assert_eq!((code.as_str(), msg.as_str()), ("sweep.unknown_stat", "unknown stat selector NotARealStat"));

    // The oracle's error cases (moonlaif `g4_sweeps.errors` and p6_03 `spark.errors`).
    let cases = |unalloc: u32, plain: u32, group: u32| {
        vec![
            ("unknown_stat", serde_json::json!([]), vec!["NoSuchStat"], true),
            ("stat_needs_fulldps", serde_json::json!([]), vec!["FullDPS"], false),
            ("unknown_node", serde_json::json!([{"op": "add_nodes", "ids": [999999999]}]), vec!["AllDPS"], true),
            ("remove_unallocated", serde_json::json!([{"op": "remove_nodes", "ids": [unalloc]}]), vec!["AllDPS"], true),
            ("grant_no_recipe", serde_json::json!([{"op": "grant_passive", "node": plain}]), vec!["AllDPS"], true),
            ("unknown_edit_op", serde_json::json!([{"op": "frobnicate"}]), vec!["AllDPS"], true),
            (
                "two_replacements",
                serde_json::json!([{"op": "replace_item", "slot": "Amulet", "raw": "Rarity: NORMAL\nGold Amulet"}, {"op": "replace_item", "slot": "Ring 1", "raw": "Rarity: NORMAL\nRuby Ring"}]),
                vec!["AllDPS"],
                true,
            ),
            ("unknown_item_base", serde_json::json!([{"op": "replace_item", "slot": "Amulet", "raw": "Rarity: NORMAL\nNo Such Base"}]), vec!["AllDPS"], true),
            ("unknown_gem", serde_json::json!([{"op": "add_support", "group": group, "name": "No Such Support"}]), vec!["AllDPS"], true),
            ("no_socket_group", serde_json::json!([{"op": "set_main", "group": 999}]), vec!["AllDPS"], true),
        ]
    };
    let p6_03 = adv_snap("p6_03_item_rune_support_upgrades", "spark");
    let mut checked = 0;
    for (label, snap, expected, plain) in [
        ("moonlaif", snap, &moonlaif_oracle()["units"]["g4_sweeps"]["results"]["errors"], 229u32),
        ("p6_03", &*p6_03, &adv_oracle()["builds"]["p6_03_item_rune_support_upgrades"]["units"]["spark"]["results"]["errors"], 4739u32),
    ] {
        for (name, edits, stats, fd) in cases(4, plain, 1) {
            let (code, msg) = err_of(whatif_json(snap, edits, &stats, fd));
            let e = &expected[name];
            assert_eq!((code.as_str(), msg.as_str()), (e["code"].as_str().unwrap(), e["message"].as_str().unwrap()), "{label} error case {name}");
            checked += 1;
        }
    }
    // Invalid edits built directly.
    let bad = [
        (OverlayEdit::RemoveNodes { ids: vec![4] }, "overlay.invalid_edit"),
        (OverlayEdit::AddNodes { ids: vec![999_999_999], mode: 0 }, "sweep.unknown_node"),
        (OverlayEdit::ToggleFlask { slot: "Helmet".into() }, "overlay.invalid_edit"),
        (OverlayEdit::ToggleCharm { slot: "Charm 9".into() }, "overlay.invalid_edit"),
        (OverlayEdit::SetGem { group: 4, index: 99, gem: None, level: Some(20), quality: None, enabled: None }, "overlay.invalid_edit"),
        (OverlayEdit::AddCustomMod { line: "   ".into() }, "overlay.invalid_edit"),
        (OverlayEdit::ReplaceRune { slot: "Helmet".into(), socket: 99, rune: "None".into() }, "overlay.invalid_edit"),
    ];
    for (e, want) in bad {
        let (code, msg) = err_of(whatif(&eng, snap, std::slice::from_ref(&e), &WhatifOptions::default()));
        assert_eq!(code, want, "{e:?} -> {msg}");
        checked += 1;
    }
    println!("error cases: {checked} checked against the oracle codes / messages (incl. NotARealStat)");
}

// @spec CAP-09#4, CAP-09#6.2, CAP-12#6.3
#[test]
fn moonlaif_45_whatifs_match_oracle_and_debug_verify() {
    let wi = &moonlaif_oracle()["units"]["g4_whatif"]["results"];
    let mut rows: Vec<J> = wi["whatif_unalloc"].as_array().unwrap().clone();
    let alloc = wi["whatif_alloc"].as_array().unwrap();
    assert_eq!((rows.len(), alloc.len()), (40, 5));
    rows.extend(alloc.iter().cloned());
    let t = Instant::now();
    let (n, diffs, mism) = run_rows("moonlaif", moonlaif_snap(), &rows);
    println!("moonlaif: {n} what-if rows x 10 stats, {} oracle diffs, {} cache.reuse_mismatch [{:.1} s]", diffs.len(), mism.len(), t.elapsed().as_secs_f64());
    assert!(diffs.is_empty(), "oracle diffs:\n{}", diffs.join("\n"));
    assert!(mism.is_empty(), "debug_verify:\n{}", mism.join("\n"));
    assert_eq!(n, 45);
}

// @spec CAP-09#4, CAP-09#6.1, CAP-09#6.2, CAP-09#9, CAP-12#6.3
#[test]
fn adversarial_p6_edits_match_oracle_and_debug_verify() {
    let o = adv_oracle();
    let (mut total, mut all_diffs, mut all_mism) = (0usize, Vec::new(), Vec::new());
    let mut ops = std::collections::BTreeSet::new();
    let t = Instant::now();
    for b in o["build_order"].as_array().unwrap().iter().filter_map(J::as_str) {
        let doc = adv_doc(b);
        for (u, unit) in o["builds"][b]["units"].as_object().unwrap() {
            let sets = whatif_row_sets(&unit["results"]);
            if sets.is_empty() {
                continue;
            }
            let snap = snapshot_of(&doc, &unit["setup"]);
            for (k, rows) in sets {
                for r in &rows {
                    ops.extend(row_edits(r).iter().map(OverlayEdit::op));
                }
                let (n, diffs, mism) = run_rows(&format!("{b}/{u}/{k}"), &snap, &rows);
                println!("  {b}/{u}/{k}: {n} rows, {} oracle diffs, {} cache.reuse_mismatch", diffs.len(), mism.len());
                total += n;
                all_diffs.extend(diffs);
                all_mism.extend(mism);
            }
        }
    }
    println!("adversarial: {total} what-if rows, ops {ops:?}, {} oracle diffs, {} cache.reuse_mismatch [{:.1} s]", all_diffs.len(), all_mism.len(), t.elapsed().as_secs_f64());
    assert!(all_diffs.is_empty(), "oracle diffs ({}):\n{}", all_diffs.len(), all_diffs.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
    assert!(all_mism.is_empty(), "debug_verify ({}):\n{}", all_mism.len(), all_mism.iter().take(30).cloned().collect::<Vec<_>>().join("\n"));
    for op in ["add_nodes", "remove_nodes", "replace_item", "replace_rune", "toggle_flask", "set_gem", "add_support", "set_config", "add_custom_mod", "grant_passive", "set_main"] {
        assert!(ops.contains(op), "oracle rows cover {op}");
    }
}

/// One debug-verified what-if (panics on an error or a `cache.reuse_mismatch`).
// @spec CAP-09#5, CAP-09#6.2
fn verified(snap: &BaseSnapshot, edits: &[OverlayEdit], scorecard: bool) -> WhatifResult {
    let r = whatif(&engine(), snap, edits, &WhatifOptions { scorecard, debug_verify: true, ..Default::default() }).unwrap_or_else(|d| panic!("{edits:?}: {} {}", d.code, d.message));
    let m = reuse_mismatches(&r);
    assert!(m.is_empty(), "{edits:?} [{:?}]: {}", r.path, m.join("\n"));
    r
}

/// An allocated attribute node of moonlaif whose choice is Int.
// @spec CAP-09#4
fn int_attribute_node() -> u32 {
    let d = moonlaif_doc();
    *d.passives.attribute_choices.iter().find(|(h, a)| **a == pob2_calc::model::Attribute::Int && d.passives.nodes.contains_key(h)).expect("an Int attribute node").0
}

// @spec CAP-09#4, CAP-09#6.1, CAP-09#6.2
#[test]
fn unit_edits_toggle_charm_attribute_choice_2h_debug_verify() {
    let snap = moonlaif_snap();
    let r = verified(snap, &[OverlayEdit::ToggleCharm { slot: "Charm 1".into() }], true);
    assert_eq!(r.path, Some(WhatifPath::Item));
    let r = verified(snap, &[OverlayEdit::ToggleFlask { slot: "Flask 1".into() }], true);
    assert_eq!(r.path, Some(WhatifPath::Item));
    let h = int_attribute_node();
    let r = verified(snap, &[OverlayEdit::SetAttributeChoice { node: h, attr: pob2_calc::model::Attribute::Str }], true);
    assert_eq!(r.path, Some(WhatifPath::Tree));
    let r = verified(snap, &[OverlayEdit::ReplaceItem { slot: "Weapon 1".into(), raw: "Rarity: NORMAL\nAshen Staff".into() }], true);
    assert_eq!(r.path, Some(WhatifPath::Item));
    println!("unit edits: ToggleCharm, ToggleFlask, SetAttributeChoice({h} -> Str), 2H staff over focus: 0 cache.reuse_mismatch");
}

// @spec CAP-09#5
#[test]
fn scorecard_and_red_flags_trigger_accurately() {
    let snap = moonlaif_snap();
    let codes = |r: &WhatifResult| r.red_flags.iter().map(|f| (f.code.clone(), f.subject.clone().unwrap_or_default())).collect::<Vec<_>>();
    let base = verified(snap, &[], true);
    assert!(base.red_flags.is_empty(), "moonlaif base has no red flags: {:?}", codes(&base));
    let r = verified(snap, &[OverlayEdit::ReplaceItem { slot: "Ring 1".into(), raw: "Rarity: NORMAL\nIron Ring".into() }], true);
    let sc = r.scorecard.as_ref().unwrap();
    let dims: Vec<&str> = sc.dimensions.iter().map(|d| d.dimension.as_str()).collect();
    assert_eq!(dims, ["damage", "ehp", "sustain", "resources", "speed"]);
    for d in &sc.dimensions {
        assert!(d.metrics.iter().any(|m| m.after.is_some()), "dimension {} populated", d.dimension);
        assert!(matches!(d.verdict.as_deref(), Some("better" | "worse" | "same" | "mixed")));
    }
    let ehp = sc.dimensions.iter().find(|d| d.dimension == "ehp").unwrap();
    let weakest: Vec<_> = ehp.metrics.iter().filter(|m| m.weakest == Some(true)).collect();
    assert_eq!(weakest.len(), 1);
    let low = ehp.metrics.iter().filter(|m| m.stat.ends_with("MaximumHitTaken")).filter_map(|m| m.after).fold(f64::INFINITY, f64::min);
    assert_eq!(weakest[0].after, Some(low), "weakest marks the lowest max hit");
    let c = codes(&r);
    for e in ["FireResist", "ColdResist", "LightningResist"] {
        assert!(c.contains(&("resist_uncapped".into(), e.into())), "resist_uncapped {e}: {c:?}");
    }
    let r = verified(snap, &[OverlayEdit::SetAttributeChoice { node: int_attribute_node(), attr: pob2_calc::model::Attribute::Str }], true);
    assert!(codes(&r).contains(&("attribute_unmet".into(), "Int".into())), "attribute_unmet Int: {:?}", codes(&r));
    let r = verified(snap, &[OverlayEdit::ReplaceItem { slot: "Amulet".into(), raw: "Rarity: NORMAL\nSolar Amulet".into() }], true);
    assert!(codes(&r).contains(&("attribute_unmet".into(), "Dex".into())), "attribute_unmet Dex: {:?}", codes(&r));
    // Moonlaif keeps 147 Spirit unreserved on a plain Rattling Sceptre (Spirit 368, oracle base 451),
    // so the break needs the spirit-less Ashen Staff (42 unreserved) plus a reservation-efficiency
    // loss: SpiritUnreserved = -9.
    let edits = [
        OverlayEdit::ReplaceItem { slot: "Weapon 1".into(), raw: "Rarity: NORMAL\nAshen Staff".into() },
        OverlayEdit::AddCustomMod { line: "25% reduced Spirit Reservation Efficiency of Skills".into() },
    ];
    let r = verified(snap, &edits, true);
    let sp = r.red_flags.iter().find(|f| f.code == "spirit_over_reserved");
    assert!(sp.is_some_and(|f| f.value.flatten().unwrap() < 0.0), "spirit_over_reserved: {:?}", codes(&r));
    println!("scorecard: 5 dimensions populated, weakest = {}; red flags: resist_uncapped x3, attribute_unmet Int + Dex, spirit_over_reserved", weakest[0].stat);
}

/// Median of 10 warm runs of 150 consecutive whatif calls: (ms per call, ms per N150).
// @spec CAP-09#5, CAP-09#6.1
fn bench(snap: &BaseSnapshot, edits: &[OverlayEdit], ehp: bool) -> (f64, f64) {
    let eng = engine();
    let opts = WhatifOptions { scorecard: true, ehp: Some(ehp), ..Default::default() };
    let call = || std::hint::black_box(whatif(&eng, snap, edits, &opts).expect("whatif"));
    for _ in 0..3 {
        call();
    }
    let mut runs = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        for _ in 0..150 {
            call();
        }
        runs.push(t.elapsed().as_secs_f64() * 1e3);
    }
    runs.sort_by(f64::total_cmp);
    let med = (runs[4] + runs[5]) / 2.0;
    (med / 150.0, med)
}

// @spec CAP-09#5, CAP-09#6.1, CAP-08#6.8
#[test]
fn item_swap_bench_rare_and_unique() {
    let snap = moonlaif_snap();
    let rare = OverlayEdit::ReplaceItem { slot: "Body Armour".into(), raw: "Rarity: RARE\nGrim Shell\nVile Robe\n+120 to maximum Energy Shield\n110% increased Energy Shield\n+70 to Spirit\n+40% to Cold Resistance\n+30% to Fire Resistance".into() };
    let unique = OverlayEdit::ReplaceItem { slot: "Ring 1".into(), raw: "Rarity: UNIQUE\nKalandra's Touch\nRing\nReflects opposite Ring".into() };
    for (label, e) in [("rare -> new rare (Body Armour)", &rare), ("unique Kalandra's Touch (Ring 1)", &unique)] {
        let path = verified(snap, std::slice::from_ref(e), true).path;
        for ehp in [true, false] {
            let (per, n150) = bench(snap, std::slice::from_ref(e), ehp);
            println!("item swap {label} [{path:?}] scorecard+red flags EHP {}: {per:.3} ms/call, N150 {n150:.1} ms (median of 10 warm runs)", if ehp { "on" } else { "off" });
        }
    }
}

// @spec CAP-09#4, CAP-09#5, CAP-09#6.2, CAP-08#6.3
#[test]
fn red2_b3_b4_w4_and_bifurcate_crit_regressions() {
    let eng = engine();
    let snap = moonlaif_snap();

    // B3: red_flags populated even when scorecard == false.
    let no_sc = whatif(
        &eng,
        snap,
        &[OverlayEdit::SetAttributeChoice { node: int_attribute_node(), attr: pob2_calc::model::Attribute::Str }],
        &WhatifOptions { stats: vec!["Life".into(), "Int".into()], scorecard: false, debug_verify: true, ..Default::default() },
    )
    .expect("whatif");
    assert!(no_sc.scorecard.is_none());
    assert!(no_sc.red_flags.iter().any(|f| f.code == "attribute_unmet" && f.subject.as_deref() == Some("Int")), "{:?}", no_sc.red_flags);

    // B4: SetFullDps overlay on a base snapshot with NO saved Full DPS groups enables FullDPS.
    let mut no_fd_doc = moonlaif_doc().clone();
    for s in &mut no_fd_doc.skill_sets {
        for g in &mut s.groups {
            g.include_in_full_dps = false;
        }
    }
    let no_fd_snap = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), &no_fd_doc, &unit_opts(4, "Pinnacle"), FullDpsSelection::Saved);
    let fd_res = whatif(
        &eng,
        &no_fd_snap,
        &[OverlayEdit::SetFullDps { groups: vec![4] }],
        &WhatifOptions { stats: vec!["FullDPS".into()], fulldps: true, scorecard: false, debug_verify: true, ..Default::default() },
    )
    .expect("set_fulldps whatif");
    assert_eq!(fd_res.before["FullDPS"], Some(0.0));
    assert!(fd_res.after["FullDPS"].unwrap_or(0.0) > 0.0, "SetFullDps must enable FullDPS read: {:?}", fd_res.after);

    // W4: TreeEdit::apply preserves mode and relative edit order for same-node Remove + Add / Add + Remove.
    let alloc_node = int_attribute_node();
    let readd = whatif(
        &eng,
        snap,
        &[OverlayEdit::RemoveNodes { ids: vec![alloc_node] }, OverlayEdit::AddNodes { ids: vec![alloc_node], mode: 1 }],
        &WhatifOptions { stats: vec!["Int".into()], fulldps: false, debug_verify: true, ..Default::default() },
    )
    .expect("remove then re-add mode 1");
    assert_eq!(readd.delta["Int"], Some(0.0), "re-added in weapon set 1 stays active in set 1: {:?}", readd.delta);
    let readd_ws2 = whatif(
        &eng,
        snap,
        &[OverlayEdit::RemoveNodes { ids: vec![alloc_node] }, OverlayEdit::AddNodes { ids: vec![alloc_node], mode: 2 }],
        &WhatifOptions { stats: vec!["Int".into()], fulldps: false, debug_verify: true, ..Default::default() },
    )
    .expect("remove then re-add mode 2");
    assert!(readd_ws2.delta["Int"].unwrap_or(0.0) < 0.0, "re-added in weapon set 2 is inactive in set 1: {:?}", readd_ws2.delta);
    let add_then_rm = whatif(
        &eng,
        snap,
        &[OverlayEdit::AddNodes { ids: vec![alloc_node], mode: 1 }, OverlayEdit::RemoveNodes { ids: vec![alloc_node] }],
        &WhatifOptions { stats: vec!["Int".into()], fulldps: false, debug_verify: true, ..Default::default() },
    )
    .expect("add then remove");
    assert!(add_then_rm.delta["Int"].unwrap_or(0.0) < 0.0, "add then remove removes node: {:?}", add_then_rm.delta);

    // Unseen Oracle #1: BifurcateCrit (Garukhan's Resolve) bifurcates CritChance & CritMultiplier.
    let fb_snap = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), moonlaif_doc(), &unit_opts(5, "Pinnacle"), FullDpsSelection::None);
    let bif = whatif(
        &eng,
        &fb_snap,
        &[OverlayEdit::AddCustomMod { line: "Bifurcates Critical Hits".into() }],
        &WhatifOptions { stats: vec!["CritChance".into(), "CritMultiplier".into(), "CombinedDPS".into()], fulldps: false, debug_verify: true, ..Default::default() },
    )
    .expect("bifurcate crit whatif");
    let p_before = bif.before["CritChance"].unwrap();
    let p_after = bif.after["CritChance"].unwrap();
    assert!(p_before > 0.0 && p_before < 100.0, "need non-trivial base crit: {p_before}");
    let want_p = (1.0 - (1.0 - p_before / 100.0).powi(2)) * 100.0;
    assert!((p_after - want_p).abs() < 1e-9, "CritChance {p_after} != expected {want_p} (before {p_before})");
    assert!(bif.after["CritMultiplier"].unwrap() > bif.before["CritMultiplier"].unwrap(), "CritMultiplier increases on BifurcateCrit: {:?}", bif);
    assert!(bif.delta["CombinedDPS"].unwrap() > 0.0, "CombinedDPS increases on BifurcateCrit: {:?}", bif);
}

/// Phase 8 innate skills through `replace_item` overlays: another Rattling Sceptre keeps the
/// Skeletal Warriors group (and its supports) bound to Weapon 1; a club disables it; both pass
/// `debug_verify` (fast path == full recompute).
// @spec CAP-09#4, CAP-06#8
#[test]
fn replace_item_keeps_innate_skill_supports() {
    let snap = moonlaif_snap();
    let innate = |r: &WhatifResult| r.diagnostics.iter().filter(|d| d.code.starts_with("skill.innate_")).map(|d| d.code.clone()).collect::<Vec<_>>();
    let sceptre = "Rarity: NORMAL\nRattling Sceptre\nImplicits: 1\nGrants Skill: Level 18 Skeletal Warrior Minion";
    let r = verified(snap, &[OverlayEdit::ReplaceItem { slot: "Weapon 1".into(), raw: sceptre.into() }], false);
    assert!(innate(&r).is_empty(), "same innate skill: no rebind / unbind: {:?}", innate(&r));
    let r = verified(snap, &[OverlayEdit::ReplaceItem { slot: "Weapon 1".into(), raw: "Rarity: NORMAL\nWooden Club".into() }], false);
    assert_eq!(innate(&r), ["skill.innate_unbound"], "club: innate group disabled");
    println!("innate: sceptre swap keeps group 1 bound; club swap -> skill.innate_unbound; 0 cache.reuse_mismatch");
}
