//! Zero-PoB direct `pob2_data::Pack` compiler (Phase 8).
//! Assembles a wire-compatible, verified `pob2_data::Pack` directly from live GGG `.datc64`,
//! `.psg`, `.csd`, `.it`, and `.ot` client data (plus an optional standalone uniques JSON overlay),
//! with zero PoB2 files required at runtime.

mod affixes;
mod bases;
mod items;
mod skills;
mod stat_sets;
mod stats;
mod tree;
mod uniques;
mod verify;
mod world;

pub use verify::verify_pack_against_ref;

use crate::bundle::BundleIndex;
use crate::csd::CsdDatabase;
use crate::datc64::{
    decode_ascendancy, decode_base_item_types, decode_granted_effects,
    decode_granted_effects_per_level, decode_passive_skills, decode_skill_gems, BaseItemTypeRow,
    Dat64Table, SchemaFile,
};
use crate::overlay::{apply_overlays, load_overlay, LoadedOverlay, OverlayApplySummary};
use crate::psg::PsgGraph;
use crate::detect::resolve_schema_asset;
use crate::semantics::{SemanticBundle, SemanticExtensions};
use crate::slice1::{decode_slice1, Slice1Tables};
use crate::slice5::{decode_slice5, Slice5Tables};
use crate::templates::GggTemplate;
use crate::uniques::{load_unique_catalog, LoadedUniqueCatalog};
use pob2_data::model::*;
use pob2_data::{fold_key, HeaderMeta, Interner, Pack, PackContents, Sym};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as J};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Instant;

/// pob2-core's additions to the semantic bundle, merged into every pack built from the client.
const SEMANTIC_EXTENSIONS: &str = "semantics-extensions-1.0.1.json";

/// Optional standalone uniques JSON overlay entry (since GGG keeps unique explicit rolls server-side).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UniqueOverlayEntry {
    pub name: String,
    pub base: String,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub meta: Vec<(String, String)>,
    #[serde(default)]
    pub implicits: u32,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildPackTiming {
    pub index_s: f64,
    pub extract_s: f64,
    pub assemble_s: f64,
    pub encode_s: f64,
    pub verify_s: f64,
    pub total_s: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildPackOutput {
    pub pack_bytes: Vec<u8>,
    pub pack_hash: String,
    pub timing: BuildPackTiming,
    pub tables_loaded: usize,
    pub overlay_summary: OverlayApplySummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyPackReport {
    pub built_pack_bytes: usize,
    pub ref_pack_bytes: usize,
    pub built_pack_hash: String,
    pub ref_pack_hash: String,
    pub verify_ok: bool,
    pub timing: BuildPackTiming,
    pub tree_nodes_built: usize,
    pub tree_nodes_ref: usize,
    pub tree_nodes_overlap: usize,
    pub tree_edges_overlap: usize,
    pub tree_edges_ref: usize,
    pub tree_anoint_recipes_built: usize,
    pub tree_anoint_recipes_ref: usize,
    pub tree_jewel_slots_built: usize,
    pub tree_jewel_slots_ref: usize,
    pub tree_jewel_slots_exact: usize,
    pub tree_classes_built: usize,
    pub tree_classes_ref: usize,
    pub tree_node_stats_exact_lines: usize,
    pub tree_node_stats_ref_lines: usize,
    pub bases_built: usize,
    pub bases_ref: usize,
    pub bases_overlap: usize,
    pub runes_built: usize,
    pub runes_ref: usize,
    pub emotions_built: usize,
    pub emotions_ref: usize,
    pub uniques_built: usize,
    pub uniques_ref: usize,
    pub uniques_overlap: usize,
    pub gems_built: usize,
    pub gems_ref: usize,
    pub gems_name_overlap: usize,
    pub skills_built: usize,
    pub skills_ref: usize,
    pub spectres_built: usize,
    pub spectres_ref: usize,
    pub constants_game_exact: usize,
    pub constants_game_ref: usize,
    pub constants_char_ot_exact: usize,
    pub constants_char_ot_ref: usize,
    pub constants_monster_ot_exact: usize,
    pub constants_monster_ot_ref: usize,
    pub constants_monster_life_exact: usize,
    pub constants_monster_life_ref: usize,
    pub remaining_gaps: Vec<String>,
}

fn sorted_index(interner: &Interner, mut v: Vec<(Sym, u32)>) -> NameIndex {
    v.sort_by(|a, b| (interner.get(a.0), a.1).cmp(&(interner.get(b.0), b.1)));
    v.dedup();
    v
}

pub(crate) fn build_indexes(
    i: &mut Interner,
    trees: &[Tree],
    gems: &[Gem],
    uniques: &[Unique],
    spectres: &[Monster],
    minions: &[Monster],
    options: &[ConfigOption],
) -> IndexesSection {
    let mut ix = IndexesSection::default();
    for t in trees {
        let mut v = Vec::new();
        for (idx, n) in t.nodes.iter().enumerate() {
            let k = fold_key(i.get(n.name));
            if !k.is_empty() {
                v.push((i.intern(&k), idx as u32));
            }
        }
        ix.trees.push(TreeIndex {
            node_by_name: sorted_index(i, v),
        });
    }
    let (mut by_name, mut by_variant, mut by_skill, mut by_base) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (idx, g) in gems.iter().enumerate() {
        let idx = idx as u32;
        let name = i.get(g.name).to_owned();
        by_name.push((i.intern(&fold_key(&name)), idx));
        by_variant.push((g.variant_id, idx));
        by_skill.push((g.granted_effect_id, idx));
        let mut base = name.clone();
        if g.support && i.get(g.granted_effect_id) != "SupportBarrage" {
            base.push_str(" Support");
        }
        by_base.push((i.intern(&fold_key(&base)), idx));
        if let Some(btn) = g.base_type_name {
            let btn = i.get(btn).to_owned();
            if btn != base {
                by_base.push((i.intern(&fold_key(&btn)), idx));
            }
        }
    }
    ix.gem_by_name = sorted_index(i, by_name);
    ix.gem_by_variant = sorted_index(i, by_variant);
    ix.gem_by_skill = sorted_index(i, by_skill);
    ix.gem_by_base_name = sorted_index(i, by_base);

    let v: Vec<(Sym, u32)> = uniques
        .iter()
        .enumerate()
        .map(|(idx, u)| {
            let k = fold_key(i.get(u.name));
            (i.intern(&k), idx as u32)
        })
        .collect();
    ix.unique_by_name = sorted_index(i, v);

    let v: Vec<(Sym, u32)> = spectres
        .iter()
        .enumerate()
        .map(|(idx, m)| {
            let k = fold_key(i.get(m.name));
            (i.intern(&k), idx as u32)
        })
        .collect();
    ix.spectre_by_name = sorted_index(i, v);

    let v: Vec<(Sym, u32)> = minions
        .iter()
        .enumerate()
        .map(|(idx, m)| {
            let k = fold_key(i.get(m.name));
            (i.intern(&k), idx as u32)
        })
        .collect();
    ix.minion_by_name = sorted_index(i, v);

    let v: Vec<(Sym, u32)> = options
        .iter()
        .enumerate()
        .filter_map(|(idx, o)| o.var.map(|v| (v, idx as u32)))
        .collect();
    ix.config_by_var = sorted_index(i, v);
    ix
}

/// Compile a full `pob2_data::Pack` directly from a live PoE2 install (zero PoB2 files required).
pub fn build_pack_from_client(
    poe2_dir: &Path,
    schema_path: &Path,
    uniques_catalog_path: Option<&Path>,
    semantics_path: Option<&Path>,
) -> Result<BuildPackOutput, String> {
    build_pack_from_client_with_overlays(
        poe2_dir,
        schema_path,
        uniques_catalog_path,
        semantics_path,
        &[],
    )
}

/// Compile a full `pob2_data::Pack` directly from a live PoE2 install plus an optional standalone
/// unique roll catalog (`pob2-uniques/1`) and repeatable custom JSON overlays (`pob2-overlay/1`).
pub fn build_pack_from_client_with_overlays(
    poe2_dir: &Path,
    schema_path: &Path,
    uniques_catalog_path: Option<&Path>,
    semantics_path: Option<&Path>,
    overlay_paths: &[std::path::PathBuf],
) -> Result<BuildPackOutput, String> {
    build_pack_from_client_as_version(
        poe2_dir,
        schema_path,
        uniques_catalog_path,
        semantics_path,
        overlay_paths,
        None,
    )
}

/// [`build_pack_from_client_with_overlays`] with the pack's `game_version` label overridden.
///
/// A patch such as 1.0.1 can keep the 1.0.0 table layout, so the schema's own version is not
/// always the client's. The label matters: `pob2-calc` patches packs labelled exactly `1.0.0` up to
/// 1.0.1 while loading, which would apply some balance changes twice to 1.0.1 client data.
pub fn build_pack_from_client_as_version(
    poe2_dir: &Path,
    schema_path: &Path,
    uniques_catalog_path: Option<&Path>,
    semantics_path: Option<&Path>,
    overlay_paths: &[std::path::PathBuf],
    game_version: Option<&str>,
) -> Result<BuildPackOutput, String> {
    let t_start = Instant::now();
    let mut schema = SchemaFile::load(schema_path)?;
    if let Some(v) = game_version {
        schema.game_version = v.to_string();
    }
    let semantics = match semantics_path {
        Some(p) => {
            let mut bundle = SemanticBundle::load(p)?;
            let ext = resolve_schema_asset(SEMANTIC_EXTENSIONS).ok_or_else(|| format!("{SEMANTIC_EXTENSIONS} not found under crates/pob2-ggpk/schemas"))?;
            bundle.extend(&SemanticExtensions::load(&ext)?)?;
            Some(bundle)
        }
        None => None,
    };
    let loaded_uniques: Option<LoadedUniqueCatalog> = match uniques_catalog_path {
        Some(p) => Some(load_unique_catalog(p)?),
        None => None,
    };
    let mut loaded_overlays: Vec<LoadedOverlay> = Vec::with_capacity(overlay_paths.len());
    for p in overlay_paths {
        loaded_overlays.push(load_overlay(p)?);
    }

    let t0 = Instant::now();
    let idx = BundleIndex::open(poe2_dir)?;
    let index_s = t0.elapsed().as_secs_f64();

    let t1 = Instant::now();
    let mut codecs = BTreeMap::new();
    let mut tables: HashMap<String, Dat64Table> = HashMap::new();
    for (tname, tschema) in &schema.tables {
        let raw = idx.extract(&tschema.path, &mut codecs)?;
        let parsed = Dat64Table::parse(tname, raw, tschema).map_err(|e| e.to_string())?;
        tables.insert(tname.clone(), parsed);
    }
    let psg_raw = idx.extract("metadata/passiveskillgraph.psg", &mut codecs)?;
    let psg = PsgGraph::parse(&psg_raw)?;
    let csd_passive =
        CsdDatabase::load_from_bundle(&idx, "passive_skill_stat_descriptions.csd", &mut codecs)?;
    let csd_general = CsdDatabase::load_from_bundle(&idx, "stat_descriptions.csd", &mut codecs)?;
    let char_ot = GggTemplate::parse(&idx.extract("metadata/characters/character.ot", &mut codecs)?);
    let mon_ot = GggTemplate::parse(&idx.extract("metadata/monsters/monster.ot", &mut codecs)?);
    let base_rows = decode_base_item_types(&tables["BaseItemTypes"]);
    let item_templates = bases::load_item_templates(&idx, &tables, &base_rows, &mut codecs)?;
    let extract_s = t1.elapsed().as_secs_f64();

    let t2 = Instant::now();
    let (contents, meta, overlay_summary) = assemble_pack_contents(
        &schema.game_version,
        &tables,
        &base_rows,
        &item_templates,
        &psg,
        &csd_passive,
        &csd_general,
        &char_ot,
        &mon_ot,
        loaded_uniques.as_ref(),
        semantics.as_ref(),
        &loaded_overlays,
    )?;
    let assemble_s = t2.elapsed().as_secs_f64();

    let t3 = Instant::now();
    let (pack_bytes, hash_arr) = contents
        .encode(&meta)
        .map_err(|e| format!("PackContents::encode: {e}"))?;
    let encode_s = t3.elapsed().as_secs_f64();

    let t4 = Instant::now();
    let loaded = Pack::from_bytes(pack_bytes.clone()).map_err(|e| format!("Pack::from_bytes: {e}"))?;
    loaded.verify().map_err(|e| format!("Pack::verify: {e}"))?;
    let verify_s = t4.elapsed().as_secs_f64();

    let pack_hash = hash_arr.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let total_s = t_start.elapsed().as_secs_f64();

    Ok(BuildPackOutput {
        pack_bytes,
        pack_hash,
        timing: BuildPackTiming {
            index_s,
            extract_s,
            assemble_s,
            encode_s,
            verify_s,
            total_s,
        },
        tables_loaded: tables.len(),
        overlay_summary,
    })
}

#[allow(clippy::too_many_arguments)]
fn assemble_pack_contents(
    game_version: &str,
    tables: &HashMap<String, Dat64Table>,
    base_rows: &[BaseItemTypeRow],
    item_templates: &HashMap<String, bases::ItemTemplate>,
    psg: &PsgGraph,
    csd_passive: &CsdDatabase,
    csd_general: &CsdDatabase,
    char_ot: &GggTemplate,
    mon_ot: &GggTemplate,
    loaded_uniques: Option<&LoadedUniqueCatalog>,
    semantics: Option<&SemanticBundle>,
    overlays: &[LoadedOverlay],
) -> Result<(PackContents, HeaderMeta, OverlayApplySummary), String> {
    let mut i = Interner::new();
    let passive_rows = decode_passive_skills(&tables["PassiveSkills"]);
    let asc_rows = decode_ascendancy(&tables["Ascendancy"]);
    let gem_rows = decode_skill_gems(&tables["SkillGems"]);
    let ge_rows = decode_granted_effects(&tables["GrantedEffects"]);
    let gepl_rows = decode_granted_effects_per_level(&tables["GrantedEffectsPerLevel"]);
    let stats_tbl = &tables["Stats"];
    let chars_tbl = &tables["Characters"];

    let s1 = decode_slice1(&Slice1Tables {
        game_constants: &tables["GameConstants"],
        default_monster_stats: &tables["DefaultMonsterStats"],
        monster_map_diff: &tables["MonsterMapDifficulty"],
        monster_map_boss_diff: &tables["MonsterMapBossDifficulty"],
        res_penalty: &tables["ResistancePenaltyPerAreaLevel"],
        attack_scaling: &tables["AttackSkillDamageScalingValues"],
        flat_phys: &tables["FlatPhysicalDamageValues"],
        eff_cost: &tables["EffectivenessCostConstants"],
        minion_gem_lvl: &tables["MinionGemLevelScaling"],
        player_minion_intrinsic: &tables["PlayerMinionIntrinsicStats"],
        stats: stats_tbl,
    });
    let s5 = decode_slice5(&Slice5Tables {
        bp_inv: &tables["BuildPlannerInventories"],
        bp_trees: &tables["BuildPlannerSkillTrees"],
        inventories: &tables["Inventories"],
        passive_skill_trees: &tables["PassiveSkillTrees"],
        characters: chars_tbl,
        ascendancy: &tables["Ascendancy"],
        starting_passives: &tables["StartingPassiveSkills"],
        class_overrides: &tables["ClassPassiveSkillOverrides"],
        asc_overrides: &tables["AscendancyPassiveSkillOverrides"],
        jewel_radii: &tables["PassiveJewelRadii"],
        jewel_slots: &tables["PassiveJewelSlots"],
        alt_passives: &tables["AlternatePassiveSkills"],
        alt_additions: &tables["AlternatePassiveAdditions"],
        quest_static_rewards: &tables["QuestStaticRewards"],
        quest_rewards: &tables["QuestRewards"],
        quest: &tables["Quest"],
        quest_flags: &tables["QuestFlags"],
        stats: stats_tbl,
        passive_rows: &passive_rows,
    });

    let tree_version = tree_version_for_game(game_version)?;
    let trees_section = tree::build_trees_section(
        &tree_version,
        tables,
        psg,
        csd_passive,
        &passive_rows,
        &asc_rows,
        base_rows,
        &gem_rows,
        &s5,
        &mut i,
    );
    let items_section = items::build_items_section(
        tables,
        item_templates,
        csd_general,
        base_rows,
        loaded_uniques,
        &mut i,
    )?;
    let (skills_section, skill_details, costs_json_arr) = skills::build_skills_and_details(
        tables,
        base_rows,
        &gem_rows,
        &ge_rows,
        &gepl_rows,
        semantics,
        &mut i,
    )?;
    let monsters_section =
        world::build_monsters_section(tables, &ge_rows, semantics, &mut i);
    let (constants, config_section, world_section, hooks_section) =
        world::build_constants_config_world_hooks(
            &s1,
            &s5,
            char_ot,
            mon_ot,
            costs_json_arr,
            semantics,
            world::ClientMisc {
                inevitable_crit_bonus_per_reroll: inevitable_crit_bonus_per_reroll(&passive_rows, stats_tbl)?,
                totem_life_mult: totem_life_mult(tables)?,
                charm_empowerments: charm_empowerments(tables, csd_general)?,
                timeless_passives: timeless_passives(tables, csd_passive)?,
            },
            &mut i,
        );

    // -------------------------------------------------------------------------
    // 6. Indexes + Coverage JSON + PackContents
    // -------------------------------------------------------------------------
    let indexes = build_indexes(
        &mut i,
        &trees_section.trees,
        &skills_section.gems,
        &items_section.uniques,
        &monsters_section.spectres,
        &monsters_section.minions,
        &config_section.options,
    );
    let unique_catalog_prov = loaded_uniques.map(|lu| {
        json!({
            "schema": lu.catalog.schema,
            "game_version": lu.catalog.game_version,
            "path": lu.path,
            "sha256": lu.sha256,
            "entries": lu.catalog.uniques.len(),
            "source": lu.catalog.provenance.source,
        })
    });
    let coverage_json = serde_json::to_string_pretty(&json!({
        "source": "pob2-ggpk-zero-pob",
        "game_version": game_version,
        "uniques_overlay_used": loaded_uniques.is_some(),
        "unique_catalog": unique_catalog_prov,
        "overlays": [],
        "counts": {
            "tree_nodes": trees_section.trees[0].nodes.len(),
            "tree_edges": trees_section.trees[0].edges.len(),
            "bases": items_section.bases.len(),
            "runes": items_section.runes.len(),
            "emotions": items_section.emotions.len(),
            "uniques": items_section.uniques.len(),
            "gems": skills_section.gems.len(),
            "skills": skills_section.skills.len(),
            "spectres": monsters_section.spectres.len(),
        }
    }))
    .unwrap_or_else(|_| "{}".into());

    let mut contents = PackContents {
        symbols: pob2_data::SymbolTable::default(),
        trees: trees_section,
        items: items_section,
        items_extra: ItemsExtraSection::default(),
        skills: skills_section,
        skill_details,
        monsters: monsters_section,
        world: world_section,
        constants,
        config: config_section,
        modcache: ModCacheSection::default(),
        hooks: hooks_section,
        indexes,
        coverage_json,
    };
    let overlay_summary = apply_overlays(&mut contents, &mut i, overlays)?;
    contents.symbols = i.finish();
    let meta = HeaderMeta {
        game_version: game_version.to_string(),
        fork_commit: semantics.map_or_else(|| "none".into(), |s| s.upstream_commit.clone()),
        exporter_version: "pob2-ggpk/0.1.0".into(),
        ir_schema: 1,
        tree_versions: vec![tree_version.clone()],
        latest_tree_version: tree_version,
    };
    Ok((contents, meta, overlay_summary))
}

/// The passive tree version of a game version (`1.0.1` → `1_0`).
fn tree_version_for_game(game_version: &str) -> Result<String, String> {
    let mut parts = game_version.split('.');
    match (parts.next(), parts.next()) {
        (Some(maj), Some(min)) if !maj.is_empty() && !min.is_empty() => Ok(format!("{maj}_{min}")),
        _ => Err(format!("game version {game_version:?} is not MAJOR.MINOR.PATCH")),
    }
}

/// The change to the Critical Damage Bonus of each re-roll of an inevitable critical hit
/// (`data.inevitableCritDamageBonusPerReroll`): the value of that stat on its passive.
fn inevitable_crit_bonus_per_reroll(passives: &[crate::datc64::PassiveSkillRow], stats: &crate::datc64::Dat64Table) -> Result<f64, String> {
    const STAT: &str = "oracle_hits_eventually_crit_with_critical_strike_multiplier_+%_final_per_failed_roll";
    passives
        .iter()
        .find_map(|p| p.stats.iter().zip(&p.stat_values).find(|(s, _)| stats.get_str(**s, "Id") == STAT).map(|(_, v)| f64::from(*v)))
        .ok_or_else(|| format!("no passive in the client grants {STAT}"))
}

/// `data.totemLifeMult`: life multiplier of the first monster variety of each skill totem.
fn totem_life_mult(tables: &HashMap<String, crate::datc64::Dat64Table>) -> Result<std::collections::BTreeMap<String, f64>, String> {
    let variations = tables.get("SkillTotemVariations").ok_or("the client schema has no SkillTotemVariations table")?;
    let monsters = &tables["MonsterVarieties"];
    let mut out = std::collections::BTreeMap::new();
    for r in 0..variations.row_count {
        let life = variations.get_key(r, "MonsterVariety").map_or(1.0, |m| f64::from(monsters.get_i32(m, "LifeMultiplier")) / 100.0);
        out.entry(variations.get_i32(r, "SkillTotem").to_string()).or_insert(life);
    }
    Ok(out)
}

/// Wildwood Empowerment bonus lines by lower-case charm base or unique charm name.
fn charm_empowerments(tables: &HashMap<String, Dat64Table>, csd: &CsdDatabase) -> Result<BTreeMap<String, Vec<String>>, String> {
    let table = |name: &str| affixes::table(tables, name);
    let (rows, bases, words, templates, definitions, stats) =
        (table("CharmEmpowerments")?, table("BaseItemTypes")?, table("Words")?, table("BuffTemplates")?, table("BuffDefinitions")?, table("Stats")?);
    let mut out = BTreeMap::new();
    for r in 0..rows.row_count {
        let template = rows.get_key(r, "BuffTemplate").ok_or("a charm empowerment has no buff")?;
        let definition = templates.get_key(template, "BuffDefinition").ok_or("a charm empowerment buff has no definition")?;
        let granted: BTreeMap<String, (i64, i64)> = affixes::key_ids(definitions, definition, "Stats", stats)
            .into_iter()
            .zip(templates.get_i32_list(template, "StatValues"))
            .map(|(id, v)| (id, (i64::from(v), i64::from(v))))
            .collect();
        let name = match rows.get_key(r, "Word") {
            Some(w) => words.get_str(w, "Text"),
            None => bases.get_str(rows.get_key(r, "BaseItemType").ok_or("a charm empowerment names no item")?, "Name"),
        };
        out.insert(name.to_lowercase(), csd.describe_stats(&granted));
    }
    Ok(out)
}

/// The passives timeless jewels put in their radius, in the shape of upstream's `LegionPassives.lua`
/// (`nodes` replace a passive, `additions` add lines to one).
fn timeless_passives(tables: &HashMap<String, Dat64Table>, csd: &CsdDatabase) -> Result<J, String> {
    const NOTABLE: i32 = 3;
    const KEYSTONE: i32 = 4;
    let stats = affixes::table(tables, "Stats")?;
    let lines = |t: &Dat64Table, r: usize| -> Vec<String> {
        // One stat at a time, as upstream: no stat here shares a line with another.
        let mut out: Vec<(f64, String)> = affixes::key_ids(t, r, "StatsKeys", stats)
            .into_iter()
            .enumerate()
            .flat_map(|(n, id)| {
                let (lo, hi) = t.get_interval(r, &format!("Stat{}", n + 1));
                csd.describe_stats_ordered(&BTreeMap::from([(id, (i64::from(lo), i64::from(hi)))]))
            })
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.into_iter().map(|(_, l)| l).collect()
    };
    let skills = affixes::table(tables, "AlternatePassiveSkills")?;
    let nodes: Vec<J> = (0..skills.row_count)
        .map(|r| {
            let kinds = skills.get_i32_list(r, "PassiveType");
            json!({
                "id": skills.get_str(r, "Id"),
                "dn": skills.get_str(r, "Name"),
                "ks": kinds.contains(&KEYSTONE),
                "not": kinds.contains(&NOTABLE),
                "sd": lines(skills, r),
            })
        })
        .collect();
    let added = affixes::table(tables, "AlternatePassiveAdditions")?;
    let additions: Vec<J> = (0..added.row_count).map(|r| json!({ "id": added.get_str(r, "Id"), "sd": lines(added, r) })).collect();
    if nodes.is_empty() || additions.is_empty() {
        return Err("the client has no timeless jewel passives".into());
    }
    Ok(json!({ "legion_passives": { "nodes": nodes, "additions": additions } }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::items::canonical_item_type;
    use super::tree::{calc_orbit_angles, ORBIT_RADII, SKILLS_PER_ORBIT};
    use pob2_data::Value;
    use std::f64::consts::PI;

    #[test]
    fn encodes_and_verifies_minimal_zero_pob_pack_offline() {
        assert_eq!(canonical_item_type("Jewels"), "Jewel");
        assert_eq!(canonical_item_type("Body Armours"), "Body Armour");
        assert_eq!(canonical_item_type("Sceptres"), "Sceptre");
        assert_eq!(canonical_item_type("Foci"), "Focus");
        assert_eq!(canonical_item_type("Life Flasks"), "Flask");
        assert_eq!(canonical_item_type("Two Hand Maces"), "Two Hand Mace");
        assert_eq!(canonical_item_type("One Hand Maces"), "One Hand Mace");
        assert_eq!(canonical_item_type("Quarterstaves"), "Warstaff");

        let angles16 = calc_orbit_angles(16);
        assert_eq!(angles16.len(), 16);
        assert!((angles16[1] - PI / 6.0).abs() < 1e-9);

        let mut interner = Interner::new();
        let ver = interner.intern("1_0");
        let nname = interner.intern("All Attributes");
        let tree = Tree {
            version: ver,
            nodes: vec![Node {
                hash: 364,
                name: nname,
                kind: NodeKind::Normal,
                flags: 0,
                stats: vec![interner.intern("+5 to all Attributes")],
                ascendancy: None,
                group: Some(1),
                orbit: 1,
                orbit_index: 0,
                x: 0.0,
                y: -82.0,
                angle: 0.0,
                icon: None,
                string_id: Some(interner.intern("attributes107")),
                recipe: Vec::new(),
                classes_start: Vec::new(),
                options: Vec::new(),
                connections: Vec::new(),
                flavour_text: Vec::new(),
                extra: Value::Null,
            }],
            groups: vec![Group {
                id: 1,
                x: 0.0,
                y: 0.0,
                orbits: vec![1],
                nodes: vec![364],
                extra: Value::Null,
            }],
            edges: Vec::new(),
            jewel_slots: Vec::new(),
            classes: Vec::new(),
            radii: Vec::new(),
            constants: TreeConstants {
                orbit_radii: ORBIT_RADII.to_vec(),
                skills_per_orbit: SKILLS_PER_ORBIT.to_vec(),
                orbit_angles: vec![vec![0.0]],
                pss_centre_inner_radius: 130.0,
                extra: Value::Null,
            },
            bounds: Bounds { min_x: 0.0, min_y: -82.0, max_x: 0.0, max_y: 0.0 },
            extra: Value::Null,
        };
        let trees = TreesSection { trees: vec![tree], latest: Some(ver) };
        let indexes = build_indexes(&mut interner, &trees.trees, &[], &[], &[], &[], &[]);
        let contents = PackContents {
            symbols: interner.finish(),
            trees,
            indexes,
            coverage_json: "{}".into(),
            ..PackContents::default()
        };
        let meta = HeaderMeta {
            game_version: "0.5.5h".into(),
            fork_commit: "zero-pob-test".into(),
            exporter_version: "pob2-ggpk/0.1.0".into(),
            ir_schema: 1,
            tree_versions: vec!["1_0".into()],
            latest_tree_version: "1_0".into(),
        };
        let (bytes, _hash) = contents.encode(&meta).expect("encode");
        let pack = Pack::from_bytes(bytes).expect("from_bytes");
        pack.verify().expect("verify");
        assert_eq!(pack.trees()[0].nodes.len(), 1);
        assert_eq!(pack.trees()[0].nodes[0].hash, 364);
    }
}
