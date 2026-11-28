//! CLI for `pob2-ggpk`: extract & validate live PoE2 `.datc64`/`.psg` tables, diff against a
//! `pob2-data::Pack`, and export `ggg-gem-id-map-<version>.json`.

use pob2_data::Pack;
use pob2_ggpk::bundle::BundleIndex;
use pob2_ggpk::datc64::{
    decode_ascendancy, decode_base_item_types, decode_granted_effects,
    decode_granted_effects_per_level, decode_passive_skills, decode_skill_gems,
    decode_unique_mages_legacy, Dat64Table, SchemaFile,
};
use pob2_ggpk::diff::{build_ggg_gem_id_map, compute_live_pack_diff, DiffInputs};
use pob2_ggpk::psg::PsgGraph;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Default)]
struct CliArgs {
    poe2_path: PathBuf,
    schema_path: PathBuf,
    pack_path: PathBuf,
    gem_map_out: Option<PathBuf>,
    report_out: Option<PathBuf>,
}

// @spec CAP-01#4, CAP-01#5
fn parse_cli(argv: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut a = CliArgs {
        poe2_path: PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Path of Exile 2"),
        schema_path: PathBuf::from("crates/pob2-ggpk/schemas/poe2-0.5.5h.schema.json"),
        pack_path: PathBuf::from("packs/poe2-0_5.pack"),
        gem_map_out: None,
        report_out: None,
    };
    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--poe2" => a.poe2_path = it.next().ok_or("--poe2 requires a path")?.into(),
            "--schema" => a.schema_path = it.next().ok_or("--schema requires a path")?.into(),
            "--pack" => a.pack_path = it.next().ok_or("--pack requires a path")?.into(),
            "--gem-map-out" => {
                a.gem_map_out = Some(it.next().ok_or("--gem-map-out requires a path")?.into())
            }
            "--report-out" => {
                a.report_out = Some(it.next().ok_or("--report-out requires a path")?.into())
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(a)
}

// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#10
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_cli(std::env::args().skip(1))?;
    let schema = SchemaFile::load(&args.schema_path)?;

    let t0 = Instant::now();
    let idx = BundleIndex::open(&args.poe2_path)?;
    let index_s = t0.elapsed().as_secs_f64();

    let t1 = Instant::now();
    let mut table_codecs = BTreeMap::new();
    let mut tables: HashMap<String, Dat64Table> = HashMap::new();
    for (tname, tschema) in &schema.tables {
        let raw = idx.extract(&tschema.path, &mut table_codecs)?;
        let parsed = Dat64Table::parse(tname, raw, tschema).map_err(|e| e.to_string())?;
        tables.insert(tname.clone(), parsed);
    }
    let psg_raw = idx.extract("metadata/passiveskillgraph.psg", &mut table_codecs)?;
    let psg = PsgGraph::parse(&psg_raw)?;
    let extract_s = t1.elapsed().as_secs_f64();

    let passive_rows = decode_passive_skills(&tables["PassiveSkills"]);
    let asc_rows = decode_ascendancy(&tables["Ascendancy"]);
    let base_rows = decode_base_item_types(&tables["BaseItemTypes"]);
    let gem_rows = decode_skill_gems(&tables["SkillGems"]);
    let ge_rows = decode_granted_effects(&tables["GrantedEffects"]);
    let gepl_rows = decode_granted_effects_per_level(&tables["GrantedEffectsPerLevel"]);
    let uml_rows = decode_unique_mages_legacy(&tables["UniqueMagesLegacy"]);

    println!(
        "pob2-ggpk ({}): index={index_s:.2}s ({} bundles, {} files), 20 tables+.psg={extract_s:.3}s | codecs={table_codecs:?}",
        idx.source.kind_name(),
        idx.bundles.len(),
        idx.files_by_hash.len()
    );
    println!(
        "decoded: PassiveSkills={} Ascendancy={} BaseItemTypes={} SkillGems={} GrantedEffects={} GEPL={} UniqueMagesLegacy={}",
        passive_rows.len(),
        asc_rows.len(),
        base_rows.len(),
        gem_rows.len(),
        ge_rows.len(),
        gepl_rows.len(),
        uml_rows.len()
    );

    let pack = Pack::open(&args.pack_path)?;
    let diff = compute_live_pack_diff(
        &DiffInputs {
            psg: &psg,
            passive_rows: &passive_rows,
            gem_rows: &gem_rows,
            base_rows: &base_rows,
            ic_table: &tables["ItemClasses"],
            usl_table: &tables["UniqueStashLayout"],
            words_table: &tables["Words"],
        },
        &pack,
    )?;
    println!(
        "diff vs {} (tree={}): nodes={}/{} (+{} live), edges={}/{} (+{} live), gems_name={}/{}, gems_id={}/{}, bases={}/{}, uniques={}/{}",
        pack.header().game_version,
        pack.header().latest_tree_version,
        diff.passive_graph_diff.overlap_count,
        diff.passive_graph_diff.pack_count,
        diff.passive_graph_diff.only_in_live_count,
        diff.passive_edge_diff.overlap_count,
        diff.passive_edge_diff.pack_count,
        diff.passive_edge_diff.only_in_live_count,
        diff.gems_by_name_diff.overlap_count,
        diff.gems_by_name_diff.pack_count,
        diff.gems_by_id_diff.overlap_count,
        diff.gems_by_id_diff.pack_count,
        diff.bases_equippable_diff.overlap_count,
        diff.bases_equippable_diff.pack_count,
        diff.uniques_diff.overlap_count,
        diff.uniques_diff.pack_count
    );

    let gem_map = build_ggg_gem_id_map(&schema.game_version, &gem_rows, &base_rows, &pack);
    println!(
        "ggg-gem-id-map: {}/{} matched (exact_id={}, norm_id={}, name={}, name_tier={}, unmatched={})",
        gem_map.stats.matched_total,
        gem_map.stats.live_skill_gems,
        gem_map.stats.matched_by_exact_id,
        gem_map.stats.matched_by_norm_id,
        gem_map.stats.matched_by_name,
        gem_map.stats.matched_by_name_tier,
        gem_map.stats.unmatched_live_only
    );

    if let Some(p) = &args.gem_map_out {
        fs::write(p, serde_json::to_string_pretty(&gem_map)? + "\n")?;
        println!("wrote gem map -> {}", p.display());
    }
    if let Some(p) = &args.report_out {
        fs::write(p, serde_json::to_string_pretty(&diff)? + "\n")?;
        println!("wrote diff report -> {}", p.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5
    #[test]
    fn parses_cli_flags() {
        let a = parse_cli(
            ["--poe2", "D:/PoE2", "--gem-map-out", "map.json"]
                .into_iter()
                .map(String::from),
        )
        .expect("parse");
        assert_eq!(a.poe2_path, PathBuf::from("D:/PoE2"));
        assert_eq!(a.gem_map_out, Some(PathBuf::from("map.json")));
        assert!(parse_cli(["--nope".to_string()]).is_err());
    }
}
