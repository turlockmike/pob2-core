//! Compiler for official GGG `grindinggear/poe2-skilltree-export` `data.json` into [`Tree`]
//! and patching/appending it onto an existing [`Pack`] (preserving schema-2 embedded rules).

use crate::compile::rebuild_tree_indexes;
use crate::Built;
use pob2_data::model::*;
use pob2_data::{format, strip_markup, HeaderMeta, Interner, Pack, Sym, Value};
use serde::Serialize;
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::f64::consts::PI;

/// Orbit radii measured from `poe2-skilltree-export` 1.0.0 `data.json`.
pub const ORBIT_RADII_1_0: [f64; 10] =
    [0.0, 82.0, 164.0, 334.0, 488.0, 657.0, 839.0, 250.0, 1076.0, 1320.0];

/// Slots per orbit in `poe2-skilltree-export` 1.0.0 (orbit 7 has 24 slots in 1.0).
pub const SKILLS_PER_ORBIT_1_0: [u32; 10] = [1, 12, 24, 24, 72, 72, 72, 24, 72, 144];

/// Generic attribute override node hashes in `skillOverrides`.
const BASE_ATTRIBUTE_OVERRIDES: [u32; 3] = [26297, 14927, 57022];

/// Summary counts produced by [`compile_ggg_tree_json`] / [`import_ggg_tree_into_pack`].
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GggTreeSummary {
    pub version: String,
    pub nodes: usize,
    pub groups: usize,
    pub edges: usize,
    pub edges_line: usize,
    pub edges_arc: usize,
    pub edges_hidden: usize,
    pub classes: usize,
    pub ascendancies: usize,
    pub notables: usize,
    pub keystones: usize,
    pub jewel_sockets: usize,
    pub jewel_slots: usize,
    pub switchable_nodes: usize,
    pub filtered_nodes: usize,
    pub source_sha256: String,
}

fn uniform_orbit_angles(n: u32) -> Vec<f64> {
    if n == 0 {
        return vec![0.0];
    }
    (0..n).map(|i| 2.0 * PI * f64::from(i) / f64::from(n)).collect()
}

fn normalise_stat_lines(stats: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in stats {
        let stripped = strip_markup(raw);
        for line in stripped.split('\n') {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

/// Normalize GGG `BlightCraftingItems` emotion IDs (e.g. `"ConcentratedLiquidFear"` -> `"Fear"`).
fn normalise_recipe_emotion(raw: &str) -> &str {
    for prefix in [
        "ConcentratedLiquid",
        "PotentLiquid",
        "DilutedLiquid",
        "Liquid",
    ] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    raw
}

fn str_field<'a>(obj: &'a Map<String, J>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(J::as_str)
}

fn bool_field(obj: &Map<String, J>, key: &str) -> bool {
    obj.get(key).and_then(J::as_bool).unwrap_or(false)
}

fn string_vec(obj: &Map<String, J>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(J::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(J::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn is_dnt_name(name: &str) -> bool {
    name.starts_with("DNT-UNUSED") || name.starts_with("[DNT")
}

/// Arc center matching `PassiveTree.lua` `BuildConnector` (shared with `compile::arc_for`).
fn arc_center(n1: &Node, n2: &Node, r: f64, orbit: i32) -> Option<(f64, f64)> {
    let (dx, dy) = (n2.x - n1.x, n2.y - n1.y);
    let dist = libm::hypot(dx, dy);
    if dist.partial_cmp(&(r * 2.0)) != Some(std::cmp::Ordering::Less) || dist == 0.0 {
        return None;
    }
    let sign = if orbit > 0 { 1.0 } else { -1.0 };
    let perp = libm::sqrt(r * r - (dist * dist) / 4.0) * sign;
    let cx = n1.x + dx / 2.0 + perp * (dy / dist);
    let cy = n1.y + dy / 2.0 - perp * (dx / dist);
    Some((cx, cy))
}

fn minor_arc(cx: f64, cy: f64, r: f64, n1: &Node, n2: &Node) -> Arc {
    let mut a1 = libm::atan2(n1.y - cy, n1.x - cx);
    let mut a2 = libm::atan2(n2.y - cy, n2.x - cx);
    if a1 > a2 {
        std::mem::swap(&mut a1, &mut a2);
    }
    if a2 - a1 >= PI {
        std::mem::swap(&mut a1, &mut a2);
    }
    Arc { cx, cy, r, from_angle: a1, to_angle: a2 }
}

/// Recover PoB's signed orbit index and exact [`Arc`] from GGG's `(orbitX, orbitY)`.
fn resolve_ggg_arc(n1: &Node, n2: &Node, orbit_x: f64, orbit_y: f64) -> (i32, Option<Arc>) {
    let r = libm::hypot(n1.x - orbit_x, n1.y - orbit_y);
    let mut best: Option<(usize, f64)> = None;
    for (idx, &cand_r) in ORBIT_RADII_1_0.iter().enumerate().skip(1) {
        let diff = (cand_r - r).abs();
        if diff <= 2.5 && best.is_none_or(|(_, d)| diff < d) {
            best = Some((idx, diff));
        }
    }
    let Some((idx, _)) = best else {
        // Non-standard arc radius: still draw a clean arc around GGG's exact (orbitX, orbitY).
        return (0, (r > 1.0).then(|| minor_arc(orbit_x, orbit_y, r, n1, n2)));
    };
    let cand_r = ORBIT_RADII_1_0[idx];
    let pos_err = arc_center(n1, n2, cand_r, idx as i32)
        .map_or(f64::INFINITY, |(cx, cy)| libm::hypot(cx - orbit_x, cy - orbit_y));
    let neg_err = arc_center(n1, n2, cand_r, -(idx as i32))
        .map_or(f64::INFINITY, |(cx, cy)| libm::hypot(cx - orbit_x, cy - orbit_y));
    let signed_orbit = if pos_err <= neg_err {
        idx as i32
    } else {
        -(idx as i32)
    };
    let arc_r = if r > 1.0 { r } else { cand_r };
    (signed_orbit, Some(minor_arc(orbit_x, orbit_y, arc_r, n1, n2)))
}

#[derive(Debug, Clone)]
struct CurvedTarget {
    to: u32,
    orbit_x: Option<f64>,
    orbit_y: Option<f64>,
}

/// Scale `0_5` jewel radii by 0.7 (PoE2 1.0 `-30%` jewel radius reduction).
fn scale_radii_1_0(i: &mut Interner, base_radii: &[JewelRadius]) -> Vec<JewelRadius> {
    if base_radii.is_empty() {
        return [
            ("Small", 0.0, 980.0),
            ("Medium", 0.0, 1127.0),
            ("Large", 0.0, 1274.0),
            ("Very Large", 0.0, 1470.0),
        ]
        .into_iter()
        .map(|(label, inner, outer)| JewelRadius {
            label: i.intern(label),
            inner,
            outer,
            extra: Value::Null,
        })
        .collect();
    }
    base_radii
        .iter()
        .map(|r| JewelRadius {
            label: r.label,
            inner: (r.inner * 0.7).round(),
            outer: (r.outer * 0.7).round(),
            extra: r.extra.clone(),
        })
        .collect()
}

/// Compile a `grindinggear/poe2-skilltree-export` `data.json` payload into a [`Tree`].
pub fn compile_ggg_tree_json(
    i: &mut Interner,
    version: &str,
    json_bytes: &[u8],
    base_radii: &[JewelRadius],
) -> Result<(Tree, GggTreeSummary), String> {
    let source_sha256 = format::hex(&format::sha256(json_bytes));
    let root: J = serde_json::from_slice(json_bytes)
        .map_err(|e| format!("parse skilltree JSON: {e}"))?;
    let root_obj = root
        .as_object()
        .ok_or_else(|| "skilltree JSON root is not an object".to_owned())?;

    // 1. Classes & active ascendancies (12 classes in GGG export; skip unpopulated classes /
    //    unnamed placeholder ascendancies while preserving GGG's class array index as `integer_id`).
    let raw_classes = root_obj
        .get("classes")
        .and_then(J::as_array)
        .ok_or_else(|| "skilltree JSON missing classes array".to_owned())?;

    // asc_id -> (raw_class_idx, asc_display_name)
    let mut asc_by_id: HashMap<String, (usize, String)> = HashMap::new();
    // orig_hash -> Vec<(class_name, override_hash)>
    let mut switch_pairs: BTreeMap<u32, Vec<(String, u32)>> = BTreeMap::new();
    let mut active_class_name_by_idx: HashMap<usize, String> = HashMap::new();

    struct PendingClass {
        raw_idx: usize,
        name: String,
        base_str: f64,
        base_dex: f64,
        base_int: f64,
        ascendancies: Vec<Ascendancy>,
    }
    let mut pending_classes: Vec<PendingClass> = Vec::new();

    for (raw_idx, cl_val) in raw_classes.iter().enumerate() {
        let Some(cl) = cl_val.as_object() else { continue };
        let Some(cname) = str_field(cl, "name").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mut active_ascs = Vec::new();
        if let Some(arr) = cl.get("ascendancies").and_then(J::as_array) {
            for asc_val in arr {
                let Some(ao) = asc_val.as_object() else { continue };
                let Some(aid) = str_field(ao, "id").map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let Some(aname) = str_field(ao, "name").map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let asc_idx = active_ascs.len() as u32 + 1;
                asc_by_id.insert(aid.to_owned(), (raw_idx, aname.to_owned()));
                active_ascs.push(Ascendancy {
                    index: asc_idx,
                    id: i.intern(aname),
                    name: i.intern(aname),
                    internal_id: Some(i.intern(aid)),
                    extra: Value::Null,
                });
            }
        }
        if active_ascs.is_empty() {
            continue;
        }
        active_class_name_by_idx.insert(raw_idx, cname.to_owned());
        if let Some(pairs) = cl.get("overridePairs").and_then(J::as_object) {
            for (orig_k, ov_v) in pairs {
                if let (Ok(orig_h), Some(ov_h)) =
                    (orig_k.parse::<u32>(), ov_v.as_u64().map(|x| x as u32))
                {
                    switch_pairs
                        .entry(orig_h)
                        .or_default()
                        .push((cname.to_owned(), ov_h));
                }
            }
        }
        pending_classes.push(PendingClass {
            raw_idx,
            name: cname.to_owned(),
            base_str: cl.get("base_str").and_then(J::as_f64).unwrap_or(0.0),
            base_dex: cl.get("base_dex").and_then(J::as_f64).unwrap_or(0.0),
            base_int: cl.get("base_int").and_then(J::as_f64).unwrap_or(0.0),
            ascendancies: active_ascs,
        });
    }

    // 2. Skill overrides (generic attributes + class switchable node variants)
    let raw_overrides = root_obj
        .get("skillOverrides")
        .and_then(J::as_object)
        .cloned()
        .unwrap_or_default();

    let parse_override_option = |i: &mut Interner, hash: u32, class_name: Option<&str>| -> Option<NodeOption> {
        let ov = raw_overrides.get(&hash.to_string())?.as_object()?;
        let name = strip_markup(str_field(ov, "name").unwrap_or(""));
        let stats_raw = string_vec(ov, "stats");
        let stats: Vec<Sym> = normalise_stat_lines(&stats_raw)
            .into_iter()
            .map(|s| i.intern(&s))
            .collect();
        Some(NodeOption {
            id: hash,
            class_name: class_name.map(|c| i.intern(c)),
            name: i.intern(&name),
            icon: str_field(ov, "icon").filter(|s| !s.is_empty()).map(|s| i.intern(s)),
            stats,
            extra: Value::Null,
        })
    };

    let base_attr_options: Vec<NodeOption> = BASE_ATTRIBUTE_OVERRIDES
        .iter()
        .filter_map(|&h| parse_override_option(i, h, None))
        .collect();

    // 3. Groups
    let raw_groups = root_obj
        .get("groups")
        .and_then(J::as_object)
        .ok_or_else(|| "skilltree JSON missing groups object".to_owned())?;
    let mut group_pos: HashMap<u32, (f64, f64)> = HashMap::with_capacity(raw_groups.len());
    let mut groups: Vec<Group> = Vec::with_capacity(raw_groups.len());
    for (gid_str, gval) in raw_groups {
        let Ok(gid) = gid_str.parse::<u32>() else { continue };
        let Some(g) = gval.as_object() else { continue };
        let gx = g.get("x").and_then(J::as_f64).unwrap_or(0.0);
        let gy = g.get("y").and_then(J::as_f64).unwrap_or(0.0);
        group_pos.insert(gid, (gx, gy));
        let orbits = g
            .get("orbits")
            .and_then(J::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect())
            .unwrap_or_default();
        let g_nodes = g
            .get("nodes")
            .and_then(J::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .map(|x| x as u32)
                    .collect()
            })
            .unwrap_or_default();
        groups.push(Group {
            id: gid,
            x: gx,
            y: gy,
            orbits,
            nodes: g_nodes,
            extra: Value::Null,
        });
    }
    groups.sort_by_key(|g| g.id);

    // 4. Nodes
    let raw_nodes = root_obj
        .get("nodes")
        .and_then(J::as_object)
        .ok_or_else(|| "skilltree JSON missing nodes object".to_owned())?;

    let mut nodes: Vec<Node> = Vec::with_capacity(raw_nodes.len());
    let mut out_edges_by_node: HashMap<u32, Vec<u32>> = HashMap::with_capacity(raw_nodes.len());
    let mut curved_by_node: HashMap<u32, Vec<CurvedTarget>> = HashMap::new();
    let mut hide_conn_nodes: BTreeSet<u32> = BTreeSet::new();
    let mut class_start_by_name: BTreeMap<String, u32> = BTreeMap::new();
    let mut filtered_nodes = 0usize;
    let mut switchable_nodes = 0usize;

    for (key, nval) in raw_nodes {
        if key == "root" {
            continue;
        }
        let Ok(key_hash) = key.parse::<u32>() else { continue };
        let Some(no) = nval.as_object() else { continue };
        let Some(hash) = no.get("skill").and_then(J::as_u64).map(|x| x as u32) else {
            continue;
        };
        if hash != key_hash {
            continue;
        }
        let raw_name = str_field(no, "name").unwrap_or("");
        if is_dnt_name(raw_name) {
            filtered_nodes += 1;
            continue;
        }
        let asc_id = str_field(no, "ascendancyId").map(str::trim).filter(|s| !s.is_empty());
        let asc_display: Option<String> = match asc_id {
            Some(aid) => match asc_by_id.get(aid) {
                Some((_, disp)) => Some(disp.clone()),
                None => {
                    filtered_nodes += 1;
                    continue;
                }
            },
            None => None,
        };

        let is_asc_start = bool_field(no, "isAscendancyStart");
        let is_mastery = bool_field(no, "isMastery");
        let is_keystone = bool_field(no, "isKeystone");
        let is_notable = bool_field(no, "isNotable");
        let is_jewel_socket = bool_field(no, "isJewelSocket");
        let is_attribute = bool_field(no, "isGenericAttribute");
        let is_free = bool_field(no, "isFree");
        let is_blighted = bool_field(no, "isBlighted");
        let is_multi = bool_field(no, "isMultipleChoice");
        let is_multi_opt = bool_field(no, "isMultipleChoiceOption");

        let mut classes_start: Vec<Sym> = Vec::new();
        if let Some(csi) = no.get("classStartIndex").and_then(J::as_array) {
            for idx_val in csi {
                if let Some(raw_idx) = idx_val.as_u64().map(|x| x as usize) {
                    if let Some(cname) = active_class_name_by_idx.get(&raw_idx) {
                        classes_start.push(i.intern(cname));
                        class_start_by_name.entry(cname.clone()).or_insert(hash);
                    }
                }
            }
        }

        let clean_name = if is_asc_start {
            asc_display.clone().unwrap_or_else(|| strip_markup(raw_name).into_owned())
        } else {
            strip_markup(raw_name).into_owned()
        };

        let mut flags = 0u32;
        if !classes_start.is_empty() {
            flags |= node_flags::CLASS_START;
        }
        if is_asc_start {
            flags |= node_flags::ASCENDANCY_START;
        }
        if is_mastery {
            flags |= node_flags::ONLY_IMAGE;
        }
        if is_keystone {
            flags |= node_flags::KEYSTONE;
        }
        if is_notable {
            flags |= node_flags::NOTABLE;
        }
        if is_notable && is_jewel_socket {
            // Notable sockets (e.g. Crystalline Phylactery) keep NodeKind::Notable + CONTAIN_JEWEL_SOCKET
            // so NodeType::of classifies them as Notable while TreeGraph still indexes them as sockets.
            flags |= node_flags::CONTAIN_JEWEL_SOCKET;
        } else if is_jewel_socket {
            flags |= node_flags::JEWEL_SOCKET;
        }
        if is_attribute {
            flags |= node_flags::ATTRIBUTE;
        }
        if is_free {
            flags |= node_flags::FREE_ALLOCATE;
        }
        if is_multi {
            flags |= node_flags::MULTIPLE_CHOICE;
        }
        if is_multi_opt {
            flags |= node_flags::MULTIPLE_CHOICE_OPTION;
        }
        if is_jewel_socket && is_blighted {
            flags |= node_flags::SINISTER | node_flags::NO_RADIUS;
        }

        let kind = if flags & node_flags::CLASS_START != 0 {
            NodeKind::ClassStart
        } else if flags & node_flags::ONLY_IMAGE != 0 {
            NodeKind::OnlyImage
        } else if flags & node_flags::ASCENDANCY_START != 0 {
            NodeKind::AscendancyStart
        } else if flags & node_flags::KEYSTONE != 0 {
            NodeKind::Keystone
        } else if flags & node_flags::NOTABLE != 0 {
            NodeKind::Notable
        } else if flags & node_flags::JEWEL_SOCKET != 0 {
            NodeKind::JewelSocket
        } else if flags & node_flags::ATTRIBUTE != 0 {
            NodeKind::Attribute
        } else {
            NodeKind::Normal
        };

        let group = no.get("group").and_then(J::as_u64).map(|g| g as u32);
        let orbit = no.get("orbit").and_then(J::as_u64).unwrap_or(0) as u32;
        let orbit_index = no.get("orbitIndex").and_then(J::as_u64).unwrap_or(0) as u32;
        let x = no.get("x").and_then(J::as_f64).unwrap_or(0.0);
        let y = no.get("y").and_then(J::as_f64).unwrap_or(0.0);
        let angle = group
            .and_then(|gid| group_pos.get(&gid).copied())
            .map_or(0.0, |(gx, gy)| {
                let (dx, dy) = (x - gx, y - gy);
                if dx * dx + dy * dy > 1e-6 {
                    libm::atan2(dx, -dy).rem_euclid(2.0 * PI)
                } else {
                    0.0
                }
            });

        let stats_raw = string_vec(no, "stats");
        let stats: Vec<Sym> = normalise_stat_lines(&stats_raw)
            .into_iter()
            .map(|s| i.intern(&s))
            .collect();
        let flavour: Vec<Sym> = normalise_stat_lines(&string_vec(no, "flavourText"))
            .into_iter()
            .map(|s| i.intern(&s))
            .collect();
        let recipe: Vec<Sym> = string_vec(no, "recipe")
            .into_iter()
            .map(|r| i.intern(normalise_recipe_emotion(&r)))
            .collect();

        let mut options = Vec::new();
        if is_attribute {
            options.extend(base_attr_options.iter().cloned());
        }
        if let Some(pairs) = switch_pairs.get(&hash) {
            let mut sorted_pairs = pairs.clone();
            sorted_pairs.sort();
            let mut added = 0usize;
            for (cname, ov_hash) in sorted_pairs {
                if let Some(opt) = parse_override_option(i, ov_hash, Some(&cname)) {
                    options.push(opt);
                    added += 1;
                }
            }
            if added > 0 {
                flags |= node_flags::SWITCHABLE;
                switchable_nodes += 1;
            }
        }

        let mut extra_map = Map::new();
        let string_id_str = str_field(no, "id").filter(|s| !s.is_empty());
        if is_jewel_socket && is_blighted {
            if let Some(sid) = string_id_str {
                extra_map.insert("aliasPassiveSocket".into(), json!(sid));
            }
        }
        for key in [
            "unlockConstraint",
            "activeEffectImage",
            "keystonesInRadius",
            "multipleChoiceParent",
            "variantEffects",
            "hideConnection",
        ] {
            if let Some(v) = no.get(key) {
                extra_map.insert(key.into(), v.clone());
            }
        }
        if let Some(gs) = no.get("grantedSkill").and_then(J::as_object) {
            if let Some(bt) = str_field(gs, "baseType").or_else(|| str_field(gs, "typeLine")) {
                extra_map.insert("grantedSkillName".into(), json!(bt));
            }
        }
        if bool_field(no, "hideConnection") {
            hide_conn_nodes.insert(hash);
        }

        // Collect out-edges and curved connections; `Node::connections` is finalized once node positions
        // allow resolving GGG's `(orbitX, orbitY)` into PoB's signed orbit index.
        let mut outs = Vec::new();
        if let Some(arr) = no.get("out").and_then(J::as_array) {
            for v in arr {
                if let Some(h) = v
                    .as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                {
                    outs.push(h as u32);
                }
            }
        }
        if let Some(arr) = no.get("connections").and_then(J::as_array) {
            let mut curved = Vec::with_capacity(arr.len());
            for c in arr {
                let Some(co) = c.as_object() else { continue };
                let Some(to) = co
                    .get("to")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .map(|x| x as u32)
                else {
                    continue;
                };
                curved.push(CurvedTarget {
                    to,
                    orbit_x: co.get("orbitX").and_then(J::as_f64),
                    orbit_y: co.get("orbitY").and_then(J::as_f64),
                });
            }
            if !curved.is_empty() {
                curved_by_node.insert(hash, curved);
            }
        }
        out_edges_by_node.insert(hash, outs);

        nodes.push(Node {
            hash,
            name: i.intern(&clean_name),
            kind,
            flags,
            stats,
            ascendancy: asc_display.as_deref().map(|s| i.intern(s)),
            group,
            orbit,
            orbit_index,
            x,
            y,
            angle,
            icon: str_field(no, "icon").filter(|s| !s.is_empty()).map(|s| i.intern(s)),
            string_id: string_id_str.map(|s| i.intern(s)),
            recipe,
            classes_start,
            options,
            connections: Vec::new(),
            flavour_text: flavour,
            extra: if extra_map.is_empty() {
                Value::Null
            } else {
                Value::from_json(&J::Object(extra_map), i)
            },
        });
    }
    nodes.sort_by_key(|n| n.hash);
    nodes.dedup_by_key(|n| n.hash);

    // 5. Resolve per-node `connections` and undirected `edges`
    let mut node_idx_by_hash: HashMap<u32, usize> = HashMap::with_capacity(nodes.len());
    for (idx, n) in nodes.iter().enumerate() {
        node_idx_by_hash.insert(n.hash, idx);
    }

    // Populate `Node::connections` (curved first, then remaining straight `out` edges).
    for idx in 0..nodes.len() {
        let h = nodes[idx].hash;
        let mut conns = Vec::new();
        let mut seen_targets = BTreeSet::new();
        if let Some(curved) = curved_by_node.get(&h) {
            for ct in curved {
                if !seen_targets.insert(ct.to) {
                    continue;
                }
                let signed_orbit = match (node_idx_by_hash.get(&ct.to), ct.orbit_x, ct.orbit_y) {
                    (Some(&ti), Some(ox), Some(oy)) => {
                        resolve_ggg_arc(&nodes[idx], &nodes[ti], ox, oy).0
                    }
                    _ => 0,
                };
                conns.push(Connection { id: ct.to, orbit: signed_orbit });
            }
        }
        if let Some(outs) = out_edges_by_node.get(&h) {
            for &to in outs {
                if seen_targets.insert(to) {
                    conns.push(Connection { id: to, orbit: 0 });
                }
            }
        }
        nodes[idx].connections = conns;
    }

    let mut edges: Vec<Edge> = Vec::new();
    let mut seen_edges: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (ni, n) in nodes.iter().enumerate() {
        let curved = curved_by_node.get(&n.hash);
        for c in &n.connections {
            let Some(&oi) = node_idx_by_hash.get(&c.id) else {
                continue;
            };
            let o = &nodes[oi];
            if n.kind == NodeKind::OnlyImage || o.kind == NodeKind::OnlyImage || n.hash == o.hash {
                continue;
            }
            let key = (n.hash.min(o.hash), n.hash.max(o.hash));
            if !seen_edges.insert(key) {
                continue;
            }
            let hidden = n.ascendancy != o.ascendancy
                || !n.classes_start.is_empty()
                || !o.classes_start.is_empty()
                || hide_conn_nodes.contains(&n.hash)
                || hide_conn_nodes.contains(&o.hash);
            let mut kind = if hidden { EdgeKind::Hidden } else { EdgeKind::Line };
            let mut arc = None;
            let mut orbit = c.orbit;
            if !hidden {
                if let Some(ct) = curved.and_then(|list| list.iter().find(|x| x.to == o.hash)) {
                    if let (Some(ox), Some(oy)) = (ct.orbit_x, ct.orbit_y) {
                        let (resolved_orbit, resolved_arc) =
                            resolve_ggg_arc(&nodes[ni], o, ox, oy);
                        orbit = resolved_orbit;
                        if let Some(a) = resolved_arc {
                            arc = Some(a);
                            kind = EdgeKind::Arc;
                        }
                    }
                }
            }
            edges.push(Edge { a: n.hash, b: o.hash, orbit, kind, arc });
        }
    }
    edges.sort_by_key(|e| (e.a.min(e.b), e.a.max(e.b)));

    // 6. Classes (finalized with start_node)
    let mut asc_total = 0usize;
    let classes: Vec<Class> = pending_classes
        .into_iter()
        .enumerate()
        .map(|(ci, pc)| {
            asc_total += pc.ascendancies.len();
            let start_node = class_start_by_name.get(&pc.name).copied();
            Class {
                index: ci as u32,
                name: i.intern(&pc.name),
                integer_id: pc.raw_idx as u32,
                base_str: pc.base_str,
                base_dex: pc.base_dex,
                base_int: pc.base_int,
                ascendancies: pc.ascendancies,
                start_node,
                extra: Value::Null,
            }
        })
        .collect();

    // 7. Jewel slots & 1.0 scaled radii
    let jewel_slots: Vec<u32> = root_obj
        .get("jewelSlots")
        .and_then(J::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect())
        .unwrap_or_default();
    let radii = scale_radii_1_0(i, base_radii);

    let orbit_angles: Vec<Vec<f64>> = SKILLS_PER_ORBIT_1_0
        .iter()
        .map(|&n| uniform_orbit_angles(n))
        .collect();
    let bounds = Bounds {
        min_x: root_obj.get("min_x").and_then(J::as_f64).unwrap_or(0.0),
        min_y: root_obj.get("min_y").and_then(J::as_f64).unwrap_or(0.0),
        max_x: root_obj.get("max_x").and_then(J::as_f64).unwrap_or(0.0),
        max_y: root_obj.get("max_y").and_then(J::as_f64).unwrap_or(0.0),
    };

    let summary = GggTreeSummary {
        version: version.to_owned(),
        nodes: nodes.len(),
        groups: groups.len(),
        edges: edges.len(),
        edges_line: edges.iter().filter(|e| e.kind == EdgeKind::Line).count(),
        edges_arc: edges.iter().filter(|e| e.kind == EdgeKind::Arc).count(),
        edges_hidden: edges.iter().filter(|e| e.kind == EdgeKind::Hidden).count(),
        classes: classes.len(),
        ascendancies: asc_total,
        notables: nodes.iter().filter(|n| n.has(node_flags::NOTABLE)).count(),
        keystones: nodes.iter().filter(|n| n.kind == NodeKind::Keystone).count(),
        jewel_sockets: nodes
            .iter()
            .filter(|n| n.has(node_flags::JEWEL_SOCKET) || n.has(node_flags::CONTAIN_JEWEL_SOCKET))
            .count(),
        jewel_slots: jewel_slots.len(),
        switchable_nodes,
        filtered_nodes,
        source_sha256,
    };

    let tree = Tree {
        version: i.intern(version),
        nodes,
        groups,
        edges,
        jewel_slots,
        classes,
        radii,
        constants: TreeConstants {
            orbit_radii: ORBIT_RADII_1_0.to_vec(),
            skills_per_orbit: SKILLS_PER_ORBIT_1_0.to_vec(),
            orbit_angles,
            pss_centre_inner_radius: 130.0,
            extra: Value::Null,
        },
        bounds,
        extra: Value::Null,
    };

    Ok((tree, summary))
}

/// Patch or append a compiled `grindinggear/poe2-skilltree-export` tree onto `base_pack`,
/// preserving embedded schema-2 rules and returning a verified [`Built`] pack.
pub fn import_ggg_tree_into_pack(
    base_pack: &Pack,
    tree_json_bytes: &[u8],
    version: &str,
    game_version: &str,
    source_label: &str,
) -> Result<(Built, GggTreeSummary), String> {
    let mut contents = base_pack
        .to_contents()
        .map_err(|e| format!("clone base pack contents: {e}"))?;
    let mut interner = Interner::from_table(std::mem::take(&mut contents.symbols));
    let base_radii: Vec<JewelRadius> = base_pack
        .latest_tree()
        .map(|t| t.radii.clone())
        .unwrap_or_default();

    let (tree, summary) =
        compile_ggg_tree_json(&mut interner, version, tree_json_bytes, &base_radii)?;

    if let Some(pos) = contents
        .trees
        .trees
        .iter()
        .position(|t| interner.get(t.version) == version)
    {
        contents.trees.trees[pos] = tree;
    } else {
        contents.trees.trees.push(tree);
    }
    let ver_sym = interner.intern(version);
    contents.trees.latest = Some(ver_sym);
    contents.indexes.trees = rebuild_tree_indexes(&mut interner, &contents.trees.trees);
    contents.symbols = interner.finish();

    let tree_versions: Vec<String> = contents
        .trees
        .trees
        .iter()
        .map(|t| contents.symbols.get(t.version).to_owned())
        .collect();

    let mut cov: J = serde_json::from_str(&contents.coverage_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = cov.as_object_mut() {
        obj.insert("game_version".into(), json!(game_version));
        obj.insert("tree_versions".into(), json!(tree_versions));
        obj.insert("latest_tree_version".into(), json!(version));
        obj.insert(
            "ggg_skilltree_export".into(),
            json!({
                "source": source_label,
                "sha256": summary.source_sha256,
                "version": summary.version,
                "nodes": summary.nodes,
                "groups": summary.groups,
                "edges": summary.edges,
                "classes": summary.classes,
                "ascendancies": summary.ascendancies,
                "notables": summary.notables,
                "keystones": summary.keystones,
            }),
        );
    }
    contents.coverage_json = serde_json::to_string(&cov).unwrap_or_else(|_| "{}".into());

    let base_hdr = base_pack.header();
    let meta = HeaderMeta {
        game_version: game_version.to_owned(),
        fork_commit: base_hdr.fork_commit.clone(),
        exporter_version: base_hdr.exporter_version.clone(),
        ir_schema: base_hdr.ir_schema,
        tree_versions,
        latest_tree_version: version.to_owned(),
    };

    let (mut bytes, mut hash) = contents
        .encode(&meta)
        .map_err(|e| format!("encode pack: {e}"))?;

    // Preserve embedded schema-2 parser/config rules from the base pack.
    if base_pack.has_embedded_rules() {
        let p_raw = base_pack
            .embedded_parser_rules()
            .map_err(|e| format!("read base parser rules: {e}"))?
            .ok_or_else(|| "base pack missing parser rules".to_owned())?;
        let c_raw = base_pack
            .embedded_config_rules()
            .map_err(|e| format!("read base config rules: {e}"))?
            .ok_or_else(|| "base pack missing config rules".to_owned())?;
        (bytes, hash) = format::with_optional_sections(
            &bytes,
            &[("parser_rules", p_raw), ("config_rules", c_raw)],
        )
        .map_err(|e| format!("embed rules into pack: {e}"))?;
    }

    let verified = Pack::from_bytes(bytes.clone()).map_err(|e| format!("reopen pack: {e}"))?;
    verified
        .verify()
        .map_err(|e| format!("verify built pack: {e}"))?;

    let pack_hash = format::hex(&hash);
    if let Some(obj) = cov.as_object_mut() {
        obj.insert("pack_hash".into(), json!(pack_hash));
        obj.insert("pack_bytes".into(), json!(bytes.len()));
        obj.insert("embedded_rules".into(), json!(verified.has_embedded_rules()));
    }

    Ok((
        Built {
            bytes,
            pack_hash,
            coverage: cov,
            diagnostics: Vec::new(),
        },
        summary,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::write_synthetic_ir;

    fn sample_ggg_tree_json() -> Vec<u8> {
        // Synthetic GGG export exercising: playable/unpopulated classes, disabled ascendancy,
        // ascendancy start renaming, curved arc sign + orbitX/orbitY, notable+socket
        // (Crystalline Phylactery), blighted sinister socket, generic attribute + overridePairs,
        // hideConnection, unlockConstraint, and recipe normalization.
        serde_json::to_vec(&json!({
            "tree": "Default",
            "classes": [
                { "name": "Marauder", "base_str": 15, "base_dex": 7, "base_int": 7, "ascendancies": [] },
                {
                    "name": "Witch",
                    "base_str": 7,
                    "base_dex": 7,
                    "base_int": 15,
                    "overridePairs": { "200": 9001 },
                    "ascendancies": [
                        { "id": "Witch1", "name": "Infernalist" },
                        { "id": "Witch3", "name": "Lich" }
                    ]
                },
                {
                    "name": "Duelist",
                    "base_str": 11,
                    "base_dex": 11,
                    "base_int": 7,
                    "ascendancies": [
                        { "id": "Duelist1", "name": "Master at Arms" },
                        { "id": "Duelist3", "name": null }
                    ]
                }
            ],
            "groups": {
                "1": { "x": 0.0, "y": 0.0, "orbits": [0, 2], "nodes": ["10", "200", "201", "300"] },
                "2": { "x": 500.0, "y": 0.0, "orbits": [0], "nodes": ["400", "500", "600"] }
            },
            "nodes": {
                "root": { "group": 0, "orbit": 0, "orbitIndex": 0, "out": ["10"], "in": [] },
                "10": {
                    "id": "witch_start",
                    "skill": 10,
                    "name": "WITCH",
                    "stats": [],
                    "classStartIndex": [1],
                    "group": 1,
                    "orbit": 0,
                    "orbitIndex": 0,
                    "x": 0.0,
                    "y": 0.0,
                    "out": ["200"],
                    "in": []
                },
                "200": {
                    "id": "attr_1",
                    "skill": 200,
                    "name": "Attribute",
                    "isGenericAttribute": true,
                    "stats": ["+5 to any [Attributes|Attribute]"],
                    "group": 1,
                    "orbit": 2,
                    "orbitIndex": 0,
                    "x": 0.0,
                    "y": -164.0,
                    "out": ["201", "300"],
                    "connections": [{ "to": 201, "orbit": 2, "orbitX": 0.0, "orbitY": 0.0 }],
                    "in": ["10"]
                },
                "201": {
                    "id": "notable_1",
                    "skill": 201,
                    "name": "Embrace the Night",
                    "isNotable": true,
                    "isBlighted": true,
                    "recipe": ["ConcentratedLiquidFear", "LiquidDespair"],
                    "stats": ["You have no [Spirit]\nBase Maximum Nightguard is 100"],
                    "group": 1,
                    "orbit": 2,
                    "orbitIndex": 6,
                    "x": 164.0,
                    "y": 0.0,
                    "out": ["300"],
                    "in": ["200"]
                },
                "300": {
                    "id": "voices_jewel_slot1",
                    "skill": 300,
                    "name": "Sinister Socket",
                    "isJewelSocket": true,
                    "isBlighted": true,
                    "stats": [],
                    "group": 1,
                    "orbit": 0,
                    "orbitIndex": 0,
                    "x": 50.0,
                    "y": 50.0,
                    "out": [],
                    "in": ["200"]
                },
                "400": {
                    "id": "AscendancyWitch3Start",
                    "skill": 400,
                    "name": "Necromancer",
                    "ascendancyId": "Witch3",
                    "isAscendancyStart": true,
                    "stats": [],
                    "group": 2,
                    "orbit": 0,
                    "orbitIndex": 0,
                    "x": 500.0,
                    "y": 0.0,
                    "out": ["500"],
                    "in": ["201"]
                },
                "500": {
                    "id": "AscendancyWitch3Notable1",
                    "skill": 500,
                    "name": "Crystalline Phylactery",
                    "ascendancyId": "Witch3",
                    "isNotable": true,
                    "isJewelSocket": true,
                    "stats": ["100% increased Effect of bonuses gained from Socketed [Jewel]"],
                    "group": 2,
                    "orbit": 0,
                    "orbitIndex": 0,
                    "x": 600.0,
                    "y": 0.0,
                    "out": [],
                    "in": ["400"]
                },
                "600": {
                    "id": "mastery_1",
                    "skill": 600,
                    "name": "Bow Mastery",
                    "isMastery": true,
                    "unlockConstraint": { "nodes": [201], "ascendancy": "Witch3" },
                    "stats": [],
                    "group": 2,
                    "orbit": 0,
                    "orbitIndex": 0,
                    "x": 650.0,
                    "y": 50.0,
                    "out": [],
                    "in": []
                },
                "700": {
                    "id": "AscendancyDuelist3Unused",
                    "skill": 700,
                    "name": "Placeholder",
                    "ascendancyId": "Duelist3",
                    "stats": [],
                    "group": 2,
                    "orbit": 0,
                    "orbitIndex": 0,
                    "x": 700.0,
                    "y": 0.0,
                    "out": [],
                    "in": []
                }
            },
            "skillOverrides": {
                "26297": { "skill": 26297, "name": "Strength", "stats": ["+5 to [Strength]"] },
                "14927": { "skill": 14927, "name": "Dexterity", "stats": ["+5 to [Dexterity]"] },
                "57022": { "skill": 57022, "name": "Intelligence", "stats": ["+5 to [Intelligence]"] },
                "9001": { "skill": 9001, "name": "Witch Override", "stats": ["10% increased [Spell] Damage"] }
            },
            "jewelSlots": [300, 500],
            "min_x": -1000,
            "min_y": -1000,
            "max_x": 1000,
            "max_y": 1000
        }))
        .unwrap()
    }

    #[test]
    fn compiles_ggg_tree_and_patches_pack() {
        let dir = std::env::temp_dir().join(format!("pob2-ggg-tree-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_synthetic_ir(&dir).unwrap();
        let parser_json = br#"{"schema":"pob2-mods-rules/1","lists":{}}"#;
        let config_json = br#"{"rules":{}}"#;
        let base_built = crate::embed_rules(
            crate::build_from_ir_dir(&dir).unwrap(),
            parser_json,
            config_json,
        )
        .unwrap();
        let base_pack = Pack::from_bytes(base_built.bytes).unwrap();
        let tree_bytes = sample_ggg_tree_json();

        let (patched, summary) = import_ggg_tree_into_pack(
            &base_pack,
            &tree_bytes,
            "1_0",
            "1.0.0",
            "test",
        )
        .unwrap();
        let pack = Pack::from_bytes(patched.bytes).unwrap();
        pack.verify().unwrap();
        assert!(pack.has_embedded_rules());
        assert_eq!(pack.header().game_version, "1.0.0");
        assert_eq!(pack.header().latest_tree_version, "1_0");
        assert_eq!(summary.filtered_nodes, 1);

        let t = pack.tree("1_0").expect("1_0 tree");
        // Only playable classes (Witch integer_id=1, Duelist integer_id=2 in this test fixture)
        assert_eq!(t.classes.len(), 2);
        assert_eq!(pack.str(t.classes[0].name), "Witch");
        assert_eq!(t.classes[0].integer_id, 1);
        assert_eq!(pack.str(t.classes[1].name), "Duelist");
        assert_eq!(t.classes[1].integer_id, 2);
        assert_eq!(t.classes[1].ascendancies.len(), 1);

        // Ascendancy start gets display name ("Lich" instead of "Necromancer")
        let asc_start = t.node(400).unwrap();
        assert_eq!(pack.str(asc_start.name), "Lich");
        assert_eq!(pack.opt_str(asc_start.ascendancy), Some("Lich"));

        // Notable + JewelSocket (Crystalline Phylactery) stays Notable with CONTAIN_JEWEL_SOCKET
        let phyl = t.node(500).unwrap();
        assert_eq!(phyl.kind, NodeKind::Notable);
        assert!(phyl.has(node_flags::NOTABLE));
        assert!(phyl.has(node_flags::CONTAIN_JEWEL_SOCKET));
        assert!(!phyl.has(node_flags::JEWEL_SOCKET));

        // Sinister blighted socket gets SINISTER | NO_RADIUS + aliasPassiveSocket
        let sin = t.node(300).unwrap();
        assert!(sin.has(node_flags::SINISTER | node_flags::NO_RADIUS));
        assert_eq!(
            sin.extra
                .get(pack.symbols(), "aliasPassiveSocket")
                .and_then(|v| v.as_sym())
                .map(|s| pack.str(s)),
            Some("voices_jewel_slot1")
        );

        // Attribute node has 3 base options + 1 class switch option
        let attr = t.node(200).unwrap();
        assert!(attr.has(node_flags::ATTRIBUTE | node_flags::SWITCHABLE));
        assert_eq!(attr.options.len(), 4);

        // Recipe normalization + newline/markup splitting
        let n201 = t.node(201).unwrap();
        assert_eq!(
            n201.recipe.iter().map(|&s| pack.str(s)).collect::<Vec<_>>(),
            vec!["Fear", "Despair"]
        );
        assert_eq!(
            n201.stats.iter().map(|&s| pack.str(s)).collect::<Vec<_>>(),
            vec!["You have no Spirit", "Base Maximum Nightguard is 100"]
        );

        // Curved edge 200 -> 201 resolves to an Arc edge with valid center (0, 0)
        let arc_edge = t
            .edges
            .iter()
            .find(|e| (e.a == 200 && e.b == 201) || (e.a == 201 && e.b == 200))
            .unwrap();
        assert_eq!(arc_edge.kind, EdgeKind::Arc);
        let arc = arc_edge.arc.as_ref().unwrap();
        assert!(arc.cx.abs() < 1e-6 && arc.cy.abs() < 1e-6);

        // Mastery is OnlyImage
        assert_eq!(t.node(600).unwrap().kind, NodeKind::OnlyImage);
        // Node name index works for 1_0
        assert_eq!(pack.nodes_by_name("1_0", "Embrace the Night").len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
