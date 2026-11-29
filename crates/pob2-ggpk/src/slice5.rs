//! Slice #5: Build Planner (`BuildPlannerInventories`, `BuildPlannerSkillTrees`),
//! passive tree edge cases (starting skills, class/ascendancy overrides, jewel radii/slots,
//! alternate/timeless passives), and campaign quest rewards.

use crate::datc64::{Dat64Table, PassiveSkillRow};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct BuildPlannerInventorySlot {
    pub index: usize,
    pub inventory_id: String,
    pub inventory_id_key: i32,
    pub inventory_type_key: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildPlannerTreeRef {
    pub index: usize,
    pub tree_id: String,
    pub psg_graph: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PassiveOverrideEntry {
    pub owner_id: String,
    pub original_node_id: String,
    pub original_node_hash: u16,
    pub switched_node_id: String,
    pub switched_node_hash: u16,
}

#[derive(Debug, Clone, Serialize)]
pub struct JewelRadiusRow {
    pub name: String,
    pub ring_outer: i32,
    pub ring_inner: i32,
    pub radius: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct JewelSlotRow {
    pub passive_id: String,
    pub passive_hash: u16,
    pub cluster_index: i32,
    pub has_parent: bool,
    pub has_proxy: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuestStaticRewardEntry {
    pub quest_flag_id: String,
    pub quest_id: String,
    pub quest_name: String,
    pub act: i32,
    pub weapon_passives: i32,
    pub ascendancy_points: i32,
    pub weapon_set_points: i32,
    pub stats: Vec<(String, i32)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Slice5Report {
    pub build_planner_inventories: Vec<BuildPlannerInventorySlot>,
    pub build_planner_skill_trees: Vec<BuildPlannerTreeRef>,
    pub starting_passive_groups: usize,
    pub class_passive_overrides: Vec<PassiveOverrideEntry>,
    pub ascendancy_passive_overrides: Vec<PassiveOverrideEntry>,
    pub jewel_radii: Vec<JewelRadiusRow>,
    pub jewel_slots: Vec<JewelSlotRow>,
    pub alternate_passive_skills_count: usize,
    pub alternate_passive_additions_count: usize,
    pub quest_static_rewards: Vec<QuestStaticRewardEntry>,
    pub quest_rewards_count: usize,
}

pub struct Slice5Tables<'a> {
    pub bp_inv: &'a Dat64Table,
    pub bp_trees: &'a Dat64Table,
    pub inventories: &'a Dat64Table,
    pub passive_skill_trees: &'a Dat64Table,
    pub characters: &'a Dat64Table,
    pub ascendancy: &'a Dat64Table,
    pub starting_passives: &'a Dat64Table,
    pub class_overrides: &'a Dat64Table,
    pub asc_overrides: &'a Dat64Table,
    pub jewel_radii: &'a Dat64Table,
    pub jewel_slots: &'a Dat64Table,
    pub alt_passives: &'a Dat64Table,
    pub alt_additions: &'a Dat64Table,
    pub quest_static_rewards: &'a Dat64Table,
    pub quest_rewards: &'a Dat64Table,
    pub quest: &'a Dat64Table,
    pub quest_flags: &'a Dat64Table,
    pub stats: &'a Dat64Table,
    pub passive_rows: &'a [PassiveSkillRow],
}

// @spec CAP-01#4, CAP-01#5
pub fn decode_slice5(t: &Slice5Tables<'_>) -> Slice5Report {
    let mut bp_invs = Vec::with_capacity(t.bp_inv.row_count);
    for r in 0..t.bp_inv.row_count {
        if let Some(inv_row) = t.bp_inv.get_key(r, "Inventory") {
            if inv_row < t.inventories.row_count {
                bp_invs.push(BuildPlannerInventorySlot {
                    index: r,
                    inventory_id: t.inventories.get_str(inv_row, "Id"),
                    inventory_id_key: t.inventories.get_i32(inv_row, "InventoryIdKey"),
                    inventory_type_key: t.inventories.get_i32(inv_row, "InventoryTypeKey"),
                });
            }
        }
    }

    let mut bp_trees = Vec::with_capacity(t.bp_trees.row_count);
    for r in 0..t.bp_trees.row_count {
        if let Some(trow) = t.bp_trees.get_key(r, "PassiveSkillTree") {
            if trow < t.passive_skill_trees.row_count {
                bp_trees.push(BuildPlannerTreeRef {
                    index: r,
                    tree_id: t.passive_skill_trees.get_str(trow, "Id"),
                    psg_graph: t.passive_skill_trees.get_str(trow, "PassiveSkillGraph"),
                });
            }
        }
    }

    let resolve_ps = |row_opt: Option<usize>| -> (String, u16) {
        row_opt
            .and_then(|idx| t.passive_rows.get(idx))
            .map(|p| (p.id.clone(), p.node_hash))
            .unwrap_or_default()
    };

    let mut class_overrides = Vec::with_capacity(t.class_overrides.row_count);
    for r in 0..t.class_overrides.row_count {
        let owner_id = t
            .class_overrides
            .get_key(r, "Character")
            .filter(|&i| i < t.characters.row_count)
            .map(|i| t.characters.get_str(i, "Name"))
            .unwrap_or_default();
        let (orig_id, orig_hash) = resolve_ps(t.class_overrides.get_key(r, "OriginalNode"));
        let (sw_id, sw_hash) = resolve_ps(t.class_overrides.get_key(r, "SwitchedNode"));
        class_overrides.push(PassiveOverrideEntry {
            owner_id,
            original_node_id: orig_id,
            original_node_hash: orig_hash,
            switched_node_id: sw_id,
            switched_node_hash: sw_hash,
        });
    }

    let mut asc_overrides = Vec::with_capacity(t.asc_overrides.row_count);
    for r in 0..t.asc_overrides.row_count {
        let owner_id = t
            .asc_overrides
            .get_key(r, "Id")
            .filter(|&i| i < t.ascendancy.row_count)
            .map(|i| t.ascendancy.get_str(i, "Id"))
            .unwrap_or_default();
        let (orig_id, orig_hash) = resolve_ps(t.asc_overrides.get_key(r, "OriginalNode"));
        let (sw_id, sw_hash) = resolve_ps(t.asc_overrides.get_key(r, "SwitchedNode"));
        asc_overrides.push(PassiveOverrideEntry {
            owner_id,
            original_node_id: orig_id,
            original_node_hash: orig_hash,
            switched_node_id: sw_id,
            switched_node_hash: sw_hash,
        });
    }

    let mut jewel_radii = Vec::with_capacity(t.jewel_radii.row_count);
    for r in 0..t.jewel_radii.row_count {
        jewel_radii.push(JewelRadiusRow {
            name: t.jewel_radii.get_str(r, "Name"),
            ring_outer: t.jewel_radii.get_i32(r, "RingOuter"),
            ring_inner: t.jewel_radii.get_i32(r, "RingInner"),
            radius: t.jewel_radii.get_i32(r, "Radius"),
        });
    }

    let mut jewel_slots = Vec::with_capacity(t.jewel_slots.row_count);
    for r in 0..t.jewel_slots.row_count {
        let (pid, phash) = resolve_ps(t.jewel_slots.get_key(r, "Passive"));
        jewel_slots.push(JewelSlotRow {
            passive_id: pid,
            passive_hash: phash,
            cluster_index: t.jewel_slots.get_i32(r, "ClusterIndex"),
            has_parent: t.jewel_slots.get_key(r, "Parent").is_some(),
            has_proxy: t.jewel_slots.get_key(r, "Proxy").is_some(),
        });
    }

    let mut quest_static_rewards = Vec::with_capacity(t.quest_static_rewards.row_count);
    for r in 0..t.quest_static_rewards.row_count {
        let qf_id = t
            .quest_static_rewards
            .get_key(r, "QuestFlag")
            .filter(|&i| i < t.quest_flags.row_count)
            .map(|i| t.quest_flags.get_str(i, "Id"))
            .unwrap_or_default();
        let (q_id, q_name, act) = t
            .quest_static_rewards
            .get_key(r, "Quest")
            .filter(|&i| i < t.quest.row_count)
            .map(|i| {
                (
                    t.quest.get_str(i, "Id"),
                    t.quest.get_str(i, "Name"),
                    t.quest.get_i32(i, "Act"),
                )
            })
            .unwrap_or_default();
        let stat_keys = t.quest_static_rewards.get_key_list(r, "Stats");
        let stat_vals = t.quest_static_rewards.get_i32_list(r, "StatValues");
        let mut stats = Vec::new();
        for (i, &sk) in stat_keys.iter().enumerate() {
            let sid = if sk < t.stats.row_count {
                t.stats.get_str(sk, "Id")
            } else {
                format!("stat#{sk}")
            };
            let val = stat_vals.get(i).copied().unwrap_or(0);
            stats.push((sid, val));
        }
        quest_static_rewards.push(QuestStaticRewardEntry {
            quest_flag_id: qf_id,
            quest_id: q_id,
            quest_name: q_name,
            act,
            weapon_passives: t.quest_static_rewards.get_i32(r, "WeaponPassives"),
            ascendancy_points: t.quest_static_rewards.get_i32(r, "AscendancyPointsRewarded"),
            weapon_set_points: t.quest_static_rewards.get_i32(r, "WeaponSetPointsRewarded"),
            stats,
        });
    }

    Slice5Report {
        build_planner_inventories: bp_invs,
        build_planner_skill_trees: bp_trees,
        starting_passive_groups: t.starting_passives.row_count,
        class_passive_overrides: class_overrides,
        ascendancy_passive_overrides: asc_overrides,
        jewel_radii,
        jewel_slots,
        alternate_passive_skills_count: t.alt_passives.row_count,
        alternate_passive_additions_count: t.alt_additions.row_count,
        quest_static_rewards,
        quest_rewards_count: t.quest_rewards.row_count,
    }
}

/// Deterministic summary map of inventory slot index -> GGG inventory ID for `.build` validation.
// @spec CAP-01#4, CAP-01#5
pub fn build_planner_inventory_map(r: &Slice5Report) -> BTreeMap<usize, String> {
    r.build_planner_inventories
        .iter()
        .map(|s| (s.index, s.inventory_id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5
    #[test]
    fn builds_deterministic_inventory_map() {
        let rep = Slice5Report {
            build_planner_inventories: vec![
                BuildPlannerInventorySlot {
                    index: 0,
                    inventory_id: "Weapon".into(),
                    inventory_id_key: 1,
                    inventory_type_key: 0,
                },
                BuildPlannerInventorySlot {
                    index: 1,
                    inventory_id: "Offhand".into(),
                    inventory_id_key: 2,
                    inventory_type_key: 0,
                },
            ],
            build_planner_skill_trees: vec![],
            starting_passive_groups: 0,
            class_passive_overrides: vec![],
            ascendancy_passive_overrides: vec![],
            jewel_radii: vec![],
            jewel_slots: vec![],
            alternate_passive_skills_count: 0,
            alternate_passive_additions_count: 0,
            quest_static_rewards: vec![],
            quest_rewards_count: 0,
        };
        let m = build_planner_inventory_map(&rep);
        assert_eq!(m.get(&0).map(String::as_str), Some("Weapon"));
        assert_eq!(m.get(&1).map(String::as_str), Some("Offhand"));
    }
}
