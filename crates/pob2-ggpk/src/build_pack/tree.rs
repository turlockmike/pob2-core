//! Passive skill tree section assembly from GGG `.psg`, `PassiveSkills`, `Ascendancy`, and `.csd`.

use crate::csd::CsdDatabase;
use crate::datc64::{
    AscendancyRow, BaseItemTypeRow, Dat64Table, PassiveSkillRow, SkillGemRow,
};
use crate::diff::strip_ggg_markup;
use crate::psg::PsgGraph;
use crate::slice5::Slice5Report;
use pob2_data::model::*;
use pob2_data::{Interner, Sym, Value};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;

pub(super) const ORBIT_RADII: [f64; 10] = [0.0, 82.0, 162.0, 335.0, 493.0, 662.0, 846.0, 251.0, 1080.0, 1322.0];
pub(super) const SKILLS_PER_ORBIT: [u32; 10] = [1, 12, 24, 24, 72, 72, 72, 40, 72, 144];
pub(super) const ORBIT_RADII_1_0: [f64; 10] = [0.0, 82.0, 164.0, 334.0, 488.0, 657.0, 839.0, 250.0, 1076.0, 1320.0];
pub(super) const SKILLS_PER_ORBIT_1_0: [u32; 10] = [1, 12, 24, 24, 72, 72, 72, 24, 72, 144];

pub(super) fn calc_orbit_angles(n: u32) -> Vec<f64> {
    let degs: Vec<f64> = match n {
        16 => vec![
            0.0, 30.0, 45.0, 60.0, 90.0, 120.0, 135.0, 150.0, 180.0, 210.0, 225.0, 240.0, 270.0,
            300.0, 315.0, 330.0,
        ],
        40 => vec![
            0.0, 10.0, 20.0, 30.0, 40.0, 45.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 110.0, 120.0,
            130.0, 135.0, 140.0, 150.0, 160.0, 170.0, 180.0, 190.0, 200.0, 210.0, 220.0, 225.0,
            230.0, 240.0, 250.0, 260.0, 270.0, 280.0, 290.0, 300.0, 310.0, 315.0, 320.0, 330.0,
            340.0, 350.0,
        ],
        0 => vec![0.0],
        _ => (0..n).map(|i| 360.0 * f64::from(i) / f64::from(n)).collect(),
    };
    degs.into_iter().map(|d| d * PI / 180.0).collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_trees_section(
    tree_version: &str,
    tables: &HashMap<String, Dat64Table>,
    psg: &PsgGraph,
    csd_passive: &CsdDatabase,
    passive_rows: &[PassiveSkillRow],
    asc_rows: &[AscendancyRow],
    base_rows: &[BaseItemTypeRow],
    gem_rows: &[SkillGemRow],
    s5: &Slice5Report,
    i: &mut Interner,
) -> TreesSection {
    let is_1_0 = tree_version.starts_with("1_");
    let active_orbit_radii: &[f64; 10] = if is_1_0 { &ORBIT_RADII_1_0 } else { &ORBIT_RADII };
    let active_skills_per_orbit: &[u32; 10] = if is_1_0 {
        &SKILLS_PER_ORBIT_1_0
    } else {
        &SKILLS_PER_ORBIT
    };
    let stats_tbl = &tables["Stats"];
    let chars_tbl = &tables["Characters"];

    let mut ps_by_hash: HashMap<u32, &PassiveSkillRow> = HashMap::new();
    for pr in passive_rows {
        ps_by_hash.insert(u32::from(pr.node_hash), pr);
    }

    // Build passive_hash -> Instill recipe emotions
    let blight_rec = &tables["BlightCraftingRecipes"];
    let blight_res = &tables["BlightCraftingResults"];
    let blight_it = &tables["BlightCraftingItems"];
    let mut recipe_by_hash: HashMap<u32, Vec<String>> = HashMap::new();
    for r in 0..blight_rec.row_count {
        let Some(res_row) = blight_rec.get_key(r, "BlightCraftingResultsKey") else {
            continue;
        };
        if res_row >= blight_res.row_count {
            continue;
        }
        let Some(ps_row) = blight_res.get_key(res_row, "PassiveSkillsKey") else {
            continue;
        };
        let Some(ps) = passive_rows.get(ps_row) else {
            continue;
        };
        let ems: Vec<String> = blight_rec
            .get_key_list(r, "Recipe")
            .into_iter()
            .filter_map(|bi| {
                if bi < blight_it.row_count {
                    let s = blight_it.get_str(bi, "NameShort");
                    if !s.is_empty() {
                        return Some(s);
                    }
                    blight_it
                        .get_key(bi, "Oil")
                        .and_then(|br| base_rows.get(br))
                        .map(|b| strip_ggg_markup(&b.name))
                } else {
                    None
                }
            })
            .collect();
        if !ems.is_empty() {
            recipe_by_hash.insert(u32::from(ps.node_hash), ems);
        }
    }

    let orbit_angles: Vec<Vec<f64>> = active_skills_per_orbit
        .iter()
        .map(|&n| calc_orbit_angles(n))
        .collect();

    // Helper: render a PassiveSkillRow's stat lines via `.csd`
    let render_ps_stats = |pr: &PassiveSkillRow| -> Vec<String> {
        let mut smap: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (si, &srow) in pr.stats.iter().enumerate() {
            if srow < stats_tbl.row_count {
                let sid = stats_tbl.get_str(srow, "Id");
                let val = i64::from(pr.stat_values.get(si).copied().unwrap_or(0));
                smap.insert(sid, (val, val));
            }
        }
        let mut lines = csd_passive.describe_stats(&smap);
        if let Some(sg_row) = pr.granted_skill {
            if let Some(sg) = gem_rows.get(sg_row) {
                if let Some(brow) = sg.base_item_type {
                    if let Some(bit) = base_rows.get(brow) {
                        let gname = strip_ggg_markup(&bit.name);
                        if !gname.is_empty() {
                            lines.push(format!("Grants Skill: {gname}"));
                        }
                    }
                }
            }
        }
        if pr.passive_points_granted > 0 {
            lines.push(format!("Grants {} Passive Skill Point", pr.passive_points_granted));
        }
        if pr.weapon_points_granted > 0 {
            lines.push(format!(
                "{} Passive Skill Points become Weapon Set Skill Points",
                pr.weapon_points_granted
            ));
        }
        lines
    };

    // Base attribute choice options (`passivetree.lua:626-664`: 26297 Str, 14927 Dex, 57022 Int)
    let base_attr_defs: Vec<(u32, String, String, Vec<String>)> = [26297u32, 14927u32, 57022u32]
        .into_iter()
        .filter_map(|att_id| {
            let pr = ps_by_hash.get(&att_id)?;
            let nm = strip_ggg_markup(&pr.name);
            if nm.is_empty() || nm.contains("UNUSED") || nm.contains("DNT") {
                return None;
            }
            Some((att_id, nm, pr.icon.clone(), render_ps_stats(pr)))
        })
        .collect();

    // Class passive skill overrides (`ClassPassiveSkillOverrides`) keyed by original node hash
    let mut class_overrides_by_orig: HashMap<u32, Vec<(String, u32)>> = HashMap::new();
    for ov in &s5.class_passive_overrides {
        let owner = strip_ggg_markup(&ov.owner_id);
        if !owner.is_empty() && ov.original_node_hash != 0 && ov.switched_node_hash != 0 {
            class_overrides_by_orig
                .entry(u32::from(ov.original_node_hash))
                .or_default()
                .push((owner, u32::from(ov.switched_node_hash)));
        }
    }

    // Choices of a quest-reward or ascendancy node, by `PassiveSkillVariants.Type`.
    let mut variants_by_type: HashMap<usize, Vec<usize>> = HashMap::new();
    if let Some(t) = tables.get("PassiveSkillVariants") {
        for r in 0..t.row_count {
            if let (Some(ty), Some(ps)) = (t.get_key(r, "Type"), t.get_key(r, "Variant")) {
                variants_by_type.entry(ty).or_default().push(ps);
            }
        }
    }
    let quest_rewards: HashSet<usize> = tables
        .get("PassiveSkillQuestStaticRewards")
        .map(|t| (0..t.row_count).filter_map(|r| t.get_key(r, "PassiveSkill")).collect())
        .unwrap_or_default();

    // Character row -> display name
    let char_names: Vec<String> = (0..chars_tbl.row_count)
        .map(|r| strip_ggg_markup(&chars_tbl.get_str(r, "Name")))
        .collect();
    let is_ignored_name = |s: &str| {
        s.is_empty()
            || s.contains("DNT")
            || s.contains("UNUSED")
            || s.contains("ComingSoon")
            || s.contains("Coming Soon")
    };

    let mut nodes: Vec<Node> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut edge_set: BTreeSet<(u32, u32, i32)> = BTreeSet::new();
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut kept_hashes: BTreeSet<u32> = BTreeSet::new();
    let mut class_start_by_name: BTreeMap<String, u32> = BTreeMap::new();

    for g in &psg.groups {
        let gx = f64::from(g.x);
        let gy = f64::from(g.y);
        let mut g_node_ids = Vec::new();
        let mut g_orbits = BTreeSet::new();
        for pn in &g.nodes {
            let Some(pr) = ps_by_hash.get(&pn.id) else {
                continue;
            };
            let mut clean_name = strip_ggg_markup(&pr.name);
            // Filter disabled ascendancy nodes & DNT-UNUSED placeholders (mirrors PoB2 passivetree.lua)
            if clean_name.contains("DNT") {
                continue;
            }
            let asc_row = pr.ascendancy.and_then(|ar| asc_rows.get(ar));
            if let Some(a) = asc_row {
                if a.disabled {
                    continue;
                }
            }
            if asc_row.is_some() && clean_name.is_empty() && !pr.ascendancy_start {
                continue;
            }
            // A nameless passive without stats is an unfinished placeholder, not an allocatable node.
            if clean_name.is_empty() && !pr.ascendancy_start && !pr.jewel_socket && render_ps_stats(pr).is_empty() {
                continue;
            }
            let asc_name_opt = asc_row.map(|a| strip_ggg_markup(&a.name));
            if pr.ascendancy_start {
                // An unreleased ascendancy ("DNT-UNUSED Boatman") or one without a name.
                match &asc_name_opt {
                    Some(an) if an.is_empty() || an.contains("DNT") => continue,
                    Some(an) => clean_name = an.clone(),
                    None => {}
                }
            }

            kept_hashes.insert(pn.id);
            g_node_ids.push(pn.id);
            g_orbits.insert(pn.radius);

            let orb = pn.radius as usize;
            let r = active_orbit_radii.get(orb).copied().unwrap_or(0.0);
            let angle = orbit_angles
                .get(orb)
                .and_then(|a| a.get(pn.position as usize))
                .copied()
                .unwrap_or(0.0);
            let nx = gx + angle.sin() * r;
            let ny = gy - angle.cos() * r;
            min_x = min_x.min(nx);
            min_y = min_y.min(ny);
            max_x = max_x.max(nx);
            max_y = max_y.max(ny);

            let stat_lines = render_ps_stats(pr);
            let stat_syms: Vec<Sym> = stat_lines.iter().map(|s| i.intern(s)).collect();

            let mut classes_start: Vec<Sym> = Vec::new();
            for &cr in &pr.class_start {
                if let Some(cname) = char_names.get(cr) {
                    if !is_ignored_name(cname) {
                        classes_start.push(i.intern(cname));
                        class_start_by_name.entry(cname.clone()).or_insert(pn.id);
                    }
                }
            }

            let mut flags = 0u32;
            if pr.notable {
                flags |= node_flags::NOTABLE;
            }
            if pr.keystone {
                flags |= node_flags::KEYSTONE;
            }
            // A notable that holds a jewel (Crystalline Phylactery) stays a notable; see
            // `CONTAIN_JEWEL_SOCKET` below.
            if pr.jewel_socket && !pr.notable {
                flags |= node_flags::JEWEL_SOCKET;
            }
            if pr.attribute {
                flags |= node_flags::ATTRIBUTE;
            }
            if pr.ascendancy_start {
                flags |= node_flags::ASCENDANCY_START;
            }
            if !classes_start.is_empty() {
                flags |= node_flags::CLASS_START;
            }
            if pr.is_only_image {
                flags |= node_flags::ONLY_IMAGE;
            }
            if pr.multiple_choice {
                flags |= node_flags::MULTIPLE_CHOICE;
            }
            if pr.multiple_choice_option {
                flags |= node_flags::MULTIPLE_CHOICE_OPTION;
            }
            if pr.free_allocate {
                flags |= node_flags::FREE_ALLOCATE;
            }
            if pr.apply_to_armour {
                flags |= node_flags::APPLY_TO_ARMOUR;
            }
            if quest_rewards.contains(&pr.row) {
                flags |= node_flags::QUEST_REWARD;
            }
            if asc_row.is_some() && pr.jewel_socket {
                flags |= node_flags::CONTAIN_JEWEL_SOCKET;
            }
            let mut extra_map = Map::new();
            if pr.jewel_socket && pr.anoint_only {
                flags |= node_flags::SINISTER | node_flags::NO_RADIUS;
                extra_map.insert("aliasPassiveSocket".into(), json!(pr.id));
            }
            let unlock_nodes: Vec<u32> = pr
                .constraint_nodes
                .iter()
                .filter_map(|&cr| passive_rows.get(cr))
                .map(|c| u32::from(c.node_hash))
                .collect();
            if !unlock_nodes.is_empty() {
                extra_map.insert("unlockConstraint".into(), json!({ "nodes": unlock_nodes }));
            }

            let mut options: Vec<NodeOption> = Vec::new();
            if pr.attribute {
                for (att_id, att_name, att_icon, att_stats) in &base_attr_defs {
                    options.push(NodeOption {
                        id: *att_id,
                        class_name: None,
                        name: i.intern(att_name),
                        icon: (!att_icon.is_empty()).then(|| i.intern(att_icon)),
                        stats: att_stats.iter().map(|s| i.intern(s)).collect(),
                        extra: Value::Null,
                    });
                }
            }
            if let Some(ovs) = class_overrides_by_orig.get(&pn.id) {
                flags |= node_flags::SWITCHABLE;
                for (owner, sw_hash) in ovs {
                    if let Some(sw_pr) = ps_by_hash.get(sw_hash) {
                        let sw_name = strip_ggg_markup(&sw_pr.name);
                        let sw_stats = render_ps_stats(sw_pr);
                        options.push(NodeOption {
                            id: *sw_hash,
                            class_name: Some(i.intern(owner)),
                            name: i.intern(&sw_name),
                            icon: (!sw_pr.icon.is_empty()).then(|| i.intern(&sw_pr.icon)),
                            stats: sw_stats.iter().map(|s| i.intern(s)).collect(),
                            extra: Value::Null,
                        });
                    }
                }
            }

            if !pr.attribute {
                for &v in pr.variant_type.iter().filter_map(|t| variants_by_type.get(t)).flatten() {
                    let Some(choice) = passive_rows.get(v) else { continue };
                    options.push(NodeOption {
                        id: u32::from(choice.node_hash),
                        class_name: None,
                        name: i.intern(&strip_ggg_markup(&choice.name)),
                        icon: (!choice.icon.is_empty()).then(|| i.intern(&choice.icon)),
                        stats: render_ps_stats(choice).iter().map(|s| i.intern(s)).collect(),
                        extra: Value::Null,
                    });
                }
            }

            let kind = if !classes_start.is_empty() {
                NodeKind::ClassStart
            } else if pr.ascendancy_start {
                NodeKind::AscendancyStart
            } else if pr.is_only_image {
                NodeKind::OnlyImage
            } else if pr.keystone {
                NodeKind::Keystone
            } else if pr.notable {
                NodeKind::Notable
            } else if pr.jewel_socket {
                NodeKind::JewelSocket
            } else if pr.attribute {
                NodeKind::Attribute
            } else {
                NodeKind::Normal
            };

            let recipe: Vec<Sym> = recipe_by_hash
                .get(&pn.id)
                .map(|v| v.iter().map(|s| i.intern(s)).collect())
                .unwrap_or_default();
            let connections: Vec<Connection> = pn
                .connections
                .iter()
                .map(|c| Connection { id: c.id, orbit: c.radius })
                .collect();
            for c in &pn.connections {
                let (a, b) = if pn.id <= c.id { (pn.id, c.id) } else { (c.id, pn.id) };
                edge_set.insert((a, b, c.radius));
            }
            let extra = if extra_map.is_empty() {
                Value::Null
            } else {
                Value::from_json(&J::Object(extra_map), i)
            };

            nodes.push(Node {
                hash: pn.id,
                name: i.intern(&clean_name),
                kind,
                flags,
                stats: stat_syms,
                ascendancy: asc_name_opt.as_deref().map(|s| i.intern(s)),
                group: Some(g.index),
                orbit: pn.radius,
                orbit_index: pn.position,
                x: nx,
                y: ny,
                angle,
                icon: (!pr.icon.is_empty()).then(|| i.intern(&pr.icon)),
                string_id: Some(i.intern(&pr.id)),
                recipe,
                classes_start,
                options,
                connections,
                flavour_text: Vec::new(),
                extra,
            });
        }
        if !g_node_ids.is_empty() {
            groups.push(Group {
                id: g.index,
                x: gx,
                y: gy,
                orbits: g_orbits.into_iter().collect(),
                nodes: g_node_ids,
                extra: Value::Null,
            });
        }
    }
    nodes.sort_by_key(|n| n.hash);
    nodes.dedup_by_key(|n| n.hash);
    groups.sort_by_key(|g| g.id);

    // Decorative nodes (mastery images) are drawn but never linked, as in PoB2's PassiveTree.lua.
    let linkable: HashSet<u32> = nodes.iter().filter(|n| n.kind != NodeKind::OnlyImage).map(|n| n.hash).collect();
    let edges: Vec<Edge> = edge_set
        .into_iter()
        .filter(|(a, b, _)| a != b && linkable.contains(a) && linkable.contains(b))
        .map(|(a, b, orbit)| Edge {
            a,
            b,
            orbit,
            kind: if orbit == 0 { EdgeKind::Line } else { EdgeKind::Arc },
            arc: None,
        })
        .collect();

    // Preserve exact `PassiveJewelSlots.datc64` row order (matches `passivetree.lua:1108-1111`
    // and GGG `PassiveJewels` x => `jewel_slots[x]` index mapping — all 31/31 slots).
    let jewel_slots: Vec<u32> = s5
        .jewel_slots
        .iter()
        .map(|js| u32::from(js.passive_hash))
        .collect();

    // Build PoB2-compatible `radii`: 4 standard circles (Small, Medium, Large, Very Large; inner=0)
    // followed by all 8 `Variable` rings (`ring_inner..ring_outer`) directly from `PassiveJewelRadii.datc64`.
    let mut radii: Vec<JewelRadius> = Vec::with_capacity(12);
    for (name_key, label_txt) in [
        ("Small", "Small"),
        ("Medium", "Medium"),
        ("Large", "Large"),
        ("VeryLarge", "Very Large"),
    ] {
        if let Some(jr) = s5.jewel_radii.iter().find(|r| r.name == name_key) {
            radii.push(JewelRadius {
                label: i.intern(label_txt),
                inner: 0.0,
                outer: f64::from(jr.radius),
                extra: Value::Null,
            });
        }
    }
    let var_sym = i.intern("Variable");
    for jr in &s5.jewel_radii {
        radii.push(JewelRadius {
            label: var_sym,
            inner: f64::from(jr.ring_inner),
            outer: f64::from(jr.ring_outer),
            extra: Value::Null,
        });
    }

    // Classes & active ascendancies from `psg.root_passives` -> `PassiveSkills.ClassStart` ->
    // `Characters` (`IntegerId`, `BaseStrength`/`BaseDexterity`/`BaseIntelligence`) + `Ascendancy`
    let asc_tbl = &tables["Ascendancy"];
    let mut ordered_char_rows: Vec<usize> = Vec::new();
    let mut seen_char_rows: BTreeSet<usize> = BTreeSet::new();
    for &root_hash in &psg.root_passives {
        if let Some(pr) = ps_by_hash.get(&(root_hash as u32)) {
            for &cr in &pr.class_start {
                if cr < chars_tbl.row_count && seen_char_rows.insert(cr) {
                    ordered_char_rows.push(cr);
                }
            }
        }
    }
    let mut classes: Vec<Class> = Vec::new();
    for r in ordered_char_rows {
        let cname = &char_names[r];
        if is_ignored_name(cname) {
            continue;
        }
        let mut class_ascs = Vec::new();
        for (ar, arow) in asc_rows.iter().enumerate() {
            let aname = strip_ggg_markup(&arow.name);
            if arow.disabled || is_ignored_name(&aname) {
                continue;
            }
            if asc_tbl.get_key(ar, "Class") == Some(r) {
                let asc_idx = (class_ascs.len() + 1) as u32;
                let name_sym = i.intern(&aname);
                class_ascs.push(Ascendancy {
                    index: asc_idx,
                    id: name_sym,
                    name: name_sym,
                    internal_id: Some(i.intern(&arow.id)),
                    extra: Value::Null,
                });
            }
        }
        let class_idx = classes.len() as u32;
        classes.push(Class {
            index: class_idx,
            name: i.intern(cname),
            integer_id: chars_tbl.get_i32(r, "IntegerId").max(0) as u32,
            base_str: f64::from(chars_tbl.get_i32(r, "BaseStrength")),
            base_dex: f64::from(chars_tbl.get_i32(r, "BaseDexterity")),
            base_int: f64::from(chars_tbl.get_i32(r, "BaseIntelligence")),
            ascendancies: class_ascs,
            start_node: class_start_by_name.get(cname).copied(),
            extra: Value::Null,
        });
    }

    let tree_ver_sym = i.intern(tree_version);
    let tree = Tree {
        version: tree_ver_sym,
        nodes,
        groups,
        edges,
        jewel_slots,
        classes,
        radii,
        constants: TreeConstants {
            orbit_radii: active_orbit_radii.to_vec(),
            skills_per_orbit: active_skills_per_orbit.to_vec(),
            orbit_angles,
            pss_centre_inner_radius: 130.0,
            extra: Value::Null,
        },
        bounds: Bounds {
            min_x: if min_x.is_finite() { min_x } else { 0.0 },
            min_y: if min_y.is_finite() { min_y } else { 0.0 },
            max_x: if max_x.is_finite() { max_x } else { 0.0 },
            max_y: if max_y.is_finite() { max_y } else { 0.0 },
        },
        extra: Value::Null,
    };
    TreesSection {
        trees: vec![tree],
        latest: Some(tree_ver_sym),
    }
}
