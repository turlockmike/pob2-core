//! CAP-04 §10.3–10.5 parity on the CAP-12 adversarial builds
//! (`fixtures/adversarial/phase1_adversarial.oracle.json`):
//! - adv05: dual weapon sets (ws1 = 5, ws2 = 4, normal = 17) and per-set Condition tags;
//! - adv07: attribute switches, Heavy Buffer anoint (granted, not allocated, not a sweep
//!   candidate) and a 13-deep orphan chain;
//! - adv12: Undying Hate (Kulemak) conquest — Sacrifice of Loyalty, abyss `+3 to Tribute` and
//!   small Tribute swaps — plus From Nothing allocation without connection.

mod common;

use std::collections::BTreeMap;

use common::*;
use pob2_mods::TagKind;
use pob2_tree::{EffectiveTree, NodeType};
use serde_json::Value as J;

fn build(name: &str) -> EffectiveTree {
    EffectiveTree::from_doc(ctx(), pack(), parser(), &doc(&format!("fixtures/adversarial/{name}.xml")))
}

fn h(i: u32) -> u32 {
    ctx().graph.hash(i)
}

fn ids(v: &J) -> Vec<u32> {
    v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u32).collect()
}

/// Every tree fact the oracle probe records, compared exactly.
fn assert_tree_parity(t: &EffectiveTree, o: &J, with_paths: bool) {
    let g = &ctx().graph;
    assert_eq!(t.allocated().into_iter().map(h).collect::<Vec<_>>(), ids(&o["allocated"]), "allocated");
    let granted: Vec<u32> = t.granted().into_iter().map(h).collect();
    let want_g: Vec<u32> = o["granted"].as_array().unwrap().iter().map(|x| x["id"].as_u64().unwrap() as u32).collect();
    assert_eq!(granted, want_g, "granted");
    let p = &t.points;
    let op = &o["points"];
    let num = |k: &str| op[k].as_u64().unwrap() as u32;
    assert_eq!(
        (p.allocated, p.ascendancy, p.secondary, p.sockets, p.ws1, p.ws2, p.normal),
        (num("normal"), num("ascendancy"), num("secondary"), num("sockets"), num("ws1"), num("ws2"), num("normal_minus_min_ws")),
        "points"
    );
    for (k, v) in o["attribute_overrides"].as_object().unwrap() {
        assert_eq!(t.name(g.index(k.parse().unwrap()).unwrap()), v.as_str().unwrap(), "attribute {k}");
    }
    for (k, n) in o["nodes"].as_object().unwrap() {
        let i = g.index(k.parse().unwrap()).unwrap();
        assert_eq!(t.name(i), n["name"].as_str().unwrap(), "name of {k}");
        assert_eq!(g.node(i).ntype.as_str(), n["type"].as_str().unwrap(), "type of {k}");
        assert_eq!(t.mode.get(&i).copied().unwrap_or(0) as u64, n["allocMode"].as_u64().unwrap(), "allocMode of {k}");
        let lines: Vec<&str> = t.stats(i).lines.iter().map(String::as_str).collect();
        let want: Vec<&str> = n["stats"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
        assert_eq!(lines, want, "stat lines of {k}");
    }
    let reachable = (0..g.len() as u32).filter(|&i| !t.is_allocated(i) && t.path_dist(i).is_some()).count();
    assert_eq!(reachable as u64, o["reachable_unallocated"].as_u64().unwrap(), "reachable");
    assert_eq!(t.sweep_candidates().len() as u64, o["sweep_candidates"].as_u64().unwrap(), "sweep candidates");
    if with_paths {
        let mut bad = Vec::new();
        for (k, v) in o["pathDist"].as_object().unwrap() {
            let i = g.index(k.parse().unwrap()).unwrap();
            if t.path_dist(i).map(u64::from) != v.as_u64() {
                bad.push((k.clone(), v.as_u64(), t.path_dist(i)));
            }
        }
        assert!(bad.is_empty(), "{} pathDist mismatches: {:?}", bad.len(), &bad[..bad.len().min(10)]);
        for (k, v) in o["depends"].as_object().unwrap() {
            let i = g.index(k.parse().unwrap()).unwrap();
            assert_eq!(t.orphans_if_removed(i).iter().map(|&d| h(d)).collect::<Vec<_>>(), ids(v), "depends of {k}");
        }
    }
}

#[test]
fn adv05_dual_weapon_sets_counts_paths_and_condition_tags() {
    let t = build("adv05_dual_weapon_sets");
    assert_tree_parity(&t, &adversarial("adv05_dual_weapon_sets", "ws1"), true);
    assert_eq!((t.points.ws1, t.points.ws2, t.points.normal), (5, 4, 17));
    // Weapon Set II variant: same tree facts (the oracle re-probed the unchanged allocation).
    let doc = doc("fixtures/adversarial/adv05_dual_weapon_sets.xml");
    let items = pob2_tree::TreeItems::from_doc(pack(), &ctx().graph, parser(), &doc);
    let t2 = EffectiveTree::build(ctx(), parser(), pob2_tree::Allocation::from_doc(&doc), &items, pob2_tree::TreeOptions { weapon_set: 2, ..Default::default() });
    assert_tree_parity(&t2, &adversarial("adv05_dual_weapon_sets", "ws2"), false);
    // Node mods of a mode-n node carry `Condition: WeaponSet<n>`; mode-0 nodes carry none.
    let mut tagged = [0usize; 3];
    for (&i, &m) in &t.mode {
        for md in t.effective_mods(i).unwrap() {
            let ws: Vec<&str> = md.tags.iter().filter(|x| x.kind == Some(TagKind::Condition)).filter_map(|x| x.str("var")).filter(|v| v.starts_with("WeaponSet")).collect();
            if m == 0 {
                assert!(ws.is_empty(), "mode-0 node {} has {ws:?}", h(i));
            } else {
                assert_eq!(ws, vec![format!("WeaponSet{m}").as_str()], "node {} mode {m}", h(i));
                tagged[m as usize] += 1;
            }
        }
    }
    assert!(tagged[1] >= 6 && tagged[2] >= 4, "tagged mods per set {tagged:?}");
    // Imbalance warning: 1 Weapon Set II point to spare.
    let w = t.diagnostics_of("tree.weapon_set_imbalance");
    assert_eq!(w.len(), 1);
    assert!(w[0].message.contains("1 Weapon set 2"), "{}", w[0].message);
    // The combined list holds every active node's tagged mods.
    let all = t.mod_list(false);
    assert!(all.iter().filter(|m| m.tags.iter().any(|x| x.str("var") == Some("WeaponSet2"))).count() >= 4);
}

#[test]
fn adv07_attribute_switches_anoint_and_deep_orphans() {
    let t = build("adv07_attributes_anoint_orphans");
    let o = adversarial("adv07_attributes_anoint_orphans", "saved");
    assert_tree_parity(&t, &o, true);
    let g = &ctx().graph;
    let hb = g.index(27491).unwrap();
    assert!(t.is_granted(hb) && !t.is_allocated(hb));
    assert!(!t.sweep_candidates().contains(&hb));
    assert!(t.path_dist(hb).is_some());
    assert!(t.effective_mods(hb).is_some_and(|m| !m.is_empty()), "granted notable contributes mods");
    let deepest = o["depends"].as_object().unwrap().values().map(|v| v.as_array().unwrap().len()).max().unwrap();
    assert_eq!(deepest, 13);
    let root = g.index(o["allocated"][0].as_u64().unwrap() as u32).unwrap();
    assert!(t.orphans_if_removed(root).len() <= 13);
    assert!(t.allocated().iter().any(|&i| t.orphans_if_removed(i).len() == 13), "a 13-deep orphan chain");
    // Resolved attribute stats: +5 to the chosen attribute, sourced by the node itself.
    let n = g.index(1140).unwrap();
    assert_eq!(t.raw_mods(n)[0].name, "Str");
    assert_eq!(t.raw_mods(n)[0].source_label.as_deref(), Some("Tree:1140"));
}

#[test]
fn adv12_timeless_conquest_tribute_and_from_nothing() {
    let t = build("adv12_jewels_from_nothing_timeless");
    let o = adversarial("adv12_jewels_from_nothing_timeless", "saved");
    assert_tree_parity(&t, &o, true);
    let g = &ctx().graph;
    // Kulemak keystone replaces the keystone in radius; the replacement carries the legion keystone mod.
    let ks = g.index(55208).unwrap();
    assert_eq!(t.name(ks), "Sacrifice of Loyalty");
    assert_eq!(t.keystone_mod(ks).and_then(|m| m.source_label), Some("Treeabyss_keystone_2".to_string()));
    // Abyss conquest: small nodes become Tribute nodes, attribute nodes gain "+3 to Tribute" (none
    // is in this socket's radius, so that part swaps the timeless jewel into another one).
    let mut moved = doc("fixtures/adversarial/adv12_jewels_from_nothing_timeless.xml");
    let sockets = &mut moved.passives.jewel_sockets;
    let (a, b) = (sockets[&31683], sockets[&32671]);
    sockets.insert(31683, b);
    sockets.insert(32671, a);
    let items = pob2_tree::TreeItems::from_doc(pack(), g, parser(), &moved);
    let t2 = EffectiveTree::build(ctx(), parser(), pob2_tree::Allocation::from_doc(&moved), &items, pob2_tree::TreeOptions::default());
    let attr = g.index(11604).unwrap();
    assert_eq!(t2.stats(attr).lines, ["+5 to Intelligence", " ", "+3 to Tribute"]);
    assert!(t2.raw_mods(attr).iter().any(|m| m.name.contains("Tribute") && m.number() == Some(3.0)), "{:?}", t2.raw_mods(attr));
    let small = g.index(11472).unwrap();
    assert_eq!(t.name(small), "Tribute");
    assert_eq!(t.raw_mods(small)[0].source_label.as_deref(), Some("Tree:abyss_small_tribute"));
    // Notables in radius are not transformed and report the registered gap.
    assert!(!t.diagnostics_of("tree.timeless_notable_unmodelled").is_empty());
    // From Nothing: Ritual Cadence radius nodes are allocated without connection and depend only on themselves.
    for id in [338u32, 1151] {
        let i = g.index(id).unwrap();
        assert!(t.is_allocated(i) && t.paths.leap.contains_key(&i), "{id} held by From Nothing");
        assert_eq!(t.orphans_if_removed(i).iter().map(|&d| h(d)).collect::<Vec<_>>(), vec![id]);
    }
    assert!(t.diagnostics_of("tree.disconnected_node").is_empty());
    let types: BTreeMap<&str, usize> = t.allocated().iter().fold(BTreeMap::new(), |mut m, &i| {
        *m.entry(g.node(i).ntype.as_str()).or_default() += 1;
        m
    });
    assert_eq!(types.get("Socket"), Some(&3));
    let _ = NodeType::Keystone;
}

/// PoB2 PR #1804 (Baryanic Leylines / Disciple of Varashta): allocating a passive granting
/// `Non-Unique Time-Lost Jewels have 40% increased radius` upgrades non-unique `subType = "Radius"`
/// Time-Lost jewels (e.g. Small 1000 → Increased Small 1400) while leaving Unique Time-Lost jewels
/// at their base radius.
#[test]
fn baryanic_leylines_upgrades_non_unique_time_lost_jewel_radius_pob2_1804() {
    use std::sync::Arc;
    use pob2_tree::{Allocation, TreeContext, TreeItems, TreeOptions};

    let ext_parser = pob2_mods::ModParser::from_rules_bytes(&rules_bytes()).expect("rules").with_poe2_extensions(true);
    let ext_ctx = Arc::new(TreeContext::new(pack(), "1_0", &ext_parser).expect("tree context"));
    let g = &ext_ctx.graph;

    // Synthesised +40% radius tiers exist at 12..16 with exact PoB2 #1804 outer radii.
    assert!(g.radii.len() >= 16, "expected >=16 radii with #1804 tiers, got {}", g.radii.len());
    assert_eq!((g.radii[12].outer, g.radii[13].outer, g.radii[14].outer, g.radii[15].outer), (1400.0, 1610.0, 1820.0, 2100.0));

    // Locate the real Baryanic Leylines passive in the 1_0 pack and a regular jewel socket.
    let baryanic_idx = (0..g.len() as u32)
        .find(|&i| g.node(i).name.eq_ignore_ascii_case("Baryanic Leylines"))
        .expect("Baryanic Leylines node present in 1_0 pack");
    let baryanic_hash = g.hash(baryanic_idx);
    let socket_idx = g.sockets.iter().copied().find(|&s| g.has_radius(s) && g.in_radius(s, 12).len() > g.in_radius(s, 0).len()).expect("socket with strictly larger +40% Small radius");
    let socket_hash = g.hash(socket_idx);

    let make_doc = |rarity: &str, title: &str, base: &str| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
<Build level="90" className="Sorceress" ascendClassName="Disciple of Varashta" mainSocketGroup="1" targetVersion="0_1"/>
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="0" ascendClassId="0" nodes=""><Sockets><Socket nodeId="{socket_hash}" itemId="1"/></Sockets></Spec></Tree>
<Items activeItemSet="1"><Item id="1">
Rarity: {rarity}
{title}
{base}
Radius: Small
</Item><ItemSet id="1"/></Items>
</PathOfBuilding2>"#
        );
        pob2_model::import(&xml, Some(pack()), &pob2_model::ImportOptions::default()).expect("doc imports")
    };

    let doc_rare = make_doc("RARE", "Rare Time-Lost", "Time-Lost Ruby");
    let doc_unique = make_doc("UNIQUE", "Unique Time-Lost", "Time-Lost Diamond");

    let mut base_alloc = Allocation {
        tree_version: "1_0".into(),
        class: "Sorceress".into(),
        ascendancy: Some("Disciple of Varashta".into()),
        ..Default::default()
    };
    base_alloc.jewels.insert(socket_hash, 1);

    let items_rare = TreeItems::from_doc(pack(), g, &ext_parser, &doc_rare);
    let t_without = EffectiveTree::build(&ext_ctx, &ext_parser, base_alloc, &items_rare, TreeOptions::default());
    let rare_facts = items_rare.jewels.get(&socket_hash).expect("rare jewel facts");
    assert_eq!(t_without.time_lost_radius_increase(), 0.0);
    assert_eq!(t_without.effective_jewel_radius(rare_facts), Some(0));

    let t_with = t_without.with_edited_nodes(&ext_parser, &[baryanic_hash], &[], &[], &[]);
    assert_eq!(t_with.time_lost_radius_increase(), 40.0);
    assert_eq!(t_with.effective_jewel_radius(rare_facts), Some(12));
    assert!(g.in_radius(socket_idx, 12).len() > g.in_radius(socket_idx, 0).len());

    // Unique Time-Lost jewels must NOT receive the Non-Unique Time-Lost radius upgrade.
    let items_unique = TreeItems::from_doc(pack(), g, &ext_parser, &doc_unique);
    let unique_facts = items_unique.jewels.get(&socket_hash).expect("unique jewel facts");
    assert_eq!(t_with.effective_jewel_radius(unique_facts), Some(0));
}
