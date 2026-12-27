//! Quantitative diff between live GGG `.datc64`/`.psg` data and a compiled `pob2-data::Pack`,
//! plus deterministic GGG gem metadata ID -> `poe2-0_5.pack` gem ID map export.

use crate::datc64::{BaseItemTypeRow, Dat64Table, PassiveSkillRow, SkillGemRow};
use crate::psg::PsgGraph;
use pob2_data::Pack;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Serialize)]
pub struct DomainDiff {
    pub live_count: usize,
    pub pack_count: usize,
    pub overlap_count: usize,
    pub only_in_live_count: usize,
    pub only_in_pack_count: usize,
    pub only_in_live_sample: Vec<String>,
    pub only_in_pack_sample: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GggGemMapStats {
    pub live_skill_gems: usize,
    pub matched_total: usize,
    pub matched_by_exact_id: usize,
    pub matched_by_norm_id: usize,
    pub matched_by_name: usize,
    pub matched_by_name_tier: usize,
    pub unmatched_live_only: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct GggGemMapEntry {
    pub ggg_id: String,
    pub ggg_id_lower: String,
    pub name: String,
    pub is_support: bool,
    pub tier: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_gem_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_variant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_granted_effect_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_name: Option<String>,
    pub match_kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GggGemIdMap {
    pub schema_version: u32,
    pub game_version: String,
    pub pack_game_version: String,
    pub pack_hash: String,
    pub stats: GggGemMapStats,
    pub entries: Vec<GggGemMapEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LivePackDiff {
    pub passive_graph_diff: DomainDiff,
    pub passive_edge_diff: DomainDiff,
    pub gems_by_id_diff: DomainDiff,
    pub gems_by_name_diff: DomainDiff,
    pub bases_equippable_diff: DomainDiff,
    pub uniques_diff: DomainDiff,
}

/// Strip GGG inline markup `[Tag|Display]` -> `Display` and `[Word]` -> `Word`.
pub fn strip_ggg_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(close) = s[i + 1..].find(']') {
                let inner = &s[i + 1..i + 1 + close];
                if let Some(bar) = inner.find('|') {
                    out.push_str(&inner[bar + 1..]);
                } else {
                    out.push_str(inner);
                }
                i += close + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().expect("valid utf8");
        out.push(plain_letter(ch));
        i += ch.len_utf8();
    }
    out
}

/// The unaccented letter Path of Building writes for an accented one (`Common.lua` `sanitiseText`).
/// Imported builds and item text are folded the same way, so a pack name must be too: otherwise
/// "Mjolner" or "Morrigan's Insight" from an import would not match anything.
fn plain_letter(c: char) -> char {
    match c {
        '\u{e4}' => 'a',
        '\u{f6}' | '\u{f3}' => 'o',
        '\u{ed}' => 'i',
        c => c,
    }
}

fn sample_vec(set: &BTreeSet<String>, n: usize) -> Vec<String> {
    set.iter().take(n).cloned().collect()
}

fn normalize_gem_path(lower: &str) -> String {
    if lower.contains("/gem/") {
        lower.replacen("/gem/", "/gems/", 1)
    } else if lower.contains("/gems/") {
        lower.replacen("/gems/", "/gem/", 1)
    } else {
        lower.to_string()
    }
}

/// Build the deterministic GGG `BaseItemTypes` gem metadata ID -> `poe2-0_5.pack` gem ID map.
pub fn build_ggg_gem_id_map(
    game_version: &str,
    gem_rows: &[SkillGemRow],
    base_rows: &[BaseItemTypeRow],
    pack: &Pack,
) -> GggGemIdMap {
    struct PackGemInfo {
        id: String,
        variant_id: String,
        granted_effect_id: String,
        name: String,
    }

    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut by_name_role: HashMap<(String, bool), usize> = HashMap::new();
    let mut by_name_any: HashMap<String, usize> = HashMap::new();
    let mut pack_infos: Vec<PackGemInfo> = Vec::with_capacity(pack.skills().gems.len());

    for g in &pack.skills().gems {
        let idx = pack_infos.len();
        let id = pack.str(g.id).to_string();
        let name = pack.str(g.name).to_string();
        let variant_id = pack.str(g.variant_id).to_string();
        let granted_effect_id = pack.str(g.granted_effect_id).to_string();
        let base_name = g.base_type_name.map(|s| pack.str(s).to_string());

        by_id.insert(id.to_ascii_lowercase(), idx);
        let name_key = name.to_ascii_lowercase();
        by_name_role.entry((name_key.clone(), g.support)).or_insert(idx);
        by_name_any.entry(name_key).or_insert(idx);
        if let Some(bn) = base_name {
            let bkey = bn.to_ascii_lowercase();
            by_name_role.entry((bkey.clone(), g.support)).or_insert(idx);
            by_name_any.entry(bkey).or_insert(idx);
        }
        pack_infos.push(PackGemInfo {
            id,
            variant_id,
            granted_effect_id,
            name,
        });
    }

    let mut keyed_entries: BTreeMap<String, GggGemMapEntry> = BTreeMap::new();
    let mut matched_by_exact_id = 0usize;
    let mut matched_by_norm_id = 0usize;
    let mut matched_by_name = 0usize;
    let mut matched_by_name_tier = 0usize;
    let mut unmatched_live_only = 0usize;

    for g in gem_rows {
        let Some(brow) = g.base_item_type else {
            continue;
        };
        let Some(bit) = base_rows.get(brow) else {
            continue;
        };
        if bit.id.is_empty() {
            continue;
        }
        let ggg_id = bit.id.clone();
        let ggg_id_lower = ggg_id.to_ascii_lowercase();
        let name = strip_ggg_markup(&bit.name);
        let name_lower = name.to_ascii_lowercase();

        let (matched_idx, match_kind) = if let Some(&pi) = by_id.get(&ggg_id_lower) {
            matched_by_exact_id += 1;
            (Some(pi), "exact_id")
        } else if let Some(&pi) = by_id.get(&normalize_gem_path(&ggg_id_lower)) {
            matched_by_norm_id += 1;
            (Some(pi), "norm_id")
        } else if let Some(&pi) = by_name_role
            .get(&(name_lower.clone(), g.is_support))
            .or_else(|| by_name_any.get(&name_lower))
        {
            matched_by_name += 1;
            (Some(pi), "name")
        } else {
            // Try stripping trailing Roman tier (" I", " II", " III") or adding " I"
            let stripped = name_lower
                .strip_suffix(" iii")
                .or_else(|| name_lower.strip_suffix(" ii"))
                .or_else(|| name_lower.strip_suffix(" i"))
                .map(str::to_string);
            let with_one = format!("{name_lower} i");
            if let Some(base_nm) = stripped {
                if let Some(&pi) = by_name_role
                    .get(&(base_nm.clone(), g.is_support))
                    .or_else(|| by_name_any.get(&base_nm))
                {
                    matched_by_name_tier += 1;
                    (Some(pi), "name_tier_fallback")
                } else {
                    unmatched_live_only += 1;
                    (None, "unmatched")
                }
            } else if let Some(&pi) = by_name_role
                .get(&(with_one.clone(), g.is_support))
                .or_else(|| by_name_any.get(&with_one))
            {
                matched_by_name_tier += 1;
                (Some(pi), "name_tier_fallback")
            } else {
                unmatched_live_only += 1;
                (None, "unmatched")
            }
        };

        let (pack_gem_id, pack_variant_id, pack_granted_effect_id, pack_name) = match matched_idx {
            Some(pi) => {
                let p = &pack_infos[pi];
                (
                    Some(p.id.clone()),
                    Some(p.variant_id.clone()),
                    Some(p.granted_effect_id.clone()),
                    Some(p.name.clone()),
                )
            }
            None => (None, None, None, None),
        };

        keyed_entries.insert(
            ggg_id_lower.clone(),
            GggGemMapEntry {
                ggg_id,
                ggg_id_lower,
                name,
                is_support: g.is_support,
                tier: g.tier,
                pack_gem_id,
                pack_variant_id,
                pack_granted_effect_id,
                pack_name,
                match_kind: match_kind.to_string(),
            },
        );
    }

    let entries: Vec<GggGemMapEntry> = keyed_entries.into_values().collect();
    let matched_total =
        matched_by_exact_id + matched_by_norm_id + matched_by_name + matched_by_name_tier;

    GggGemIdMap {
        schema_version: 1,
        game_version: game_version.to_string(),
        pack_game_version: pack.header().game_version.clone(),
        pack_hash: pack.pack_hash().to_string(),
        stats: GggGemMapStats {
            live_skill_gems: entries.len(),
            matched_total,
            matched_by_exact_id,
            matched_by_norm_id,
            matched_by_name,
            matched_by_name_tier,
            unmatched_live_only,
        },
        entries,
    }
}

pub struct DiffInputs<'a> {
    pub psg: &'a PsgGraph,
    pub passive_rows: &'a [PassiveSkillRow],
    pub gem_rows: &'a [SkillGemRow],
    pub base_rows: &'a [BaseItemTypeRow],
    pub ic_table: &'a Dat64Table,
    pub usl_table: &'a Dat64Table,
    pub words_table: &'a Dat64Table,
}

/// Compute quantitative diffs across passive graph, gems, item bases, and uniques.
pub fn compute_live_pack_diff(inp: &DiffInputs<'_>, pack: &Pack) -> Result<LivePackDiff, String> {
    let psg = inp.psg;
    let passive_rows = inp.passive_rows;
    let gem_rows = inp.gem_rows;
    let base_rows = inp.base_rows;
    let ic_table = inp.ic_table;
    let usl_table = inp.usl_table;
    let words_table = inp.words_table;
    let pack_tree = pack
        .trees()
        .iter()
        .find(|t| pack.str(t.version) == pack.header().latest_tree_version)
        .or_else(|| pack.trees().last())
        .ok_or("pack has no passive trees")?;

    // 1) Passive graph diff
    let mut ps_by_hash: HashMap<u32, (String, String)> = HashMap::new();
    for pr in passive_rows {
        ps_by_hash.insert(u32::from(pr.node_hash), (pr.id.clone(), strip_ggg_markup(&pr.name)));
    }
    let live_nodes = psg.node_ids();
    let live_edges = psg.undirected_edges();
    let mut pack_nodes_map: BTreeMap<u32, String> = BTreeMap::new();
    for n in &pack_tree.nodes {
        pack_nodes_map.insert(n.hash, pack.str(n.name).to_string());
    }
    let pack_node_set: BTreeSet<u32> = pack_nodes_map.keys().copied().collect();
    let mut pack_edge_set: BTreeSet<(u32, u32)> = BTreeSet::new();
    for e in &pack_tree.edges {
        let pair = if e.a <= e.b { (e.a, e.b) } else { (e.b, e.a) };
        pack_edge_set.insert(pair);
    }

    let node_overlap = live_nodes.intersection(&pack_node_set).count();
    let node_only_live: BTreeSet<String> = live_nodes
        .difference(&pack_node_set)
        .map(|h| {
            let (id, nm) = ps_by_hash.get(h).cloned().unwrap_or_default();
            format!("{h} ({id}: {nm})")
        })
        .collect();
    let node_only_pack: BTreeSet<String> = pack_node_set
        .difference(&live_nodes)
        .map(|h| format!("{h} ({})", pack_nodes_map.get(h).cloned().unwrap_or_default()))
        .collect();

    let edge_overlap = live_edges.intersection(&pack_edge_set).count();
    let edge_only_live: BTreeSet<String> = live_edges
        .difference(&pack_edge_set)
        .map(|(a, b)| format!("{a}-{b}"))
        .collect();
    let edge_only_pack: BTreeSet<String> = pack_edge_set
        .difference(&live_edges)
        .map(|(a, b)| format!("{a}-{b}"))
        .collect();

    // 2) Gems diff
    let mut live_gem_ids: BTreeSet<String> = BTreeSet::new();
    let mut live_gem_id_to_name: HashMap<String, String> = HashMap::new();
    let mut live_gem_names: BTreeSet<String> = BTreeSet::new();
    for g in gem_rows {
        if let Some(brow) = g.base_item_type {
            if let Some(bit) = base_rows.get(brow) {
                if !bit.id.is_empty() {
                    let lid = bit.id.to_ascii_lowercase();
                    let nm = strip_ggg_markup(&bit.name);
                    live_gem_ids.insert(lid.clone());
                    live_gem_id_to_name.insert(lid, nm.clone());
                    if !nm.is_empty() && !nm.starts_with("[DNT") && !nm.starts_with("[UNUSED") {
                        live_gem_names.insert(nm);
                    }
                }
            }
        }
    }
    let mut pack_gem_ids: BTreeSet<String> = BTreeSet::new();
    let mut pack_gem_names: BTreeSet<String> = BTreeSet::new();
    for g in &pack.skills().gems {
        let id = pack.str(g.id);
        let nm = pack.str(g.name);
        if !id.is_empty() {
            pack_gem_ids.insert(id.to_ascii_lowercase());
        }
        if !nm.is_empty() {
            pack_gem_names.insert(nm.to_string());
        }
    }
    let gem_id_overlap = live_gem_ids.intersection(&pack_gem_ids).count();
    let gem_id_only_live: BTreeSet<String> = live_gem_ids
        .difference(&pack_gem_ids)
        .filter(|id| {
            let nm = live_gem_id_to_name.get(*id).map(String::as_str).unwrap_or("");
            !nm.starts_with("[DNT") && !nm.starts_with("[UNUSED") && !nm.is_empty()
        })
        .map(|id| format!("{} ({id})", live_gem_id_to_name.get(id).cloned().unwrap_or_default()))
        .collect();
    let gem_id_only_pack: BTreeSet<String> = pack_gem_ids.difference(&live_gem_ids).cloned().collect();

    let gem_name_overlap = live_gem_names.intersection(&pack_gem_names).count();
    let gem_name_only_live: BTreeSet<String> = live_gem_names.difference(&pack_gem_names).cloned().collect();
    let gem_name_only_pack: BTreeSet<String> = pack_gem_names.difference(&live_gem_names).cloned().collect();

    // 3) Equippable bases diff
    let mut ic_names: HashMap<usize, String> = HashMap::new();
    for r in 0..ic_table.row_count {
        ic_names.insert(r, ic_table.get_str(r, "Name"));
    }
    let pack_base_names: BTreeSet<String> = pack
        .items()
        .bases
        .iter()
        .map(|b| pack.str(b.name).to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut equippable_classes: BTreeSet<usize> = BTreeSet::new();
    let mut live_all_bases: BTreeSet<String> = BTreeSet::new();
    for b in base_rows {
        let nm = strip_ggg_markup(&b.name);
        if nm.is_empty() || nm.starts_with("[DNT") || nm.starts_with("[UNUSED") {
            continue;
        }
        live_all_bases.insert(nm.clone());
        if pack_base_names.contains(&nm) {
            if let Some(ic) = b.item_class {
                equippable_classes.insert(ic);
            }
        }
    }
    let mut live_equip_bases: BTreeSet<String> = BTreeSet::new();
    let mut live_equip_class: HashMap<String, String> = HashMap::new();
    for b in base_rows {
        let nm = strip_ggg_markup(&b.name);
        if nm.is_empty() || nm.starts_with("[DNT") || nm.starts_with("[UNUSED") {
            continue;
        }
        if let Some(ic) = b.item_class {
            if equippable_classes.contains(&ic) {
                live_equip_bases.insert(nm.clone());
                live_equip_class.insert(nm, ic_names.get(&ic).cloned().unwrap_or_default());
            }
        }
    }
    let base_equip_overlap = live_equip_bases.intersection(&pack_base_names).count();
    let base_equip_only_live: BTreeSet<String> = live_equip_bases
        .difference(&pack_base_names)
        .map(|nm| format!("{nm} [{}]", live_equip_class.get(nm).cloned().unwrap_or_default()))
        .collect();
    let base_only_pack: BTreeSet<String> = pack_base_names.difference(&live_all_bases).cloned().collect();

    // 4) Uniques diff
    let mut live_uniques: BTreeSet<String> = BTreeSet::new();
    for r in 0..usl_table.row_count {
        if let Some(wrow) = usl_table.get_key(r, "WordsKey") {
            if wrow < words_table.row_count {
                let nm = strip_ggg_markup(&words_table.get_str(wrow, "Text"));
                if !nm.is_empty() && !nm.starts_with("[DNT") && !nm.starts_with("[UNUSED") {
                    live_uniques.insert(nm);
                }
            }
        }
    }
    let pack_uniques: BTreeSet<String> = pack
        .items()
        .uniques
        .iter()
        .map(|u| pack.str(u.name).to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let uniq_overlap = live_uniques.intersection(&pack_uniques).count();
    let uniq_only_live: BTreeSet<String> = live_uniques.difference(&pack_uniques).cloned().collect();
    let uniq_only_pack: BTreeSet<String> = pack_uniques.difference(&live_uniques).cloned().collect();

    Ok(LivePackDiff {
        passive_graph_diff: DomainDiff {
            live_count: live_nodes.len(),
            pack_count: pack_node_set.len(),
            overlap_count: node_overlap,
            only_in_live_count: node_only_live.len(),
            only_in_pack_count: node_only_pack.len(),
            only_in_live_sample: sample_vec(&node_only_live, 25),
            only_in_pack_sample: sample_vec(&node_only_pack, 25),
        },
        passive_edge_diff: DomainDiff {
            live_count: live_edges.len(),
            pack_count: pack_edge_set.len(),
            overlap_count: edge_overlap,
            only_in_live_count: edge_only_live.len(),
            only_in_pack_count: edge_only_pack.len(),
            only_in_live_sample: sample_vec(&edge_only_live, 15),
            only_in_pack_sample: sample_vec(&edge_only_pack, 15),
        },
        gems_by_id_diff: DomainDiff {
            live_count: live_gem_ids.len(),
            pack_count: pack_gem_ids.len(),
            overlap_count: gem_id_overlap,
            only_in_live_count: gem_id_only_live.len(),
            only_in_pack_count: gem_id_only_pack.len(),
            only_in_live_sample: sample_vec(&gem_id_only_live, 25),
            only_in_pack_sample: sample_vec(&gem_id_only_pack, 25),
        },
        gems_by_name_diff: DomainDiff {
            live_count: live_gem_names.len(),
            pack_count: pack_gem_names.len(),
            overlap_count: gem_name_overlap,
            only_in_live_count: gem_name_only_live.len(),
            only_in_pack_count: gem_name_only_pack.len(),
            only_in_live_sample: sample_vec(&gem_name_only_live, 25),
            only_in_pack_sample: sample_vec(&gem_name_only_pack, 25),
        },
        bases_equippable_diff: DomainDiff {
            live_count: live_equip_bases.len(),
            pack_count: pack_base_names.len(),
            overlap_count: base_equip_overlap,
            only_in_live_count: base_equip_only_live.len(),
            only_in_pack_count: base_only_pack.len(),
            only_in_live_sample: sample_vec(&base_equip_only_live, 25),
            only_in_pack_sample: sample_vec(&base_only_pack, 25),
        },
        uniques_diff: DomainDiff {
            live_count: live_uniques.len(),
            pack_count: pack_uniques.len(),
            overlap_count: uniq_overlap,
            only_in_live_count: uniq_only_live.len(),
            only_in_pack_count: uniq_only_pack.len(),
            only_in_live_sample: sample_vec(&uniq_only_live, 25),
            only_in_pack_sample: sample_vec(&uniq_only_pack, 25),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_markup_and_normalize_gem_paths() {
        assert_eq!(strip_ggg_markup("[Jewel] Socket"), "Jewel Socket");
        assert_eq!(strip_ggg_markup("[LegacyOfAmethyst|Amethyst]"), "Amethyst");
        assert_eq!(
            normalize_gem_path("metadata/items/gem/supportgemabidinghex"),
            "metadata/items/gems/supportgemabidinghex"
        );
        assert_eq!(
            normalize_gem_path("metadata/items/gems/supportgemscattershot"),
            "metadata/items/gem/supportgemscattershot"
        );
    }
}
