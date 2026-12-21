//! Automated 100% UI-coverage & standalone zero-`POB_REDUX_POB_ROOT` integration gate
//! for `pob-engine` backed by pure-Rust `pob2-core`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use pob_engine::{Engine, EngineConfig};
use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn moonlaif_path() -> PathBuf {
    repo_root().join("../../fixtures/moonlaif.char.json")
}

/// Boot the engine with an EMPTY `pob_root` to prove 100% standalone operation without
/// any legacy PoB2 install (`POB_REDUX_POB_ROOT`).
fn boot_standalone(tag: &str) -> Engine {
    let user_dir = std::env::temp_dir().join(format!("pob-redux-full-cov-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user_dir);
    let cfg = EngineConfig {
        pob_root: PathBuf::new(),
        user_dir,
        cache_dir: None,
        data_dir: None,
    };
    Engine::boot(cfg).expect("standalone Engine::boot without POB_REDUX_POB_ROOT must succeed")
}

/// Extract every RPC method name invoked via `call("...")`, `call<...>("...")`, or `engineCall("...")`
/// across all `.ts` and `.svelte` files in `src/`.
fn scan_frontend_rpc_calls(src_dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    fn walk(dir: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, out);
            } else if matches!(p.extension().and_then(|e| e.to_str()), Some("ts" | "svelte")) {
                let Ok(text) = std::fs::read_to_string(&p) else { continue };
                extract_calls(&text, out);
            }
        }
    }
    fn extract_calls(text: &str, out: &mut BTreeSet<String>) {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            // Look for `call(` or `call<...>(`, or `engineCall(` on raw ASCII bytes
            let matched_prefix = if bytes[i..].starts_with(b"engineCall(") {
                Some(i + "engineCall(".len())
            } else if bytes[i..].starts_with(b"call(") {
                let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if prev_ok { Some(i + "call(".len()) } else { None }
            } else if bytes[i..].starts_with(b"call<") {
                let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if prev_ok {
                    // Find matching `>(` while respecting nested `<...>`
                    let mut depth = 0usize;
                    let mut j = i + 4;
                    let mut found = None;
                    while j < bytes.len() {
                        match bytes[j] {
                            b'<' => depth += 1,
                            b'>' if j > 0 && bytes[j - 1] == b'=' => {
                                // Arrow function `=>` inside TS type parameter, not closing `>`
                            }
                            b'>' => {
                                depth = depth.saturating_sub(1);
                                if depth == 0 && bytes.get(j + 1) == Some(&b'(') {
                                    found = Some(j + 2);
                                    break;
                                }
                            }
                            b'\n' if depth == 0 => break,
                            _ => {}
                        }
                        j += 1;
                    }
                    found
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(mut pos) = matched_prefix {
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if bytes.get(pos) == Some(&b'"') {
                    let start = pos + 1;
                    let mut end = start;
                    while end < bytes.len() && (bytes[end].is_ascii_lowercase() || bytes[end].is_ascii_digit() || bytes[end] == b'_') {
                        end += 1;
                    }
                    if end > start && bytes.get(end) == Some(&b'"') {
                        out.insert(text[start..end].to_string());
                    }
                }
            }
            i += 1;
        }
    }
    walk(src_dir, &mut out);
    out
}

#[test]
fn every_frontend_rpc_method_is_supported_100_percent() {
    let eng = boot_standalone("scan");
    let supported: BTreeSet<String> = eng.method_names().unwrap().into_iter().collect();
    let frontend = scan_frontend_rpc_calls(&repo_root().join("src"));
    assert!(
        frontend.len() >= 200,
        "expected >= 200 frontend RPC calls in src/, found {}",
        frontend.len()
    );
    let missing: Vec<&String> = frontend.iter().filter(|m| !supported.contains(*m)).collect();
    eprintln!(
        "UI RPC COVERAGE GATE: {}/{} frontend methods supported (100% target), missing={:?}",
        frontend.len() - missing.len(),
        frontend.len(),
        missing
    );
    assert!(
        missing.is_empty(),
        "Frontend calls methods missing from pob-engine SUPPORTED_METHODS: {missing:?}"
    );
}

#[test]
fn standalone_pack_tree_json_and_keywords_without_pob_root() {
    let mut eng = boot_standalone("tree");
    let tree = eng.call("tree_json", &json!({ "version": "0_5" })).expect("tree_json");
    let nodes = tree["nodes"].as_object().expect("nodes object");
    let groups = tree["groups"].as_array().expect("groups array");
    let classes = tree["classes"].as_array().expect("classes array");
    assert!(nodes.len() > 4500, "expected >4500 nodes, got {}", nodes.len());
    assert!(groups.len() > 100, "expected >100 groups, got {}", groups.len());
    assert!(classes.len() >= 6, "expected >=6 PoE2 classes, got {}", classes.len());
    assert!(!tree["constants"]["orbitRadii"].as_array().unwrap().is_empty());
    assert!(!tree["constants"]["orbitAnglesByOrbit"].as_array().unwrap().is_empty());
    assert!(tree["min_x"].as_f64().unwrap() < tree["max_x"].as_f64().unwrap());
    let overlays = tree["nodeOverlay"].as_object().expect("nodeOverlay object");
    for k in ["Normal", "Notable", "Keystone", "Socket"] {
        assert!(overlays.contains_key(k), "nodeOverlay missing {k} (breaks node hit-testing r=0)");
    }

    let ver = eng.call("version", &json!({})).expect("version");
    if ver["treeVersions"].as_array().is_some_and(|vs| vs.iter().any(|v| v == "1_0")) {
        let tree_1_0 = eng.call("tree_json", &json!({ "version": "1_0" })).expect("tree_json 1_0");
        let nodes_1_0 = tree_1_0["nodes"].as_object().expect("1_0 nodes object");
        let groups_1_0 = tree_1_0["groups"].as_array().expect("1_0 groups array");
        let classes_1_0 = tree_1_0["classes"].as_array().expect("1_0 classes array");
        assert!(nodes_1_0.len() > 5000, "expected >5000 1_0 nodes, got {}", nodes_1_0.len());
        assert!(groups_1_0.len() > 2000, "expected >2000 1_0 groups, got {}", groups_1_0.len());
        assert!(classes_1_0.len() >= 10, "expected >=10 1_0 classes, got {}", classes_1_0.len());
        assert!(classes_1_0.iter().any(|c| c["name"] == "Duelist"), "1_0 classes missing Duelist");
        assert!(classes_1_0.iter().any(|c| c["name"] == "Shadow"), "1_0 classes missing Shadow");
        let overlays_1_0 = tree_1_0["nodeOverlay"].as_object().expect("1_0 nodeOverlay object");
        for k in ["Normal", "Notable", "Keystone", "Socket"] {
            assert!(overlays_1_0.contains_key(k), "1_0 nodeOverlay missing {k}");
        }
        assert_eq!(overlays_1_0["Normal"]["alloc"], "PSSkillFrameActive");
        assert_eq!(overlays_1_0["Notable"]["alloc"], "NotableFrameAllocated");
        assert_eq!(overlays_1_0["Keystone"]["alloc"], "KeystoneFrameAllocated");
        assert_eq!(overlays_1_0["Socket"]["alloc"], "JewelFrameAllocated");

        let manifest_path = repo_root().join("trees/poe2/1_0/web/manifest.json");
        if manifest_path.is_file() {
            let manifest: Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
            let assets = manifest["assets"].as_object().unwrap();
            let matched = nodes_1_0
                .values()
                .filter_map(|n| n["icon"].as_str())
                .filter(|ic| !ic.is_empty() && assets.contains_key(*ic))
                .count();
            assert!(matched >= 500, "expected >=500 1_0 node icons matching manifest.json, got {matched}");
        }
        assert!(classes_1_0.iter().all(|c| c.get("background").and_then(|b| b.get("image")).is_some()), "all 1_0 classes must have background.image");
        assert_eq!(
            nodes_1_0["53910"]["unlockNodes"],
            json!([5571]),
            "Oracle hidden node #53910 (Forbidden Path) must expose unlockNodes=[5571]"
        );
        let locked_hover = eng.call("node_hover", &json!({ "id": 53910 })).expect("node_hover 53910");
        assert!(
            locked_hover["blocked"].as_str().unwrap_or("").contains("The Unseen Path"),
            "Locked Oracle node hover must report missing unlock notable: {locked_hover}"
        );
    }

    let kw = eng.call("tree_keywords", &json!({})).expect("tree_keywords");
    assert!(kw["lines"].is_object(), "tree_keywords must include lines object");
    let kw_map = kw["keywords"].as_object().expect("tree_keywords.keywords object");
    assert!(kw_map.len() >= 30, "expected >=30 encyclopedia keywords, got {}", kw_map.len());
    let first_kw = kw_map.values().next().unwrap();
    assert!(first_kw["term"].is_string() && first_kw["definition"].is_string());
}

#[test]
fn uniques_sort_by_stat_increase_ranks_descending_and_filters_red_flags() {
    let mut eng = boot_standalone("uniques-rank");
    eng.call("load_build_file", &json!({ "path": moonlaif_path().to_string_lossy() }))
        .expect("load moonlaif");

    // 1. Sort Rings by Life increase descending (NOT alphabetical!)
    let life_rank = eng
        .call(
            "item_db_list",
            &json!({ "db": "unique", "slot": "Ring 1", "sortBy": "Life", "limit": 25 }),
        )
        .expect("item_db_list Life sort");
    let items = life_rank["items"].as_array().expect("items array");
    assert!(items.len() >= 5, "expected >=5 unique rings, got {}", items.len());
    assert!(!life_rank["types"].as_array().unwrap().is_empty());
    assert!(life_rank["types"][0]["type"].is_string() && life_rank["types"][0]["count"].is_u64());

    let deltas: Vec<f64> = items.iter().map(|it| it["delta"].as_f64().expect("numeric delta")).collect();
    for pair in deltas.windows(2) {
        assert!(
            pair[0] >= pair[1] - 1e-6,
            "expected Life deltas strictly descending, got {:?}",
            deltas
        );
    }
    eprintln!(
        "Top 5 Ring 1 uniques by Life Δ ({:.1} ms): {:?}",
        life_rank["rankMs"].as_f64().unwrap_or(0.0),
        items.iter().take(5).map(|x| (x["name"].as_str().unwrap(), x["delta"].as_f64().unwrap())).collect::<Vec<_>>()
    );
    let names: Vec<&str> = items.iter().map(|it| it["name"].as_str().unwrap()).collect();
    let mut sorted_alpha = names.clone();
    sorted_alpha.sort();
    assert_ne!(names, sorted_alpha, "Life-ranked uniques must not just be alphabetical!");

    // 2. Sort Helmets by FullDPS increase descending + verify hideRedFlags works
    let dps_rank = eng
        .call(
            "item_db_list",
            &json!({ "db": "unique", "slot": "Helmet", "sortBy": "FullDPS", "limit": 20 }),
        )
        .expect("item_db_list FullDPS sort");
    let dps_items = dps_rank["items"].as_array().unwrap();
    assert!(!dps_items.is_empty());
    let dps_deltas: Vec<f64> = dps_items.iter().map(|it| it["delta"].as_f64().unwrap()).collect();
    for pair in dps_deltas.windows(2) {
        assert!(pair[0] >= pair[1] - 1e-6, "expected FullDPS deltas descending, got {:?}", dps_deltas);
    }

    let safe_rank = eng
        .call(
            "item_db_list",
            &json!({ "db": "unique", "slot": "Helmet", "sortBy": "FullDPS", "hideRedFlags": true, "limit": 20 }),
        )
        .expect("item_db_list hideRedFlags");
    for it in safe_rank["items"].as_array().unwrap() {
        assert!(
            it["redFlags"].as_array().unwrap().is_empty(),
            "hideRedFlags=true leaked flagged item {}",
            it["name"]
        );
    }
}

#[test]
fn full_non_stub_crafting_compare_gearopt_party_and_trade() {
    let mut eng = boot_standalone("features");
    let path_str = moonlaif_path().to_string_lossy().to_string();
    eng.call("load_build_file", &json!({ "path": path_str })).expect("load moonlaif");

    // 1. Real pack-backed crafting: craft rare Ring, check affixes, rolls, corruptions, catalysts, customization
    let crafted = eng
        .call("craft_item", &json!({ "type": "Ring", "baseName": "Ruby Ring", "rarity": "RARE", "title": "Test Coil" }))
        .expect("craft_item");
    let cid = crafted["itemId"].as_u64().unwrap();
    let aff = eng.call("item_affixes", &json!({ "itemId": cid })).expect("item_affixes");
    assert_eq!(aff["crafted"], true);
    let prefix_opts = aff["prefixes"][0]["options"].as_array().unwrap();
    assert!(!prefix_opts.is_empty(), "expected real PoE2 prefix options from pack");
    let series_id = prefix_opts[0]["id"].as_str().unwrap();
    let rolls = eng
        .call("item_affix_rolls", &json!({ "itemId": cid, "table": "prefixes", "index": 1, "seriesId": series_id }))
        .expect("item_affix_rolls");
    assert!(!rolls["tiers"].as_array().unwrap().is_empty(), "expected real affix roll tiers");

    let corr = eng.call("item_corruptions", &json!({ "itemId": cid })).expect("item_corruptions");
    assert_eq!(corr["corruptible"], true);
    assert!(!corr["mods"].as_array().unwrap().is_empty(), "expected real Vaal corruption mods");

    let cat = eng.call("catalyst_info", &json!({ "itemId": cid })).expect("catalyst_info");
    assert_eq!(cat["usable"], true);
    assert_eq!(cat["names"].as_array().unwrap().len(), 12);

    let cust = eng.call("item_customization", &json!({ "itemId": cid })).expect("item_customization");
    assert!(cust["canQuality"].as_bool().unwrap());

    let mod_opts = eng.call("item_modifier_options", &json!({ "itemId": cid, "source": "prefix", "query": "life" })).expect("item_modifier_options");
    assert!(!mod_opts["options"].as_array().unwrap().is_empty());

    // 2. Persistent shared items
    let added = eng.call("add_shared_item", &json!({ "itemId": cid })).expect("add_shared_item");
    assert_eq!(added["items"].as_array().unwrap().len(), 1);
    let listed = eng.call("get_shared_items", &json!({})).expect("get_shared_items");
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    let removed = eng.call("remove_shared_item", &json!({ "index": 1 })).expect("remove_shared_item");
    assert!(removed["items"].as_array().unwrap().is_empty());

    // 3. Real build comparison suite
    let cmp = eng.call("compare_add", &json!({ "path": path_str, "label": "Baseline Copy" })).expect("compare_add");
    assert_eq!(cmp["entries"].as_array().unwrap().len(), 1);
    let csum = eng.call("compare_summary", &json!({})).expect("compare_summary");
    assert!(csum["rows"].as_array().unwrap().len() >= 15);
    let citems = eng.call("compare_items", &json!({})).expect("compare_items");
    assert!(!citems["rows"].as_array().unwrap().is_empty());
    let cskills = eng.call("compare_skills", &json!({})).expect("compare_skills");
    assert!(!cskills["rows"].as_array().unwrap().is_empty());
    let ctree = eng.call("compare_tree", &json!({})).expect("compare_tree");
    assert_eq!(ctree["gained"].as_array().unwrap().len(), 0);

    // 4. Parallel Gear Optimizer + Unique Jewels
    let go0 = eng.call("gear_opt_start", &json!({ "preset": "damage", "slots": ["Ring 1"] })).expect("gear_opt_start");
    assert_eq!(go0["done"], false);
    let go1 = eng.call("gear_opt_step", &json!({})).expect("gear_opt_step");
    assert_eq!(go1["done"], true);
    let go_res = eng.call("gear_opt_result", &json!({})).expect("gear_opt_result");
    assert_eq!(go_res["slots"].as_array().unwrap().len(), 1);

    let uj = eng.call("suggest_unique_jewels", &json!({ "preset": "damage", "limit": 5 })).expect("suggest_unique_jewels");
    assert!(!uj["suggestions"].as_array().unwrap().is_empty());

    // 5. Real Party + PoE2 Trade / Buy-Similar
    let party = eng.call("set_party_text", &json!({ "kind": "auras", "text": "Blasphemy 20" })).expect("set_party_text");
    assert_eq!(party["auras"]["text"], "Blasphemy 20");
    let bsi = eng.call("buy_similar_info", &json!({ "slot": "Helmet", "side": "mine" })).expect("buy_similar_info");
    assert!(!bsi["name"].as_str().unwrap().is_empty());
    let bsu = eng.call("buy_similar_url", &json!({ "slot": "Helmet", "side": "mine", "league": "Standard" })).expect("buy_similar_url");
    assert!(bsu["url"].as_str().unwrap().starts_with("https://www.pathofexile.com/trade2/search/poe2/"));
    let leagues = eng.call("trade_leagues", &json!({})).expect("trade_leagues");
    assert!(
        leagues["leagues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["id"] == "Conquerors of Wraeclast"),
        "trade_leagues must include PoE2 1.0 league: {leagues}"
    );

    let wtl = eng
        .call("weighted_trade_link", &json!({ "slotName": "Ring 1", "flux": true }))
        .expect("weighted_trade_link");
    assert_eq!(wtl["league"], "Conquerors of Wraeclast");
    assert_eq!(wtl["weighted"], true);
    assert_eq!(wtl["fluxEnabled"], true);
    assert!(
        !wtl["weights"].as_array().unwrap().is_empty(),
        "weighted_trade_link must return engine-computed marginal weights: {wtl}"
    );
    let wtl_url = wtl["tradeUrl"].as_str().unwrap();
    assert!(wtl_url.contains("trade2/search/poe2/Conquerors%20of%20Wraeclast"));
    assert!(wtl_url.contains("%22weight%22") || wtl_url.contains("weight"));

    // Jewel slot must honestly report weighted=false (never claim weighted success)
    let wtl_jewel = eng
        .call("weighted_trade_link", &json!({ "slotName": "Jewel 26725", "flux": true }))
        .expect("weighted_trade_link jewel");
    assert_eq!(wtl_jewel["weighted"], false);
    assert_eq!(wtl_jewel["fluxEnabled"], false);

    // Real non-vacuous regression test on `get_allies`: assert real non-zero Spirit & DPS/Spirit on moonlaif's minions/spectres!
    let allies = eng.call("get_allies", &json!({})).expect("get_allies");
    let combined_allies: Vec<&Value> = allies["minions"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(allies["spectres"].as_array().into_iter().flatten())
        .collect();
    assert!(!combined_allies.is_empty(), "expected minions/spectres in moonlaif: {allies}");
    let spirit_ally = combined_allies
        .iter()
        .find(|a| {
            a["spiritTotal"].as_f64().unwrap_or(0.0) > 0.0
                && a["combinedDps"].as_f64().unwrap_or(0.0) > 0.0
        })
        .unwrap_or_else(|| panic!("expected at least one DPS ally with spiritTotal > 0: {allies}"));
    assert!(
        spirit_ally["spiritEach"].as_f64().unwrap_or(0.0) > 0.0,
        "expected spiritEach > 0: {spirit_ally}"
    );
    assert!(
        spirit_ally["dpsPerSpirit"].as_f64().unwrap_or(0.0) > 0.0,
        "expected dpsPerSpirit > 0: {spirit_ally}"
    );
    let trows = eng.call("trade_rows", &json!({})).expect("trade_rows");
    assert!(trows["rows"].as_array().unwrap().len() >= 10);
    let tmods = eng.call("trade_mods", &json!({ "slotName": "Ring 1" })).expect("trade_mods");
    assert!(!tmods["mods"].as_array().unwrap().is_empty());
    let custom_browser: Value = eng.call("custom_mod_browser", &json!({})).expect("custom_mod_browser");
    assert!(!custom_browser["mods"].as_array().unwrap().is_empty());

    // 6. Encyclopedia drawer default open (empty search + All status) must succeed without BadArgs
    let enc_all: Value = eng
        .call("pob2_encyclopedia", &json!({ "limit": 40 }))
        .expect("pob2_encyclopedia default browse");
    assert!(!enc_all["results"].as_array().unwrap().is_empty());
    assert!(enc_all["total"].as_u64().unwrap() >= 30);
    assert_eq!(enc_all["patch"].as_str().unwrap(), "1.0.0");
}

#[test]
fn sets_specs_loadouts_slots_jewels_notes_power_and_game_build_import() {
    let mut eng = boot_standalone("ui-fixes");
    let path_str = moonlaif_path().to_string_lossy().to_string();
    eng.call("load_build_file", &json!({ "path": path_str })).expect("load moonlaif");

    // 1. Flask / Charm `set_slot_active` persists and toggles cleanly in `list_slots`.
    let slots0 = eng.call("list_slots", &json!({})).expect("list_slots");
    let charm1_before = slots0["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slot"] == "Charm 1")
        .unwrap()["active"]
        .as_bool()
        .unwrap();
    let slots1 = eng
        .call("set_slot_active", &json!({ "slot": "Charm 1", "active": !charm1_before }))
        .expect("set_slot_active toggle");
    let charm1_after = slots1["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slot"] == "Charm 1")
        .unwrap()["active"]
        .as_bool()
        .unwrap();
    assert_eq!(charm1_after, !charm1_before, "set_slot_active must toggle active state");

    // 2. Jewel radius index, keystone centers (From Nothing), `socket_nodes` geometry, and switchable node overrides.
    let ts = eng.call("get_tree_state", &json!({})).expect("get_tree_state");
    let ovs = ts["overrides"].as_object().expect("tree overrides object");
    assert_eq!(ovs["4739"]["name"], "Spell and Minion Damage");
    assert!(
        ovs["4739"]["stats"].as_array().unwrap().iter().any(|s| s.as_str().unwrap_or("").contains("Minion")),
        "Witch switchable node 4739 must expose minion stats: {:?}",
        ovs["4739"]
    );
    assert!(
        ovs["4739"]["icon"].as_str().unwrap_or("").ends_with(".dds"),
        "Witch switchable node 4739 must expose .dds icon: {:?}",
        ovs["4739"]
    );
    assert_eq!(ovs["22691"]["name"], "Minion Life");
    assert!(
        ovs["22691"]["stats"].as_array().unwrap().iter().any(|s| s.as_str().unwrap_or("") == "Minions have 10% increased maximum Life"),
        "Witch switchable node 22691 must expose Minion Life stats: {:?}",
        ovs["22691"]
    );
    assert!(
        ovs.values().any(|o| matches!(o["name"].as_str(), Some("Strength" | "Dexterity" | "Intelligence")) && o["icon"].as_str().unwrap_or("").ends_with(".dds")),
        "Attribute overrides should resolve real .dds icons: {ovs:?}"
    );
    let sockets = ts["sockets"].as_array().unwrap();
    let from_nothing = sockets
        .iter()
        .find(|s| s["name"].as_str().unwrap_or("").contains("From Nothing"))
        .expect("moonlaif has From Nothing jewel");
    let ri = from_nothing["radiusIndex"].as_u64().expect("radiusIndex populated");
    assert!(ri >= 1);
    assert!(!from_nothing["radiusKeystones"].as_array().unwrap().is_empty(), "keystone radius centers populated");
    let sn = eng
        .call("socket_nodes", &json!({ "id": from_nothing["nodeId"], "radiusIndex": ri }))
        .expect("socket_nodes");
    assert!(!sn["nodes"].as_array().unwrap().is_empty(), "socket_nodes must return real nodes in radius");

    // 3. `tree_power` FullDPS + pathPower + allocated flag + non-bogus delta string formatting.
    let tp_fd = eng
        .call("tree_power", &json!({ "stat": "FullDPS", "maxDepth": 2 }))
        .expect("tree_power FullDPS");
    let rows = tp_fd["report"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["allocated"] == true), "allocated nodes must be flagged in report");
    let best_unalloc = rows
        .iter()
        .filter(|r| r["allocated"] == false && r["power"].as_f64().unwrap_or(0.0) > 0.0)
        .max_by(|a, b| a["power"].as_f64().unwrap().total_cmp(&b["power"].as_f64().unwrap()))
        .expect("at least one positive FullDPS unallocated node");
    let pstr = best_unalloc["powerStr"].as_str().unwrap();
    assert!(
        pstr.contains('(') && pstr.ends_with("%)"),
        "FullDPS powerStr should show raw delta + percent, got {pstr}"
    );
    assert!(
        rows.iter().any(|r| {
            r["allocated"] == false
                && r["pathDist"].as_u64().unwrap_or(1) > 1
                && (r["pathPower"].as_f64().unwrap_or(0.0) - r["power"].as_f64().unwrap_or(0.0)).abs() > 1e-6
        }),
        "pathPower should reflect full-path gain, not just solo node value"
    );

    // 4. Item Sets, Skill Sets, Config Sets, Tree Specs, and Loadouts CRUD.
    let is_created = eng.call("create_item_set", &json!({ "title": "Boss Gear" })).expect("create_item_set");
    assert_eq!(is_created["itemSets"].as_array().unwrap().len(), 2);
    let is2_id = is_created["activeItemSet"].as_u64().unwrap();
    let is_ren = eng.call("rename_item_set", &json!({ "id": is2_id, "title": "Uber Gear" })).expect("rename_item_set");
    assert!(is_ren["itemSets"].as_array().unwrap().iter().any(|s| s["title"] == "Uber Gear"));
    let is_del = eng.call("delete_item_set", &json!({ "id": is2_id })).expect("delete_item_set");
    assert_eq!(is_del["itemSets"].as_array().unwrap().len(), 1);

    let ss_copied = eng.call("copy_skill_set", &json!({ "title": "Clear Skills" })).expect("copy_skill_set");
    assert_eq!(ss_copied["skillSets"].as_array().unwrap().len(), 2);
    let ss2_id = ss_copied["activeSkillSet"].as_u64().unwrap();
    let ss_del = eng.call("delete_skill_set", &json!({ "id": ss2_id })).expect("delete_skill_set");
    assert_eq!(ss_del["skillSets"].as_array().unwrap().len(), 1);

    let cs_created = eng.call("create_config_set", &json!({ "title": "Mapping Config" })).expect("create_config_set");
    assert_eq!(cs_created["sets"].as_array().unwrap().len(), 2);
    let cs2_id = cs_created["activeConfigSet"].as_u64().unwrap();
    let cs_del = eng.call("delete_config_set", &json!({ "id": cs2_id })).expect("delete_config_set");
    assert_eq!(cs_del["sets"].as_array().unwrap().len(), 1);

    let sp_copied = eng.call("copy_spec", &json!({ "title": "Level 100 Tree" })).expect("copy_spec");
    assert_eq!(sp_copied["specs"].as_array().unwrap().len(), 2);
    assert_eq!(sp_copied["activeSpec"], 2);
    let sp_sel = eng.call("select_spec", &json!({ "index": 1 })).expect("select_spec");
    assert_eq!(sp_sel["activeSpec"], 1);
    let sp_del = eng.call("delete_spec", &json!({ "index": 2 })).expect("delete_spec");
    assert_eq!(sp_del["specs"].as_array().unwrap().len(), 1);

    let lo_new = eng.call("copy_loadout", &json!({ "source": "Default", "name": "Pinnacle" })).expect("copy_loadout");
    assert_eq!(lo_new["active"], "Pinnacle");
    assert_eq!(lo_new["loadouts"].as_array().unwrap().len(), 2);
    let lo_sel = eng.call("select_loadout", &json!({ "name": "Default" })).expect("select_loadout");
    assert_eq!(lo_sel["active"], "Default");
    let lo_del = eng.call("delete_loadout", &json!({ "name": "Pinnacle" })).expect("delete_loadout");
    assert_eq!(lo_del["loadouts"].as_array().unwrap().len(), 1);

    // 5. Notes persist through XML export and re-import.
    eng.call("set_notes", &json!({ "text": "Phase 12 PoE2 notes test" })).expect("set_notes");
    let saved_xml = eng.call("save_build_xml", &json!({})).expect("save_build_xml")["xml"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(saved_xml.contains("Phase 12 PoE2 notes test"), "notes must persist in exported XML");
    eng.call("load_build_xml", &json!({ "xml": saved_xml })).expect("reload xml");
    let reloaded_notes = eng.call("get_notes", &json!({})).expect("get_notes");
    assert_eq!(reloaded_notes["text"], "Phase 12 PoE2 notes test");

    // 6. `export_game_build` -> `import_game_build` matches exact `GameBuildImportResult` wire shape.
    let exp_gb = eng.call("export_game_build", &json!({})).expect("export_game_build");
    let gb_json = exp_gb["files"][0]["json"].as_str().unwrap().to_string();
    let imp_gb = eng.call("import_game_build", &json!({ "json": gb_json, "name": "RoundTrip" })).expect("import_game_build");
    assert!(imp_gb["info"].is_object(), "import_game_build must return info object");
    assert!(imp_gb["allocated"].as_u64().unwrap() > 100);
    assert!(imp_gb["missingPassives"].is_array());
    assert!(imp_gb["missingSkills"].is_array());
    assert!(imp_gb["warnings"].is_array());
    assert!(imp_gb["skillGroups"].is_u64());
    assert!(imp_gb["gearItems"].is_u64());
    assert!(imp_gb["gearHints"].is_u64());

    // 7. `sanity_check` returns structured findings on builds with issues.
    let sc = eng.call("sanity_check", &json!({})).expect("sanity_check");
    assert!(sc["findings"].is_array());
    assert_eq!(
        sc["high"].as_u64().unwrap() + sc["medium"].as_u64().unwrap() + sc["low"].as_u64().unwrap(),
        sc["findings"].as_array().unwrap().len() as u64
    );
}

#[test]
fn ui_rendering_and_feature_contracts_on_moonlaif() {
    let mut eng = boot_standalone("ui-contracts-moonlaif");
    eng.call("load_build_file", &json!({ "path": moonlaif_path().to_string_lossy() }))
        .expect("load moonlaif.char.json");

    // Helper: every PoB color code emitted to Svelte <PobText> or pobColor() must use ^x / ^7, NEVER raw CSS #hex!
    let assert_pob_color = |ctx: &str, c: &str| {
        assert!(
            !c.starts_with('#') && (c.starts_with("^x") || c.starts_with('^')),
            "{ctx}: expected PoB color escape (^xRRGGBB or ^7), got raw CSS/invalid color {c:?}"
        );
    };

    // Helper: ItemFrame / PobTooltip contract — line 0 has sep:false (title), standalone sep:true has empty text!
    let assert_tooltip_contract = |ctx: &str, tt: &serde_json::Value| {
        let lines = tt["lines"].as_array().expect("tooltip lines array");
        assert!(lines.len() >= 3, "{ctx}: expected rich multi-line tooltip, got {} lines", lines.len());
        assert_eq!(lines[0]["sep"], false, "{ctx}: title line 0 must have sep:false so ItemFrame renders title");
        assert!(!lines[0]["text"].as_str().unwrap_or("").is_empty(), "{ctx}: title line 0 must be non-empty");
        assert!(
            lines.iter().any(|l| l["sep"] == true),
            "{ctx}: tooltip must contain a standalone sep:true after header"
        );
        for (i, l) in lines.iter().enumerate() {
            if l["sep"] == true {
                assert!(
                    l["text"].as_str().unwrap_or("").is_empty(),
                    "{ctx}: sep:true line {i} must not carry text (ItemFrame/PobTooltip drops it): {:?}",
                    l["text"]
                );
            }
        }
    };

    // 1. Flag a socket group with `includeInFullDPS: true` to prove `default_fulldps_param()` NEVER sends invalid "saved"!
    let skills = eng.call("get_skills", &json!({})).expect("get_skills");
    let groups = skills["socketGroups"].as_array().unwrap();
    let spectre_group = groups
        .iter()
        .find(|g| {
            g["gems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["name"].as_str().unwrap_or("").contains("Spectre"))
        })
        .expect("moonlaif has a Spectre socket group");
    let spectre_gi = spectre_group["index"].as_u64().unwrap() as u32;
    eng.call("set_socket_group", &json!({ "index": spectre_gi, "includeInFullDPS": true }))
        .expect("set_socket_group includeInFullDPS");
    // Ensure summary & tree_power succeed with saved FullDPS flags active!
    let sidebar = eng.call("get_sidebar", &json!({})).expect("get_sidebar with saved FullDPS");
    assert!(!sidebar["rows"].as_array().unwrap().is_empty());

    // 2. Skills gem_search: PoB colors (zero #d4af37!), tags, DPS upgrade ranking across dimensions!
    for field in ["FullDPS", "CombinedDPS", "TotalEHP"] {
        eng.call("set_skills_options", &json!({ "sortGemsByDPS": true, "sortGemsByDPSField": field }))
            .expect("set_skills_options");
        let cand = eng
            .call("gem_dps_candidates", &json!({ "groupIndex": spectre_gi }))
            .expect("gem_dps_candidates");
        assert!(cand["scored"].as_u64().unwrap_or(0) > 10, "expected scored supports for {field}");
        let search = eng
            .call(
                "gem_search",
                &json!({ "groupIndex": spectre_gi, "query": "", "limit": 30, "sortByDps": true }),
            )
            .expect("gem_search sortByDps");
        assert_eq!(search["field"], field);
        let rows = search["gems"].as_array().unwrap();
        assert!(!rows.is_empty(), "gem_search must return support gems for {field}");
        let mut saw_dps = false;
        let mut prev_dps = f64::INFINITY;
        for row in rows {
            let color = row["color"].as_str().unwrap_or("");
            assert_pob_color("gem_search.color", color);
            if row["support"] == true && row["valid"] == true {
                if let Some(dd) = row.get("dpsDiff").and_then(|v| v.as_f64()) {
                    saw_dps = true;
                    assert!(
                        dd <= prev_dps + 1e-6,
                        "gem_search({field}) must sort valid supports descending by dpsDiff: {dd} > {prev_dps}"
                    );
                    prev_dps = dd;
                }
            }
        }
        assert!(saw_dps, "gem_search({field}) must populate numeric dpsDiff on support gems");
    }

    // 3. Inline Support Link Optimizer works for BOTH FullDPS and CombinedDPS on the minion group!
    for stat in ["FullDPS", "CombinedDPS"] {
        let opt = eng
            .call("pob2_optimize", &json!({ "kind": "links", "group": spectre_gi, "stat": stat, "gate": true }))
            .expect("pob2_optimize links");
        assert!(opt["links"]["best"].is_array(), "pob2_optimize({stat}) must return links.best");
        assert!(opt["evaluated"].as_u64().unwrap_or(0) > 0);
    }

    // 4. `set_gem` accepts negative corruptLevel (-1)!
    let after_corrupt = eng
        .call("set_gem", &json!({ "groupIndex": spectre_gi, "gemIndex": 1, "corrupted": true, "corruptLevel": -1 }))
        .expect("set_gem -1 corruptLevel");
    let g1 = &after_corrupt["socketGroups"][(spectre_gi - 1) as usize]["gems"][0];
    assert_eq!(g1["corruptLevel"], -1, "negative corruptLevel must persist");

    // 5. Rich gem_tooltip (both socketed with compare:true and picker candidate by gemId) + ItemFrame contract!
    let gtip = eng
        .call("gem_tooltip", &json!({ "groupIndex": spectre_gi, "gemIndex": 1, "compare": true }))
        .expect("gem_tooltip socketed");
    assert_tooltip_contract("gem_tooltip(socketed)", &gtip);
    let first_sup_id = eng
        .call("gem_search", &json!({ "groupIndex": spectre_gi, "onlySupports": true, "limit": 1, "sortByDps": true }))
        .unwrap()["gems"][0]["gemId"]
        .as_str()
        .unwrap()
        .to_string();
    let ctip = eng
        .call("gem_tooltip", &json!({ "gemId": first_sup_id, "groupIndex": spectre_gi, "compare": true }))
        .expect("gem_tooltip candidate");
    assert_tooltip_contract("gem_tooltip(candidate)", &ctip);

    // 6. Item tooltips (equipped, unique DB, and craft) obey ItemFrame contract!
    let items = eng.call("get_items", &json!({})).expect("get_items")["items"].as_array().unwrap().clone();
    assert!(!items.is_empty());
    let first_item_id = items[0]["id"].as_u64().unwrap();
    let itip = eng
        .call("item_tooltip", &json!({ "itemId": first_item_id }))
        .expect("item_tooltip equipped");
    assert_tooltip_contract("item_tooltip(equipped)", &itip);
    let cftip = eng
        .call(
            "item_tooltip",
            &json!({ "craft": { "type": "Ring", "baseName": "Gold Ring", "rarity": "RARE", "title": "Test Ring" }, "slotName": "Ring 1" }),
        )
        .expect("item_tooltip craft");
    assert_tooltip_contract("item_tooltip(craft)", &cftip);

    // 7. Compatible slots populated for unequipped/multi-slot items, AND jewel sockets listed & equippable!
    let ring = items.iter().find(|it| it["type"].as_str() == Some("Ring")).expect("moonlaif has a Ring");
    let ring_compat = ring["compatibleSlots"].as_array().unwrap();
    assert!(
        ring_compat.iter().any(|s| s == "Ring 1") && ring_compat.iter().any(|s| s == "Ring 2"),
        "Ring must list both Ring 1 and Ring 2 in compatibleSlots: {ring_compat:?}"
    );

    // 8. Config tab: real option types (dropdown `list`, not all checkboxes!) + non-empty `config_visibility`!
    let cfg_opts = eng.call("list_config_options", &json!({})).expect("list_config_options");
    let boss = cfg_opts["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["var"] == "enemyIsBoss")
        .expect("enemyIsBoss option");
    assert_eq!(boss["type"], "list", "enemyIsBoss must be type=list, not check!");
    assert!(!boss["list"].as_array().unwrap().is_empty(), "enemyIsBoss must have dropdown choices");
    let vis = eng.call("config_visibility", &json!({})).expect("config_visibility");
    assert_eq!(vis["visibility"]["enemyIsBoss"], true, "config_visibility must mark active options visible");

    // 9. Jewel radii use PoB color escapes & `radiusKeystones` emits numeric node IDs!
    let radii = eng.call("jewel_radii", &json!({})).expect("jewel_radii");
    for r in radii["radii"].as_array().unwrap() {
        assert_pob_color("jewel_radii.color", r["color"].as_str().unwrap_or(""));
    }
    let ts = eng.call("get_tree_state", &json!({})).expect("get_tree_state");
    for s in ts["sockets"].as_array().unwrap() {
        if let Some(ks) = s["radiusKeystones"].as_array() {
            for k in ks {
                assert!(k.is_u64(), "radiusKeystones must contain numeric node IDs, got {k:?}");
            }
        }
    }

    // 10. CalcsView sections use PoB colors, Defence band = group 3, and `calc_effects` is populated!
    let cs = eng.call("calc_sections", &json!({ "actor": "player" })).expect("calc_sections");
    let secs = cs["sections"].as_array().unwrap();
    for s in secs {
        assert_pob_color("calc_sections.colour", s["colour"].as_str().unwrap_or(""));
    }
    let def_sec = secs.iter().find(|s| s["id"] == "Defence").expect("Defence section");
    assert_eq!(def_sec["group"], 3, "Defence section must be in group 3 (Defence band)");
    let eff = eng.call("calc_effects", &json!({ "actor": "player" })).expect("calc_effects");
    assert!(eff["effects"].is_array());
    let cm = eng.call("calc_mode", &json!({})).expect("calc_mode");
    assert!(cm["modes"].as_array().unwrap().iter().any(|m| m == "BUFFED"));

    // 11. `set_app_options` accepts top-level keys (Settings -> Numbers)!
    let app = eng
        .call("set_app_options", &json!({ "defaultCharLevel": 95 }))
        .expect("set_app_options top-level");
    assert_eq!(app["options"]["defaultCharLevel"], 95);

    // 12. `item_anoints` matches `ItemAdvancedControls.svelte` wire shape!
    let amulet = items.iter().find(|it| it["type"].as_str() == Some("Amulet")).expect("moonlaif has an Amulet");
    let an = eng
        .call("item_anoints", &json!({ "itemId": amulet["id"], "withNodes": true }))
        .expect("item_anoints");
    assert_eq!(an["anointable"], true);
    assert_eq!(an["slots"], 1);
    assert!(an["current"].is_array());
    let an_nodes = an["nodes"].as_array().unwrap();
    assert!(!an_nodes.is_empty());
    assert!(an_nodes[0]["recipe"].is_array(), "anoint nodes must include recipe array");

    // 13. `trade_rows` matches `TradeRow` schema (`itemName`, `itemRarity`)!
    let tr = eng.call("trade_rows", &json!({})).expect("trade_rows");
    assert!(
        tr["rows"].as_array().unwrap().iter().any(|r| r["itemName"].is_string()),
        "trade_rows must populate itemName for equipped slots"
    );

    // 14. `item_tooltip` on equipped Weapon 1 strips raw `{rune}`/`{desecrated}` tags, avoids duplicating title, and computes real removal diff!
    let w1_item_id = eng
        .call("list_slots", &json!({}))
        .expect("list_slots")["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slot"] == "Weapon 1")
        .and_then(|s| s["itemId"].as_u64())
        .expect("moonlaif has Weapon 1");
    let tt = eng
        .call("item_tooltip", &json!({ "itemId": w1_item_id, "slotName": "Weapon 1" }))
        .expect("item_tooltip Weapon 1");
    let lines = tt["lines"].as_array().unwrap();
    let all_text: String = lines.iter().filter_map(|l| l["text"].as_str()).collect::<Vec<_>>().join("\n");
    assert!(!all_text.contains("{rune}"), "item_tooltip must strip raw {{rune}} tag: {all_text}");
    assert!(!all_text.contains("{desecrated}"), "item_tooltip must strip raw {{desecrated}} tag: {all_text}");
    assert!(all_text.contains("Removing from Weapon 1:"), "item_tooltip on equipped Weapon 1 must show removal diff: {all_text}");

    // 15. Sidebar warnings only surface user-actionable build problems; internal parser / oracle-parity notes go to `devDebug` with item names resolved.
    let sb = eng.call("get_sidebar", &json!({})).expect("get_sidebar");
    let warnings = sb["warnings"].as_array().unwrap();
    for w in warnings {
        let s = w.as_str().unwrap_or("");
        assert!(!s.contains("no modifier form matched"), "sidebar warnings should hide unparsed mod noise: {s}");
        assert!(!s.contains("oracle parity:"), "sidebar warnings should hide internal oracle parity notes: {s}");
    }
    let dev_debug = sb["devDebug"].as_array().expect("devDebug array");
    assert!(!dev_debug.is_empty(), "moonlaif internal diagnostics should be preserved under devDebug");
    assert!(
        dev_debug.iter().all(|d| !d.as_str().unwrap_or("").starts_with("item:")),
        "devDebug should not leak raw item:<id> labels: {dev_debug:?}"
    );
    assert!(
        dev_debug.iter().all(|d| !d.as_str().unwrap_or("").contains("TemporalChainsPlayer")),
        "Blasphemy curse aura must not emit false-positive trigger warning: {dev_debug:?}"
    );
    assert!(
        dev_debug.iter().all(|d| !d.as_str().unwrap_or("").contains("ChaosFrogExplosionPlayer")),
        "devDebug should resolve raw skill IDs to display names: {dev_debug:?}"
    );

    // 16. Upstream v0.8.14 RPCs wired on pure-Rust pob2-core
    let sa = eng.call("spec_alloc", &json!({ "index": 1 })).expect("spec_alloc");
    assert!(sa["masteries"].is_array());

    let bw = eng.call("build_warnings", &json!({})).expect("build_warnings");
    assert!(bw["warnings"].is_array());

    let cr_list = eng.call("calc_report", &json!({})).expect("calc_report list");
    assert!(!cr_list["sections"].as_array().unwrap().is_empty());
    let cr_sec = eng
        .call("calc_report", &json!({ "section": "Life", "row": "Life" }))
        .expect("calc_report section");
    assert!(cr_sec["sections"].is_array());

    let ac = eng.call("alloc_cost", &json!({ "ids": [1] })).expect("alloc_cost");
    assert!(ac["main"].is_u64());
    assert!(ac["ascendancy"].is_u64());

    let idet = eng.call("item_detail", &json!({ "slot": "Helmet" })).expect("item_detail");
    assert_eq!(idet["slot"], "Helmet");
    let sample_raw = idet["raw"].as_str().unwrap_or("");
    assert!(!sample_raw.is_empty());

    let pitem = eng
        .call("preview_item", &json!({ "slot": "Helmet", "text": sample_raw }))
        .expect("preview_item");
    assert_eq!(pitem["slot"], "Helmet");
    assert!(pitem["delta"].is_object());

    let cp = eng.call("checkpoint", &json!({ "label": "before-edit" })).expect("checkpoint");
    assert_eq!(cp["label"], "before-edit");
    let cps = eng.call("list_checkpoints", &json!({})).expect("list_checkpoints");
    assert!(cps["checkpoints"].as_array().unwrap().iter().any(|v| v == "before-edit"));
    let rb = eng.call("rollback", &json!({ "label": "before-edit" })).expect("rollback");
    assert_eq!(rb["restored"], "before-edit");

    let lc = eng.call("linked_character", &json!({})).expect("linked_character");
    assert_eq!(lc["linked"], false);

    let cf = eng.call("community_facets", &json!({})).expect("community_facets");
    assert!(cf["supports"].is_array());
    assert!(cf["notables"].is_array());

    let goc = eng.call("gear_opt_cancel", &json!({})).expect("gear_opt_cancel");
    assert!(goc["cancelled"].is_boolean());

    let so0 = eng.call("skill_opt_start", &json!({ "metric": "CombinedDPS" })).expect("skill_opt_start");
    assert!(so0["progress"].is_object());
    let so1 = eng.call("skill_opt_step", &json!({})).expect("skill_opt_step");
    assert!(so1["progress"].is_object());
    let sres = eng.call("skill_opt_result", &json!({})).expect("skill_opt_result");
    assert!(sres["groups"].is_array());
    let soc = eng.call("skill_opt_cancel", &json!({})).expect("skill_opt_cancel");
    assert_eq!(soc["cancelled"], true);

    let sopt = eng.call("optimise_skills", &json!({ "groups": [1], "metric": "CombinedDPS" })).expect("optimise_skills");
    assert!(sopt["groups"].is_array());
    let applied = eng.call("apply_skill_swaps", &json!({ "swaps": [] })).expect("apply_skill_swaps");
    assert!(applied["socketGroups"].is_array());

    // 17. Ailment sources (including Infernal Legion Ignite) surface in Sidebar, Calcs -> Ailments, and Full DPS breakdown
    let sb_ail = eng.call("get_sidebar", &json!({})).expect("get_sidebar ailments");
    let sb_rows = sb_ail["rows"].as_array().expect("sidebar rows");
    assert!(
        sb_rows.iter().any(|r| {
            let lhs = r["lhs"].as_str().unwrap_or("");
            lhs.contains("Ignite") && lhs.contains("Infernal Legion")
        }),
        "sidebar should show Infernal Legion Ignite source row on moonlaif: {sb_rows:?}"
    );

    let full_bd = eng
        .call("stat_breakdown", &json!({ "stat": "FullDPS", "actor": "player" }))
        .expect("FullDPS breakdown");
    let full_bd_str = full_bd.to_string();
    assert!(
        full_bd_str.contains("Infernal Legion") && full_bd_str.contains("Ignite"),
        "FullDPS breakdown should show active ailment sources (Infernal Legion Ignite): {full_bd_str}"
    );

    let calc_pl = eng
        .call("calc_sections", &json!({ "actor": "player" }))
        .expect("calc_sections player");
    let ail_sec = calc_pl["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "Ailments")
        .expect("Ailments section should appear when Infernal Legion Ignite applies");
    let ail_rows = ail_sec["subSections"][0]["rows"].as_array().unwrap();
    assert!(
        ail_rows.iter().any(|r| {
            let lbl = r["label"].as_str().unwrap_or("");
            lbl.contains("Ignite") && lbl.contains("Infernal Legion")
        }),
        "Calcs Ailments card should show applying Ignite source (Infernal Legion): {ail_rows:?}"
    );
    assert!(
        ail_rows.iter().all(|r| r["cells"][0]["text"].as_str().unwrap_or("") != "0.0" && r["cells"][0]["text"].as_str().unwrap_or("") != "0%"),
        "Calcs Ailments card should only display ailments that actually apply (no zero clutter): {ail_rows:?}"
    );

    // 18. Allies & Trade Finder RPCs return non-empty, physically grounded evaluation data on moonlaif
    let allies = eng.call("get_allies", &json!({})).expect("get_allies");
    let spectres = allies["spectres"].as_array().expect("spectres array");
    assert!(!spectres.is_empty(), "moonlaif should have spectres: {allies}");
    assert!(
        spectres.iter().any(|s| {
            s["life"].as_f64().unwrap_or(0.0) > 0.0
                && s["combinedDps"].as_f64().unwrap_or(0.0) > 0.0
                && !s["gems"].as_array().map(|a| a.is_empty()).unwrap_or(true)
                && !s["stats"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        }),
        "at least one spectre on moonlaif should have life > 0, combinedDps > 0, gems, and stats: {spectres:?}"
    );

    let impacts = eng.call("trade_slot_impacts", &json!({})).expect("trade_slot_impacts");
    let impact_slots = impacts["slots"].as_array().expect("trade slots array");
    assert!(!impact_slots.is_empty(), "trade_slot_impacts should list equipped slots");
    let mut weakest_count = 0usize;
    for sl in impact_slots {
        let d = sl["damageDeltaPct"].as_f64().expect("damageDeltaPct f64");
        let e = sl["ehpDeltaPct"].as_f64().expect("ehpDeltaPct f64");
        assert!(d.is_finite() && e.is_finite(), "slot deltas must be finite: {sl}");
        if sl["weakest"].as_bool() == Some(true) {
            weakest_count += 1;
        }
    }
    assert_eq!(weakest_count, 1, "exactly one gear slot should be marked weakest: {impact_slots:?}");

    let affixes = eng
        .call(
            "trade_slot_affixes",
            &json!({ "slot": "Ring 1", "mode": "balanced", "upgradesOnly": false }),
        )
        .expect("trade_slot_affixes");
    let mods = affixes["modifiers"].as_array().expect("modifiers array");
    assert!(!mods.is_empty(), "trade_slot_affixes should return ranked modifiers for Ring 1");
    for win in mods.windows(2) {
        let s0 = win[0]["score"].as_f64().unwrap_or(0.0);
        let s1 = win[1]["score"].as_f64().unwrap_or(0.0);
        assert!(s0 >= s1 - 1e-9, "modifiers should be sorted descending by score: {s0} < {s1}");
    }

    // 19. Bug audit regressions: Crystalline Phylactery socket slot, gem_tooltip array levels, IL breakdown, and per-point tree_power
    let all_slots = eng.call("list_slots", &json!({})).expect("list_slots");
    let phyl_slot = all_slots["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slot"] == "Jewel 17788")
        .expect("Lich Crystalline Phylactery (Jewel 17788) must appear in list_slots");
    assert!(
        phyl_slot["label"].as_str().unwrap_or("").contains("Crystalline Phylactery"),
        "Crystalline Phylactery slot should use descriptive label: {phyl_slot}"
    );
    let sk_groups = eng.call("get_skills", &json!({})).expect("get_skills");
    let (fb_gi, fb_mi) = sk_groups["socketGroups"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|g| {
            let gi = g["index"].as_u64()?;
            g["gems"].as_array()?.iter().find_map(|gm| {
                (gm["nameSpec"].as_str() == Some("Frost Bomb")).then(|| (gi, gm["index"].as_u64().unwrap_or(1)))
            })
        })
        .expect("moonlaif has Frost Bomb gem");
    let btip = eng
        .call("gem_tooltip", &json!({ "groupIndex": fb_gi, "gemIndex": fb_mi }))
        .expect("gem_tooltip Frost Bomb");
    let btip_txt: String = btip["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        btip_txt.contains("Reservation") || btip_txt.contains("Multiplier") || btip_txt.contains("Cooldown"),
        "gem_tooltip should extract level-row fields from array-backed pack levels: {btip_txt}"
    );

    let il_bd = eng
        .call("stat_breakdown", &json!({ "stat": "IgniteDPS", "actor": "il" }))
        .expect("stat_breakdown actor=il must succeed");
    assert!(il_bd["sections"].as_array().is_some(), "IL breakdown should return sections: {il_bd}");

    let tp_full = eng
        .call("tree_power", &json!({ "stat": "FullDPS", "maxDepth": 6 }))
        .expect("tree_power FullDPS depth 6");
    let tp_rows = tp_full["report"].as_array().unwrap();
    for r in tp_rows.iter().filter(|r| r["allocated"] == false && r["pathDist"].as_u64() == Some(1)) {
        let single_p = r["power"].as_f64().unwrap_or(0.0);
        let pp = r["pathPower"].as_f64().unwrap_or(0.0);
        assert!(
            (pp - single_p).abs() < 1e-4,
            "1-step node pathPower ({pp}) should equal single power ({single_p}): {r}"
        );
    }
    let multi_step = tp_rows
        .iter()
        .find(|r| r["allocated"] == false && r["pathDist"].as_u64().unwrap_or(0) >= 3 && r["power"].as_f64().unwrap_or(0.0) > 100.0);
    if let Some(r) = multi_step {
        let single_p = r["power"].as_f64().unwrap();
        let pp = r["pathPower"].as_f64().unwrap();
        assert!(
            pp < single_p,
            "multi-step node per-point pathPower ({pp}) should be normalized below single-node gain ({single_p}) when travel nodes add less: {r}"
        );
    }
}
