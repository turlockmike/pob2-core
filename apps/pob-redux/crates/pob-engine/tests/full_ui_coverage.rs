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

    let kw = eng.call("tree_keywords", &json!({})).expect("tree_keywords");
    let kw_map = kw.as_object().expect("keywords object");
    assert!(kw_map.len() >= 30, "expected >=30 encyclopedia keywords, got {}", kw_map.len());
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
    let wtl = eng.call("weighted_trade_link", &json!({ "slotName": "Ring 1", "league": "Standard" })).expect("weighted_trade_link");
    assert!(wtl["tradeUrl"].as_str().unwrap().contains("trade2/search/poe2/"));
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
    assert_eq!(enc_all["patch"].as_str().unwrap(), "0.5.5");
}
