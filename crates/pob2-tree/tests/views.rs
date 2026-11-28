//! CAP-11 §5.3 tree views on the real 0.5 pack and moonlaif: `tree_layout` geometry and
//! content address, `tree_state` against the moonlaif PoB2 oracle (allocation, granted passives,
//! class starts, attribute choices, points, `pathDist`), `node_detail` parse status / path /
//! orphans, and JSON field compatibility with `sdk/ts/src/index.d.ts`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use common::*;
use pob2_data::model::EdgeKind;
use pob2_tree::{node_detail, tree_layout, tree_state, EffectiveTree, TreeLayoutView};
use serde_json::Value as J;

/// Moonlaif's effective tree (built once).
// @spec CAP-04#10.1, CAP-11#5.3
fn tree() -> &'static EffectiveTree {
    static T: OnceLock<EffectiveTree> = OnceLock::new();
    T.get_or_init(|| EffectiveTree::from_doc(ctx(), pack(), parser(), &doc("fixtures/moonlaif.char.json")))
}

/// The 0_5 layout (built once).
// @spec CAP-11#5.3
fn layout() -> &'static TreeLayoutView {
    static L: OnceLock<TreeLayoutView> = OnceLock::new();
    L.get_or_init(|| tree_layout(pack(), "0_5").expect("layout 0_5"))
}

/// Node hash of an index.
// @spec CAP-04#10.1
fn h(i: u32) -> u32 {
    ctx().graph.hash(i)
}

/// Object keys of a JSON value.
// @spec CAP-11#5.3
fn keys(v: &J) -> BTreeSet<&str> {
    v.as_object().expect("JSON object").keys().map(String::as_str).collect()
}

/// Assert `v` has every key in `required` and only keys from `required ∪ optional`.
// @spec CAP-11#5.3
fn assert_fields(what: &str, v: &J, required: &[&str], optional: &[&str]) {
    let k = keys(v);
    for r in required {
        assert!(k.contains(r), "{what}: missing field {r} in {v}");
    }
    for x in &k {
        assert!(required.contains(x) || optional.contains(x), "{what}: unexpected field {x} in {v}");
    }
}

/// Oracle hash list.
// @spec CAP-04#10.1
fn hashes(v: &J) -> Vec<u32> {
    v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u32).collect()
}

// @spec CAP-11#5.3, CAP-04#4.1, CAP-04#6.7
#[test]
fn tree_layout_covers_every_pack_node_in_id_order_at_pack_positions() {
    let l = layout();
    let g = &ctx().graph;
    assert_eq!(l.tree_version, "0_5");
    assert_eq!(l.nodes.len(), 4914);
    assert_eq!(l.nodes.len(), g.len());
    assert!(l.nodes.windows(2).all(|w| w[0].id < w[1].id), "nodes strictly ascending by id");
    for n in &l.nodes {
        let gn = g.by_hash(n.id).expect("layout node is a graph node");
        assert_eq!((n.x, n.y, n.group, n.orbit, n.orbit_index), (gn.x, gn.y, gn.group, gn.orbit, gn.orbit_index), "node {} geometry", n.id);
        assert_eq!(n.name, gn.name);
        assert_eq!(n.is_attribute, gn.is_attribute);
        assert_eq!(n.is_jewel_socket, n.node_type == "jewel_socket");
        assert_eq!(n.ascendancy.as_deref(), g.ascendancy_name(g.index(n.id).unwrap()));
    }
    let mut types: BTreeMap<&str, usize> = BTreeMap::new();
    for n in &l.nodes {
        *types.entry(n.node_type).or_default() += 1;
    }
    assert_eq!(types.get("jewel_socket"), Some(&18));
    assert_eq!(types.get("keystone"), Some(&33));
    assert_eq!(types.get("class_start"), Some(&6));
    assert_eq!(types.get("ascendancy_start"), Some(&22));
    let witch = l.nodes.iter().find(|n| n.id == 54447).unwrap();
    assert_eq!(witch.node_type, "class_start");
    assert!(witch.class_start.as_deref().unwrap().split('/').any(|c| c == "Witch"), "{:?}", witch.class_start);
    assert!(l.bounds.min_x <= l.bounds.max_x && l.bounds.min_y <= l.bounds.max_y);
}

// @spec CAP-11#5.3, CAP-04#4.1
#[test]
fn tree_layout_edges_omit_hidden_links_and_carry_arcs() {
    let l = layout();
    let pack_edges = &pack().tree("0_5").unwrap().edges;
    let drawn = pack_edges.iter().filter(|e| e.kind != EdgeKind::Hidden).count();
    assert!(pack_edges.len() > drawn, "the pack has hidden links to omit");
    assert_eq!(l.edges.len(), drawn);
    assert_eq!(l.edges.len(), 5149);
    let ids: BTreeSet<u32> = l.nodes.iter().map(|n| n.id).collect();
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    assert!(l.edges.windows(2).all(|w| key(w[0].a, w[0].b) < key(w[1].a, w[1].b)), "edges ordered by (min, max) id, no duplicates");
    let mut arcs = 0;
    for e in &l.edges {
        assert!(ids.contains(&e.a) && ids.contains(&e.b), "edge {}-{} endpoints are layout nodes", e.a, e.b);
        match e.kind {
            "line" => assert!(e.arc.is_none()),
            "arc" => {
                let a = e.arc.expect("arc edge has arc geometry");
                assert!(a.r > 0.0);
                arcs += 1;
            }
            k => panic!("edge kind {k}"),
        }
    }
    assert_eq!(arcs, 1731);
}

// @spec CAP-11#5.3, CAP-04#4.1, CAP-04#8
#[test]
fn tree_layout_groups_ascendancies_classes_and_content_address() {
    let l = layout();
    assert_eq!(l.groups.len(), 1609);
    assert!(l.groups.windows(2).all(|w| w[0].id < w[1].id));
    assert_eq!(l.classes.len(), 8);
    let witch = l.classes.iter().find(|c| c.name == "Witch").unwrap();
    assert_eq!(witch.start_node, 54447);
    assert_eq!(l.ascendancies.len(), 22);
    assert!(l.ascendancies.windows(2).all(|w| w[0].name < w[1].name), "ascendancies by name");
    let lich = l.ascendancies.iter().find(|a| a.name == "Lich").expect("Lich cluster");
    let start = l.nodes.iter().find(|n| n.ascendancy.as_deref() == Some("Lich") && n.node_type == "ascendancy_start").unwrap();
    assert_eq!((lich.origin_offset.x, lich.origin_offset.y), (start.x, start.y));
    for n in l.nodes.iter().filter(|n| n.ascendancy.as_deref() == Some("Lich")) {
        let b = lich.bounds;
        assert!(n.x >= b.min_x && n.x <= b.max_x && n.y >= b.min_y && n.y <= b.max_y, "Lich node {} inside its bounds", n.id);
    }

    assert_eq!(l.layout_hash, pack().layout_hash("0_5"));
    assert_eq!(l.layout_hash.len(), 64);
    assert!(l.layout_hash.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(l.layout_hash, pack().layout_hash("0_4"));
    let again = tree_layout(pack(), "0_5").unwrap();
    assert_eq!(serde_json::to_string(l).unwrap(), serde_json::to_string(&again).unwrap(), "byte-identical layout JSON");

    let err = tree_layout(pack(), "9_9").unwrap_err();
    assert_eq!(err.code, "tree.unknown_version");
}

// @spec CAP-11#5.3
#[test]
fn tree_layout_json_fields_match_sdk() {
    let j = serde_json::to_value(layout()).unwrap();
    assert_fields("tree_layout", &j, &["tree_version", "layout_hash", "bounds", "nodes", "edges", "groups", "ascendancies", "classes"], &[]);
    assert_fields("bounds", &j["bounds"], &["min_x", "min_y", "max_x", "max_y"], &[]);
    let node_req = ["id", "name", "type", "x", "y", "orbit", "orbit_index", "is_jewel_socket", "is_attribute"];
    let node_opt = ["group", "ascendancy", "class_start", "icon_key"];
    let allowed_types = ["normal", "notable", "keystone", "jewel_socket", "class_start", "ascendancy_start", "only_image"];
    for n in j["nodes"].as_array().unwrap() {
        assert_fields("node", n, &node_req, &node_opt);
        assert!(allowed_types.contains(&n["type"].as_str().unwrap()));
        assert!(n["id"].is_u64() && n["x"].is_number() && n["is_attribute"].is_boolean());
    }
    assert!(j["nodes"].as_array().unwrap().iter().filter(|n| n.get("icon_key").is_some()).count() > 4000, "icon keys carried");
    for e in j["edges"].as_array().unwrap() {
        assert_fields("edge", e, &["a", "b", "kind"], &["arc"]);
        if e["kind"] == "arc" {
            assert_fields("arc", &e["arc"], &["cx", "cy", "r", "from_angle", "to_angle"], &[]);
        }
    }
    assert_fields("group", &j["groups"][0], &["id", "x", "y", "orbits"], &[]);
    assert_fields("ascendancy", &j["ascendancies"][0], &["name", "origin_offset", "bounds"], &[]);
    assert_fields("origin_offset", &j["ascendancies"][0]["origin_offset"], &["x", "y"], &[]);
    assert_fields("class", &j["classes"][0], &["name", "start_node"], &[]);
}

// @spec CAP-11#5.3, CAP-04#4.3, CAP-04#6.1, CAP-04#6.3, CAP-04#6.4, CAP-04#10.1
#[test]
fn tree_state_moonlaif_matches_oracle_allocation_granted_and_points() {
    let t = tree();
    let o = moonlaif_oracle();
    let s = tree_state(t, 0);
    assert_eq!(s.tree_version, "0_5");
    assert_eq!(s.mode, 0);
    let layout_ids: Vec<u32> = layout().nodes.iter().map(|n| n.id).collect();
    let state_ids: Vec<u32> = s.nodes.iter().map(|n| n.id).collect();
    assert_eq!(state_ids, layout_ids, "tree_state lists every layout node in the same id order");

    let by = |src: &str| -> Vec<u32> { s.nodes.iter().filter(|n| n.source == Some(src)).map(|n| n.id).collect() };
    assert_eq!(by("allocated"), hashes(&o["allocated"]));
    assert_eq!(by("allocated").len(), 128);
    let granted: Vec<u32> = o["granted"].as_array().unwrap().iter().map(|g| g["id"].as_u64().unwrap() as u32).collect();
    assert_eq!(by("granted"), granted);
    assert_eq!(by("granted"), vec![1546, 14761, 31925]);
    assert_eq!(by("class_start"), hashes(&o["class_starts"]));
    assert!(by("jewel").is_empty() && by("instilled").is_empty());
    assert_eq!(s.nodes.iter().filter(|n| n.allocated).count(), 128 + 3 + 2);
    for n in s.nodes.iter().filter(|n| n.allocated) {
        assert_eq!((n.reachable, n.dist, n.path_cost), (true, Some(0), Some(0)), "active node {}", n.id);
    }
    for n in s.nodes.iter().filter(|n| !n.allocated) {
        assert!(n.source.is_none() && n.weapon_set == 0);
    }

    let attr: BTreeMap<u32, &str> = s.nodes.iter().filter_map(|n| n.attribute_choice.map(|a| (n.id, a))).collect();
    let want: BTreeMap<u32, &str> = o["attribute_overrides"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            let a = match v.as_str().unwrap() {
                "Strength" => "Str",
                "Dexterity" => "Dex",
                "Intelligence" => "Int",
                x => panic!("attribute {x}"),
            };
            (k.parse().unwrap(), a)
        })
        .collect();
    assert_eq!(attr, want, "attribute choices");

    let op = &o["points"];
    let p = s.points;
    assert_eq!((p.normal, p.ascendancy, p.secondary, p.ws1, p.ws2), (
        op["normal"].as_u64().unwrap() as u32,
        op["ascendancy"].as_u64().unwrap() as u32,
        op["secondary"].as_u64().unwrap() as u32,
        op["ws1"].as_u64().unwrap() as u32,
        op["ws2"].as_u64().unwrap() as u32,
    ));
    assert_eq!(p.available, p.normal_available - p.normal);
    assert_eq!(p.available, t.points.normal_available - t.points.normal);

    let sockets: Vec<u32> = s.jewels.iter().map(|j| j.socket).collect();
    assert_eq!(sockets, vec![7960, 17788, 21984, 26196, 61419]);
    assert!(s.jewels.iter().any(|j| j.item == "From Nothing" && j.active));
    assert!(s.diagnostics.is_empty(), "{:?}", s.diagnostics);
}

// @spec CAP-11#5.3, CAP-04#5, CAP-04#6.4, CAP-04#6.7, CAP-04#10.3
#[test]
fn tree_state_dist_matches_oracle_path_dist() {
    let t = tree();
    let o = moonlaif_oracle();
    let g = &ctx().graph;
    let s = tree_state(t, 0);
    let oracle: BTreeMap<u32, u32> = o["pathDist"].as_object().unwrap().iter().map(|(k, v)| (k.parse().unwrap(), v.as_u64().unwrap() as u32)).collect();
    let mut checked = 0;
    for n in s.nodes.iter().filter(|n| !n.allocated) {
        let i = g.index(n.id).unwrap();
        match oracle.get(&n.id) {
            Some(&d) => {
                assert_eq!(n.dist, Some(d), "node {} dist", n.id);
                assert!(n.reachable);
                checked += 1;
            }
            None if n.reachable => assert!(t.paths.leap.contains_key(&i), "node {} reachable without a pathDist must be an intuitive-leap node", n.id),
            None => assert_eq!((n.dist, n.path_cost), (None, None), "unreachable node {}", n.id),
        }
        assert_eq!(n.path_cost, t.path_to(i, 0).map(|p| p.cost), "node {} path_cost", n.id);
    }
    assert!(checked > 3700, "{checked} reachable nodes checked");
}

// @spec CAP-11#5.3, CAP-04#6.2, CAP-04#5
#[test]
fn tree_state_modes_use_path_to_of_that_mode() {
    let t = tree();
    let g = &ctx().graph;
    for mode in [1u8, 2] {
        let s = tree_state(t, mode);
        assert_eq!(s.mode, mode);
        for n in s.nodes.iter().filter(|n| !n.allocated) {
            let want = t.path_to(g.index(n.id).unwrap(), mode).map(|p| p.cost);
            assert_eq!(n.path_cost, want, "mode {mode} node {}", n.id);
            assert_eq!(n.reachable, want.is_some());
        }
    }
    assert_eq!(tree_state(t, 7).mode, 2, "mode clamps to 2");
}

// @spec CAP-11#5.3, CAP-04#6.3, CAP-04#5, CAP-04#10.2
#[test]
fn node_detail_allocated_node_parse_status_and_orphans() {
    let t = tree();
    let o = moonlaif_oracle();
    let d = node_detail(t, 17788, 0).expect("Crystalline Phylactery");
    assert_eq!(d.name, "Crystalline Phylactery");
    assert!(d.allocated);
    assert_eq!(d.source, Some("allocated"));
    let status: Vec<&str> = d.stats.iter().map(|s| s.parse_status).collect();
    assert_eq!(status, vec!["parsed", "partial", "parsed"]);
    assert_eq!(d.stats[1].line, "100% increased Effect of bonuses gained from Socketed Jewel");
    assert!(d.stats[1].mods.is_empty(), "a partial line contributes no mods");
    assert!(!d.stats[2].mods.is_empty());
    assert_eq!(d.stats[2].mods[0]["source"], "Tree:17788");
    assert!(d.path.is_empty());
    assert_eq!(d.path_cost, Some(0));
    assert!(d.effective_mods.is_some(), "active nodes carry their final mod list");

    for (k, v) in o["depends"].as_object().unwrap() {
        let id: u32 = k.parse().unwrap();
        let d = node_detail(t, id, 0).unwrap();
        let want: Vec<u32> = hashes(v).into_iter().filter(|&x| x != id).collect();
        assert_eq!(d.orphans_if_removed, want, "orphans of {id}");
    }
    let root = node_detail(t, 4739, 0).unwrap();
    assert_eq!(root.orphans_if_removed.len(), 119);
}

// @spec CAP-11#5.3, CAP-04#5, CAP-04#6.7, CAP-04#6.3, CAP-04#6.4
#[test]
fn node_detail_unallocated_path_attribute_and_granted_nodes() {
    let t = tree();
    let g = &ctx().graph;
    let d = node_detail(t, 52, 0).expect("Zealot's Oath");
    assert_eq!((d.name.as_str(), d.node_type, d.allocated), ("Zealot's Oath", "keystone", false));
    assert_eq!(d.path, vec![11741, 39131, 52], "root side first, target last");
    assert_eq!(d.path_cost, Some(3));
    assert!(d.orphans_if_removed.is_empty());
    assert!(d.stats.iter().all(|s| s.parse_status == "parsed"));
    let first = g.index(d.path[0]).unwrap();
    assert!(g.neighbours(first).iter().any(|&n| t.is_active(n)), "path starts next to an active node");
    for w in d.path.windows(2) {
        assert!(g.neighbours(g.index(w[0]).unwrap()).contains(&g.index(w[1]).unwrap()), "path is linked");
    }

    let a = node_detail(t, 1433, 0).expect("attribute node");
    assert_eq!(a.node_type, "normal");
    assert!(a.effective_stats.iter().any(|s| s.contains("Intelligence")), "{:?}", a.effective_stats);
    assert_ne!(a.effective_stats, a.stats.iter().map(|s| s.line.clone()).collect::<Vec<_>>(), "attribute choice replaces the stat text");

    let w = node_detail(t, 14761, 0).expect("Warlord Leader");
    assert_eq!((w.name.as_str(), w.allocated, w.source), ("Warlord Leader", true, Some("granted")));
    assert!(w.path.is_empty() && w.orphans_if_removed.is_empty());

    assert!(node_detail(t, 99_999_999, 0).is_none(), "unknown node");
    let types: BTreeMap<u32, &str> = layout().nodes.iter().map(|n| (n.id, n.node_type)).collect();
    for i in t.allocated().into_iter().chain(t.granted()) {
        assert_eq!(node_detail(t, h(i), 0).unwrap().node_type, types[&h(i)], "node_detail type == tree_layout type");
    }
}

// @spec CAP-11#5.3
#[test]
fn tree_state_and_node_detail_json_fields_match_sdk() {
    let t = tree();
    let s = serde_json::to_value(tree_state(t, 0)).unwrap();
    assert_fields("tree_state", &s, &["nodes", "points", "jewels", "diagnostics"], &["tree_version", "mode"]);
    assert_fields("points", &s["points"], &["normal", "ascendancy", "secondary", "ws1", "ws2", "available"], &["normal_available", "weapon_set_available"]);
    assert_fields("jewel", &s["jewels"][0], &["socket", "item"], &["item_id", "active"]);
    let nodes = s["nodes"].as_array().unwrap();
    for n in nodes {
        assert_fields("tree_state node", n, &["id", "allocated", "weapon_set", "reachable", "dist", "path_cost"], &["source", "attribute_choice"]);
        let ws = n["weapon_set"].as_u64().unwrap();
        assert!(ws <= 2);
        if let Some(src) = n.get("source") {
            assert!(["allocated", "granted", "instilled", "jewel", "class_start"].contains(&src.as_str().unwrap()));
        }
    }
    let unreachable = nodes.iter().find(|n| n["reachable"] == false).expect("an unreachable node");
    assert!(unreachable["dist"].is_null() && unreachable["path_cost"].is_null(), "unreachable dist/path_cost are null, not omitted");
    assert!(nodes.iter().any(|n| n["attribute_choice"] == "Int"));

    let d = serde_json::to_value(node_detail(t, 17788, 0).unwrap()).unwrap();
    assert_fields("node_detail", &d, &["id", "name", "stats", "effective_stats", "path", "path_cost", "orphans_if_removed"], &["type", "allocated", "source", "effective_mods"]);
    for line in d["stats"].as_array().unwrap() {
        assert_fields("stat line", line, &["line", "parse_status", "mods"], &[]);
    }
    assert!(d["effective_stats"].as_array().unwrap().iter().all(J::is_string));
    let u = serde_json::to_value(node_detail(t, 52, 0).unwrap()).unwrap();
    assert!(u.get("source").is_none() && u.get("effective_mods").is_none());
    assert_eq!(u["path"], serde_json::json!([11741, 39131, 52]));
}
