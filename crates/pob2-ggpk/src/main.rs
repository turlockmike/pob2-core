//! CLI for `pob2-ggpk`: extract & validate live PoE2 `.datc64`/`.psg`/`.csd`/`.it`/`.ot` data,
//! run Slice #1–#5 decoders, diff against `pob2-data::Pack`, and export `ggg-gem-id-map`.

use pob2_data::format::{deflate, inflate, with_optional_sections};
use pob2_data::Pack;
use pob2_ggpk::build_pack::{
    build_pack_from_client_as_version, build_pack_from_client_with_overlays, verify_pack_against_ref,
};
use pob2_ggpk::bundle::{read_u32, BundleIndex};
use pob2_ggpk::csd::{describe_passive_points, CsdDatabase, CsdPassiveParityReport};
use pob2_ggpk::datc64::{
    decode_ascendancy, decode_base_item_types, decode_granted_effects,
    decode_granted_effects_per_level, decode_passive_skills, decode_skill_gems,
    decode_unique_mages_legacy, BaseItemTypeRow, Dat64Table, PassiveSkillRow, SchemaFile,
    SkillGemRow, DAT_SENTINEL,
};
use pob2_ggpk::detect::{detect_poe2_dir, resolve_schema_asset};
use pob2_ggpk::diff::{build_ggg_gem_id_map, compute_live_pack_diff, strip_ggg_markup, DiffInputs};
use pob2_ggpk::psg::PsgGraph;
use pob2_ggpk::semantics::export_semantics_from_pack;
use pob2_ggpk::slice1::{decode_slice1, diff_slice1_against_pack, Slice1Tables};
use pob2_ggpk::slice3::{decode_slice3, Slice3Tables};
use pob2_ggpk::slice4::{decode_slice4, Slice4Tables};
use pob2_ggpk::slice5::{decode_slice5, Slice5Tables};
use pob2_ggpk::smoke_calc::{
    format_corpus_report, format_smoke_report, run_corpus_parity, run_smoke_calc,
};
use pob2_ggpk::uniques::export_unique_catalog_from_pack;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const DEFAULT_SCHEMA_NAME: &str = "poe2-0.5.5h.schema.json";
const DEFAULT_SEMANTICS_NAME: &str = "skill-stat-map-0.5.5h.json";
const DEFAULT_UNIQUES_NAME: &str = "uniques-0.5.5h.json";
const DEFAULT_PARSER_RULES_NAME: &str = "parser-rules-0.5.5h.p2pr.deflate";
const DEFAULT_CONFIG_RULES_NAME: &str = "config-rules-0.5.5h.p2cr.deflate";

const USAGE: &str = "pob2-ggpk — build or inspect a PoE2 Data Pack directly from a local PoE2 install

usage:
  pob2-ggpk build-pack [--poe2 DIR] [--out packs/poe2-0_5.pack]
                       [--schema FILE] [--semantics FILE] [--uniques-catalog FILE]
                       [--parser-rules FILE] [--config-rules FILE] [--no-rules]
                       [--overlay FILE]... [--game-version VERSION]
      Compile a self-contained schema-2 .pack directly from Steam/Standalone PoE2
      (auto-detects Steam library folders & Content.ggpk when --poe2 is omitted).
      --game-version labels the pack when the client is newer than the schema's version
      (e.g. 1.0.1 data read with the unchanged 1.0.0 table layout).

  pob2-ggpk verify-pack [--poe2 DIR] [--ref packs/poe2-0_5.pack] [--out FILE]
                        [--semantics FILE] [--uniques-catalog FILE] [--overlay FILE]...
  pob2-ggpk smoke-calc  [--poe2 DIR] [--build FILE] [--ref-pack packs/poe2-0_5.pack]
  pob2-ggpk verify-corpus [--poe2 DIR] [--corpus FILE] [--ref-pack packs/poe2-0_5.pack]
  pob2-ggpk export-semantics [--pack packs/poe2-0_5.pack] [--out FILE]
  pob2-ggpk export-uniques   [--pack packs/poe2-0_5.pack] [--out FILE]
  pob2-ggpk export-rules     [--pack packs/poe2-0_5.pack] [--out-dir crates/pob2-ggpk/schemas]
  pob2-ggpk inventory        [--poe2 DIR] [--schema FILE] [--out FILE]
  pob2-ggpk extract-raw      [--poe2 DIR] --out-dir DIR [--path VPATH]...
  pob2-ggpk dump-lists       [--poe2 DIR] [--schema FILE] [--ref packs/poe2-0_5.pack] --out-dir DIR
  pob2-ggpk [--poe2 DIR] [--audit-schema] [--help]";

#[derive(Debug, Default)]
struct CliArgs {
    help: bool,
    build_pack: bool,
    verify_pack: bool,
    smoke_calc: bool,
    verify_corpus: bool,
    export_semantics: bool,
    export_uniques: bool,
    export_rules: bool,
    inventory: bool,
    extract_raw: bool,
    dump_lists: bool,
    raw_paths: Vec<String>,
    poe2_path: PathBuf,
    poe2_explicit: bool,
    schema_path: PathBuf,
    schema_explicit: bool,
    pack_path: PathBuf,
    build_path: PathBuf,
    corpus_path: PathBuf,
    rules_dir: Option<PathBuf>,
    uniques_catalog: Option<PathBuf>,
    semantics_path: Option<PathBuf>,
    parser_rules: Option<PathBuf>,
    config_rules: Option<PathBuf>,
    no_rules: bool,
    overlays: Vec<PathBuf>,
    game_version: Option<String>,
    pack_out: Option<PathBuf>,
    out_dir: Option<PathBuf>,
    gem_map_out: Option<PathBuf>,
    report_out: Option<PathBuf>,
    audit_schema: bool,
}

#[derive(Serialize)]
struct ExtendedReport {
    slice5: pob2_ggpk::slice5::Slice5Report,
    slice1_diff: pob2_ggpk::slice1::Slice1PackDiff,
    slice3: pob2_ggpk::slice3::Slice3Report,
    slice4: pob2_ggpk::slice4::Slice4Report,
    csd_passive_parity: CsdPassiveParityReport,
}

fn parse_cli(argv: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut a = CliArgs {
        poe2_path: PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Path of Exile 2"),
        schema_path: PathBuf::from("crates/pob2-ggpk/schemas/poe2-0.5.5h.schema.json"),
        pack_path: PathBuf::from("packs/poe2-0_5.pack"),
        build_path: PathBuf::from("fixtures/moonlaif.char.json"),
        corpus_path: PathBuf::from("fixtures/archetypes/corpus.json"),
        ..CliArgs::default()
    };
    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => a.help = true,
            "build-pack" => a.build_pack = true,
            "verify-pack" => a.verify_pack = true,
            "smoke-calc" => a.smoke_calc = true,
            "verify-corpus" => a.verify_corpus = true,
            "export-semantics" => a.export_semantics = true,
            "export-uniques" => a.export_uniques = true,
            "export-rules" => a.export_rules = true,
            "inventory" => a.inventory = true,
            "extract-raw" => a.extract_raw = true,
            "dump-lists" => a.dump_lists = true,
            "--path" => {
                a.raw_paths.push(it.next().ok_or("--path requires a virtual path")?);
            }
            "--poe2" => {
                a.poe2_path = it.next().ok_or("--poe2 requires a path")?.into();
                a.poe2_explicit = true;
            }
            "--schema" => {
                a.schema_path = it.next().ok_or("--schema requires a path")?.into();
                a.schema_explicit = true;
            }
            "--pack" | "--ref" | "--ref-pack" => {
                a.pack_path = it.next().ok_or("--ref-pack requires a path")?.into()
            }
            "--build" => a.build_path = it.next().ok_or("--build requires a path")?.into(),
            "--corpus" => a.corpus_path = it.next().ok_or("--corpus requires a path")?.into(),
            "--rules-dir" => {
                a.rules_dir = Some(it.next().ok_or("--rules-dir requires a path")?.into())
            }
            "--uniques-catalog" | "--uniques-overlay" => {
                a.uniques_catalog =
                    Some(it.next().ok_or("--uniques-catalog requires a path")?.into())
            }
            "--overlay" => {
                a.overlays
                    .push(it.next().ok_or("--overlay requires a path")?.into());
            }
            "--game-version" => {
                let v = it.next().ok_or("--game-version requires a version")?;
                if v.is_empty() || !v.starts_with(|c: char| c.is_ascii_digit()) {
                    return Err(format!("--game-version must look like 1.0.1, got '{v}'"));
                }
                a.game_version = Some(v);
            }
            "--semantics" => {
                a.semantics_path = Some(it.next().ok_or("--semantics requires a path")?.into())
            }
            "--parser-rules" => {
                a.parser_rules = Some(it.next().ok_or("--parser-rules requires a path")?.into())
            }
            "--config-rules" => {
                a.config_rules = Some(it.next().ok_or("--config-rules requires a path")?.into())
            }
            "--no-rules" => a.no_rules = true,
            "--out" => a.pack_out = Some(it.next().ok_or("--out requires a path")?.into()),
            "--out-dir" => a.out_dir = Some(it.next().ok_or("--out-dir requires a path")?.into()),
            "--gem-map-out" => {
                a.gem_map_out = Some(it.next().ok_or("--gem-map-out requires a path")?.into())
            }
            "--report-out" => {
                a.report_out = Some(it.next().ok_or("--report-out requires a path")?.into())
            }
            "--audit-schema" => a.audit_schema = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(a)
}

/// Resolve `--poe2` if given, else auto-detect via `POE2_GAME_DIR` / Steam `libraryfolders.vdf` / standard paths.
fn resolve_poe2_path(args: &CliArgs) -> Result<PathBuf, String> {
    if args.poe2_explicit {
        return Ok(args.poe2_path.clone());
    }
    detect_poe2_dir()
}

/// Resolve schema file (explicit `--schema` or default `crates/pob2-ggpk/schemas/poe2-0.5.5h.schema.json`).
fn resolve_schema_path(args: &CliArgs) -> Result<PathBuf, String> {
    if args.schema_explicit {
        return Ok(args.schema_path.clone());
    }
    resolve_schema_asset(DEFAULT_SCHEMA_NAME)
        .ok_or_else(|| format!("schema file not found: {}", args.schema_path.display()))
}

/// Load parser or config rule bytes (raw JSON, raw postcard, or `.deflate` compressed stream).
fn load_rule_payload(path: &Path, section: &str) -> Result<Vec<u8>, String> {
    let raw = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let is_deflate = path.extension().is_some_and(|ext| ext == "deflate")
        || (!raw.starts_with(pob2_mods::rules::POSTCARD_MAGIC)
            && !raw.starts_with(pob2_calc::config::CONFIG_RULES_POSTCARD_MAGIC)
            && raw.iter().find(|b| !b.is_ascii_whitespace()).copied() != Some(b'{'));
    if is_deflate {
        inflate(section, &raw).map_err(|e| format!("inflate {}: {e}", path.display()))
    } else {
        Ok(raw)
    }
}

/// Fold parser & config rules into raw pack bytes and verify the resulting schema-2 pack.
fn embed_rules_into_pack(
    pack_bytes: &[u8],
    parser_path: &Path,
    config_path: &Path,
) -> Result<Vec<u8>, String> {
    let p_raw = load_rule_payload(parser_path, "parser_rules")?;
    let c_raw = load_rule_payload(config_path, "config_rules")?;
    let p_bin = pob2_mods::rules::RuleSet::from_bytes(&p_raw)
        .and_then(|r| r.to_postcard())
        .map_err(|e| format!("compile {}: {e}", parser_path.display()))?;
    let c_bin = pob2_calc::config::ConfigRules::from_bytes(&c_raw)
        .and_then(|r| r.to_postcard())
        .map_err(|e| format!("compile {}: {e}", config_path.display()))?;
    let (packed, _) = with_optional_sections(pack_bytes, &[("parser_rules", &p_bin), ("config_rules", &c_bin)])
        .map_err(|e| format!("embed rules: {e}"))?;
    let pack = Pack::from_bytes(packed.clone()).map_err(|e| format!("verify schema-2 pack: {e}"))?;
    pack.verify().map_err(|e| format!("verify schema-2 pack: {e}"))?;
    if !pack.has_embedded_rules() {
        return Err("schema-2 pack missing embedded rules after encode".into());
    }
    Ok(packed)
}

fn run_csd_passive_parity(
    csd: &CsdDatabase,
    passive_rows: &[PassiveSkillRow],
    gem_rows: &[SkillGemRow],
    base_rows: &[BaseItemTypeRow],
    stats_table: &Dat64Table,
    pack: &Pack,
) -> Result<CsdPassiveParityReport, String> {
    let mut ps_by_hash: HashMap<u32, &PassiveSkillRow> = HashMap::new();
    for pr in passive_rows {
        ps_by_hash.insert(u32::from(pr.node_hash), pr);
    }
    let pack_tree = pack
        .trees()
        .iter()
        .find(|t| pack.str(t.version) == pack.header().latest_tree_version)
        .or_else(|| pack.trees().last())
        .ok_or("pack missing tree")?;

    let mut nodes_checked = 0usize;
    let mut exact_nodes = 0usize;
    let mut total_lines = 0usize;
    let mut exact_lines = 0usize;
    let mut samples = Vec::new();

    for node in &pack_tree.nodes {
        let pack_lines: Vec<String> = node
            .stats
            .iter()
            .map(|&s| pack.str(s).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if pack_lines.is_empty() {
            continue;
        }
        let Some(pr) = ps_by_hash.get(&node.hash) else {
            continue;
        };
        nodes_checked += 1;
        let mut smap: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (i, &srow) in pr.stats.iter().enumerate() {
            if srow < stats_table.row_count {
                let sid = stats_table.get_str(srow, "Id");
                let val = i64::from(pr.stat_values.get(i).copied().unwrap_or(0));
                smap.insert(sid, (val, val));
            }
        }
        let mut live_lines = csd.describe_stats(&smap);
        live_lines.extend(describe_passive_points(
            pr.passive_points_granted,
            pr.weapon_points_granted,
        ));
        // Resolve PassiveSkills.GrantedSkill FK -> SkillGems -> BaseItemTypes.Name ("Grants Skill: <Name>")
        if let Some(sg_row) = pr.granted_skill {
            if let Some(sg) = gem_rows.get(sg_row) {
                if let Some(brow) = sg.base_item_type {
                    if let Some(bit) = base_rows.get(brow) {
                        let gname = strip_ggg_markup(&bit.name);
                        if !gname.is_empty() {
                            live_lines.push(format!("Grants Skill: {gname}"));
                        }
                    }
                }
            }
        }

        total_lines += pack_lines.len();
        let mut all_ok = true;
        for pl in &pack_lines {
            if live_lines.iter().any(|ll| ll.eq_ignore_ascii_case(pl)) {
                exact_lines += 1;
            } else {
                all_ok = false;
            }
        }
        if all_ok {
            exact_nodes += 1;
        } else if samples.len() < 15 {
            samples.push(format!(
                "hash={} ({}) pack={pack_lines:?} vs live={live_lines:?}",
                node.hash,
                pack.str(node.name)
            ));
        }
    }

    Ok(CsdPassiveParityReport {
        files_loaded: csd.files_loaded,
        descriptors_loaded: csd.descriptors.len(),
        stats_indexed: csd.by_stat.len(),
        pack_nodes_checked: nodes_checked,
        exact_node_stat_matches: exact_nodes,
        total_pack_lines: total_lines,
        exact_line_matches: exact_lines,
        sample_mismatches: samples,
    })
}

#[derive(Serialize)]
struct DirStat {
    files: usize,
    bytes: u64,
}

#[derive(Serialize)]
struct DatTableSummary {
    name: String,
    path: String,
    bytes: usize,
    row_count: usize,
    row_size: Option<usize>,
    uneven: bool,
    in_0_5_schema: bool,
}

#[derive(Serialize)]
struct InventoryReport {
    source_kind: String,
    poe2_dir: String,
    bundles: usize,
    hashed_files: usize,
    indexed_paths: usize,
    total_uncompressed_bytes: u64,
    top_dirs: BTreeMap<String, DirStat>,
    data_subdirs: BTreeMap<String, DirStat>,
    metadata_subdirs: BTreeMap<String, DirStat>,
    extensions: BTreeMap<String, DirStat>,
    dat_tables: Vec<DatTableSummary>,
    new_dat_tables: Vec<String>,
    missing_0_5_tables: Vec<String>,
    schema_ok: Vec<String>,
    schema_drifts: Vec<String>,
    csd_files: Vec<String>,
    psg_files: Vec<String>,
}

fn inspect_datc64_shape(raw: &[u8]) -> (usize, Option<usize>, bool) {
    if raw.len() < 12 {
        return (0, None, true);
    }
    let row_count = read_u32(raw, 0) as usize;
    let Some(fixed_len) = raw[4..].windows(8).position(|w| w == DAT_SENTINEL) else {
        return (row_count, None, true);
    };
    if row_count == 0 {
        (0, None, fixed_len != 0)
    } else if fixed_len % row_count != 0 {
        (row_count, Some(fixed_len / row_count), true)
    } else {
        (row_count, Some(fixed_len / row_count), false)
    }
}

fn run_inventory(args: &CliArgs) -> Result<(), Box<dyn std::error::Error>> {
    let poe2_path = resolve_poe2_path(args)?;
    let schema_path = resolve_schema_path(args)?;
    let schema = SchemaFile::load(&schema_path)?;
    let idx = BundleIndex::open(&poe2_path)?;

    let mut top_dirs: BTreeMap<String, DirStat> = BTreeMap::new();
    let mut data_subdirs: BTreeMap<String, DirStat> = BTreeMap::new();
    let mut metadata_subdirs: BTreeMap<String, DirStat> = BTreeMap::new();
    let mut extensions: BTreeMap<String, DirStat> = BTreeMap::new();
    let mut balance_paths: BTreeSet<String> = BTreeSet::new();
    let mut csd_files: BTreeSet<String> = BTreeSet::new();
    let mut psg_files: BTreeSet<String> = BTreeSet::new();
    let mut total_bytes: u64 = 0;

    let add_stat = |map: &mut BTreeMap<String, DirStat>, key: String, sz: u64| {
        let e = map.entry(key).or_insert(DirStat { files: 0, bytes: 0 });
        e.files += 1;
        e.bytes += sz;
    };

    for p in &idx.paths {
        let sz = idx.lookup(p).map_or(0, |fe| u64::from(fe.size));
        total_bytes += sz;
        let lower = p.replace('\\', "/").to_ascii_lowercase();
        let mut parts = lower.split('/');
        let top = parts.next().unwrap_or("").to_string();
        let second = parts.next();
        let has_third = parts.next().is_some();
        add_stat(&mut top_dirs, top.clone(), sz);
        if top == "data" {
            let key = match (second, has_third) {
                (Some(s), true) => format!("data/{s}/"),
                (Some(_), false) => "data/(root)".to_string(),
                _ => "data".to_string(),
            };
            add_stat(&mut data_subdirs, key, sz);
        } else if top == "metadata" {
            let key = match (second, has_third) {
                (Some(s), true) => format!("metadata/{s}/"),
                (Some(_), false) => "metadata/(root)".to_string(),
                _ => "metadata".to_string(),
            };
            add_stat(&mut metadata_subdirs, key, sz);
        }
        let ext = Path::new(&lower)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_else(|| "(none)".to_string());
        add_stat(&mut extensions, ext, sz);

        if (lower.starts_with("data/balance/") || (!lower.matches('/').nth(1).is_some() && lower.starts_with("data/")))
            && lower.ends_with(".datc64")
        {
            balance_paths.insert(lower.clone());
        }
        if lower.ends_with(".csd") {
            csd_files.insert(lower.clone());
        }
        if lower.ends_with(".psg") {
            psg_files.insert(lower);
        }
    }

    let mut schema_by_path: HashMap<String, &str> = HashMap::new();
    for (tname, tschema) in &schema.tables {
        schema_by_path.insert(tschema.path.to_ascii_lowercase(), tname.as_str());
    }

    let mut codecs = BTreeMap::new();
    let mut dat_tables = Vec::with_capacity(balance_paths.len());
    let mut new_dat_tables = Vec::new();
    for path in &balance_paths {
        let raw = idx.extract(path, &mut codecs)?;
        let (row_count, row_size, uneven) = inspect_datc64_shape(&raw);
        let stem = Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(path)
            .to_string();
        let in_schema = schema_by_path.contains_key(path.as_str());
        if !in_schema {
            new_dat_tables.push(path.clone());
        }
        dat_tables.push(DatTableSummary {
            name: stem,
            path: path.clone(),
            bytes: raw.len(),
            row_count,
            row_size,
            uneven,
            in_0_5_schema: in_schema,
        });
    }

    let mut schema_ok = Vec::new();
    let mut schema_drifts = Vec::new();
    let mut missing_0_5_tables = Vec::new();
    for (tname, tschema) in &schema.tables {
        match idx.extract(&tschema.path, &mut codecs) {
            Ok(raw) => match Dat64Table::parse(tname, raw, tschema) {
                Ok(tbl) => schema_ok.push(format!("{tname} ({} rows, {} B/row)", tbl.row_count, tbl.row_size)),
                Err(e) => schema_drifts.push(e.to_string()),
            },
            Err(e) => missing_0_5_tables.push(format!("{tname}: {} ({e})", tschema.path)),
        }
    }

    println!(
        "INVENTORY ({}) @ {} | bundles={} files_by_hash={} paths={} uncompressed={:.2} GiB",
        idx.source.kind_name(),
        poe2_path.display(),
        idx.bundles.len(),
        idx.files_by_hash.len(),
        idx.paths.len(),
        total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
    );
    println!("Top-level dirs ({}):", top_dirs.len());
    for (k, v) in &top_dirs {
        println!("  {k:<18} {:>7} files  {:>9.2} MiB", v.files, v.bytes as f64 / 1_048_576.0);
    }
    println!("data/* buckets ({}):", data_subdirs.len());
    for (k, v) in &data_subdirs {
        println!("  {k:<28} {:>6} files  {:>8.2} MiB", v.files, v.bytes as f64 / 1_048_576.0);
    }
    println!("metadata/* buckets (top 25 of {}):", metadata_subdirs.len());
    let mut meta_sorted: Vec<_> = metadata_subdirs.iter().collect();
    meta_sorted.sort_by_key(|b| std::cmp::Reverse(b.1.files));
    for (k, v) in meta_sorted.into_iter().take(25) {
        println!("  {k:<36} {:>6} files  {:>8.2} MiB", v.files, v.bytes as f64 / 1_048_576.0);
    }
    println!(
        "Core tables: balance+.datc64={} (new_vs_0.5={}) | .csd={} | .psg={}",
        dat_tables.len(),
        new_dat_tables.len(),
        csd_files.len(),
        psg_files.len()
    );
    println!(
        "0.5.5h schema audit ({} tables): ok={} drifted={} missing={}",
        schema.tables.len(),
        schema_ok.len(),
        schema_drifts.len(),
        missing_0_5_tables.len()
    );

    let report = InventoryReport {
        source_kind: idx.source.kind_name().to_string(),
        poe2_dir: poe2_path.display().to_string(),
        bundles: idx.bundles.len(),
        hashed_files: idx.files_by_hash.len(),
        indexed_paths: idx.paths.len(),
        total_uncompressed_bytes: total_bytes,
        top_dirs,
        data_subdirs,
        metadata_subdirs,
        extensions,
        dat_tables,
        new_dat_tables,
        missing_0_5_tables,
        schema_ok,
        schema_drifts,
        csd_files: csd_files.into_iter().collect(),
        psg_files: psg_files.into_iter().collect(),
    };

    if let Some(out) = &args.pack_out {
        fs::write(out, serde_json::to_string_pretty(&report)? + "\n")?;
        println!("wrote inventory -> {}", out.display());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_cli(std::env::args().skip(1))?;
    if args.help {
        println!("{USAGE}");
        return Ok(());
    }
    if args.inventory {
        return run_inventory(&args);
    }
    if args.dump_lists {
        let poe2_path = resolve_poe2_path(&args)?;
        let schema_path = resolve_schema_path(&args)?;
        let out_dir = args
            .out_dir
            .clone()
            .ok_or("dump-lists requires --out-dir")?;
        return pob2_ggpk::dump_lists::run_dump_lists(&poe2_path, &schema_path, &args.pack_path, &out_dir);
    }
    if args.extract_raw {
        let poe2_path = resolve_poe2_path(&args)?;
        let out_dir = args
            .out_dir
            .clone()
            .ok_or("extract-raw requires --out-dir")?;
        fs::create_dir_all(&out_dir)?;
        let idx = BundleIndex::open(&poe2_path)?;
        let mut codecs = BTreeMap::new();
        for vp in &args.raw_paths {
            let raw = idx.extract(vp, &mut codecs)?;
            let name = Path::new(vp)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| format!("bad path: {vp}"))?;
            let dest = out_dir.join(name);
            fs::write(&dest, &raw)?;
            println!("extracted {} -> {} ({} bytes)", vp, dest.display(), raw.len());
        }
        return Ok(());
    }
    if args.export_rules {
        let ref_bytes = fs::read(&args.pack_path)?;
        let ref_pack = Pack::from_bytes(ref_bytes)?;
        let pb = ref_pack
            .embedded_parser_rules()?
            .ok_or("pack does not embed parser_rules (schema 2 required)")?;
        let cb = ref_pack
            .embedded_config_rules()?
            .ok_or("pack does not embed config_rules (schema 2 required)")?;
        pob2_mods::rules::RuleSet::from_postcard(pb).map_err(|e| e.to_string())?;
        pob2_calc::config::ConfigRules::from_postcard(cb).map_err(|e| e.to_string())?;
        let p_def = deflate(pb)?;
        let c_def = deflate(cb)?;
        let out_dir = args
            .out_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("crates/pob2-ggpk/schemas"));
        fs::create_dir_all(&out_dir)?;
        let p_out = out_dir.join(DEFAULT_PARSER_RULES_NAME);
        let c_out = out_dir.join(DEFAULT_CONFIG_RULES_NAME);
        fs::write(&p_out, &p_def)?;
        fs::write(&c_out, &c_def)?;
        println!(
            "wrote compiled rules -> {} ({:.1} KB), {} ({:.1} KB)",
            p_out.display(),
            p_def.len() as f64 / 1024.0,
            c_out.display(),
            c_def.len() as f64 / 1024.0,
        );
        return Ok(());
    }
    if args.build_pack {
        let poe2_path = resolve_poe2_path(&args)?;
        let schema_path = resolve_schema_path(&args)?;
        let is_1_0_schema = schema_path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.contains("1.0"));
        let semantics_path = args.semantics_path.clone().or_else(|| {
            if is_1_0_schema {
                resolve_schema_asset("skill-stat-map-1.0.0.json")
                    .or_else(|| resolve_schema_asset(DEFAULT_SEMANTICS_NAME))
            } else {
                resolve_schema_asset(DEFAULT_SEMANTICS_NAME)
            }
        });
        let uniques_path = args.uniques_catalog.clone().or_else(|| {
            if is_1_0_schema {
                resolve_schema_asset("uniques-1.0.0.json")
                    .or_else(|| resolve_schema_asset(DEFAULT_UNIQUES_NAME))
            } else {
                resolve_schema_asset(DEFAULT_UNIQUES_NAME)
            }
        });
        let out_path = args
            .pack_out
            .clone()
            .unwrap_or_else(|| PathBuf::from("packs/poe2-0_5.pack"));

        let built = build_pack_from_client_as_version(
            &poe2_path,
            &schema_path,
            uniques_path.as_deref(),
            semantics_path.as_deref(),
            &args.overlays,
            args.game_version.as_deref(),
        )?;
        let (final_bytes, schema_ver) = if args.no_rules {
            (built.pack_bytes, 1u32)
        } else {
            let p_path = args
                .parser_rules
                .clone()
                .or_else(|| resolve_schema_asset(DEFAULT_PARSER_RULES_NAME))
                .ok_or("parser rules not found; pass --parser-rules or --no-rules")?;
            let c_path = args
                .config_rules
                .clone()
                .or_else(|| resolve_schema_asset(DEFAULT_CONFIG_RULES_NAME))
                .ok_or("config rules not found; pass --config-rules or --no-rules")?;
            (embed_rules_into_pack(&built.pack_bytes, &p_path, &c_path)?, 2u32)
        };
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(&out_path, &final_bytes)?;
        let final_pack = Pack::from_bytes(final_bytes)?;
        println!(
            "built PoE2 pack -> {} ({:.2} MB | schema={} | embedded_rules={} | hash={} | poe2={} | total={:.2}s)",
            out_path.display(),
            final_pack.byte_len() as f64 / 1_048_576.0,
            schema_ver,
            final_pack.has_embedded_rules(),
            &final_pack.pack_hash()[..16],
            poe2_path.display(),
            built.timing.total_s,
        );
        return Ok(());
    }
    if args.export_semantics {
        let ref_bytes = fs::read(&args.pack_path)?;
        let ref_pack = Pack::from_bytes(ref_bytes)?;
        let mut known_ge: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if args.poe2_path.exists() && args.schema_path.exists() {
            let schema = SchemaFile::load(&args.schema_path)?;
            let idx = BundleIndex::open(&args.poe2_path)?;
            let mut codecs = BTreeMap::new();
            let ge_schema = &schema.tables["GrantedEffects"];
            let ge_raw = idx.extract(&ge_schema.path, &mut codecs)?;
            let ge_tbl = Dat64Table::parse("GrantedEffects", ge_raw, ge_schema)
                .map_err(|e| e.to_string())?;
            for r in 0..ge_tbl.row_count {
                let id = ge_tbl.get_str(r, "Id");
                if !id.is_empty() {
                    known_ge.insert(id);
                }
            }
        }
        let bundle = export_semantics_from_pack(&ref_pack, "0.5.5h", &known_ge)?;
        let out_path = args
            .pack_out
            .unwrap_or_else(|| PathBuf::from("crates/pob2-ggpk/schemas/skill-stat-map-0.5.5h.json"));
        let txt = serde_json::to_string(&bundle)?;
        fs::write(&out_path, &txt)?;
        println!(
            "wrote semantics bundle -> {} ({:.2} MB | stat_map={} skill_overlays={} synthetic={} minions={} spectres={} config_opts={} hooks={})",
            out_path.display(),
            txt.len() as f64 / 1_048_576.0,
            bundle.skill_stat_map.len(),
            bundle.skill_overlays.len(),
            bundle.synthetic_skills.len(),
            bundle.minions.len(),
            bundle.spectre_allowlist.len(),
            bundle.config_options.len(),
            bundle.hooks.len(),
        );
        return Ok(());
    }
    if args.export_uniques {
        let ref_bytes = fs::read(&args.pack_path)?;
        let ref_pack = Pack::from_bytes(ref_bytes)?;
        let mut client_names: BTreeSet<String> = BTreeSet::new();
        let mut game_version = "0.5.5h".to_string();
        if args.poe2_path.exists() && args.schema_path.exists() {
            let schema = SchemaFile::load(&args.schema_path)?;
            game_version = schema.game_version.clone();
            let idx = BundleIndex::open(&args.poe2_path)?;
            let mut codecs = BTreeMap::new();
            let usl_schema = &schema.tables["UniqueStashLayout"];
            let words_schema = &schema.tables["Words"];
            let usl_tbl = Dat64Table::parse(
                "UniqueStashLayout",
                idx.extract(&usl_schema.path, &mut codecs)?,
                usl_schema,
            )
            .map_err(|e| e.to_string())?;
            let words_tbl = Dat64Table::parse(
                "Words",
                idx.extract(&words_schema.path, &mut codecs)?,
                words_schema,
            )
            .map_err(|e| e.to_string())?;
            for r in 0..usl_tbl.row_count {
                if let Some(wr) = usl_tbl.get_key(r, "WordsKey") {
                    if wr < words_tbl.row_count {
                        let nm = strip_ggg_markup(&words_tbl.get_str(wr, "Text"));
                        if !nm.is_empty() && !nm.starts_with("[DNT") {
                            client_names.insert(nm);
                        }
                    }
                }
            }
        }
        let cat = export_unique_catalog_from_pack(&ref_pack, &client_names, &game_version);
        let out_path = args
            .pack_out
            .unwrap_or_else(|| PathBuf::from("crates/pob2-ggpk/schemas/uniques-0.5.5h.json"));
        let txt = serde_json::to_string_pretty(&cat)? + "\n";
        fs::write(&out_path, &txt)?;
        println!(
            "wrote unique catalog -> {} ({:.1} KB | entries={} client_datc64_names={} matched={})",
            out_path.display(),
            txt.len() as f64 / 1024.0,
            cat.uniques.len(),
            cat.provenance.client_datc64_names,
            cat.provenance.matched_client_names,
        );
        return Ok(());
    }
    if args.verify_corpus {
        let poe2_path = resolve_poe2_path(&args)?;
        let schema_path = resolve_schema_path(&args)?;
        let rep = run_corpus_parity(
            &poe2_path,
            &schema_path,
            &args.build_path,
            &args.corpus_path,
            &args.pack_path,
            args.rules_dir.as_deref(),
            args.uniques_catalog.as_deref(),
            args.semantics_path.as_deref(),
            &args.overlays,
        )?;
        print!("{}", format_corpus_report(&rep));
        if let Some(p) = &args.report_out {
            fs::write(p, serde_json::to_string_pretty(&rep)? + "\n")?;
            println!("  wrote verify-corpus report -> {}", p.display());
        }
        return Ok(());
    }
    if args.smoke_calc {
        let poe2_path = resolve_poe2_path(&args)?;
        let schema_path = resolve_schema_path(&args)?;
        let rep = run_smoke_calc(
            &poe2_path,
            &schema_path,
            &args.build_path,
            &args.pack_path,
            args.rules_dir.as_deref(),
            args.uniques_catalog.as_deref(),
            args.semantics_path.as_deref(),
            &args.overlays,
        )?;
        print!("{}", format_smoke_report(&rep));
        if let Some(p) = &args.report_out {
            fs::write(p, serde_json::to_string_pretty(&rep)? + "\n")?;
            println!("  wrote smoke-calc report -> {}", p.display());
        }
        return Ok(());
    }
    if args.verify_pack {
        let poe2_path = resolve_poe2_path(&args)?;
        let schema_path = resolve_schema_path(&args)?;
        let built = build_pack_from_client_with_overlays(
            &poe2_path,
            &schema_path,
            args.uniques_catalog.as_deref(),
            args.semantics_path.as_deref(),
            &args.overlays,
        )?;
        if let Some(outp) = &args.pack_out {
            fs::write(outp, &built.pack_bytes)?;
            println!("wrote zero-PoB pack -> {} ({} bytes)", outp.display(), built.pack_bytes.len());
        }
        let rep = verify_pack_against_ref(&built, &args.pack_path)?;
        println!(
            "=== pob2-ggpk verify-pack (zero-PoB 0.5.5h -> pob2_data::Pack::from_bytes + verify()) ==="
        );
        println!(
            "  Pack bytes: {:.2} MB (built={} vs ref={:.2} MB) | verify_ok={} | hash={}",
            rep.built_pack_bytes as f64 / 1_048_576.0,
            rep.built_pack_bytes,
            rep.ref_pack_bytes as f64 / 1_048_576.0,
            rep.verify_ok,
            &rep.built_pack_hash[..16]
        );
        println!(
            "  Timing: total={:.3}s (index={:.3}s, extract={:.3}s, assemble={:.3}s, encode={:.3}s, verify={:.3}s)",
            rep.timing.total_s,
            rep.timing.index_s,
            rep.timing.extract_s,
            rep.timing.assemble_s,
            rep.timing.encode_s,
            rep.timing.verify_s
        );
        println!(
            "  Tree 0_5: nodes={}/{} (built={}) edges={}/{} anoints={}/{} jewel_slots={}/{} (exact={}) classes={}/{} stat_lines={}/{}",
            rep.tree_nodes_overlap,
            rep.tree_nodes_ref,
            rep.tree_nodes_built,
            rep.tree_edges_overlap,
            rep.tree_edges_ref,
            rep.tree_anoint_recipes_built,
            rep.tree_anoint_recipes_ref,
            rep.tree_jewel_slots_built,
            rep.tree_jewel_slots_ref,
            rep.tree_jewel_slots_exact,
            rep.tree_classes_built,
            rep.tree_classes_ref,
            rep.tree_node_stats_exact_lines,
            rep.tree_node_stats_ref_lines
        );
        println!(
            "  Items: bases={}/{} (built={}) runes={}/{} emotions={}/{} uniques={}/{} (built={})",
            rep.bases_overlap,
            rep.bases_ref,
            rep.bases_built,
            rep.runes_built,
            rep.runes_ref,
            rep.emotions_built,
            rep.emotions_ref,
            rep.uniques_overlap,
            rep.uniques_ref,
            rep.uniques_built
        );
        println!(
            "  Skills & Monsters: gems_name={}/{} (built={}) skills={}/{} spectres={}/{}",
            rep.gems_name_overlap,
            rep.gems_ref,
            rep.gems_built,
            rep.skills_built,
            rep.skills_ref,
            rep.spectres_built,
            rep.spectres_ref
        );
        println!(
            "  Constants: gameConstants={}/{} Character.ot={}/{} Monster.ot={}/{} monsterLife={}/{}",
            rep.constants_game_exact,
            rep.constants_game_ref,
            rep.constants_char_ot_exact,
            rep.constants_char_ot_ref,
            rep.constants_monster_ot_exact,
            rep.constants_monster_ot_ref,
            rep.constants_monster_life_exact,
            rep.constants_monster_life_ref
        );
        println!("  Remaining gaps ({}):", rep.remaining_gaps.len());
        for g in &rep.remaining_gaps {
            println!("    - {g}");
        }
        if let Some(p) = &args.report_out {
            fs::write(p, serde_json::to_string_pretty(&rep)? + "\n")?;
            println!("wrote verify-pack report -> {}", p.display());
        }
        return Ok(());
    }
    let schema_path = resolve_schema_path(&args)?;
    let schema = SchemaFile::load(&schema_path)?;

    let poe2_path = resolve_poe2_path(&args)?;
    let t0 = Instant::now();
    let idx = BundleIndex::open(&poe2_path)?;
    let index_s = t0.elapsed().as_secs_f64();

    let t1 = Instant::now();
    let mut table_codecs = BTreeMap::new();
    let mut tables: HashMap<String, Dat64Table> = HashMap::new();
    let mut drifts = Vec::new();
    let mut missing = Vec::new();
    for (tname, tschema) in &schema.tables {
        let raw = match idx.extract(&tschema.path, &mut table_codecs) {
            Ok(raw) => raw,
            Err(e) if args.audit_schema => {
                missing.push(format!("{tname}: MISSING ({e})"));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        match Dat64Table::parse(tname, raw, tschema) {
            Ok(parsed) => {
                tables.insert(tname.clone(), parsed);
            }
            Err(e) if args.audit_schema => drifts.push(e.to_string()),
            Err(e) => return Err(e.to_string().into()),
        }
    }
    if args.audit_schema {
        println!(
            "AUDIT: {} ok, {} drifts, {} missing:",
            tables.len(),
            drifts.len(),
            missing.len()
        );
        let mut ok_names: Vec<_> = tables.iter().map(|(k, t)| (k.as_str(), t.row_count, t.row_size)).collect();
        ok_names.sort_by_key(|(k, _, _)| *k);
        for (k, rows, sz) in ok_names {
            println!("  OK: {k} ({rows} rows, {sz} B/row)");
        }
        for d in &drifts {
            println!("  DRIFT: {d}");
        }
        for m in &missing {
            println!("  {m}");
        }
        return Ok(());
    }

    let psg_raw = idx.extract("metadata/passiveskillgraph.psg", &mut table_codecs)?;
    let psg = PsgGraph::parse(&psg_raw)?;
    let csd = CsdDatabase::load_from_bundle(&idx, "passive_skill_stat_descriptions.csd", &mut table_codecs)?;
    let extract_s = t1.elapsed().as_secs_f64();

    let passive_rows = decode_passive_skills(&tables["PassiveSkills"]);
    let asc_rows = decode_ascendancy(&tables["Ascendancy"]);
    let base_rows = decode_base_item_types(&tables["BaseItemTypes"]);
    let gem_rows = decode_skill_gems(&tables["SkillGems"]);
    let ge_rows = decode_granted_effects(&tables["GrantedEffects"]);
    let gepl_rows = decode_granted_effects_per_level(&tables["GrantedEffectsPerLevel"]);
    let uml_rows = decode_unique_mages_legacy(&tables["UniqueMagesLegacy"]);

    println!(
        "pob2-ggpk ({}): index={index_s:.2}s ({} bundles, {} files), {} tables+.psg+.csd={extract_s:.3}s | codecs={table_codecs:?}",
        idx.source.kind_name(),
        idx.bundles.len(),
        idx.files_by_hash.len(),
        tables.len()
    );
    println!(
        "decoded core: PassiveSkills={} Ascendancy={} BaseItemTypes={} SkillGems={} GrantedEffects={} GEPL={} UniqueMagesLegacy={}",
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
        "diff vs {} (tree={}): nodes={}/{} (+{} live), edges={}/{} (+{} live), gems_name={}/{}, bases={}/{}, uniques={}/{}",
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
        diff.bases_equippable_diff.overlap_count,
        diff.bases_equippable_diff.pack_count,
        diff.uniques_diff.overlap_count,
        diff.uniques_diff.pack_count
    );

    // Slice #5
    let s5 = decode_slice5(&Slice5Tables {
        bp_inv: &tables["BuildPlannerInventories"],
        bp_trees: &tables["BuildPlannerSkillTrees"],
        inventories: &tables["Inventories"],
        passive_skill_trees: &tables["PassiveSkillTrees"],
        characters: &tables["Characters"],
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
        stats: &tables["Stats"],
        passive_rows: &passive_rows,
    });
    println!(
        "slice5: bp_inv={} bp_trees={} starting={} class_ovr={} asc_ovr={} jewel_radii={} jewel_slots={} alt_ps={} alt_add={} quest_static={} quest_rew={}",
        s5.build_planner_inventories.len(),
        s5.build_planner_skill_trees.len(),
        s5.starting_passive_groups,
        s5.class_passive_overrides.len(),
        s5.ascendancy_passive_overrides.len(),
        s5.jewel_radii.len(),
        s5.jewel_slots.len(),
        s5.alternate_passive_skills_count,
        s5.alternate_passive_additions_count,
        s5.quest_static_rewards.len(),
        s5.quest_rewards_count
    );

    // Slice #1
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
        stats: &tables["Stats"],
    });
    let s1_diff = diff_slice1_against_pack(&s1, &pack)?;
    println!(
        "slice1 parity vs pack: gameConstants={}/{} life={}/{} dmg={}/{} armour={}/{} eva={}/{} acc={}/{} ail={}/{} poise={}/{} allyLife={}/{} allyDmg={}/{} minionLvl={}/{} minionIntrinsic={}/{}",
        s1_diff.game_constants.exact_matches, s1_diff.game_constants.pack_len,
        s1_diff.monster_life.exact_matches, s1_diff.monster_life.pack_len,
        s1_diff.monster_damage.exact_matches, s1_diff.monster_damage.pack_len,
        s1_diff.monster_armour.exact_matches, s1_diff.monster_armour.pack_len,
        s1_diff.monster_evasion.exact_matches, s1_diff.monster_evasion.pack_len,
        s1_diff.monster_accuracy.exact_matches, s1_diff.monster_accuracy.pack_len,
        s1_diff.monster_ailment_threshold.exact_matches, s1_diff.monster_ailment_threshold.pack_len,
        s1_diff.monster_poise_threshold.exact_matches, s1_diff.monster_poise_threshold.pack_len,
        s1_diff.monster_ally_life.exact_matches, s1_diff.monster_ally_life.pack_len,
        s1_diff.monster_ally_damage.exact_matches, s1_diff.monster_ally_damage.pack_len,
        s1_diff.minion_level_table.exact_matches, s1_diff.minion_level_table.pack_len,
        s1_diff.player_minion_intrinsic.exact_matches, s1_diff.player_minion_intrinsic.pack_len,
    );

    // Slice #3
    let s3 = decode_slice3(
        &Slice3Tables {
            weapon_types: &tables["WeaponTypes"],
            armour_types: &tables["ArmourTypes"],
            shield_types: &tables["ShieldTypes"],
            flasks: &tables["Flasks"],
            component_charges: &tables["ComponentCharges"],
            attr_reqs: &tables["AttributeRequirements"],
            wieldable_classes: &tables["WieldableClasses"],
            blight_recipes: &tables["BlightCraftingRecipes"],
            blight_results: &tables["BlightCraftingResults"],
            blight_items: &tables["BlightCraftingItems"],
            liquid_emotions: &tables["LiquidEmotionOutcomes"],
            essences: &tables["Essences"],
            essence_mods: &tables["EssenceMods"],
            sc_limits: &tables["SoulCoreLimits"],
            sc_types: &tables["SoulCoreTypes"],
            sc_categories: &tables["SoulCoreStatCategories"],
            inc2_crafting: &tables["Incursion2Crafting"],
            inc2_mutated: &tables["Incursion2MutatedUniqueModsClient"],
            exp2_runes: &tables["Expedition2Runes"],
            base_rows: &base_rows,
            passive_rows: &passive_rows,
        },
        &idx,
        &mut table_codecs,
    );
    println!(
        "slice3: weapons={} armours={} shields={} flasks={} charges={} attr_reqs={} anoints={} liquid_emotions={} essences={} sc_limits={} inc2={} exp2={} it_templates={}/5",
        s3.weapon_types_count,
        s3.armour_types_count,
        s3.shield_types_count,
        s3.flasks_count,
        s3.component_charges_count,
        s3.attribute_requirements_count,
        s3.instill_anoint_recipes,
        s3.liquid_emotion_outcomes_count,
        s3.essences_count,
        s3.soul_core_limits_count,
        s3.incursion2_crafting_count,
        s3.expedition2_runes_count,
        s3.sample_it_templates_parsed
    );

    // Slice #4
    let s4 = decode_slice4(
        &Slice4Tables {
            active_skills: &tables["ActiveSkills"],
            active_skill_type: &tables["ActiveSkillType"],
            active_skill_weapon_req: &tables["ActiveSkillWeaponRequirement"],
            support_gem_family: &tables["SupportGemFamily"],
            cost_types: &tables["CostTypes"],
            buff_defs: &tables["BuffDefinitions"],
            buff_templates: &tables["BuffTemplates"],
            generic_buff_auras: &tables["GenericBuffAuras"],
            shapeshift_forms: &tables["ShapeShiftForms"],
            char_shapeshift_skills: &tables["CharacterShapeshiftBasicSkills"],
            spectre_overrides: &tables["SpectreOverrides"],
            summoned_monsters: &tables["SummonedSpecificMonsters"],
            monster_resistances: &tables["MonsterResistances"],
            monster_types: &tables["MonsterTypes"],
            minion_stats: &tables["MinionStats"],
        },
        &idx,
        &pack,
        &mut table_codecs,
    )?;
    println!(
        "slice4: active_skills={} skill_types={} sup_families={} cost_types={} buffs={} buff_tpls={} shapeshift={} spectres_ovr={} mon_res={} mon_types={} minion_stats={} | Character.ot={}/{} Monster.ot={}/{}",
        s4.active_skills_count,
        s4.active_skill_types_count,
        s4.support_gem_families_count,
        s4.cost_types.len(),
        s4.buff_definitions_count,
        s4.buff_templates_count,
        s4.shapeshift_forms_count,
        s4.spectre_overrides_count,
        s4.monster_resistances_count,
        s4.monster_types_count,
        s4.minion_stats_count,
        s4.character_constants_parity.exact_matches,
        s4.character_constants_parity.pack_len,
        s4.monster_constants_parity.exact_matches,
        s4.monster_constants_parity.pack_len,
    );

    // Slice #2 (.csd + GrantedSkill passive rendering parity)
    let csd_rep = run_csd_passive_parity(&csd, &passive_rows, &gem_rows, &base_rows, &tables["Stats"], &pack)?;
    println!(
        "slice2 (.csd + GrantedSkill): files={} descs={} stats_idx={} | passive nodes exact={}/{} lines exact={}/{}",
        csd_rep.files_loaded,
        csd_rep.descriptors_loaded,
        csd_rep.stats_indexed,
        csd_rep.exact_node_stat_matches,
        csd_rep.pack_nodes_checked,
        csd_rep.exact_line_matches,
        csd_rep.total_pack_lines
    );

    if let Some(p) = &args.gem_map_out {
        let gem_map = build_ggg_gem_id_map(&schema.game_version, &gem_rows, &base_rows, &pack);
        fs::write(p, serde_json::to_string_pretty(&gem_map)? + "\n")?;
        println!("wrote gem map -> {}", p.display());
    }
    if let Some(p) = &args.report_out {
        let ext = ExtendedReport {
            slice5: s5,
            slice1_diff: s1_diff,
            slice3: s3,
            slice4: s4,
            csd_passive_parity: csd_rep,
        };
        fs::write(p, serde_json::to_string_pretty(&ext)? + "\n")?;
        println!("wrote extended report -> {}", p.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags() {
        let a = parse_cli(
            [
                "verify-pack",
                "--poe2",
                "D:/PoE2",
                "--ref",
                "ref.pack",
                "--out",
                "out.pack",
                "--gem-map-out",
                "map.json",
                "--audit-schema",
            ]
            .into_iter()
            .map(String::from),
        )
        .expect("parse");
        assert!(a.verify_pack);
        assert_eq!(a.poe2_path, PathBuf::from("D:/PoE2"));
        assert_eq!(a.pack_path, PathBuf::from("ref.pack"));
        assert_eq!(a.pack_out, Some(PathBuf::from("out.pack")));
        assert_eq!(a.gem_map_out, Some(PathBuf::from("map.json")));
        assert!(a.audit_schema);

        let b = parse_cli(
            [
                "smoke-calc",
                "--poe2",
                "D:/PoE2",
                "--build",
                "fixtures/moonlaif.char.json",
                "--ref-pack",
                "packs/poe2-0_5.pack",
                "--rules-dir",
                "packs",
            ]
            .into_iter()
            .map(String::from),
        )
        .expect("parse smoke-calc");
        assert!(b.smoke_calc);
        assert_eq!(b.build_path, PathBuf::from("fixtures/moonlaif.char.json"));
        assert_eq!(b.pack_path, PathBuf::from("packs/poe2-0_5.pack"));
        assert_eq!(b.rules_dir, Some(PathBuf::from("packs")));

        let c = parse_cli(
            [
                "verify-corpus",
                "--corpus",
                "fixtures/archetypes/corpus.json",
                "--uniques-catalog",
                "uniques.json",
                "--overlay",
                "a.json",
                "--overlay",
                "b.json",
            ]
            .into_iter()
            .map(String::from),
        )
        .expect("parse verify-corpus");
        assert!(c.verify_corpus);
        assert_eq!(c.uniques_catalog, Some(PathBuf::from("uniques.json")));
        assert_eq!(
            c.overlays,
            vec![PathBuf::from("a.json"), PathBuf::from("b.json")]
        );

        let d = parse_cli(["export-uniques".to_string()]).expect("parse export-uniques");
        assert!(d.export_uniques);
        assert!(parse_cli(["--nope".to_string()]).is_err());

        let bp = parse_cli([
            "build-pack".to_string(),
            "--poe2".to_string(),
            "E:/PoE2".to_string(),
            "--out".to_string(),
            "out.pack".to_string(),
            "--no-rules".to_string(),
        ])
        .expect("parse build-pack");
        assert!(bp.build_pack);
        assert!(bp.poe2_explicit);
        assert_eq!(bp.pack_out, Some(PathBuf::from("out.pack")));
        assert!(bp.no_rules);
        assert_eq!(bp.game_version, None);

        let versioned = parse_cli(["build-pack", "--game-version", "1.0.1"].map(String::from))
            .expect("parse --game-version");
        assert_eq!(versioned.game_version.as_deref(), Some("1.0.1"));
        assert!(parse_cli(["build-pack", "--game-version", "--out"].map(String::from)).is_err());

        let er = parse_cli([
            "export-rules".to_string(),
            "--out-dir".to_string(),
            "schemas".to_string(),
        ])
        .expect("parse export-rules");
        assert!(er.export_rules);
        assert_eq!(er.out_dir, Some(PathBuf::from("schemas")));
        assert!(parse_cli(["--help".to_string()]).expect("parse --help").help);
    }

    #[test]
    fn loads_and_embeds_minimal_deflated_rules() {
        let dir = std::env::temp_dir().join(format!("pob2-ggpk-rules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let p_json = br#"{"schema":"pob2-mods-rules/1","lists":{"formList":[{"p":"^(%d+)%% increased","v":"INC"}]}}"#;
        let c_json = br#"{"rules":{"testOpt":{"mods":[{"name":"Life","type":"BASE","value":{"kind":"num","num":10}}]}}}"#;
        let p_bin = pob2_mods::rules::RuleSet::from_bytes(p_json).unwrap().to_postcard().unwrap();
        let c_bin = pob2_calc::config::ConfigRules::from_bytes(c_json).unwrap().to_postcard().unwrap();
        let p_path = dir.join("p.p2pr.deflate");
        let c_path = dir.join("c.p2cr.deflate");
        fs::write(&p_path, deflate(&p_bin).unwrap()).unwrap();
        fs::write(&c_path, deflate(&c_bin).unwrap()).unwrap();
        assert_eq!(load_rule_payload(&p_path, "parser_rules").unwrap(), p_bin);
        assert_eq!(load_rule_payload(&c_path, "config_rules").unwrap(), c_bin);
        let _ = fs::remove_dir_all(&dir);
    }
}
