//! Phase 1 wire contract: the Rust method / feature tables match the TS mock server's M1 set,
//! the M1 mock results (sdk/ts/test/mock-server.js `M1_HANDLERS`) validate against the generated
//! schema and round-trip through the typed results, and real `pob2_tree` views of moonlaif
//! convert into schema-valid `tree_layout` / `tree_state` / `node_detail` results.

mod common;

use common::*;
use pob2_sdk::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// Quoted strings between `start` and the next `end` in `text`.
// @spec CAP-11#15.4
fn quoted_between(text: &str, start: &str, end: &str) -> Vec<String> {
    let from = text.find(start).unwrap_or_else(|| panic!("{start} not found")) + start.len();
    let body = &text[from..from + text[from..].find(end).unwrap()];
    body.split('\'').skip(1).step_by(2).map(str::to_owned).collect()
}

/// `true` when every member of `want` survives in `got` (recursively; the typed side may add
/// defaulted members, numbers compare by value).
// @spec CAP-11#15.4
fn preserves(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => w.iter().all(|(k, wv)| g.get(k).is_some_and(|gv| preserves(gv, wv))),
        (Value::Array(g), Value::Array(w)) => g.len() == w.len() && g.iter().zip(w).all(|(a, b)| preserves(a, b)),
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (a, b) => a == b,
    }
}

/// Deserialize, re-serialize and require every member of `v` to survive unchanged.
// @spec CAP-11#15.4
fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) -> Value {
    let typed: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("deserialize {v}: {e}"));
    let back = serde_json::to_value(&typed).unwrap();
    for (k, want) in v.as_object().unwrap() {
        let got = back.get(k).unwrap_or_else(|| panic!("member {k} dropped in round trip"));
        assert!(preserves(got, want), "member {k} changed in round trip: {got} vs {want}");
    }
    back
}

// @spec CAP-11#5.2, CAP-11#5.3, CAP-11#15.4
#[test]
fn phase1_tables_match_the_ts_mock() {
    let mock = read("sdk/ts/test/mock-server.js");
    assert_eq!(quoted_between(&mock, "export const M1_METHODS = [", "];"), PHASE1_METHODS);
    assert_eq!(quoted_between(&mock, "export const M1_FEATURES = [", "];"), PHASE1_FEATURES);
    for m in PHASE1_METHODS {
        let doc = generate_schema(Some(m));
        assert!(doc.is_object(), "no schema for method {m}");
        assert_eq!(doc["x-pob2-method"], m);
    }
    let caps = CapabilitiesResult::phase1(pack(), "in-process");
    for m in PHASE1_METHODS {
        assert!(caps.supports(m), "phase1 capabilities support {m}");
    }
    assert!(caps.has_feature("tree_layout") && !caps.supports("breakdown"));
    let full = full_schema();
    for m in ["summary", "tree_layout", "tree_state", "node_detail"] {
        assert!(full["x-pob2-methods"][m].is_object(), "{m} registered");
    }
    assert_eq!(full["x-pob2-methods"]["tree_layout"]["feature"], "tree_layout");
}

/// The M1 mock results (with the `schema` member every result carries).
// @spec CAP-11#15.4
fn m1_mock_results() -> Vec<(&'static str, Value)> {
    vec![
        (
            "SummaryResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1",
                "build": {"source": "xml", "load_ms": 12.5, "class": "Witch", "ascendancy": "Lich", "level": 97, "treeVersion": "0_5", "allocatedNodes": 128, "mainSocketGroup": 8, "mainSkill": "Frost Bomb"},
                "player": {"TotalEHP": 18234.567891234, "Life": 1503.0, "Spirit": 245.0, "ChaosResist": -12.0, "PhysicalDamageReduction": 5.125, "FullDotDPS": null, "EffectiveMovementSpeedMod": 1.1},
                "minion": {"type": "RaisedSkeletonWarriors", "Life": 4012.5},
                "fullDPS": [{"name": "Frost Bomb", "part": "", "dps": 575.60316666667, "count": 1, "source": "Frost Bomb"}],
                "infernalLegionIgniteDPS": 812.05,
                "unparsed_count": 3, "unsupported_hooks": [],
                "config": {"preset": "mapping", "context_hash": "ctx01", "overrides": {}},
                "diagnostics": [{"code": "parse.unparsed_line", "severity": "warning", "cap": "CAP-03", "subject": "node:14", "message": "line not parsed"}]
            }),
        ),
        (
            "TreeLayoutResult",
            json!({
                "schema": "pob2/1", "tree_version": "0_5", "layout_hash": "layout-0_5-packmock0001",
                "bounds": {"min_x": -1000.0, "min_y": -700.0, "max_x": 1200.0, "max_y": 500.0},
                "nodes": [
                    {"id": 1, "name": "Witch", "type": "class_start", "x": 0.0, "y": 0.0, "group": 1, "orbit": 0, "orbit_index": 0, "class_start": "Witch", "icon_key": "start", "is_jewel_socket": false, "is_attribute": false},
                    {"id": 20, "name": "Lich", "type": "normal", "x": -900.0, "y": -600.0, "group": 9, "orbit": 0, "orbit_index": 0, "ascendancy": "Lich", "icon_key": "asc", "is_jewel_socket": false, "is_attribute": false}
                ],
                "edges": [{"a": 1, "b": 10, "kind": "line"}, {"a": 12, "b": 13, "kind": "arc", "arc": {"cx": 600.0, "cy": 200.0, "r": 200.0, "from_angle": -std::f64::consts::FRAC_PI_2, "to_angle": 0.0}}],
                "groups": [{"id": 1, "x": 0.0, "y": 0.0, "orbits": [0, 1, 2]}],
                "ascendancies": [{"name": "Lich", "origin_offset": {"x": -900.0, "y": -600.0}, "bounds": {"min_x": -1000.0, "min_y": -700.0, "max_x": -900.0, "max_y": -600.0}}],
                "classes": [{"name": "Witch", "start_node": 1}]
            }),
        ),
        (
            "TreeStateResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1",
                "nodes": [
                    {"id": 1, "allocated": true, "weapon_set": 0, "source": "class_start", "reachable": true, "dist": 0, "path_cost": 0},
                    {"id": 10, "allocated": true, "weapon_set": 0, "source": "allocated", "attribute_choice": "Int", "reachable": true, "dist": 0, "path_cost": 0},
                    {"id": 19, "allocated": false, "weapon_set": 0, "reachable": false, "dist": null, "path_cost": null}
                ],
                "points": {"normal": 6, "ascendancy": 2, "secondary": 0, "ws1": 1, "ws2": 2, "available": 3},
                "jewels": [{"socket": 15, "item": "Grand Spectrum"}],
                "diagnostics": [{"code": "tree.unknown_node", "severity": "warning", "cap": "CAP-04", "subject": "node:99999", "message": "node 99999 is not in tree 0_5"}]
            }),
        ),
        (
            "NodeDetailResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1", "id": 14, "name": "Eldritch Battery", "type": "keystone",
                "stats": [
                    {"line": "Energy Shield protects Mana instead of Life", "parse_status": "parsed", "mods": [{"name": "EnergyShieldProtectsMana", "type": "FLAG", "value": true}]},
                    {"line": "Your Arcane Whispers echo twice", "parse_status": "unparsed", "mods": []}
                ],
                "effective_stats": ["Energy Shield protects Mana instead of Life", "Your Arcane Whispers echo twice"],
                "path": [13, 14], "path_cost": 2, "orphans_if_removed": []
            }),
        ),
        (
            "InspectResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1",
                "items": [
                    {"slot": "Weapon 2", "name": "Rattling Sceptre", "base": "Rattling Sceptre", "status": "resolved", "weapon_set": 2,
                     "lines": [{"text": "+40 to maximum Spirit", "scope": "local", "kind": "explicit", "parse_status": "parsed"}], "computed": {"Spirit": 118.0}},
                    {"slot": "Helmet", "name": "Doom Crown", "base": "Hubris Circlet", "status": "resolved",
                     "lines": [{"text": "+1 to nothing", "scope": "global", "kind": "explicit", "parse_status": "unparsed"}],
                     "computed": {"EnergyShield": 245.0, "Armour": 0.0},
                     "runes": [{"index": 0, "name": "Greater Iron Rune", "status": "resolved", "lines": [{"text": "+15% to Fire Resistance", "scope": "global", "parse_status": "parsed"}]}]}
                ],
                "flasks": [{"slot": "Flask 1", "name": "Ultimate Mana Flask", "base": "Ultimate Mana Flask", "status": "resolved", "active": true, "lines": [{"text": "50% increased Amount Recovered", "scope": "local", "parse_status": "parsed"}]}],
                "charms": [{"slot": "Charm 1", "name": "Thawing Charm", "base": "Thawing Charm", "status": "resolved", "active": false}],
                "runes": [{"slot": "Helmet", "index": 0, "name": "Greater Iron Rune", "status": "resolved"}],
                "gems": [],
                "tree": {"version": "0_5", "allocated": 128, "ws1": 4, "ws2": 3, "unknown": [99999]},
                "config": [{"var": "enemyIsBoss", "value": "Pinnacle", "status": "resolved"}]
            }),
        ),
    ]
}

// @spec CAP-11#5.3, CAP-11#6.4, CAP-11#6.2, CAP-11#15.4
#[test]
fn m1_mock_results_validate_and_round_trip() {
    for (def, v) in m1_mock_results() {
        assert_valid(def, &v);
        let back = match def {
            "SummaryResult" => round_trip::<SummaryResult>(&v),
            "TreeLayoutResult" => round_trip::<TreeLayoutResult>(&v),
            "TreeStateResult" => round_trip::<TreeStateResult>(&v),
            "NodeDetailResult" => round_trip::<NodeDetailResult>(&v),
            "InspectResult" => round_trip::<InspectResult>(&v),
            other => panic!("no round trip for {other}"),
        };
        assert_valid(def, &back);
    }
}

// @spec CAP-11#5.3, CAP-04#4.3, CAP-11#15.4
#[test]
fn real_tree_views_convert_to_schema_valid_results() {
    let rules = std::fs::read(repo_root().join("packs/parser-rules.json")).expect("packs/parser-rules.json");
    let parser = pob2_mods::ModParser::from_rules_json(&rules).expect("parser rules");
    let ctx = Arc::new(pob2_tree::TreeContext::new(pack(), "0_5", &parser).expect("tree 0_5"));
    let tree = pob2_tree::EffectiveTree::from_doc(&ctx, pack(), &parser, moonlaif());
    let layout = TreeLayoutResult::from_view(pob2_tree::tree_layout(pack(), "0_5").unwrap(), Some(pack().pack_hash()));
    assert_eq!(layout.nodes.len(), 4914);
    let lv = serde_json::to_value(&layout).unwrap();
    assert_valid("TreeLayoutResult", &lv);
    // Byte-identical to the view's own serialization apart from the result envelope members.
    let mut view = serde_json::to_value(pob2_tree::tree_layout(pack(), "0_5").unwrap()).unwrap();
    for k in ["schema", "pack_hash", "diagnostics"] {
        view[k] = lv[k].clone();
    }
    assert_eq!(view, lv);
    let id = Identity::build("b1", "s1");
    let state = TreeStateResult::from_view(pob2_tree::tree_state(&tree, 0), id.clone(), Some(pack().pack_hash()));
    assert_eq!(state.nodes.iter().filter(|n| n.source.as_deref() == Some("allocated")).count(), 128);
    assert_eq!(state.nodes.iter().filter(|n| n.source.as_deref() == Some("granted")).count(), 3);
    assert_valid("TreeStateResult", &serde_json::to_value(&state).unwrap());
    let hash = ctx.graph.hash(tree.allocated()[0]);
    let detail = NodeDetailResult::from_view(pob2_tree::node_detail(&tree, hash, 0).unwrap(), id, Some(pack().pack_hash()));
    assert!(detail.allocated && detail.stats.iter().all(|s| ["parsed", "partial", "unparsed"].contains(&s.parse_status.as_str())));
    assert_valid("NodeDetailResult", &serde_json::to_value(&detail).unwrap());
}
