//! CAP-04 §10 moonlaif parity against `fixtures/snapshots/moonlaif.phase1.oracle.json`
//! (PoB2 `PassiveSpec` after a full load): allocation, granted passives, point accounting,
//! `pathDist` of every reachable unallocated node, `depends` of every allocated node, attribute
//! choices and every allocated node's raw mod list.

mod common;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use common::*;
use pob2_tree::EffectiveTree;
use serde_json::Value as J;

/// Moonlaif's effective tree (built once).
// @spec CAP-04#10.1
fn tree() -> &'static EffectiveTree {
    static T: OnceLock<EffectiveTree> = OnceLock::new();
    T.get_or_init(|| EffectiveTree::from_doc(ctx(), pack(), parser(), &doc("fixtures/moonlaif.char.json")))
}

/// Node hash of an index.
// @spec CAP-04#10.1
fn h(i: u32) -> u32 {
    ctx().graph.hash(i)
}

// @spec CAP-04#10.1, CAP-04#6.1, CAP-04#6.4, CAP-04#4.2, CAP-04#4.3, CAP-04#8
#[test]
fn moonlaif_allocation_granted_and_points_match_oracle() {
    let t = tree();
    let o = moonlaif_oracle();
    let alloc: Vec<u32> = t.allocated().into_iter().map(h).collect();
    let want: Vec<u32> = o["allocated"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(alloc, want, "allocated nodes");
    assert_eq!(alloc.len(), 128);
    let granted: Vec<(u32, String)> = t.granted().into_iter().map(|i| (h(i), t.name(i).to_string())).collect();
    let want_g: Vec<(u32, String)> = o["granted"].as_array().unwrap().iter().map(|g| (g["id"].as_u64().unwrap() as u32, g["name"].as_str().unwrap().to_string())).collect();
    assert_eq!(granted, want_g, "granted passives");
    for &(gh, _) in &granted {
        let i = ctx().graph.index(gh).unwrap();
        assert!(!t.is_allocated(i), "granted {gh} is not allocated for pathing");
        assert!(t.path_dist(i).is_some(), "granted {gh} still has a pathDist");
        assert!(!t.sweep_candidates().contains(&i), "granted {gh} is not a sweep candidate");
    }
    let p = &t.points;
    let op = &o["points"];
    assert_eq!((p.allocated, p.ascendancy, p.secondary, p.sockets, p.ws1, p.ws2, p.normal), (
        op["normal"].as_u64().unwrap() as u32,
        op["ascendancy"].as_u64().unwrap() as u32,
        op["secondary"].as_u64().unwrap() as u32,
        op["sockets"].as_u64().unwrap() as u32,
        op["ws1"].as_u64().unwrap() as u32,
        op["ws2"].as_u64().unwrap() as u32,
        op["normal_minus_min_ws"].as_u64().unwrap() as u32,
    ));
    assert_eq!((p.normal, p.ascendancy, p.ws1, p.ws2), (120, 8, 0, 0));
    let starts: Vec<u32> = t.active.iter().filter(|(_, s)| **s == pob2_tree::NodeSource::ClassStart).map(|(&i, _)| h(i)).collect();
    let want_s: Vec<u32> = o["class_starts"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(starts, want_s);
    assert!(t.diagnostics_of("tree.too_many_points").is_empty());
    assert!(t.diagnostics_of("tree.disconnected_node").is_empty(), "{:?}", t.diagnostics);
    assert!(t.diagnostics_of("tree.unknown_node").is_empty());
}

// @spec CAP-04#10.3, CAP-04#6.7
#[test]
fn moonlaif_path_dist_matches_oracle_for_every_reachable_node() {
    let t = tree();
    let o = moonlaif_oracle();
    let g = &ctx().graph;
    let mut ours: BTreeMap<String, u64> = BTreeMap::new();
    let mut unreachable = 0;
    for i in 0..g.len() as u32 {
        if t.is_allocated(i) {
            continue;
        }
        match t.path_dist(i) {
            Some(d) => {
                ours.insert(h(i).to_string(), d as u64);
            }
            None => unreachable += 1,
        }
    }
    let want: BTreeMap<String, u64> = o["pathDist"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap())).collect();
    let diffs: Vec<_> = want.iter().filter(|(k, v)| ours.get(*k) != Some(v)).map(|(k, v)| (k.clone(), *v, ours.get(k).copied())).collect();
    let extra: Vec<_> = ours.keys().filter(|k| !want.contains_key(*k)).collect();
    assert!(diffs.is_empty() && extra.is_empty(), "{} pathDist mismatches (first {:?}), {} extra reachable ({:?})", diffs.len(), &diffs[..diffs.len().min(10)], extra.len(), &extra[..extra.len().min(10)]);
    assert_eq!(ours.len(), 3799);
    assert_eq!(ours.len() as u64, o["reachable_unallocated"].as_u64().unwrap());
    assert_eq!(unreachable as u64, o["unreachable_unallocated"].as_u64().unwrap());
    assert_eq!(t.sweep_candidates().len() as u64, o["sweep_candidates"].as_u64().unwrap());
    assert_eq!(t.sweep_candidates().len(), 3270);
}

// @spec CAP-04#10.3, CAP-04#5
#[test]
fn moonlaif_orphans_if_removed_match_oracle_depends() {
    let t = tree();
    let o = moonlaif_oracle();
    let g = &ctx().graph;
    let mut bad = Vec::new();
    for (k, v) in o["depends"].as_object().unwrap() {
        let i = g.index(k.parse().unwrap()).unwrap();
        let ours: Vec<u64> = t.orphans_if_removed(i).iter().map(|&d| h(d) as u64).collect();
        let want: Vec<u64> = v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect();
        assert!(ours.contains(&(h(i) as u64)), "depends includes the node itself");
        if ours != want {
            bad.push((k.clone(), want.len(), ours.len()));
        }
    }
    assert_eq!(o["depends"].as_object().unwrap().len(), 128);
    assert!(bad.is_empty(), "{} depends mismatches: {:?}", bad.len(), &bad[..bad.len().min(10)]);
}

// @spec CAP-04#10.1, CAP-04#10.2, CAP-04#6.3
#[test]
fn moonlaif_attribute_choices_and_raw_node_mods_match_oracle() {
    let t = tree();
    let o = moonlaif_oracle();
    let g = &ctx().graph;
    let attrs = o["attribute_overrides"].as_object().unwrap();
    assert_eq!(attrs.len(), 33);
    for (k, v) in attrs {
        let i = g.index(k.parse().unwrap()).unwrap();
        assert_eq!(t.name(i), v.as_str().unwrap(), "attribute choice of {k}");
    }
    let mut bad = Vec::new();
    let mut compared = 0;
    for (k, n) in o["nodes"].as_object().unwrap() {
        let i = g.index(k.parse().unwrap()).unwrap();
        assert_eq!(t.name(i), n["name"].as_str().unwrap(), "name of {k}");
        assert_eq!(g.node(i).ntype.as_str(), n["type"].as_str().unwrap(), "type of {k}");
        assert_eq!(t.mode.get(&i).copied().unwrap_or(0) as u64, n["allocMode"].as_u64().unwrap());
        let lines: Vec<&str> = t.stats(i).lines.iter().map(String::as_str).collect();
        let want_lines: Vec<&str> = n["stats"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
        assert_eq!(lines, want_lines, "stat lines of {k}");
        let ours: Vec<String> = t.raw_mods(i).iter().map(canon).collect();
        let want: Vec<String> = oracle_mods(&n["mods"]).iter().map(canon).collect();
        compared += want.len();
        if ours != want {
            bad.push(format!("{k} {}:\n  ours {ours:?}\n  want {want:?}", n["name"]));
        }
        // No radius jewel transforms moonlaif's allocated nodes, so effective == raw mods.
        let eff: Vec<String> = t.effective_mods(i).unwrap().iter().map(canon).collect();
        let raw_or_keystone: Vec<String> = if g.node(i).ntype == pob2_tree::NodeType::Keystone { t.keystone_mod(i).iter().map(canon).collect() } else { want.clone() };
        assert_eq!(eff, raw_or_keystone, "effective mods of {k}");
    }
    assert!(bad.is_empty(), "{} node mod mismatches:\n{}", bad.len(), bad[..bad.len().min(6)].join("\n"));
    assert_eq!(compared, 188, "oracle mods compared");
    let _: &J = o;
}

/// What-if edits without pathing (`override.addNodes` / `removeNodes`): an empty edit rebuilds
/// identical mod lists; an added unconnected node becomes active with its own mods (no BFS
/// pruning, paths untouched); a removed node leaves the env; an attribute edit re-resolves the
/// node; radius coverage agrees with the per-node query.
// @spec CAP-04#6.2, CAP-04#6.3, CAP-04#6.5, CAP-09#6.2
#[test]
fn moonlaif_with_edited_nodes_overrides_without_pathing() {
    let t = tree();
    let g = &ctx().graph;
    let same = t.with_edited_nodes(parser(), &[], &[], &[], &[]);
    assert_eq!(same.node_mods, t.node_mods);
    assert_eq!(same.jewel_mods, t.jewel_mods);
    assert_eq!(same.active, t.active);

    // node 4 ("Shock Chance") is 22 steps from the tree: added as-is, not pruned.
    let i4 = g.index(4).unwrap();
    assert!(!t.is_active(i4) && t.path_dist(i4).is_some());
    let added = t.with_edited_nodes(parser(), &[4], &[], &[], &[]);
    assert!(added.is_active(i4));
    assert_eq!(added.mode.get(&i4), Some(&0));
    assert_eq!(added.effective_mods(i4).unwrap(), t.raw_mods(i4));
    assert_eq!(added.paths.dist, t.paths.dist, "paths are not rebuilt");
    for (i, m) in &t.node_mods {
        assert_eq!(added.node_mods.get(i), Some(m), "node {} unchanged", g.hash(*i));
    }

    let alloc = t.allocated();
    let victim = *alloc.iter().find(|&&i| !g.node(i).is_attribute).unwrap();
    let removed = t.with_edited_nodes(parser(), &[], &[g.hash(victim)], &[], &[]);
    assert!(!removed.is_active(victim) && !removed.node_mods.contains_key(&victim));
    assert_eq!(removed.active.len() + 1, t.active.len());

    let attr = *alloc.iter().find(|&&i| g.node(i).is_attribute).unwrap();
    let cur = t.alloc.attribute_choices[&g.hash(attr)];
    let other = [pob2_tree::model::Attribute::Str, pob2_tree::model::Attribute::Dex, pob2_tree::model::Attribute::Int].into_iter().find(|a| *a != cur).unwrap();
    let switched = t.with_edited_nodes(parser(), &[], &[], &[(g.hash(attr), other)], &[]);
    assert_ne!(switched.node_mods.get(&attr), t.node_mods.get(&attr), "attribute edit changes the node's mods");
    assert_eq!(switched.alloc.attribute_choices[&g.hash(attr)], other);

    let cov = t.radius_jewel_coverage();
    assert_eq!(cov.len(), g.len());
    for i in (0..g.len() as u32).step_by(7) {
        assert_eq!(cov[i as usize], t.affecting_radius_jewels(i), "coverage of {}", g.hash(i));
    }
}
