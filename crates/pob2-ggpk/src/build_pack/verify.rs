//! Field-by-field parity verification of a freshly built zero-PoB `Pack` against a reference pack.

use super::{BuildPackOutput, VerifyPackReport};
use crate::slice1::{compare_map_f64, compare_vec_f64};
use pob2_data::model::Node;
use pob2_data::Pack;
use serde_json::Value as J;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

/// Compare a freshly built zero-PoB `Pack` against a reference `poe2-0_5.pack` field-by-field.
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.2
pub fn verify_pack_against_ref(
    built_out: &BuildPackOutput,
    ref_pack_path: &Path,
) -> Result<VerifyPackReport, String> {
    let built = Pack::from_bytes(built_out.pack_bytes.clone())
        .map_err(|e| format!("open built pack: {e}"))?;
    built.verify().map_err(|e| format!("verify built pack: {e}"))?;

    let ref_bytes = fs::read(ref_pack_path)
        .map_err(|e| format!("read ref pack {}: {e}", ref_pack_path.display()))?;
    let ref_pack_bytes = ref_bytes.len();
    let refp = Pack::from_bytes(ref_bytes).map_err(|e| format!("open ref pack: {e}"))?;

    let bt = &built.trees()[0];
    let rt = refp
        .trees()
        .iter()
        .find(|t| refp.str(t.version) == refp.header().latest_tree_version)
        .or_else(|| refp.trees().last())
        .ok_or("ref pack missing tree")?;

    let b_nodes: HashMap<u32, &Node> = bt.nodes.iter().map(|n| (n.hash, n)).collect();
    let r_nodes: HashMap<u32, &Node> = rt.nodes.iter().map(|n| (n.hash, n)).collect();
    let tree_nodes_overlap = r_nodes.keys().filter(|h| b_nodes.contains_key(h)).count();

    let b_edges: BTreeSet<(u32, u32)> = bt
        .edges
        .iter()
        .map(|e| if e.a <= e.b { (e.a, e.b) } else { (e.b, e.a) })
        .collect();
    let r_edges: BTreeSet<(u32, u32)> = rt
        .edges
        .iter()
        .map(|e| if e.a <= e.b { (e.a, e.b) } else { (e.b, e.a) })
        .collect();
    let tree_edges_overlap = r_edges.intersection(&b_edges).count();

    let mut stat_exact = 0usize;
    let mut stat_ref_total = 0usize;
    for (&h, rn) in &r_nodes {
        let r_lines: Vec<&str> = rn
            .stats
            .iter()
            .map(|&s| refp.str(s).trim())
            .filter(|s| !s.is_empty())
            .collect();
        stat_ref_total += r_lines.len();
        if let Some(bn) = b_nodes.get(&h) {
            let b_lines: Vec<&str> = bn.stats.iter().map(|&s| built.str(s).trim()).collect();
            for rl in r_lines {
                if b_lines.iter().any(|bl| bl.eq_ignore_ascii_case(rl)) {
                    stat_exact += 1;
                }
            }
        }
    }

    let b_anoints = bt.nodes.iter().filter(|n| !n.recipe.is_empty()).count();
    let r_anoints = rt.nodes.iter().filter(|n| !n.recipe.is_empty()).count();

    let tree_jewel_slots_exact = bt
        .jewel_slots
        .iter()
        .zip(rt.jewel_slots.iter())
        .filter(|(a, b)| a == b)
        .count();

    let b_bases: BTreeSet<&str> = built.items().bases.iter().map(|b| built.str(b.name)).collect();
    let r_bases: BTreeSet<&str> = refp.items().bases.iter().map(|b| refp.str(b.name)).collect();
    let bases_overlap = r_bases.intersection(&b_bases).count();

    let b_uniqs: BTreeSet<&str> = built.items().uniques.iter().map(|u| built.str(u.name)).collect();
    let r_uniqs: BTreeSet<&str> = refp.items().uniques.iter().map(|u| refp.str(u.name)).collect();
    let uniques_overlap = r_uniqs.intersection(&b_uniqs).count();

    let b_gems: BTreeSet<&str> = built.skills().gems.iter().map(|g| built.str(g.name)).collect();
    let r_gems: BTreeSet<&str> = refp.skills().gems.iter().map(|g| refp.str(g.name)).collect();
    let gems_name_overlap = r_gems.intersection(&b_gems).count();

    let bc = built.constants().map_err(|e| e.to_string())?.to_json(built.symbols());
    let rc = refp.constants().map_err(|e| e.to_string())?.to_json(refp.symbols());
    let bm = bc.get("misc_data").unwrap_or(&J::Null);
    let rm = rc.get("misc_data").unwrap_or(&J::Null);

    let jmap = |v: Option<&J>| -> BTreeMap<String, f64> {
        v.and_then(J::as_object)
            .map(|m| m.iter().filter_map(|(k, x)| x.as_f64().map(|n| (k.clone(), n))).collect())
            .unwrap_or_default()
    };
    let jvec = |v: Option<&J>| -> Vec<f64> {
        v.and_then(J::as_array)
            .map(|a| a.iter().filter_map(J::as_f64).collect())
            .unwrap_or_default()
    };
    let g_par = compare_map_f64(&jmap(bm.get("gameConstants")), &jmap(rm.get("gameConstants")));
    let c_par = compare_map_f64(
        &jmap(bm.get("characterConstants")),
        &jmap(rm.get("characterConstants")),
    );
    let m_par = compare_map_f64(
        &jmap(bm.get("monsterConstants")),
        &jmap(rm.get("monsterConstants")),
    );
    let ml_par = compare_vec_f64(
        &jvec(bm.get("monsterLifeTable")),
        &jvec(rm.get("monsterLifeTable")),
    );

    let mut remaining_gaps = Vec::new();
    if uniques_overlap < r_uniqs.len() {
        remaining_gaps.push(format!(
            "Unique explicit mod catalog coverage: {}/{} (supply full catalog via --uniques-catalog)",
            uniques_overlap,
            r_uniqs.len()
        ));
    }
    remaining_gaps.push(
        "Affix pool weights/tags (`Mods.datc64` -> `ItemsSection::affixes`): wire into PackContents for rare crafting UI"
            .into(),
    );
    if stat_exact < stat_ref_total {
        remaining_gaps.push(format!(
            "Passive .csd stat line delta: {}/{stat_ref_total} exact ({} remaining lines)",
            stat_exact,
            stat_ref_total - stat_exact
        ));
    }

    Ok(VerifyPackReport {
        built_pack_bytes: built_out.pack_bytes.len(),
        ref_pack_bytes,
        built_pack_hash: built.pack_hash().to_string(),
        ref_pack_hash: refp.pack_hash().to_string(),
        verify_ok: true,
        timing: built_out.timing.clone(),
        tree_nodes_built: bt.nodes.len(),
        tree_nodes_ref: rt.nodes.len(),
        tree_nodes_overlap,
        tree_edges_overlap,
        tree_edges_ref: r_edges.len(),
        tree_anoint_recipes_built: b_anoints,
        tree_anoint_recipes_ref: r_anoints,
        tree_jewel_slots_built: bt.jewel_slots.len(),
        tree_jewel_slots_ref: rt.jewel_slots.len(),
        tree_jewel_slots_exact,
        tree_classes_built: bt.classes.len(),
        tree_classes_ref: rt.classes.len(),
        tree_node_stats_exact_lines: stat_exact,
        tree_node_stats_ref_lines: stat_ref_total,
        bases_built: built.items().bases.len(),
        bases_ref: refp.items().bases.len(),
        bases_overlap,
        runes_built: built.items().runes.len(),
        runes_ref: refp.items().runes.len(),
        emotions_built: built.items().emotions.len(),
        emotions_ref: refp.items().emotions.len(),
        uniques_built: built.items().uniques.len(),
        uniques_ref: refp.items().uniques.len(),
        uniques_overlap,
        gems_built: built.skills().gems.len(),
        gems_ref: refp.skills().gems.len(),
        gems_name_overlap,
        skills_built: built.skills().skills.len(),
        skills_ref: refp.skills().skills.len(),
        spectres_built: built.monsters().spectres.len(),
        spectres_ref: refp.monsters().spectres.len(),
        constants_game_exact: g_par.exact_matches,
        constants_game_ref: g_par.pack_len,
        constants_char_ot_exact: c_par.exact_matches,
        constants_char_ot_ref: c_par.pack_len,
        constants_monster_ot_exact: m_par.exact_matches,
        constants_monster_ot_ref: m_par.pack_len,
        constants_monster_life_exact: ml_par.exact_matches,
        constants_monster_life_ref: ml_par.pack_len,
        remaining_gaps,
    })
}
