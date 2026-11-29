//! Zero-PoB direct `pob2_data::Pack` compiler (Phase 8).
//! Assembles a wire-compatible, verified `pob2_data::Pack` directly from live GGG `.datc64`,
//! `.psg`, `.csd`, `.it`, and `.ot` client data (plus an optional standalone uniques JSON overlay),
//! with zero PoB2 files required at runtime.

use crate::bundle::BundleIndex;
use crate::csd::CsdDatabase;
use crate::datc64::{
    decode_ascendancy, decode_base_item_types, decode_granted_effects,
    decode_granted_effects_per_level, decode_passive_skills, decode_skill_gems, Dat64Table,
    PassiveSkillRow, SchemaFile,
};
use crate::diff::strip_ggg_markup;
use crate::overlay::{apply_overlays, load_overlay, LoadedOverlay, OverlayApplySummary};
use crate::psg::PsgGraph;
use crate::semantics::{apply_skill_overlay, merge_spectre_skills, SemanticBundle};
use crate::slice1::{compare_map_f64, compare_vec_f64, decode_slice1, Slice1Tables};
use crate::slice5::{decode_slice5, Slice5Tables};
use crate::templates::GggTemplate;
use crate::uniques::{load_unique_catalog, LoadedUniqueCatalog};
use pob2_data::model::*;
use pob2_data::{fold_key, HeaderMeta, Interner, Pack, PackContents, Sym, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::f64::consts::PI;
use std::fs;
use std::path::Path;
use std::time::Instant;

const ORBIT_RADII: [f64; 10] = [0.0, 82.0, 162.0, 335.0, 493.0, 662.0, 846.0, 251.0, 1080.0, 1322.0];
const SKILLS_PER_ORBIT: [u32; 10] = [1, 12, 24, 24, 72, 72, 72, 40, 72, 144];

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

// @spec CAP-01#5.3
fn calc_orbit_angles(n: u32) -> Vec<f64> {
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

// @spec CAP-01#5.4
fn sorted_index(interner: &Interner, mut v: Vec<(Sym, u32)>) -> NameIndex {
    v.sort_by(|a, b| (interner.get(a.0), a.1).cmp(&(interner.get(b.0), b.1)));
    v.dedup();
    v
}

/// Map GGG `ItemClasses.Name` (often plural) to canonical PoB2 `Base::item_type` names.
// @spec CAP-01#5.3
fn canonical_item_type(ic_name: &str) -> &str {
    match ic_name {
        "Amulets" => "Amulet",
        "Rings" => "Ring",
        "Belts" => "Belt",
        "Jewels" => "Jewel",
        "Quivers" => "Quiver",
        "Charms" => "Charm",
        "Foci" => "Focus",
        "Sceptres" => "Sceptre",
        "Wands" => "Wand",
        "Staves" => "Staff",
        "Quarterstaves" => "Warstaff",
        "Body Armours" => "Body Armour",
        "Helmets" => "Helmet",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Shields" | "Bucklers" => "Shield",
        "Life Flasks" | "Mana Flasks" | "Hybrid Flasks" | "Utility Flasks" => "Flask",
        "One Hand Axes" => "One Hand Axe",
        "Two Hand Axes" => "Two Hand Axe",
        "One Hand Maces" => "One Hand Mace",
        "Two Hand Maces" => "Two Hand Mace",
        "One Hand Swords" => "One Hand Sword",
        "Two Hand Swords" => "Two Hand Sword",
        "Thrusting One Hand Swords" => "Thrusting One Hand Sword",
        "Fishing Rods" => "Fishing Rod",
        "Bows" => "Bow",
        "Crossbows" => "Crossbow",
        "Daggers" => "Dagger",
        "Claws" => "Claw",
        "Flails" => "Flail",
        "Spears" => "Spear",
        "Talismans" => "Talisman",
        "Trap Tools" => "Trap Tool",
        other => other,
    }
}

/// Build `SkillsSection::globals` (`SkillType` from `ActiveSkillType.datc64` + standard `ModFlag`
/// / `KeywordFlag` bitmasks).
// @spec CAP-01#5, CAP-01#6
fn build_skills_globals(ast_tbl: &Dat64Table, i: &mut Interner) -> Value {
    let mut skill_type_map = Map::new();
    for r in 0..ast_tbl.row_count {
        let id = ast_tbl.get_str(r, "Id");
        if !id.is_empty() {
            skill_type_map.insert(id, json!((r + 1) as u32));
        }
    }
    let mod_flags = json!({
        "Attack": 1u64,
        "Spell": 2u64,
        "Hit": 4u64,
        "Dot": 8u64,
        "Cast": 16u64,
        "Thorns": 32u64,
        "Melee": 256u64,
        "Area": 512u64,
        "Projectile": 1024u64,
        "SourceMask": 1536u64,
        "Ailment": 2048u64,
        "MeleeHit": 4096u64,
        "Weapon": 8192u64,
        "Axe": 0x10000u64,
        "Bow": 0x20000u64,
        "Claw": 0x40000u64,
        "Dagger": 0x80000u64,
        "Mace": 0x100000u64,
        "Staff": 0x200000u64,
        "Sword": 0x400000u64,
        "Wand": 0x800000u64,
        "Unarmed": 0x1000000u64,
        "Fishing": 0x2000000u64,
        "Crossbow": 0x4000000u64,
        "Flail": 0x8000000u64,
        "Spear": 0x10000000u64,
        "Warstaff": 0x20000000u64,
        "Talisman": 0x40000000u64,
        "WeaponMelee": 0x100000000u64,
        "WeaponRanged": 0x200000000u64,
        "Weapon1H": 0x400000000u64,
        "Weapon2H": 0x800000000u64,
    });
    Value::from_json(&json!({ "SkillType": skill_type_map, "ModFlag": mod_flags }), i)
}

/// Convert live `QuestStaticRewards` rows into `ConfigSection::quest_rewards` + generated
/// `ConfigOption` entries compatible with `pob2_calc::config::ConfigSchema` & `TreeGraph`.
// @spec CAP-01#5, CAP-01#6
fn build_quest_rewards_and_options(
    qsr: &[crate::slice5::QuestStaticRewardEntry],
    csd_general: &CsdDatabase,
    i: &mut Interner,
) -> (Value, Vec<ConfigOption>) {
    let mut by_flag: HashMap<&str, &crate::slice5::QuestStaticRewardEntry> = HashMap::new();
    for row in qsr {
        if !row.quest_flag_id.is_empty() {
            by_flag.insert(row.quest_flag_id.as_str(), row);
        }
    }
    let render_flag = |flag: &str| -> String {
        let Some(row) = by_flag.get(flag) else {
            return String::new();
        };
        let mut smap = BTreeMap::new();
        for (sid, val) in &row.stats {
            if sid == "number_of_broken_faces" {
                continue;
            }
            smap.insert(sid.clone(), (i64::from(*val), i64::from(*val)));
        }
        csd_general.describe_stats(&smap).join("\n\t")
    };

    let mut entries: Vec<J> = Vec::new();
    let push_stat = |entries: &mut Vec<J>, act: i32, desc: &str, area: &str, info: &str, flag: &str| {
        let stat = render_flag(flag);
        if !stat.is_empty() {
            entries.push(json!({
                "Act": act,
                "Description": desc,
                "Area": area,
                "Info": info,
                "Stat": stat,
                "useConfig": true,
            }));
        }
    };
    let push_opts = |entries: &mut Vec<J>, act: i32, desc: &str, area: &str, info: &str, flags: &[&str]| {
        let opts: Vec<String> = flags
            .iter()
            .map(|f| render_flag(f))
            .filter(|s| !s.is_empty())
            .collect();
        if !opts.is_empty() {
            entries.push(json!({
                "Act": act,
                "Description": desc,
                "Area": area,
                "Info": info,
                "Options": opts,
                "useConfig": true,
            }));
        }
    };

    // Campaign static & choice rewards directly rendered from `QuestStaticRewards.datc64` via `.csd`
    push_stat(&mut entries, 1, "Act 1", "Clearfell", "Beira", "CroneDropUsed");
    push_stat(&mut entries, 1, "Act 1", "Freythorn", "King In The Mists", "SpiritDraught1Used");
    push_stat(&mut entries, 1, "Act 1", "Ogham Manor", "Candlemass", "ManorGargoyleUsed");
    push_opts(
        &mut entries,
        2,
        "Act 2",
        "Valley of the Titans",
        "Medallion",
        &["MedallionSerpentActive", "MedallionHyenaActive"],
    );
    push_stat(&mut entries, 2, "Act 2", "Spires of Deshar", "Sisters of Garukhan Shrine", "KinarhaShrineActivated");
    push_stat(&mut entries, 3, "Act 3", "Azak Bog", "Ignagduk", "SpiritDraught2Used");
    push_opts(
        &mut entries,
        3,
        "Act 3",
        "Venom Crypts",
        "Venom Draught",
        &["SnakeLadyPotionUsed1", "SnakeLadyPotionUsed2", "SnakeLadyPotionUsed3"],
    );
    push_stat(&mut entries, 3, "Act 3", "Jiquani's Machinarium", "Blackjaw", "SoulCoreConsumableUsed");
    push_stat(&mut entries, 4, "Act 4", "Eye of Hinekora", "Silent Hall", "NavaliCorpseActivated");
    push_opts(
        &mut entries,
        4,
        "Act 4",
        "Eye of Hinekora",
        "Tribal Medicine",
        &["Act4KaomTotemUsed", "Act4RakiataTotemUsed"],
    );
    push_opts(&mut entries, 4, "Act 4", "Halls Of The Dead", "Tawhoa's Test", &["Tattoo1Used", "Tattoo1_2Used"]);
    push_opts(&mut entries, 4, "Act 4", "Halls Of The Dead", "Tasalio's Test", &["Tattoo2Used", "Tattoo2_2Used"]);
    push_opts(&mut entries, 4, "Act 4", "Halls Of The Dead", "Ngamahu's Test", &["Tattoo3Used", "Tattoo3_2Used"]);
    push_opts(
        &mut entries,
        4,
        "Act 4",
        "Abandoned Prison",
        "Goddess of Justice",
        &["JusticeScaleActive1", "JusticeScaleActive2"],
    );
    push_stat(&mut entries, 5, "Interlude 2", "Khari Crossing", "Molten Shrine", "InterludeP2_1TitansHeadUsed");
    push_opts(
        &mut entries,
        5,
        "Interlude 2",
        "Qimah",
        "Seven Pillars",
        &[
            "InterludeP2Sekhemas_01",
            "InterludeP2Sekhemas_02",
            "InterludeP2Sekhemas_03",
            "InterludeP2Sekhemas_04",
            "InterludeP2Sekhemas_05",
            "InterludeP2Sekhemas_06",
            "InterludeP2Sekhemas_07",
        ],
    );
    push_stat(&mut entries, 5, "Interlude 3", "Kriar Village", "Lythara", "GemcrustSkullUsed");

    // Campaign +2 Weapon Set Skill Point books (drives `TreeGraph::quest_points` = 24)
    let mut point_idx = 0usize;
    for row in qsr {
        let f = row.quest_flag_id.as_str();
        if row.weapon_passives == 2
            && row.weapon_set_points == 2
            && !f.contains("Test")
            && !f.starts_with("OLD_")
        {
            point_idx += 1;
            entries.push(json!({
                "Act": row.act.max(1),
                "Description": format!("QuestPoints{point_idx}"),
                "Area": if row.quest_name.is_empty() { f } else { &row.quest_name },
                "Info": f,
                "Stat": "+2 Weapon Set Passive Skill Points",
                "questPoints": 2,
                "useConfig": false,
            }));
        }
    }

    // Synthesize generated `ConfigOption` entries for every `useConfig: true` quest reward
    let mut options: Vec<ConfigOption> = Vec::new();
    let sec_sym = i.intern("Quest Rewards");
    let check_sym = i.intern("check");
    let list_sym = i.intern("list");
    for (idx, e) in entries.iter().enumerate() {
        if e.get("useConfig").and_then(J::as_bool) != Some(true) {
            continue;
        }
        let desc = e.get("Description").and_then(J::as_str).unwrap_or("");
        let area = e.get("Area").and_then(J::as_str).unwrap_or("");
        let info = e.get("Info").and_then(J::as_str).unwrap_or("");
        let var = format!("quest{desc}{area}{info}");
        let label = format!("{desc}: {area} ({info})");
        let (kind, extra) = if let Some(opts) = e.get("Options").and_then(J::as_array) {
            let mut list_vals = vec![json!({"val": "None", "label": "None"})];
            for o in opts {
                if let Some(s) = o.as_str() {
                    list_vals.push(json!({"val": s, "label": s}));
                }
            }
            (list_sym, Value::from_json(&json!({ "list": list_vals, "defaultIndex": 1 }), i))
        } else {
            (check_sym, Value::from_json(&json!({ "defaultState": true }), i))
        };
        options.push(ConfigOption {
            index: idx as u32,
            var: Some(i.intern(&var)),
            label: Some(i.intern(&label)),
            kind: Some(kind),
            section: Some(sec_sym),
            generated: true,
            apply_hook: None,
            extra,
        });
    }

    (Value::from_json(&J::Array(entries), i), options)
}

// @spec CAP-01#5, CAP-01#6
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
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.1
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
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.1
pub fn build_pack_from_client_with_overlays(
    poe2_dir: &Path,
    schema_path: &Path,
    uniques_catalog_path: Option<&Path>,
    semantics_path: Option<&Path>,
    overlay_paths: &[std::path::PathBuf],
) -> Result<BuildPackOutput, String> {
    let t_start = Instant::now();
    let schema = SchemaFile::load(schema_path)?;
    let semantics = match semantics_path {
        Some(p) => Some(SemanticBundle::load(p)?),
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
    let extract_s = t1.elapsed().as_secs_f64();

    let t2 = Instant::now();
    let (contents, meta, overlay_summary) = assemble_pack_contents(
        &schema.game_version,
        &tables,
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

// @spec CAP-01#4, CAP-01#5, CAP-01#6
#[allow(clippy::too_many_arguments)]
fn assemble_pack_contents(
    game_version: &str,
    tables: &HashMap<String, Dat64Table>,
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
    let base_rows = decode_base_item_types(&tables["BaseItemTypes"]);
    let gem_rows = decode_skill_gems(&tables["SkillGems"]);
    let ge_rows = decode_granted_effects(&tables["GrantedEffects"]);
    let gepl_rows = decode_granted_effects_per_level(&tables["GrantedEffectsPerLevel"]);
    let stats_tbl = &tables["Stats"];
    let ic_tbl = &tables["ItemClasses"];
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

    // -------------------------------------------------------------------------
    // 1. TreesSection
    // -------------------------------------------------------------------------
    let mut ps_by_hash: HashMap<u32, &PassiveSkillRow> = HashMap::new();
    for pr in &passive_rows {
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

    let orbit_angles: Vec<Vec<f64>> = SKILLS_PER_ORBIT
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
    let base_attr_defs: Vec<(u32, String, Vec<String>)> = [26297u32, 14927u32, 57022u32]
        .into_iter()
        .filter_map(|att_id| {
            let pr = ps_by_hash.get(&att_id)?;
            let nm = strip_ggg_markup(&pr.name);
            if nm.is_empty() || nm.contains("UNUSED") || nm.contains("DNT") {
                return None;
            }
            Some((att_id, nm, render_ps_stats(pr)))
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
            if clean_name.starts_with("DNT-UNUSED") || clean_name.starts_with("[DNT") {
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
            let asc_name_opt = asc_row.map(|a| strip_ggg_markup(&a.name));
            if pr.ascendancy_start {
                if let Some(an) = &asc_name_opt {
                    if !an.is_empty() {
                        clean_name = an.clone();
                    }
                }
            }

            kept_hashes.insert(pn.id);
            g_node_ids.push(pn.id);
            g_orbits.insert(pn.radius);

            let orb = pn.radius as usize;
            let r = ORBIT_RADII.get(orb).copied().unwrap_or(0.0);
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
            if pr.jewel_socket {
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
            if asc_row.is_some() && pr.jewel_socket {
                flags |= node_flags::CONTAIN_JEWEL_SOCKET;
            }
            let mut extra_map = Map::new();
            if pr.jewel_socket && pr.anoint_only {
                flags |= node_flags::SINISTER | node_flags::NO_RADIUS;
                extra_map.insert("aliasPassiveSocket".into(), json!(pr.id));
            }

            let mut options: Vec<NodeOption> = Vec::new();
            if pr.attribute {
                for (att_id, att_name, att_stats) in &base_attr_defs {
                    options.push(NodeOption {
                        id: *att_id,
                        class_name: None,
                        name: i.intern(att_name),
                        icon: None,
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
                            icon: None,
                            stats: sw_stats.iter().map(|s| i.intern(s)).collect(),
                            extra: Value::Null,
                        });
                    }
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
                Value::from_json(&J::Object(extra_map), &mut i)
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
                icon: None,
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

    let edges: Vec<Edge> = edge_set
        .into_iter()
        .filter(|(a, b, _)| kept_hashes.contains(a) && kept_hashes.contains(b))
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

    let tree_ver_sym = i.intern("0_5");
    let tree = Tree {
        version: tree_ver_sym,
        nodes,
        groups,
        edges,
        jewel_slots,
        classes,
        radii,
        constants: TreeConstants {
            orbit_radii: ORBIT_RADII.to_vec(),
            skills_per_orbit: SKILLS_PER_ORBIT.to_vec(),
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
    let trees_section = TreesSection {
        trees: vec![tree],
        latest: Some(tree_ver_sym),
    };

    // -------------------------------------------------------------------------
    // 2. ItemsSection (Bases, Runes/SoulCores, Emotions, Uniques)
    // -------------------------------------------------------------------------
    let wt = &tables["WeaponTypes"];
    let at = &tables["ArmourTypes"];
    let st = &tables["ShieldTypes"];
    let fl = &tables["Flasks"];
    let cc = &tables["ComponentCharges"];
    let ar = &tables["AttributeRequirements"];
    let isp = &tables["ItemSpirit"];

    let mut wep_by_bit: HashMap<usize, J> = HashMap::new();
    for r in 0..wt.row_count {
        if let Some(br) = wt.get_key(r, "BaseItemType") {
            let speed_ms = wt.get_i32(r, "Speed").max(1);
            let atk_rate = ((1000.0 / f64::from(speed_ms)) * 100.0).round() / 100.0;
            wep_by_bit.insert(
                br,
                json!({
                    "PhysicalMin": wt.get_i32(r, "DamageMin"),
                    "PhysicalMax": wt.get_i32(r, "DamageMax"),
                    "CritChanceBase": f64::from(wt.get_i32(r, "CritChance")) / 100.0,
                    "AttackRateBase": atk_rate,
                }),
            );
        }
    }
    let mut arm_by_bit: HashMap<usize, Map<String, J>> = HashMap::new();
    for r in 0..at.row_count {
        if let Some(br) = at.get_key(r, "BaseItemType") {
            let mut m = Map::new();
            m.insert("Armour".into(), json!(at.get_i32(r, "Armour")));
            m.insert("Evasion".into(), json!(at.get_i32(r, "Evasion")));
            m.insert("EnergyShield".into(), json!(at.get_i32(r, "EnergyShield")));
            m.insert("Ward".into(), json!(at.get_i32(r, "Ward")));
            m.insert("MovementPenalty".into(), json!(at.get_i32(r, "MovementPenalty")));
            arm_by_bit.insert(br, m);
        }
    }
    for r in 0..st.row_count {
        if let Some(br) = st.get_key(r, "BaseItemType") {
            arm_by_bit
                .entry(br)
                .or_default()
                .insert("BlockChance".into(), json!(st.get_i32(r, "Block")));
        }
    }
    let mut charges_by_bit: HashMap<usize, (i32, i32)> = HashMap::new();
    for r in 0..cc.row_count {
        if let Some(br) = cc.get_key(r, "BaseItemType") {
            charges_by_bit.insert(br, (cc.get_i32(r, "Max"), cc.get_i32(r, "PerUse")));
        }
    }
    let mut flask_by_bit: HashMap<usize, J> = HashMap::new();
    for r in 0..fl.row_count {
        if let Some(br) = fl.get_key(r, "BaseItemType") {
            let (cmax, cuse) = charges_by_bit.get(&br).copied().unwrap_or((0, 0));
            flask_by_bit.insert(
                br,
                json!({
                    "life": fl.get_i32(r, "LifePerUse"),
                    "mana": fl.get_i32(r, "ManaPerUse"),
                    "duration": f64::from(fl.get_i32(r, "RecoveryTime")) / 10.0,
                    "chargesMax": cmax,
                    "chargesUsed": cuse,
                }),
            );
        }
    }
    let mut req_by_bit: HashMap<usize, J> = HashMap::new();
    for r in 0..ar.row_count {
        if let Some(br) = ar.get_key(r, "BaseType") {
            req_by_bit.insert(
                br,
                json!({
                    "str": ar.get_i32(r, "ReqStr"),
                    "dex": ar.get_i32(r, "ReqDex"),
                    "int": ar.get_i32(r, "ReqInt"),
                }),
            );
        }
    }
    let mut spirit_by_bit: HashMap<usize, f64> = HashMap::new();
    for r in 0..isp.row_count {
        if let Some(br) = isp.get_key(r, "BaseItemType") {
            spirit_by_bit.insert(br, f64::from(isp.get_i32(r, "Value")));
        }
    }

    let mut bases_by_name: BTreeMap<String, Base> = BTreeMap::new();
    for b in &base_rows {
        let nm = strip_ggg_markup(&b.name);
        if nm.is_empty() || nm.starts_with("[DNT") || nm.starts_with("DNT ") || nm.starts_with("[UNUSED") {
            continue;
        }
        let ic_name = b
            .item_class
            .filter(|&c| c < ic_tbl.row_count)
            .map(|c| strip_ggg_markup(&ic_tbl.get_str(c, "Name")))
            .unwrap_or_default();
        let has_combat_block = wep_by_bit.contains_key(&b.row)
            || arm_by_bit.contains_key(&b.row)
            || flask_by_bit.contains_key(&b.row)
            || spirit_by_bit.contains_key(&b.row)
            || matches!(
                ic_name.as_str(),
                "Amulets" | "Rings" | "Belts" | "Jewels" | "Quivers" | "Charms" | "Foci" | "Sceptres" | "Wands" | "Staves" | "Trap Tools"
            );
        if !has_combat_block {
            continue;
        }
        let mut extra_map = Map::new();
        if let Some(w) = wep_by_bit.get(&b.row) {
            extra_map.insert("weapon".into(), w.clone());
        }
        if let Some(a) = arm_by_bit.get(&b.row) {
            extra_map.insert("armour".into(), J::Object(a.clone()));
        }
        if let Some(f) = flask_by_bit.get(&b.row) {
            extra_map.insert("flask".into(), f.clone());
        }
        let mut req_obj = req_by_bit
            .get(&b.row)
            .and_then(J::as_object)
            .cloned()
            .unwrap_or_default();
        if b.drop_level > 0 {
            req_obj.insert("level".into(), json!(b.drop_level));
        }
        if !req_obj.is_empty() {
            extra_map.insert("req".into(), J::Object(req_obj));
        }
        let extra = if extra_map.is_empty() {
            Value::Null
        } else {
            Value::from_json(&J::Object(extra_map), &mut i)
        };
        let canon_type = canonical_item_type(&ic_name);
        let file_sym = i.intern(&canon_type.to_ascii_lowercase());
        let mut tags: Vec<Sym> = Vec::new();
        tags.push(i.intern(&canon_type.to_ascii_lowercase().replace(' ', "_")));
        if let Some(a) = arm_by_bit.get(&b.row) {
            if a.get("Armour").and_then(J::as_i64).unwrap_or(0) > 0 {
                tags.push(i.intern("str_armour"));
            }
            if a.get("Evasion").and_then(J::as_i64).unwrap_or(0) > 0 {
                tags.push(i.intern("dex_armour"));
            }
            if a.get("EnergyShield").and_then(J::as_i64).unwrap_or(0) > 0 {
                tags.push(i.intern("int_armour"));
            }
        }
        bases_by_name.entry(nm.clone()).or_insert_with(|| Base {
            name: i.intern(&nm),
            file: file_sym,
            item_type: i.intern(canon_type),
            sub_type: None,
            tags,
            implicit: None,
            quality: None,
            socket_limit: None,
            spirit: spirit_by_bit.get(&b.row).copied(),
            charm_limit: None,
            hidden: false,
            extra,
        });
    }
    let bases: Vec<Base> = bases_by_name.into_values().collect();
    let base_name_set: BTreeSet<String> = bases.iter().map(|b| i.get(b.name).to_string()).collect();

    // Runes / Soul Cores (`SoulCores` + `SoulCoreStats`)
    let sc_tbl = &tables["SoulCores"];
    let scs_tbl = &tables["SoulCoreStats"];
    let sct_tbl = &tables["SoulCoreTypes"];
    let scc_tbl = &tables["SoulCoreStatCategories"];
    let scl_tbl = &tables["SoulCoreLimits"];
    let mut runes: Vec<RuneEntry> = Vec::new();
    for r in 0..scs_tbl.row_count {
        let Some(sc_row) = scs_tbl.get_key(r, "Id") else {
            continue;
        };
        if sc_row >= sc_tbl.row_count {
            continue;
        }
        let name = sc_tbl
            .get_key(sc_row, "BaseItemTypes")
            .and_then(|br| base_rows.get(br))
            .map(|b| strip_ggg_markup(&b.name))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let raw_slot = scs_tbl
            .get_key(r, "Category")
            .filter(|&c| c < scc_tbl.row_count)
            .map(|c| scc_tbl.get_str(c, "Id").to_ascii_lowercase())
            .unwrap_or_else(|| "default".into());
        let expanded_slots: Vec<String> = match raw_slot.as_str() {
            "martial weapon" => vec!["weapon".into()],
            "wand or staff" => vec!["wand".into(), "staff".into()],
            "wand, staff, or sceptre" => vec!["wand".into(), "staff".into(), "sceptre".into()],
            other => vec![other.to_string()],
        };
        let kind = sc_tbl
            .get_key(sc_row, "Type")
            .filter(|&t| t < sct_tbl.row_count)
            .map(|t| sct_tbl.get_str(t, "Id"))
            .unwrap_or_else(|| "Rune".into());
        let (limit, limit_id) = sc_tbl
            .get_key(sc_row, "Limit")
            .filter(|&l| l < scl_tbl.row_count)
            .map(|l| {
                (
                    Some(f64::from(scl_tbl.get_i32(l, "Limit"))),
                    Some(i.intern(&scl_tbl.get_str(l, "Id"))),
                )
            })
            .unwrap_or((None, None));
        let render_stat_pair = |keys: &[usize], vals: &[i32]| -> Vec<String> {
            let mut smap = BTreeMap::new();
            for (k_i, &srow) in keys.iter().enumerate() {
                if srow < stats_tbl.row_count {
                    let v = i64::from(vals.get(k_i).copied().unwrap_or(0));
                    smap.insert(stats_tbl.get_str(srow, "Id"), (v, v));
                }
            }
            csd_general.describe_stats(&smap)
        };
        let lines: Vec<Sym> = render_stat_pair(
            &scs_tbl.get_key_list(r, "Stats"),
            &scs_tbl.get_i32_list(r, "StatValue"),
        )
        .iter()
        .map(|s| i.intern(s))
        .collect();
        let bonded_lines: Vec<Sym> = render_stat_pair(
            &scs_tbl.get_key_list(r, "BondedStats"),
            &scs_tbl.get_i32_list(r, "BondedValues"),
        )
        .iter()
        .map(|s| i.intern(s))
        .collect();
        for slot in expanded_slots {
            runes.push(RuneEntry {
                name: i.intern(&name),
                slot: i.intern(&slot),
                kind: i.intern(&kind),
                level_req: f64::from(sc_tbl.get_i32(sc_row, "LevelReq")),
                local_mod: false,
                lines: lines.clone(),
                bonded_lines: bonded_lines.clone(),
                stat_order: Vec::new(),
                limit,
                limit_id,
                extra: Value::Null,
            });
        }
    }
    runes.sort_by(|a, b| (i.get(a.name), i.get(a.slot)).cmp(&(i.get(b.name), i.get(b.slot))));

    // Emotions (`LiquidEmotionOutcomes`)
    let le_tbl = &tables["LiquidEmotionOutcomes"];
    let mut emotions: Vec<Emotion> = Vec::new();
    for r in 0..le_tbl.row_count {
        let Some(br) = le_tbl.get_key(r, "BaseItemType") else {
            continue;
        };
        let Some(bit) = base_rows.get(br) else {
            continue;
        };
        let nm = strip_ggg_markup(&bit.name);
        emotions.push(Emotion {
            id: i.intern(&bit.id),
            name: i.intern(&nm),
            tier: r as f64,
            radius_jewel: le_tbl.get_bool(r, "RadiusJewel"),
            mods: Value::Null,
        });
    }
    emotions.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));

    // Uniques: from standalone versioned catalog (`pob2-uniques/1`), else name stubs from `UniqueStashLayout -> Words`
    let uniques_slice: &[UniqueOverlayEntry] = loaded_uniques
        .map(|lu| lu.catalog.uniques.as_slice())
        .unwrap_or(&[]);
    let mut uniques: Vec<Unique> = Vec::new();
    if !uniques_slice.is_empty() {
        let catalog_file = i.intern("catalog");
        for (ord, u) in uniques_slice.iter().enumerate() {
            uniques.push(Unique {
                name: i.intern(&u.name),
                base: i.intern(&u.base),
                base_resolved: base_name_set.contains(&u.base),
                file: catalog_file,
                ordinal: ord as u32,
                variants: u.variants.iter().map(|s| i.intern(s)).collect(),
                meta: u
                    .meta
                    .iter()
                    .map(|(k, v)| (i.intern(k), i.intern(v)))
                    .collect(),
                implicits: u.implicits,
                lines: u.lines.iter().map(|s| i.intern(s)).collect(),
            });
        }
    } else {
        let usl_tbl = &tables["UniqueStashLayout"];
        let words_tbl = &tables["Words"];
        let stub_file = i.intern("ggpk-stub");
        let empty_base = i.intern("");
        let mut seen_u = BTreeSet::new();
        for r in 0..usl_tbl.row_count {
            if let Some(wr) = usl_tbl.get_key(r, "WordsKey") {
                if wr < words_tbl.row_count {
                    let nm = strip_ggg_markup(&words_tbl.get_str(wr, "Text"));
                    if !nm.is_empty() && !nm.starts_with("[DNT") && seen_u.insert(nm.clone()) {
                        uniques.push(Unique {
                            name: i.intern(&nm),
                            base: empty_base,
                            base_resolved: false,
                            file: stub_file,
                            ordinal: r as u32,
                            variants: Vec::new(),
                            meta: Vec::new(),
                            implicits: 0,
                            lines: Vec::new(),
                        });
                    }
                }
            }
        }
    }
    uniques.sort_by(|a, b| {
        (i.get(a.name), i.get(a.file), a.ordinal).cmp(&(i.get(b.name), i.get(b.file), b.ordinal))
    });

    let items_section = ItemsSection {
        bases,
        uniques,
        affixes: Vec::new(),
        runes,
        emotions,
    };

    // -------------------------------------------------------------------------
    // 3. SkillsSection + SkillDetailsSection
    //    (`SkillGems`, `GemEffects`, `GemTags`, `SupportGems`, `SupportGemFamily`,
    //     `GrantedEffects`, `GrantedEffectsPerLevel`, `GrantedEffectStatSets`,
    //     `GrantedEffectStatSetsPerLevel`, `GrantedEffectQualityStats`,
    //     `ItemExperiencePerLevel`, `ActiveSkills`, `ActiveSkillType`, `CostTypes`)
    // -------------------------------------------------------------------------
    let sgf_tbl = &tables["SupportGemFamily"];
    let sup_tbl = &tables["SupportGems"];
    let sg_tbl = &tables["SkillGems"];
    let ge_tbl = &tables["GrantedEffects"];
    let as_tbl = &tables["ActiveSkills"];
    let ast_tbl = &tables["ActiveSkillType"];
    let ct_tbl = &tables["CostTypes"];
    let gess_tbl = &tables["GrantedEffectStatSets"];
    let gesspl_tbl = &tables["GrantedEffectStatSetsPerLevel"];
    let geqs_tbl = &tables["GrantedEffectQualityStats"];
    let gemeff_tbl = &tables["GemEffects"];
    let gemtag_tbl = &tables["GemTags"];
    let iepl_tbl = &tables["ItemExperiencePerLevel"];

    // CostTypes (1-based index & constants.costs array matching `costs.lua`)
    let mut cost_resources: Vec<String> = Vec::with_capacity(ct_tbl.row_count);
    let mut costs_json_arr: Vec<J> = Vec::with_capacity(ct_tbl.row_count + 1);
    for r in 0..ct_tbl.row_count {
        let res = ct_tbl.get_str(r, "Resource");
        let stat_id = ct_tbl
            .get_key(r, "Stat")
            .filter(|&sr| sr < stats_tbl.row_count)
            .map(|sr| stats_tbl.get_str(sr, "Id"))
            .unwrap_or_default();
        let mut rstr = ct_tbl.get_str(r, "ResourceString");
        if res.starts_with("Ward") {
            rstr = rstr.replace("Ward", "Runic Ward");
        }
        let div = ct_tbl.get_i32(r, "Divisor");
        cost_resources.push(res.clone());
        costs_json_arr.push(json!({
            "Resource": res,
            "Stat": stat_id,
            "ResourceString": rstr,
            "Divisor": div,
        }));
    }
    costs_json_arr.push(json!({
        "Resource": "Soul",
        "Stat": " ",
        "ResourceString": "{0} Souls Per Use",
        "Divisor": 1,
    }));

    // ActiveSkillType id lookup (1-based `SkillType` index matching `skills.lua:1-4`)
    let ast_id_by_row: Vec<String> = (0..ast_tbl.row_count)
        .map(|r| ast_tbl.get_str(r, "Id"))
        .collect();
    let triggered_ast_row: Option<usize> = ast_id_by_row.iter().position(|s| s == "Triggered");

    // ItemExperiencePerLevel: (ItemExperienceType row) -> Vec<(Level, PlayerLevel)>
    let mut exp_req_by_type: HashMap<usize, BTreeMap<i32, i32>> = HashMap::new();
    for r in 0..iepl_tbl.row_count {
        if let Some(et) = iepl_tbl.get_key(r, "ItemExperienceType") {
            let lvl = iepl_tbl.get_i32(r, "Level");
            let plvl = iepl_tbl.get_i32(r, "PlayerLevel");
            exp_req_by_type.entry(et).or_default().insert(lvl, plvl);
        }
    }

    // SupportGems: SkillGem row -> (families, is_lineage)
    let mut fam_by_sg_row: HashMap<usize, (Vec<String>, bool)> = HashMap::new();
    for r in 0..sup_tbl.row_count {
        if let Some(sg_row) = sup_tbl.get_key(r, "SkillGem") {
            let fams: Vec<String> = sup_tbl
                .get_key_list(r, "Family")
                .into_iter()
                .filter(|&fr| fr < sgf_tbl.row_count)
                .map(|fr| sgf_tbl.get_str(fr, "Id"))
                .collect();
            let lineage = sup_tbl.get_bool(r, "Lineage");
            fam_by_sg_row.insert(sg_row, (fams, lineage));
        }
    }

    // GrantedEffectQualityStats: GrantedEffect row -> (qualityStats, altQualityStats)
    let mut qual_by_ge: HashMap<usize, (Vec<J>, Vec<J>)> = HashMap::new();
    for r in 0..geqs_tbl.row_count {
        let Some(ge_r) = geqs_tbl.get_key(r, "GrantedEffect") else {
            continue;
        };
        let gs = geqs_tbl.get_key_list(r, "GrantedStats");
        let gv = geqs_tbl.get_i32_list(r, "StatValues");
        let mut q_arr = Vec::new();
        for (idx, &srow) in gs.iter().enumerate() {
            if srow < stats_tbl.row_count {
                let sid = stats_tbl.get_str(srow, "Id");
                let val = f64::from(gv.get(idx).copied().unwrap_or(0)) / 1000.0;
                q_arr.push(json!([sid, val]));
            }
        }
        let als = geqs_tbl.get_key_list(r, "AltStats");
        let alv = geqs_tbl.get_i32_list(r, "AltStatValues");
        let mut aq_arr = Vec::new();
        for (idx, &srow) in als.iter().enumerate() {
            if srow < stats_tbl.row_count {
                let sid = stats_tbl.get_str(srow, "Id");
                let val = f64::from(alv.get(idx).copied().unwrap_or(0)) / 1000.0;
                aq_arr.push(json!([sid, val]));
            }
        }
        qual_by_ge.insert(ge_r, (q_arr, aq_arr));
    }

    // GrantedEffectStatSetsPerLevel grouped by GrantedEffectStatSets row
    let mut gesspl_by_set: HashMap<usize, Vec<usize>> = HashMap::new();
    for r in 0..gesspl_tbl.row_count {
        if let Some(ss_r) = gesspl_tbl.get_key(r, "GrantedEffectStatSets") {
            gesspl_by_set.entry(ss_r).or_default().push(r);
        }
    }

    // GrantedEffectsPerLevel grouped by GrantedEffect row
    let mut gepl_by_ge: HashMap<usize, Vec<&crate::datc64::GrantedEffectPerLevelRow>> =
        HashMap::new();
    for row in &gepl_rows {
        if let Some(ge_r) = row.granted_effect {
            gepl_by_ge.entry(ge_r).or_default().push(row);
        }
    }

    // Link SkillGems -> GemEffects -> GrantedEffects (`gems` + per-GE gem metadata)
    struct GemLinkMeta {
        exp_type: Option<usize>,
        display_name: String,
        families: Vec<String>,
        is_lineage: bool,
    }
    let mut sg_info_by_ge: HashMap<usize, GemLinkMeta> = HashMap::new();
    let mut gems: Vec<Gem> = Vec::new();
    for g in &gem_rows {
        let Some(br) = g.base_item_type else {
            continue;
        };
        let Some(bit) = base_rows.get(br) else {
            continue;
        };
        let raw_nm = strip_ggg_markup(&bit.name);
        if bit.id.is_empty()
            || raw_nm.is_empty()
            || raw_nm.starts_with("[DNT")
            || raw_nm.starts_with("[UNUSED")
        {
            continue;
        }
        let (fams_str, is_lineage) = fam_by_sg_row
            .get(&g.row)
            .cloned()
            .unwrap_or_else(|| (Vec::new(), false));
        let fams: Vec<Sym> = fams_str.iter().map(|s| i.intern(s)).collect();
        let exp_type = sg_tbl.get_key(g.row, "GemLevelProgression");
        let gem_eff_rows = sg_tbl.get_key_list(g.row, "GemEffects");
        let primary_geff = gem_eff_rows
            .first()
            .copied()
            .filter(|&r| r < gemeff_tbl.row_count);

        let (variant_id_str, primary_ge_id, add_ge_ids, gem_tags, disp_order, display_nm, base_type_nm) =
            if let Some(eff_r) = primary_geff {
                let eff_id = gemeff_tbl.get_str(eff_r, "Id");
                let eff_name = strip_ggg_markup(&gemeff_tbl.get_str(eff_r, "Name"));
                let ge_row_opt = gemeff_tbl.get_key(eff_r, "GrantedEffect");
                let ge_id = ge_row_opt
                    .and_then(|gr| ge_rows.get(gr))
                    .map(|gr| gr.id.clone())
                    .unwrap_or_else(|| bit.id.clone());
                let add_ids: Vec<String> = gemeff_tbl
                    .get_key_list(eff_r, "AdditionalGrantedEffects")
                    .into_iter()
                    .filter_map(|gr| ge_rows.get(gr))
                    .map(|gr| gr.id.clone())
                    .collect();
                let mut tags_vec: Vec<String> = gemeff_tbl
                    .get_key_list(eff_r, "Tags")
                    .into_iter()
                    .filter(|&tr| tr < gemtag_tbl.row_count)
                    .map(|tr| gemtag_tbl.get_str(tr, "Id").to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                if g.is_support && !tags_vec.iter().any(|t| t == "support") {
                    tags_vec.push("support".into());
                }
                let order = gemeff_tbl.get_i32_list(eff_r, "GrantedEffectDisplayOrder");
                let active_display = ge_row_opt
                    .and_then(|gr| ge_tbl.get_key(gr, "ActiveSkill"))
                    .filter(|&ar| ar < as_tbl.row_count)
                    .map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "DisplayName")))
                    .filter(|s| !s.is_empty());
                let nm_clean = if g.is_support && bit.id != "Metadata/Items/Gems/SupportGemBarrage"
                {
                    raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string()
                } else if let Some(ad) = active_display
                    .as_ref()
                    .filter(|s| s.starts_with("Spectre:") || s.starts_with("Companion:"))
                {
                    ad.clone()
                } else if !eff_name.is_empty() {
                    eff_name
                } else if let Some(ad) = &active_display {
                    ad.clone()
                } else {
                    raw_nm.clone()
                };
                if let Some(gr) = ge_row_opt {
                    sg_info_by_ge.entry(gr).or_insert_with(|| GemLinkMeta {
                        exp_type,
                        display_name: nm_clean.clone(),
                        families: fams_str.clone(),
                        is_lineage,
                    });
                }
                for agr in gemeff_tbl.get_key_list(eff_r, "AdditionalGrantedEffects") {
                    sg_info_by_ge.entry(agr).or_insert_with(|| GemLinkMeta {
                        exp_type,
                        display_name: nm_clean.clone(),
                        families: fams_str.clone(),
                        is_lineage,
                    });
                }
                (
                    if eff_id.is_empty() { bit.id.clone() } else { eff_id },
                    ge_id,
                    add_ids,
                    tags_vec,
                    order,
                    nm_clean,
                    raw_nm.clone(),
                )
            } else {
                let nm_clean = if g.is_support && bit.id != "Metadata/Items/Gems/SupportGemBarrage"
                {
                    raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string()
                } else {
                    raw_nm.clone()
                };
                let tags_vec = if g.is_support {
                    vec!["support".into()]
                } else {
                    Vec::new()
                };
                (
                    bit.id.clone(),
                    bit.id.clone(),
                    Vec::new(),
                    tags_vec,
                    Vec::new(),
                    nm_clean,
                    raw_nm.clone(),
                )
            };

        let final_display_nm = semantics
            .and_then(|sem| sem.skill_overlays.get(&primary_ge_id))
            .and_then(|ov| ov.name_override.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(display_nm);
        let extra = if disp_order.is_empty() {
            Value::Null
        } else {
            Value::from_json(&json!({ "grantedEffectDisplayOrder": disp_order }), &mut i)
        };
        let id_sym = i.intern(&bit.id);
        let name_sym = i.intern(&final_display_nm);
        let base_type_sym = i.intern(&base_type_nm);
        let variant_sym = i.intern(&variant_id_str);
        let ge_sym = i.intern(&primary_ge_id);
        gems.push(Gem {
            id: id_sym,
            name: name_sym,
            base_type_name: Some(base_type_sym),
            game_id: id_sym,
            variant_id: variant_sym,
            granted_effect_id: ge_sym,
            additional_granted_effects: add_ge_ids.iter().map(|s| i.intern(s)).collect(),
            additional_stat_sets: Vec::new(),
            support: g.is_support,
            tags: gem_tags.iter().map(|s| i.intern(s)).collect(),
            gem_type: None,
            tag_string: None,
            gem_family: fams,
            req_str: f64::from(g.str_req),
            req_dex: f64::from(g.dex_req),
            req_int: f64::from(g.int_req),
            tier: f64::from(g.tier),
            natural_max_level: 20.0,
            extra,
        });
    }
    gems.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    gems.dedup_by(|a, b| a.id == b.id);

    // EffectivenessCostConstants lookup (`skills.lua:627`: FloatStatsValues / InterpolationBases.Value)
    let ecc_tbl = &tables["EffectivenessCostConstants"];
    let ecc_vals: Vec<f64> = (0..ecc_tbl.row_count)
        .map(|r| f64::from(ecc_tbl.get_f32(r, "Value")))
        .collect();

    // Helper: assemble one StatSet JSON from `GrantedEffectStatSets` + `GrantedEffectStatSetsPerLevel`
    let build_stat_set_json = |ss_row: usize, fallback_label: &str| -> J {
        let base_eff = f64::from(gess_tbl.get_f32(ss_row, "BaseEffectiveness"));
        let inc_eff = f64::from(gess_tbl.get_f32(ss_row, "IncrementalEffectiveness"));
        let dmg_inc_eff = f64::from(gess_tbl.get_f32(ss_row, "DamageIncrementalEffectiveness"));
        let const_keys = gess_tbl.get_key_list(ss_row, "ConstantStats");
        let const_vals = gess_tbl.get_i32_list(ss_row, "ConstantStatsValues");
        let mut constant_stats: Vec<J> = Vec::new();
        for (idx, &sr) in const_keys.iter().enumerate() {
            if sr < stats_tbl.row_count {
                let sid = stats_tbl.get_str(sr, "Id");
                let v = const_vals.get(idx).copied().unwrap_or(0);
                constant_stats.push(json!([sid, v]));
            }
        }
        let mut stat_order: Vec<String> = Vec::new();
        let mut stat_pos: HashMap<String, usize> = HashMap::new();
        let mut levels_map = Map::new();
        let mut spl_rows = gesspl_by_set.get(&ss_row).cloned().unwrap_or_default();
        spl_rows.sort_by_key(|&r| gesspl_tbl.get_i32(r, "GemLevel"));
        let resolve_interp = spl_rows.len() > 5;
        for &r in &spl_rows {
            let glvl = gesspl_tbl.get_i32(r, "GemLevel");
            if glvl <= 0 {
                continue;
            }
            let fstats = gesspl_tbl.get_key_list(r, "FloatStats");
            let bres = gesspl_tbl.get_i32_list(r, "BaseResolvedValues");
            let fvals = gesspl_tbl.get_f32_list(r, "FloatStatsValues");
            let ibases = gesspl_tbl.get_key_list(r, "InterpolationBases");
            let astats = gesspl_tbl.get_key_list(r, "AdditionalStats");
            let avals = gesspl_tbl.get_i32_list(r, "AdditionalStatsValues");
            let interps = gesspl_tbl.get_i32_list(r, "StatInterpolations");
            let actor_lvl = f64::from(gesspl_tbl.get_f32(r, "ActorLevel"));
            let crit = gesspl_tbl.get_i32(r, "AttackCritChance");
            let base_mult = gesspl_tbl.get_i32(r, "BaseMultiplier");

            let mut lobj = Map::new();
            let mut interp_out: Vec<u32> = Vec::new();
            for (idx, &sr) in fstats.iter().enumerate() {
                if sr >= stats_tbl.row_count {
                    continue;
                }
                let sid = stats_tbl.get_str(sr, "Id");
                let pos = *stat_pos.entry(sid.clone()).or_insert_with(|| {
                    stat_order.push(sid);
                    stat_order.len()
                });
                let val = if resolve_interp {
                    f64::from(bres.get(idx).copied().unwrap_or(0))
                } else {
                    let denom = ibases
                        .get(idx)
                        .and_then(|&er| ecc_vals.get(er))
                        .copied()
                        .unwrap_or(1.0)
                        .max(0.00001);
                    f64::from(fvals.get(idx).copied().unwrap_or(0.0)) / denom
                };
                lobj.insert(pos.to_string(), json!(val));
                let ip = if resolve_interp {
                    1u32
                } else {
                    interps.get(idx).copied().unwrap_or(1).max(0) as u32
                };
                interp_out.push(ip);
            }
            for (idx, &sr) in astats.iter().enumerate() {
                if sr >= stats_tbl.row_count {
                    continue;
                }
                let sid = stats_tbl.get_str(sr, "Id");
                let pos = *stat_pos.entry(sid.clone()).or_insert_with(|| {
                    stat_order.push(sid);
                    stat_order.len()
                });
                let val = f64::from(avals.get(idx).copied().unwrap_or(0));
                lobj.insert(pos.to_string(), json!(val));
                interp_out.push(1);
            }
            lobj.insert("statInterpolation".into(), json!(interp_out));
            if actor_lvl > 0.0 {
                lobj.insert("actorLevel".into(), json!(actor_lvl));
            }
            if crit != 0 {
                lobj.insert("critChance".into(), json!(f64::from(crit) / 100.0));
            }
            if base_mult != 0 {
                lobj.insert(
                    "baseMultiplier".into(),
                    json!(f64::from(base_mult) / 10000.0 + 1.0),
                );
            }
            levels_map.insert(glvl.to_string(), J::Object(lobj));
        }
        // Append ImplicitStats (boolean/flag stats) to stat_order
        for sr in gess_tbl.get_key_list(ss_row, "ImplicitStats") {
            if sr < stats_tbl.row_count {
                let sid = stats_tbl.get_str(sr, "Id");
                stat_pos.entry(sid.clone()).or_insert_with(|| {
                    stat_order.push(sid);
                    stat_order.len()
                });
            }
        }
        json!({
            "label": fallback_label,
            "baseEffectiveness": base_eff,
            "incrementalEffectiveness": inc_eff,
            "damageIncrementalEffectiveness": dmg_inc_eff,
            "constantStats": constant_stats,
            "stats": stat_order,
            "levels": levels_map,
        })
    };

    let skill_allow: Option<BTreeSet<&str>> = semantics
        .filter(|sem| !sem.skill_allowlist.is_empty())
        .map(|sem| sem.skill_allowlist.iter().map(String::as_str).collect());
    let mut skills_with_details: Vec<(Skill, Value)> = Vec::with_capacity(ge_rows.len());
    for ge in &ge_rows {
        if ge.id.is_empty() {
            continue;
        }
        if let Some(allow) = &skill_allow {
            if !allow.contains(ge.id.as_str()) && !sg_info_by_ge.contains_key(&ge.row) {
                continue;
            }
        }
        let id_sym = i.intern(&ge.id);
        let active_row = ge_tbl
            .get_key(ge.row, "ActiveSkill")
            .filter(|&ar| ar < as_tbl.row_count);
        let active_name = active_row
            .map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "DisplayName")))
            .filter(|s| !s.is_empty());
        let sg_meta = sg_info_by_ge.get(&ge.row);
        let display_name = active_name
            .clone()
            .or_else(|| sg_meta.map(|m| m.display_name.clone()))
            .unwrap_or_else(|| ge.id.clone());
        let name_sym = i.intern(&display_name);

        let cost_type_rows = ge_tbl.get_key_list(ge.row, "CostType");
        let exp_req_map = sg_meta
            .and_then(|m| m.exp_type)
            .and_then(|et| exp_req_by_type.get(&et));

        let mut primary_spl_by_lvl: HashMap<i32, usize> = HashMap::new();
        if let Some(ss_r) = ge.stat_set.filter(|&r| r < gess_tbl.row_count) {
            if let Some(spls) = gesspl_by_set.get(&ss_r) {
                for &sr in spls {
                    primary_spl_by_lvl.insert(gesspl_tbl.get_i32(sr, "GemLevel"), sr);
                }
            }
        }

        let mut levels_obj = Map::new();
        let mut level_count = 0u32;
        if let Some(rows) = gepl_by_ge.get(&ge.row) {
            let mut sorted_rows = rows.clone();
            sorted_rows.sort_by_key(|r| r.level);
            let mut prev_lvl_req = 0i32;
            for (idx, row) in sorted_rows.iter().enumerate() {
                let lvl_key = if row.level > 0 { row.level } else { (idx + 1) as i32 };
                level_count += 1;
                let mut lo = Map::new();
                let req = exp_req_map
                    .and_then(|m| m.get(&lvl_key).copied())
                    .unwrap_or(0)
                    .max(prev_lvl_req);
                prev_lvl_req = req;
                lo.insert("levelRequirement".into(), json!(req));
                let mut cost_obj = Map::new();
                for (ci, &ct_row) in cost_type_rows.iter().enumerate() {
                    if let Some(res_name) = cost_resources.get(ct_row) {
                        if let Some(&amt) = row.cost_amounts.get(ci) {
                            if amt != 0 {
                                cost_obj.insert(res_name.clone(), json!(amt));
                            }
                        }
                    }
                }
                if row.vaal_souls != 0 {
                    cost_obj.insert("Soul".into(), json!(row.vaal_souls));
                }
                if !cost_obj.is_empty() {
                    lo.insert("cost".into(), J::Object(cost_obj));
                }
                if row.spirit_reservation != 0 {
                    lo.insert("spiritReservationFlat".into(), json!(row.spirit_reservation));
                }
                if row.reservation_multiplier != 0 && row.reservation_multiplier != 100 {
                    lo.insert(
                        "reservationMultiplier".into(),
                        json!(row.reservation_multiplier - 100),
                    );
                }
                if row.cost_multiplier != 0 && row.cost_multiplier != 100 {
                    lo.insert("manaMultiplier".into(), json!(row.cost_multiplier - 100));
                }
                if row.cooldown != 0 {
                    lo.insert("cooldown".into(), json!(f64::from(row.cooldown) / 1000.0));
                }
                if row.stored_uses != 0 {
                    lo.insert("storedUses".into(), json!(row.stored_uses));
                }
                if row.attack_speed_multiplier != 0 {
                    lo.insert(
                        "attackSpeedMultiplier".into(),
                        json!(row.attack_speed_multiplier),
                    );
                }
                if row.attack_time != 0 {
                    lo.insert("attackTime".into(), json!(row.attack_time));
                }
                if row.pvp_damage_multiplier != 0 {
                    lo.insert(
                        "PvPDamageMultiplier".into(),
                        json!(row.pvp_damage_multiplier),
                    );
                }
                if let Some(&sr) = primary_spl_by_lvl.get(&lvl_key) {
                    let crit = gesspl_tbl.get_i32(sr, "AttackCritChance");
                    if crit != 0 {
                        lo.insert("critChance".into(), json!(f64::from(crit) / 100.0));
                    }
                    let bm = gesspl_tbl.get_i32(sr, "BaseMultiplier");
                    if bm != 0 {
                        lo.insert("baseMultiplier".into(), json!(f64::from(bm) / 10000.0 + 1.0));
                    }
                }
                levels_obj.insert(lvl_key.to_string(), J::Object(lo));
            }
        }

        let mut detail_map = Map::new();
        detail_map.insert("name".into(), json!(display_name));
        if ge.is_support {
            detail_map.insert("support".into(), json!(true));
            let req_types: Vec<u32> = ge_tbl
                .get_key_list(ge.row, "SupportTypes")
                .into_iter()
                .map(|r| (r + 1) as u32)
                .collect();
            let add_rows = ge_tbl.get_key_list(ge.row, "AddTypes");
            let is_trigger = triggered_ast_row.is_some_and(|tr| add_rows.contains(&tr));
            let add_types: Vec<u32> = add_rows.into_iter().map(|r| (r + 1) as u32).collect();
            let exc_types: Vec<u32> = ge_tbl
                .get_key_list(ge.row, "ExcludeTypes")
                .into_iter()
                .map(|r| (r + 1) as u32)
                .collect();
            detail_map.insert("requireSkillTypes".into(), json!(req_types));
            detail_map.insert("addSkillTypes".into(), json!(add_types));
            detail_map.insert("excludeSkillTypes".into(), json!(exc_types));
            if is_trigger {
                detail_map.insert("isTrigger".into(), json!(true));
            }
            if ge_tbl.get_bool(ge.row, "SupportGemsOnly") {
                detail_map.insert("supportGemsOnly".into(), json!(true));
            }
            if ge_tbl.get_bool(ge.row, "IgnoreMinionTypes") {
                detail_map.insert("ignoreMinionTypes".into(), json!(true));
            }
            if let Some(m) = sg_meta {
                if !m.families.is_empty() {
                    detail_map.insert("gemFamily".into(), json!(m.families));
                }
                if m.is_lineage {
                    detail_map.insert("isLineage".into(), json!(true));
                }
            }
        } else {
            detail_map.insert("castTime".into(), json!(f64::from(ge.cast_time) / 1000.0));
            if ge_tbl.get_bool(ge.row, "CannotBeSupported") {
                detail_map.insert("cannotBeSupported".into(), json!(true));
            }
            if let Some(ar) = active_row {
                let mut st_obj = Map::new();
                for tr in as_tbl.get_key_list(ar, "SkillTypes") {
                    st_obj.insert(((tr + 1) as u32).to_string(), json!(true));
                }
                detail_map.insert("skillTypes".into(), J::Object(st_obj));
                let m_rows = as_tbl.get_key_list(ar, "MinionSkillTypes");
                if !m_rows.is_empty() {
                    let mut mt_obj = Map::new();
                    for tr in m_rows {
                        mt_obj.insert(((tr + 1) as u32).to_string(), json!(true));
                    }
                    detail_map.insert("minionSkillTypes".into(), J::Object(mt_obj));
                }
                let totem = as_tbl.get_i32(ar, "SkillTotem");
                if (0..25).contains(&totem) {
                    detail_map.insert("skillTotemId".into(), json!(totem));
                }
                let as_id = as_tbl.get_str(ar, "Id").to_ascii_lowercase();
                if as_id.contains("spectre") || as_id.contains("tame_beast") {
                    detail_map.insert("minionList".into(), json!([]));
                }
            }
        }
        if let Some((q, aq)) = qual_by_ge.get(&ge.row) {
            if !q.is_empty() {
                detail_map.insert("qualityStats".into(), J::Array(q.clone()));
            }
            if !aq.is_empty() {
                detail_map.insert("altQualityStats".into(), J::Array(aq.clone()));
            }
        }
        detail_map.insert("levels".into(), J::Object(levels_obj));

        let mut stat_sets_arr: Vec<J> = Vec::new();
        if let Some(ss_r) = ge.stat_set.filter(|&r| r < gess_tbl.row_count) {
            stat_sets_arr.push(build_stat_set_json(ss_r, &display_name));
        }
        for add_ss_r in ge_tbl.get_key_list(ge.row, "AdditionalStatSets") {
            if add_ss_r < gess_tbl.row_count {
                stat_sets_arr.push(build_stat_set_json(add_ss_r, &display_name));
            }
        }
        let stat_set_count = stat_sets_arr.len() as u32;
        if !stat_sets_arr.is_empty() {
            detail_map.insert("statSets".into(), J::Array(stat_sets_arr));
        }

        let skill_types_ids: Vec<u32> = active_row
            .map(|ar| {
                as_tbl
                    .get_key_list(ar, "SkillTypes")
                    .into_iter()
                    .map(|tr| (tr + 1) as u32)
                    .collect()
            })
            .unwrap_or_default();

        let mut sk_hooks: Vec<Sym> = Vec::new();
        let mut sk_minion_list: Vec<Sym> = Vec::new();
        let mut sk_name_sym = name_sym;
        if let Some(sem) = semantics {
            if let Some(ov) = sem.skill_overlays.get(&ge.id) {
                let h = apply_skill_overlay(&mut detail_map, ov);
                sk_hooks = h.iter().map(|s| i.intern(s)).collect();
                if let Some(ml) = &ov.minion_list {
                    sk_minion_list = ml.iter().map(|s| i.intern(s)).collect();
                }
                if let Some(nm) = &ov.name_override {
                    sk_name_sym = i.intern(nm);
                }
            }
        }

        let detail = Value::from_json(&J::Object(detail_map), &mut i);
        let sk = Skill {
            id: id_sym,
            name: sk_name_sym,
            file: None,
            support: ge.is_support,
            hidden: sg_meta.is_none(),
            color: None,
            cast_time: (!ge.is_support).then(|| f64::from(ge.cast_time) / 1000.0),
            skill_types: skill_types_ids,
            minion_list: sk_minion_list,
            hooks: sk_hooks,
            level_count,
            stat_set_count,
        };
        skills_with_details.push((sk, detail));
    }
    if let Some(sem) = semantics {
        let existing_sk: BTreeSet<String> = skills_with_details
            .iter()
            .map(|(sk, _)| i.get(sk.id).to_string())
            .collect();
        for (syn_id, syn_detail) in &sem.synthetic_skills {
            if existing_sk.contains(syn_id) {
                continue;
            }
            let id_sym = i.intern(syn_id);
            let nm = syn_detail
                .get("name")
                .and_then(J::as_str)
                .unwrap_or(syn_id.as_str());
            let name_sym = i.intern(nm);
            let hooks: Vec<Sym> = sem
                .skill_overlays
                .get(syn_id)
                .map(|ov| ov.hooks.iter().map(|s| i.intern(s)).collect())
                .unwrap_or_default();
            let minion_list: Vec<Sym> = sem
                .skill_overlays
                .get(syn_id)
                .and_then(|ov| ov.minion_list.as_ref())
                .map(|ml| ml.iter().map(|s| i.intern(s)).collect())
                .unwrap_or_default();
            let lvl_count = syn_detail
                .get("levels")
                .and_then(J::as_object)
                .map(Map::len)
                .unwrap_or(0) as u32;
            let ss_count = syn_detail
                .get("statSets")
                .and_then(J::as_array)
                .map(Vec::len)
                .unwrap_or(0) as u32;
            let detail = Value::from_json(syn_detail, &mut i);
            let sk = Skill {
                id: id_sym,
                name: name_sym,
                file: None,
                support: syn_detail.get("support").and_then(J::as_bool).unwrap_or(false),
                hidden: syn_detail.get("hidden").and_then(J::as_bool).unwrap_or(false),
                color: None,
                cast_time: syn_detail.get("castTime").and_then(J::as_f64),
                skill_types: Vec::new(),
                minion_list,
                hooks,
                level_count: lvl_count,
                stat_set_count: ss_count,
            };
            skills_with_details.push((sk, detail));
        }
    }
    skills_with_details.sort_by(|a, b| i.get(a.0.id).cmp(i.get(b.0.id)));
    skills_with_details.dedup_by(|a, b| a.0.id == b.0.id);
    let (skills, details): (Vec<Skill>, Vec<Value>) = skills_with_details.into_iter().unzip();

    let skills_globals = build_skills_globals(ast_tbl, &mut i);
    let skills_section = SkillsSection {
        gems,
        skills,
        globals: skills_globals,
    };
    let stat_map = match semantics {
        Some(sem) if !sem.skill_stat_map.is_empty() => {
            let m: Map<String, J> = sem
                .skill_stat_map
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            Value::from_json(&J::Object(m), &mut i)
        }
        _ => Value::Null,
    };
    let skill_details = SkillDetailsSection { details, stat_map };

    // -------------------------------------------------------------------------
    // 4. MonstersSection (`MonsterVarieties` + `MonsterTypes` + `MonsterResistances`)
    // -------------------------------------------------------------------------
    let mv_tbl = &tables["MonsterVarieties"];
    let mt_tbl = &tables["MonsterTypes"];
    let mr_tbl = &tables["MonsterResistances"];
    let allow_set: Option<BTreeSet<&str>> = semantics
        .filter(|sem| !sem.spectre_allowlist.is_empty())
        .map(|sem| sem.spectre_allowlist.iter().map(String::as_str).collect());
    let mut spectres: Vec<Monster> = Vec::new();
    for r in 0..mv_tbl.row_count {
        let mid = mv_tbl.get_str(r, "Id");
        let name = strip_ggg_markup(&mv_tbl.get_str(r, "Name"));
        if mid.is_empty() || name.is_empty() || mv_tbl.get_bool(r, "NotSpectre") {
            continue;
        }
        if let Some(allow) = &allow_set {
            if !allow.contains(mid.as_str()) {
                continue;
            }
        }
        let base_skills: Vec<String> = mv_tbl
            .get_key_list(r, "GrantedEffects")
            .into_iter()
            .filter_map(|ger| ge_rows.get(ger))
            .map(|ge| ge.id.clone())
            .collect();
        let exp_mult = mv_tbl.get_i32(r, "ExperienceMultiplier");
        let (spectre_res, companion_res) = if exp_mult > 0 {
            let ef = f64::from(exp_mult) / 100.0;
            (
                Some((ef.powf(0.75) * 50.0).floor()),
                Some(((ef.sqrt() * 100.0).floor() / 100.0) * 30.0),
            )
        } else {
            (None, None)
        };
        let mut stats_obj = Map::new();
        stats_obj.insert(
            "attackTime".into(),
            json!(f64::from(mv_tbl.get_i32(r, "AttackDuration")) / 1000.0),
        );
        stats_obj.insert(
            "attackRange".into(),
            json!(mv_tbl.get_i32(r, "MaximumAttackRange")),
        );
        let crit_pct = (f64::from(mv_tbl.get_f32(r, "AttackCrit")) * 10000.0).round() / 100.0;
        stats_obj.insert("critChance".into(), json!(crit_pct));
        stats_obj.insert(
            "baseMovementSpeed".into(),
            json!(mv_tbl.get_i32(r, "MovementSpeed")),
        );
        if let Some(mt_r) = mv_tbl.get_key(r, "Type").filter(|&tr| tr < mt_tbl.row_count) {
            if mt_tbl.get_bool(mt_r, "BaseDamageIgnoresAttackSpeed") {
                stats_obj.insert("baseDamageIgnoresAttackSpeed".into(), json!(true));
            }
            let es = mt_tbl.get_i32(mt_r, "EnergyShield");
            if es != 0 {
                stats_obj.insert("energyShield".into(), json!(f64::from(es) / 100.0));
            }
            let arm = mt_tbl.get_i32(mt_r, "Armour");
            if arm != 0 {
                stats_obj.insert("armour".into(), json!(f64::from(arm) / 100.0));
            }
            let eva = mt_tbl.get_i32(mt_r, "Evasion");
            if eva != 0 {
                stats_obj.insert("evasion".into(), json!(f64::from(eva) / 100.0));
            }
            stats_obj.insert(
                "damageSpread".into(),
                json!(f64::from(mt_tbl.get_i32(mt_r, "DamageSpread")) / 100.0),
            );
            if let Some(&mr_r) = mt_tbl
                .get_key_list(mt_r, "Resistances")
                .first()
                .filter(|&&rr| rr < mr_tbl.row_count)
            {
                let first_i = |col: &str| mr_tbl.get_i32_list(mr_r, col).first().copied().unwrap_or(0);
                stats_obj.insert("fireResist".into(), json!(first_i("NormalFire")));
                stats_obj.insert("coldResist".into(), json!(first_i("NormalCold")));
                stats_obj.insert("lightningResist".into(), json!(first_i("NormalLightning")));
                stats_obj.insert("chaosResist".into(), json!(first_i("NormalChaos")));
                stats_obj.insert("companionFireResist".into(), json!(first_i("RareFire")));
                stats_obj.insert("companionColdResist".into(), json!(first_i("RareCold")));
                stats_obj.insert(
                    "companionLightningResist".into(),
                    json!(first_i("RareLightning")),
                );
                stats_obj.insert("companionChaosResist".into(), json!(first_i("RareChaos")));
            }
        }
        let mut monster_category = None;
        let mut monster_tags: Vec<Sym> = Vec::new();
        let mut final_skills = base_skills;
        if let Some(ov) = semantics.and_then(|sem| sem.spectre_overlays.get(&mid)) {
            monster_category = ov.monster_category.as_deref().map(|s| i.intern(s));
            monster_tags = ov.monster_tags.iter().map(|s| i.intern(s)).collect();
            final_skills = merge_spectre_skills(final_skills, &ov.extra_skills);
            if let Some(w1) = &ov.weapon_type1 {
                stats_obj.insert("weaponType1".into(), json!(w1));
            }
            if let Some(w2) = &ov.weapon_type2 {
                stats_obj.insert("weaponType2".into(), json!(w2));
            }
            if let Some(df) = ov.damage_fixup {
                stats_obj.insert("damageFixup".into(), json!(df));
            }
            if !ov.mod_list.is_empty() {
                stats_obj.insert("modList".into(), J::Array(ov.mod_list.clone()));
            }
        }
        let skill_list: Vec<Sym> = final_skills.iter().map(|s| i.intern(s)).collect();
        spectres.push(Monster {
            id: i.intern(&mid),
            kind: MonsterKind::Spectre,
            name: i.intern(&name),
            life: f64::from(mv_tbl.get_i32(r, "LifeMultiplier")) / 100.0,
            damage: f64::from(mv_tbl.get_i32(r, "DamageMultiplier")) / 100.0,
            spectre_reservation: spectre_res,
            companion_reservation: companion_res,
            monster_category,
            monster_tags,
            skill_list,
            stats: Value::from_json(&J::Object(stats_obj), &mut i),
        });
    }
    spectres.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    spectres.dedup_by(|a, b| a.id == b.id);

    let mut minions: Vec<Monster> = semantics
        .map(|sem| {
            sem.minions
                .iter()
                .map(|m| Monster {
                    id: i.intern(&m.id),
                    kind: MonsterKind::Minion,
                    name: i.intern(&m.name),
                    life: m.life,
                    damage: m.damage,
                    spectre_reservation: m.spectre_reservation,
                    companion_reservation: m.companion_reservation,
                    monster_category: m.monster_category.as_deref().map(|s| i.intern(s)),
                    monster_tags: m.monster_tags.iter().map(|s| i.intern(s)).collect(),
                    skill_list: m.skill_list.iter().map(|s| i.intern(s)).collect(),
                    stats: Value::from_json(&m.stats, &mut i),
                })
                .collect()
        })
        .unwrap_or_default();
    minions.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    let monsters_section = MonstersSection { minions, spectres };

    // -------------------------------------------------------------------------
    // 5. Constants (`misc_data`, `costs`, `data_lua`), World, Config & Hooks
    // -------------------------------------------------------------------------
    let dms = &s1.default_monster_stats;
    let char_consts = char_ot.numeric_constants(&["Stats", "Pathfinding"]);
    let mon_consts = mon_ot.numeric_constants(&["Stats"]);
    let mut constants_map = Map::new();
    constants_map.insert("costs".into(), J::Array(costs_json_arr));
    if let Some(sem) = semantics {
        if !sem.data_lua.is_null() {
            constants_map.insert("data_lua".into(), sem.data_lua.clone());
        }
    }
    constants_map.insert(
        "misc_data".into(),
        json!({
            "gameConstants": s1.game_constants,
            "characterConstants": char_consts,
            "monsterConstants": mon_consts,
            "monsterLifeTable": dms.iter().map(|r| r.monster_life).collect::<Vec<_>>(),
            "monsterDamageTable": dms.iter().map(|r| r.damage).collect::<Vec<_>>(),
            "monsterArmourTable": dms.iter().map(|r| r.armour).collect::<Vec<_>>(),
            "monsterEvasionTable": dms.iter().map(|r| r.evasion).collect::<Vec<_>>(),
            "monsterAccuracyTable": dms.iter().map(|r| r.accuracy).collect::<Vec<_>>(),
            "monsterAilmentThresholdTable": dms.iter().map(|r| r.ailment_threshold).collect::<Vec<_>>(),
            "monsterPoiseThresholdTable": dms.iter().map(|r| r.poise_threshold).collect::<Vec<_>>(),
            "monsterAllyLifeTable": dms.iter().map(|r| r.minion_life).collect::<Vec<_>>(),
            "monsterAllyDamageTable": dms.iter().map(|r| r.minion_damage).collect::<Vec<_>>(),
            "minionLevelTable": s1.minion_gem_level_scaling.values().copied().collect::<Vec<_>>(),
            "playerMinionIntrinsicStats": s1.player_minion_intrinsic_stats,
            "mapLevelLifeMult": s1.map_level_life_mult,
            "mapLevelBossLifeMult": s1.map_level_boss_life_mult,
            "mapLevelBossAilmentMult": s1.map_level_boss_ailment_mult,
            "resistancePenaltyPerAreaLevel": s1.resistance_penalty_per_area_level,
            "effectivenessCostConstants": s1.effectiveness_cost_constants,
        }),
    );
    let constants = Value::from_json(&J::Object(constants_map), &mut i);
    let (quest_rewards, mut quest_options) =
        build_quest_rewards_and_options(&s5.quest_static_rewards, csd_general, &mut i);
    let mut all_config_options: Vec<ConfigOption> = semantics
        .map(|sem| {
            sem.config_options
                .iter()
                .map(|o| ConfigOption {
                    index: o.index,
                    var: o.var.as_deref().map(|s| i.intern(s)),
                    label: o.label.as_deref().map(|s| i.intern(s)),
                    kind: o.kind.as_deref().map(|s| i.intern(s)),
                    section: o.section.as_deref().map(|s| i.intern(s)),
                    generated: false,
                    apply_hook: o.apply_hook.as_deref().map(|s| i.intern(s)),
                    extra: Value::from_json(&o.extra, &mut i),
                })
                .collect()
        })
        .unwrap_or_default();
    let base_idx = all_config_options.len() as u32;
    for (k, o) in quest_options.iter_mut().enumerate() {
        o.index = base_idx + k as u32;
    }
    all_config_options.extend(quest_options);
    let config_section = ConfigSection {
        options: all_config_options,
        quest_rewards,
    };

    let world_section = match semantics {
        Some(sem) if !sem.world_bosses.is_null() => WorldSection {
            bosses: Value::from_json(&sem.world_bosses, &mut i),
            ..WorldSection::default()
        },
        _ => WorldSection::default(),
    };
    let empty_sym = i.intern("");
    let mut hooks_vec: Vec<Hook> = semantics
        .map(|sem| {
            sem.hooks
                .iter()
                .map(|(id, imp)| Hook {
                    id: i.intern(id),
                    owner: empty_sym,
                    kind: empty_sym,
                    source_file: empty_sym,
                    line: 0,
                    implemented: *imp,
                })
                .collect()
        })
        .unwrap_or_default();
    hooks_vec.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    hooks_vec.dedup_by(|a, b| a.id == b.id);
    let hooks_section = HooksSection { hooks: hooks_vec };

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
        fork_commit: "zero-pob-ggpk".into(),
        exporter_version: "pob2-ggpk/0.1.0".into(),
        ir_schema: 1,
        tree_versions: vec!["0_5".into()],
        latest_tree_version: "0_5".into(),
    };
    Ok((contents, meta, overlay_summary))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5, CAP-01#5.3, CAP-01#5.4, CAP-01#6, CAP-01#12.1, CAP-01#12.2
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
        let ver = interner.intern("0_5");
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
            tree_versions: vec!["0_5".into()],
            latest_tree_version: "0_5".into(),
        };
        let (bytes, _hash) = contents.encode(&meta).expect("encode");
        let pack = Pack::from_bytes(bytes).expect("from_bytes");
        pack.verify().expect("verify");
        assert_eq!(pack.trees()[0].nodes.len(), 1);
        assert_eq!(pack.trees()[0].nodes[0].hash, 364);
    }
}
