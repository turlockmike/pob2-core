//! End-to-end proof that `pob-redux`'s `pob-engine` crate runs entirely on pure-Rust `pob2-core`
//! with ZERO LuaJIT (`mlua` removed from Cargo.toml).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use pob_engine::{EngineConfig, EngineHandle, EnginePool};
use serde_json::{json, Value};

fn moonlaif_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/moonlaif.char.json")
}

fn test_cfg() -> EngineConfig {
    let user_dir = std::env::temp_dir().join(format!("pob-redux-pob2core-{}", std::process::id()));
    EngineConfig { pob_root: PathBuf::new(), user_dir, cache_dir: None, data_dir: None }
}

#[test]
fn zero_luajit_moonlaif_tree_stats_skills_items_and_nodepower() {
    let cfg = test_cfg();
    let handle = EngineHandle::spawn(cfg.clone());
    handle.wait_ready().expect("engine booted");

    // 1. Confirm pure-Rust pob2-core backend with zero LuaJIT.
    let ping = handle.call("ping", Value::Null).unwrap().result;
    assert_eq!(ping["ok"], true);
    assert_eq!(ping["backend"], "pob2-core");
    assert_eq!(ping["luajit"], false);
    assert!(handle.eval("return 1 + 1").is_err(), "Lua eval must be disabled");

    let ver = handle.call("version", Value::Null).unwrap().result;
    assert_eq!(ver["game"], "poe2");
    let has_1_0 = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs/poe2-1_0.pack").is_file();
    let expected_latest = if has_1_0 { "1_0" } else { "0_5" };
    assert_eq!(ver["latestTreeVersion"], expected_latest);
    let tree_versions = ver["treeVersions"].as_array().expect("treeVersions array");
    assert!(tree_versions.iter().any(|v| v == "0_5"), "treeVersions missing 0_5: {tree_versions:?}");
    if has_1_0 {
        assert!(tree_versions.iter().any(|v| v == "1_0"), "treeVersions missing 1_0: {tree_versions:?}");
    }

    // 2. Load moonlaif.char.json directly via PoB Redux's `load_build_file`.
    let moonlaif = moonlaif_path();
    let moonlaif_path = moonlaif.to_string_lossy().into_owned();
    let info = handle
        .call("load_build_file", json!({ "path": moonlaif_path }))
        .unwrap()
        .result;
    assert_eq!(info["className"], "Witch");
    assert_eq!(info["ascendClassName"], "Lich");
    assert_eq!(info["level"], 97);
    assert_eq!(info["treeVersion"], "0_5");

    // 3. Stats & Sidebar (exact parity with moonlaif oracle anchors).
    let stats = handle
        .call("get_stats", json!({ "fields": ["Life", "EnergyShield", "Spirit", "TotalEHP", "FullDPS"] }))
        .unwrap()
        .result["stats"]
        .clone();
    assert_eq!(stats["Life"].as_f64(), Some(1747.0));
    assert_eq!(stats["EnergyShield"].as_f64(), Some(10404.0));
    assert_eq!(stats["Spirit"].as_f64(), Some(451.0));
    assert!(stats["TotalEHP"].as_f64().unwrap() > 30000.0);
    assert!(stats["FullDPS"].as_f64().unwrap() > 100000.0);

    let sidebar = handle.call("get_sidebar", Value::Null).unwrap().result;
    let rows = sidebar["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["stat"] == "Life" && r["rhs"] == "1747"), "sidebar missing Life=1747");
    assert!(rows.iter().any(|r| r["stat"] == "EnergyShield" && r["rhs"] == "10404"), "sidebar missing ES=10404");
    assert!(rows.iter().any(|r| r["stat"] == "FullDPS"), "sidebar missing FullDPS");

    // 4. Passive tree state, hover delta, allocate/deallocate, undo/redo.
    let tree = handle.call("get_tree_state", Value::Null).unwrap().result;
    assert_eq!(tree["treeVersion"], "0_5");
    assert_eq!(tree["allocatedNodeCount"], 128);
    assert_eq!(tree["sockets"].as_array().unwrap().len(), 5);
    assert!(!tree["grantedNodes"].as_array().unwrap().is_empty(), "anoint granted node expected");

    let hover = handle.call("node_hover", json!({ "id": 752 })).unwrap().result;
    assert_eq!(hover["allocated"], false);
    assert!(!hover["path"].as_array().unwrap().is_empty());

    let compare = handle.call("node_compare", json!({ "id": 1433 })).unwrap().result;
    assert_eq!(compare["allocated"], true);
    assert!(compare["changes"].as_u64().unwrap() >= 1);

    let after_dealloc = handle.call("dealloc_node", json!({ "id": 17229 })).unwrap().result;
    assert_eq!(after_dealloc["allocatedNodeCount"], 127);
    let after_undo = handle.call("tree_undo", Value::Null).unwrap().result;
    assert_eq!(after_undo["allocatedNodeCount"], 128);
    let after_redo = handle.call("tree_redo", Value::Null).unwrap().result;
    assert_eq!(after_redo["allocatedNodeCount"], 127);
    let _ = handle.call("tree_undo", Value::Null).unwrap();

    // 5. Skills & Items.
    let skills = handle.call("get_skills", Value::Null).unwrap().result;
    assert_eq!(skills["socketGroups"].as_array().unwrap().len(), 10);

    let slots = handle.call("list_slots", Value::Null).unwrap().result;
    assert!(slots["slots"].as_array().unwrap().len() >= 17);
    let items = handle.call("get_items", Value::Null).unwrap().result;
    assert_eq!(items["items"].as_array().unwrap().len(), 20); // 15 equipped gear + 5 socketed jewels

    // 6. Export share-code -> reload via `load_build_code` -> identical Life & ES!
    let code = handle.call("save_build_code", Value::Null).unwrap().result["code"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(handle.call("code_game", json!({ "code": code })).unwrap().result["game"], "poe2");
    let reloaded = handle.call("load_build_code", json!({ "code": code })).unwrap().result;
    assert_eq!(reloaded["className"], "Witch");
    let stats_after = handle
        .call("get_stats", json!({ "fields": ["Life", "EnergyShield", "Spirit"] }))
        .unwrap()
        .result["stats"]
        .clone();
    assert_eq!(stats_after["Life"].as_f64(), Some(1747.0));
    assert_eq!(stats_after["EnergyShield"].as_f64(), Some(10404.0));
    assert_eq!(stats_after["Spirit"].as_f64(), Some(451.0));

    // 7. Multi-threaded Node Power sweep through `pool::power_scan_with` (ZERO LuaJIT!).
    let pool = EnginePool::new(cfg, 8);
    let ticks = AtomicUsize::new(0);
    let power = pob_engine::pool::power_scan_with(&handle, &pool, Some("Life"), Some(3.0), &|_, _| {
        ticks.fetch_add(1, Ordering::Relaxed);
    }, &|_| {})
    .expect("node power scan succeeded");
    assert!(ticks.load(Ordering::Relaxed) >= 2);
    assert_eq!(power["stat"], "Life");
    assert!(!power["nodes"].as_object().unwrap().is_empty(), "node power map populated");
    assert!(!power["report"].as_array().unwrap().is_empty(), "node power report populated");
    println!(
        "PROOF OK: boot={}ms, nodes_scored={}, report_rows={}, nodepower_ms={:.1}ms, top={:?}",
        handle.status().boot_ms.unwrap_or(0),
        power["nodes"].as_object().unwrap().len(),
        power["report"].as_array().unwrap().len(),
        power["ms"].as_f64().unwrap_or(0.0),
        power["report"].as_array().unwrap().first(),
    );

    handle.shutdown();
}

#[test]
fn phase10_daily_driver_realism_combo_optimize_encyclopedia_clipboard_and_build_export() {
    let cfg = test_cfg();
    let handle = EngineHandle::spawn(cfg);
    handle.wait_ready().expect("engine booted");

    let moonlaif = moonlaif_path();
    let moonlaif_path = moonlaif.to_string_lossy().into_owned();
    let _ = handle.call("load_build_file", json!({ "path": moonlaif_path })).unwrap();

    // 1. Realism layer: 4-profile survival, resources, geometry, red flags
    let realism = handle.call("pob2_realism", json!({ "scenario": "single-boss", "slam_interval": 4 })).unwrap().result;
    assert!(realism["survival"]["red_flash_slam"]["guaranteed_max_hit"]["physical"].as_f64().unwrap() > 10000.0);
    assert!(realism["survival"]["pack_swarm"]["es_recharge_active_in_swarm"] == false);
    assert!(realism["resources"]["boss_life_flask_reserve"].as_f64().unwrap() > 0.0);

    // 2. Auto-Combo + APL
    let combo = handle.call("pob2_combo", json!({ "window": 30 })).unwrap().result;
    assert!(combo["sustained_dps"].as_f64().unwrap() > 100000.0);
    assert!(!combo["skills"].as_array().unwrap().is_empty());

    // 3. Optimizers (5-Link + K-Point Respec) + Apply + Undo
    let opt_respec = handle
        .call("pob2_optimize", json!({ "kind": "respec", "points": 2, "stat": "FullDPS", "gate": true }))
        .unwrap()
        .result;
    assert_eq!(opt_respec["kind"], "respec");
    assert_eq!(opt_respec["respec"]["connected"], true);
    if opt_respec["improved"] == true {
        let edits = opt_respec["edits"].clone();
        let _ = handle.call("pob2_apply_edits", json!({ "edits": edits })).unwrap();
        let _ = handle.call("tree_undo", Value::Null).unwrap();
    }

    // 4. Offline PoE2 0.5.5 Encyclopedia + PoE1 Trap Checker
    let enc = handle.call("pob2_encyclopedia", json!({ "query": "deflect" })).unwrap().result;
    assert!(!enc["results"].as_array().unwrap().is_empty());
    let trap = handle.call("pob2_encyclopedia", json!({ "check_trap": "Spell Suppression" })).unwrap().result;
    assert_eq!(trap["ok"], false);
    assert!(!trap["traps"].as_array().unwrap().is_empty());

    // 5. PoE2 Ctrl+C clipboard item preview + slot auto-detect + Scorecard diff
    let clip = "Item Class: Rings\nRarity: Rare\nStorm Coil\nRuby Ring\n--------\nItem Level: 82\n--------\n+30% to Fire Resistance (implicit)\n--------\n+80 to maximum Life\n+40% to Cold Resistance\n";
    let prev = handle.call("item_preview", json!({ "raw": clip, "generation": 1 })).unwrap().result;
    assert_eq!(prev["slots"][0]["slot"], "Ring 1");
    assert!(!prev["tooltip"]["lines"].as_array().unwrap().is_empty());

    // 6. Calcs sections + real breakdown_tree cell drill-down + 1-based sidebar breakdown
    let calcs = handle.call("calc_sections", json!({ "actor": "player" })).unwrap().result;
    assert!(calcs["sections"].as_array().unwrap().len() >= 4);
    let cell_bd = handle.call("calc_cell_breakdown", json!({ "section": 4, "sub": 1, "row": 1, "col": 1 })).unwrap().result;
    assert!(!cell_bd["sections"].as_array().unwrap().is_empty());

    // 7. Lossless GGG .build export
    let ggg_exp = handle.call("export_game_build", json!({})).unwrap().result;
    let b_json = ggg_exp["files"][0]["json"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(b_json).expect("valid GGG .build JSON");
    assert!(parsed.is_object() && b_json.len() > 200);

    // 8. Skills gem colors + real minion/FullDPS gem_toggle_dps + sidebar formatting
    let skills = handle.call("get_skills", json!({})).unwrap().result;
    let g4_gems = skills["socketGroups"][3]["gems"].as_array().unwrap();
    assert!(g4_gems.iter().all(|g| g["color"].as_str().is_some() && g["socketColour"].as_str().is_some()));

    let toggle = handle.call("gem_toggle_dps", json!({ "groupIndex": 4 })).unwrap().result;
    eprintln!("Group 4 gem_toggle_dps: {}", serde_json::to_string(&toggle).unwrap());
    let g4_worths = toggle["gems"].as_array().unwrap();
    let active_worth = g4_worths[0]["worth"].as_f64().unwrap();
    assert!(active_worth > 50_000.0, "expected Gargantuan Wasp worth > 50k, got {active_worth}");
    let max_support_worth = g4_worths[1..]
        .iter()
        .filter_map(|x| x["worth"].as_f64())
        .fold(0.0_f64, f64::max);
    assert!(max_support_worth > 50_000.0, "expected Infernal Legion support worth > 50k, got {max_support_worth}");

    let sb = handle.call("get_sidebar", json!({})).unwrap().result;
    let rows = sb["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["lhs"] == "Infernal Legion Ignite"), "missing Infernal Legion Ignite row");
    assert!(rows.iter().any(|r| r["lhs"] == "Full DPS"), "missing Full DPS row");
    assert!(rows.iter().any(|r| r["lhs"] == "Minion Crit Bonus" && r["rhs"].as_str().unwrap_or("").starts_with('+')));
    assert!(!rows.iter().any(|r| r["lhs"] == "Crit Bonus" && r["rhs"] == "2%"));
    let warns = sb["warnings"].as_array().unwrap();
    assert!(!warns.iter().any(|w| w.as_str() == Some("no modifier form matched")));

    handle.shutdown();
}
