//! Live end-to-end `pob2_calc` smoke comparison: zero-PoB `Pack` (compiled straight from GGG
//! client data) vs reference `poe2-0_5.pack` on a real character build (e.g. `moonlaif.char.json`).

use crate::build_pack::{build_pack_from_client_with_overlays, BuildPackTiming};
use pob2_calc::{
    evaluate_build_phase1, evaluate_build_phase2, evaluate_full_dps, BuildOptions, FullDpsOptions,
    FullDpsSelection, GameData, Phase2Options, SkillCatalog, TreeData,
};
use pob2_data::Pack;
use pob2_mods::{ModParser, ParseStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Metrics captured from evaluating one build against one `Pack`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct EvalMetrics {
    pub class: String,
    pub ascendancy: Option<String>,
    pub level: u32,
    pub tree_version: String,
    pub allocated_nodes: usize,
    pub active_tree_nodes: usize,
    pub unparsed_tree_lines: usize,
    pub socket_groups: usize,
    pub equipped_items: usize,
    pub import_errors: usize,
    pub import_warnings: usize,
    pub eval_diagnostics: usize,
    pub sample_diagnostics: Vec<String>,
    pub stage_errors: Vec<String>,
    pub values: BTreeMap<String, f64>,
    pub eval_ms: f64,
}

/// One row of the side-by-side zero-PoB vs reference pack diff table.
#[derive(Debug, Clone, Serialize)]
pub struct MetricDiff {
    pub metric: String,
    pub zero_pob: Option<f64>,
    pub ref_pack: Option<f64>,
    pub abs_diff: Option<f64>,
    pub pct_diff: Option<f64>,
    pub exact_match: bool,
}

/// Complete smoke-calc report comparing zero-PoB pack vs reference pack.
#[derive(Debug, Clone, Serialize)]
pub struct SmokeCalcReport {
    pub build_path: String,
    pub ref_pack_path: String,
    pub rules_dir: String,
    pub build_pack_timing: BuildPackTiming,
    pub zero_pob_pack_bytes: usize,
    pub ref_pack_bytes: usize,
    pub zero_pob_eval: EvalMetrics,
    pub ref_pack_eval: EvalMetrics,
    pub diffs: Vec<MetricDiff>,
    pub top_remaining_gaps: Vec<String>,
}

/// Ordered list of side-by-side metrics reported by `smoke-calc`.
pub const SMOKE_METRICS: &[&str] = &[
    "Str",
    "Dex",
    "Int",
    "Life",
    "Mana",
    "EnergyShield",
    "Spirit",
    "SpiritReserved",
    "SpiritUnreserved",
    "Armour",
    "Evasion",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "FrostBomb_CombinedDPS",
    "Group4_MinionLife",
    "Group4_MinionDPS",
    "Group4_IL_IgniteDPS",
    "Group8_MinionLife",
    "Group8_MinionDPS",
    "Group8_IL_IgniteDPS",
    "FullDPS_4_8",
    "TotalEHP",
    "PhysicalMaximumHitTaken",
];

/// Load parser and config rule bytes from `--rules-dir`, sidecar JSON beside `--ref-pack`,
/// embedded sections inside `ref_pack`, or the committed `crates/pob2-ggpk/schemas/*.deflate` files.
// @spec CAP-01#4, CAP-01#6, CAP-01#12.2
fn resolve_rules_bytes(
    explicit: Option<&Path>,
    ref_pack: &Pack,
    ref_pack_path: &Path,
) -> Result<(Vec<u8>, Vec<u8>, String), String> {
    if let Some(dir) = explicit {
        let p = fs::read(dir.join("parser-rules.json"))
            .map_err(|e| format!("read {}: {e}", dir.join("parser-rules.json").display()))?;
        let c = fs::read(dir.join("config-rules.json"))
            .map_err(|e| format!("read {}: {e}", dir.join("config-rules.json").display()))?;
        return Ok((p, c, dir.display().to_string()));
    }
    if ref_pack.has_embedded_rules() {
        let p = ref_pack
            .embedded_parser_rules()
            .map_err(|e| e.to_string())?
            .ok_or("embedded parser_rules missing")?
            .to_vec();
        let c = ref_pack
            .embedded_config_rules()
            .map_err(|e| e.to_string())?
            .ok_or("embedded config_rules missing")?
            .to_vec();
        return Ok((p, c, format!("embedded({})", ref_pack_path.display())));
    }
    let dir = resolve_rules_dir(None, ref_pack_path)?;
    let p = fs::read(dir.join("parser-rules.json"))
        .map_err(|e| format!("read parser-rules.json: {e}"))?;
    let c = fs::read(dir.join("config-rules.json"))
        .map_err(|e| format!("read config-rules.json: {e}"))?;
    Ok((p, c, dir.display().to_string()))
}

/// Locate `parser-rules.json` and `config-rules.json` (preferring `--rules-dir`, then beside
/// `--ref-pack`, then `./packs`).
// @spec CAP-01#4, CAP-01#12.2
pub fn resolve_rules_dir(explicit: Option<&Path>, ref_pack: &Path) -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    if let Some(d) = explicit {
        candidates.push(d.to_path_buf());
    }
    if let Some(parent) = ref_pack.parent() {
        if !parent.as_os_str().is_empty() {
            candidates.push(parent.to_path_buf());
        }
    }
    candidates.push(PathBuf::from("packs"));
    for dir in &candidates {
        if dir.join("parser-rules.json").is_file() && dir.join("config-rules.json").is_file() {
            return Ok(dir.clone());
        }
    }
    Err(format!(
        "parser-rules.json / config-rules.json not found in {:?}",
        candidates
    ))
}

/// Evaluate one build JSON string against one `Pack` through Phase 1, Phase 2 (Frost Bomb group 5
/// plus minion/spectre groups 4 and 8), and Phase 5 (`FullDPS {4,8}` + `TotalEHP`), collecting
/// values and diagnostics without panicking on incomplete zero-PoB sections.
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.2
pub fn evaluate_pack_on_build(
    pack: &Pack,
    build_text: &str,
    parser: &ModParser,
    config_rules_bytes: &[u8],
) -> EvalMetrics {
    let t0 = Instant::now();
    let mut m = EvalMetrics::default();

    let doc = match pob2_model::import(build_text, Some(pack), &Default::default()) {
        Ok(d) => d,
        Err(e) => {
            m.stage_errors.push(format!("import failed: {e}"));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    m.class = doc.character.class.clone();
    m.ascendancy = doc.character.ascendancy.clone();
    m.level = doc.character.level;
    m.tree_version = doc.tree_version.clone();
    m.allocated_nodes = doc.passives.nodes.len();
    m.socket_groups = doc.groups().len();
    m.equipped_items = doc
        .active_item_set()
        .map(|s| s.slots.len())
        .unwrap_or(0);
    for d in &doc.diagnostics {
        if d.is_error() {
            m.import_errors += 1;
        } else {
            m.import_warnings += 1;
        }
        if m.sample_diagnostics.len() < 12 {
            m.sample_diagnostics
                .push(format!("[import:{}] {} ({})", d.code, d.message, d.subject));
        }
    }

    let game = match GameData::from_pack(pack).and_then(|g| g.with_config_rules_bytes(config_rules_bytes)) {
        Ok(g) => g,
        Err(e) => {
            m.stage_errors.push(format!("GameData::from_pack: {e}"));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    let tree = match TreeData::new(pack, &doc.tree_version, parser) {
        Ok(t) => t,
        Err(d) => {
            m.stage_errors
                .push(format!("TreeData::new({}): {}", doc.tree_version, d.message));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    // Phase 1: pools, attributes, defences, resistances, spirit
    let e1 = evaluate_build_phase1(pack, &game, parser, &tree, &doc, &BuildOptions::default());
    m.active_tree_nodes = e1.tree.active.len();
    m.unparsed_tree_lines = e1
        .tree
        .active
        .keys()
        .map(|&i| {
            e1.tree
                .stats(i)
                .parse
                .iter()
                .filter(|p| p.status != ParseStatus::Parsed)
                .count()
        })
        .sum();
    for d in e1.diagnostics() {
        m.eval_diagnostics += 1;
        if m.sample_diagnostics.len() < 12 {
            m.sample_diagnostics
                .push(format!("[p1:{}] {} ({})", d.code, d.message, d.subject));
        }
    }
    for k in [
        "Str",
        "Dex",
        "Int",
        "Life",
        "Mana",
        "EnergyShield",
        "Spirit",
        "Armour",
        "Evasion",
        "FireResist",
        "ColdResist",
        "LightningResist",
        "ChaosResist",
    ] {
        if let Some(v) = e1.output(k) {
            if v.is_finite() {
                m.values.insert(k.to_string(), v);
            }
        }
    }

    // Phase 2 + Phase 3 + Phase 4 + Phase 5 via SkillCatalog
    let catalog = match SkillCatalog::from_pack(pack) {
        Ok(c) => c,
        Err(e) => {
            m.stage_errors.push(format!("SkillCatalog::from_pack: {e}"));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    // Group 5 (Frost Bomb) + Spirit reservations + EHP
    let opts5 = Phase2Options {
        build: BuildOptions::default(),
        main_socket_group: Some(5),
        main_active_skill: None,
    };
    let e2_g5 = evaluate_build_phase2(pack, &game, parser, &tree, &catalog, &doc, &opts5);
    for (out_key, dest_key) in [
        ("SpiritReserved", "SpiritReserved"),
        ("SpiritUnreserved", "SpiritUnreserved"),
        ("CombinedDPS", "FrostBomb_CombinedDPS"),
        ("TotalEHP", "TotalEHP"),
        ("PhysicalMaximumHitTaken", "PhysicalMaximumHitTaken"),
    ] {
        if let Some(v) = e2_g5.output(out_key) {
            if v.is_finite() {
                m.values.insert(dest_key.to_string(), v);
            }
        }
    }
    for d in &e2_g5.diagnostics {
        m.eval_diagnostics += 1;
        if m.sample_diagnostics.len() < 12 {
            m.sample_diagnostics
                .push(format!("[p2:{}] {} ({})", d.code, d.message, d.subject));
        }
    }

    // Minion / Spectre groups 4 (PlagueBringer) and 8 (BogCorpse)
    for (grp, prefix) in [(4u32, "Group4"), (8u32, "Group8")] {
        let opts = Phase2Options {
            build: BuildOptions::default(),
            main_socket_group: Some(grp),
            main_active_skill: None,
        };
        let eg = evaluate_build_phase2(pack, &game, parser, &tree, &catalog, &doc, &opts);
        if let Some(min) = &eg.minion {
            if let Some(v) = min.get("Life").filter(|v| v.is_finite()) {
                m.values.insert(format!("{prefix}_MinionLife"), v);
            }
            if let Some(v) = min.get("CombinedDPS").filter(|v| v.is_finite()) {
                m.values.insert(format!("{prefix}_MinionDPS"), v);
            }
            if let Some(il) = min
                .derived
                .iter()
                .find(|a| a.skill_id == "InfernalLegion")
                .and_then(|a| a.outputs.get("IgniteDPS"))
                .filter(|v| v.is_finite())
            {
                m.values.insert(format!("{prefix}_IL_IgniteDPS"), il);
            }
        }
    }

    // Phase 5: Full DPS over groups {4, 8}
    let fopts = FullDpsOptions {
        selection: FullDpsSelection::Groups(vec![4, 8]),
        threads: 2,
        ..Default::default()
    };
    let full = evaluate_full_dps(pack, &game, parser, &tree, &catalog, &doc, &fopts);
    if full.full_dps.is_finite() {
        m.values.insert("FullDPS_4_8".to_string(), full.full_dps);
    }

    m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
    m
}

/// Ordered list of side-by-side metrics reported for Phase 7 archetype builds in `verify-corpus`.
pub const ARCHETYPE_METRICS: &[&str] = &[
    "Str",
    "Dex",
    "Int",
    "Life",
    "Mana",
    "EnergyShield",
    "Spirit",
    "Ward",
    "Armour",
    "Evasion",
    "EffectiveBlockChance",
    "DeflectChance",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "CombinedDPS",
    "TotalDotDPS",
    "FullDPS",
    "TotalEHP",
    "PhysicalMaximumHitTaken",
    "MinionLife",
    "MinionDPS",
    "InfernalLegion_IgniteDPS",
];

#[derive(Debug, Deserialize)]
struct CorpusFile {
    entries: Vec<CorpusEntry>,
}

#[derive(Debug, Deserialize)]
struct CorpusEntry {
    id: String,
    input: CorpusInput,
}

#[derive(Debug, Deserialize)]
struct CorpusInput {
    path: String,
}

/// Per-build parity summary inside `CorpusParityReport`.
#[derive(Debug, Clone, Serialize)]
pub struct CorpusBuildReport {
    pub id: String,
    pub path: String,
    pub class: String,
    pub ascendancy: Option<String>,
    pub level: u32,
    pub exact_metrics: usize,
    pub total_metrics: usize,
    pub zero_pob_eval: EvalMetrics,
    pub ref_pack_eval: EvalMetrics,
    pub diffs: Vec<MetricDiff>,
}

/// End-to-end multi-build parity report (`moonlaif` + all 8 Phase 7 archetypes) comparing ONE
/// zero-PoB `0.5.5h` Pack against the reference Pack.
#[derive(Debug, Clone, Serialize)]
pub struct CorpusParityReport {
    pub corpus_path: String,
    pub moonlaif_path: String,
    pub ref_pack_path: String,
    pub build_pack_timing: BuildPackTiming,
    pub zero_pob_pack_bytes: usize,
    pub ref_pack_bytes: usize,
    pub total_builds: usize,
    pub exact_builds: usize,
    pub total_metrics: usize,
    pub exact_metrics: usize,
    pub builds: Vec<CorpusBuildReport>,
}

/// Build side-by-side metric diffs from two `EvalMetrics` maps for an explicit metric list.
// @spec CAP-01#5, CAP-01#12.2
pub fn compute_metric_diffs_for(
    metrics: &[&str],
    zero: &EvalMetrics,
    refm: &EvalMetrics,
) -> Vec<MetricDiff> {
    metrics
        .iter()
        .filter_map(|&name| {
            let z = zero.values.get(name).copied();
            let r = refm.values.get(name).copied();
            if z.is_none() && r.is_none() {
                return None;
            }
            let (abs_diff, pct_diff, exact_match) = match (z, r) {
                (Some(zv), Some(rv)) => {
                    let ad = zv - rv;
                    let pd = if rv.abs() > 1e-12 {
                        Some((ad / rv.abs()) * 100.0)
                    } else if ad.abs() <= 1e-9 {
                        Some(0.0)
                    } else {
                        None
                    };
                    let eq = ad.abs() <= 1e-9 * rv.abs().max(1.0);
                    (Some(ad), pd, eq)
                }
                _ => (None, None, false),
            };
            Some(MetricDiff {
                metric: name.to_string(),
                zero_pob: z,
                ref_pack: r,
                abs_diff,
                pct_diff,
                exact_match,
            })
        })
        .collect()
}

/// Evaluate a general PoE2 build (XML or JSON) against one `Pack` across Phase 1, Phase 2 (using
/// the build's own active main socket group, plus minion stats if present), and Phase 5 `FullDPS`.
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.2
pub fn evaluate_pack_on_archetype(
    pack: &Pack,
    build_text: &str,
    parser: &ModParser,
    config_rules_bytes: &[u8],
) -> EvalMetrics {
    let t0 = Instant::now();
    let mut m = EvalMetrics::default();

    let doc = match pob2_model::import(build_text, Some(pack), &Default::default()) {
        Ok(d) => d,
        Err(e) => {
            m.stage_errors.push(format!("import failed: {e}"));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    m.class = doc.character.class.clone();
    m.ascendancy = doc.character.ascendancy.clone();
    m.level = doc.character.level;
    m.tree_version = doc.tree_version.clone();
    m.allocated_nodes = doc.passives.nodes.len();
    m.socket_groups = doc.groups().len();
    m.equipped_items = doc
        .active_item_set()
        .map(|s| s.slots.len())
        .unwrap_or(0);
    for d in &doc.diagnostics {
        if d.is_error() {
            m.import_errors += 1;
        } else {
            m.import_warnings += 1;
        }
        if m.sample_diagnostics.len() < 12 {
            m.sample_diagnostics
                .push(format!("[import:{}] {} ({})", d.code, d.message, d.subject));
        }
    }

    let game = match GameData::from_pack(pack).and_then(|g| g.with_config_rules(config_rules_bytes))
    {
        Ok(g) => g,
        Err(e) => {
            m.stage_errors.push(format!("GameData::from_pack: {e}"));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };
    let tree = match TreeData::new(pack, &doc.tree_version, parser) {
        Ok(t) => t,
        Err(d) => {
            m.stage_errors
                .push(format!("TreeData::new({}): {}", doc.tree_version, d.message));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    let e1 = evaluate_build_phase1(pack, &game, parser, &tree, &doc, &BuildOptions::default());
    m.active_tree_nodes = e1.tree.active.len();
    m.unparsed_tree_lines = e1
        .tree
        .active
        .keys()
        .map(|&i| {
            e1.tree
                .stats(i)
                .parse
                .iter()
                .filter(|p| p.status != ParseStatus::Parsed)
                .count()
        })
        .sum();
    for d in e1.diagnostics() {
        m.eval_diagnostics += 1;
        if m.sample_diagnostics.len() < 12 {
            m.sample_diagnostics
                .push(format!("[p1:{}] {} ({})", d.code, d.message, d.subject));
        }
    }
    for k in [
        "Str",
        "Dex",
        "Int",
        "Life",
        "Mana",
        "EnergyShield",
        "Spirit",
        "Ward",
        "Armour",
        "Evasion",
        "FireResist",
        "ColdResist",
        "LightningResist",
        "ChaosResist",
    ] {
        if let Some(v) = e1.output(k).filter(|v| v.is_finite()) {
            m.values.insert(k.to_string(), v);
        }
    }

    let catalog = match SkillCatalog::from_pack(pack) {
        Ok(c) => c,
        Err(e) => {
            m.stage_errors.push(format!("SkillCatalog::from_pack: {e}"));
            m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return m;
        }
    };

    let e2 = evaluate_build_phase2(
        pack,
        &game,
        parser,
        &tree,
        &catalog,
        &doc,
        &Phase2Options::default(),
    );
    for k in [
        "EffectiveBlockChance",
        "DeflectChance",
        "CombinedDPS",
        "TotalDotDPS",
        "TotalEHP",
        "PhysicalMaximumHitTaken",
    ] {
        if let Some(v) = e2.output(k).filter(|v| v.is_finite()) {
            m.values.insert(k.to_string(), v);
        }
    }
    if let Some(min) = &e2.minion {
        if let Some(v) = min.get("Life").filter(|v| v.is_finite()) {
            m.values.insert("MinionLife".to_string(), v);
        }
        if let Some(v) = min.get("CombinedDPS").filter(|v| v.is_finite()) {
            m.values.insert("MinionDPS".to_string(), v);
        }
        if let Some(il) = min
            .derived
            .iter()
            .find(|a| a.skill_id == "InfernalLegion")
            .and_then(|a| a.outputs.get("IgniteDPS"))
            .filter(|v| v.is_finite())
        {
            m.values.insert("InfernalLegion_IgniteDPS".to_string(), il);
        }
    }
    for d in &e2.diagnostics {
        m.eval_diagnostics += 1;
        if m.sample_diagnostics.len() < 12 {
            m.sample_diagnostics
                .push(format!("[p2:{}] {} ({})", d.code, d.message, d.subject));
        }
    }

    let full = evaluate_full_dps(
        pack,
        &game,
        parser,
        &tree,
        &catalog,
        &doc,
        &FullDpsOptions {
            threads: 2,
            ..Default::default()
        },
    );
    if full.full_dps.is_finite() {
        m.values.insert("FullDPS".to_string(), full.full_dps);
    }

    m.eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
    m
}

/// Build side-by-side metric diffs from two `EvalMetrics` maps.
// @spec CAP-01#5, CAP-01#12.2
pub fn compute_metric_diffs(zero: &EvalMetrics, refm: &EvalMetrics) -> Vec<MetricDiff> {
    SMOKE_METRICS
        .iter()
        .map(|&name| {
            let z = zero.values.get(name).copied();
            let r = refm.values.get(name).copied();
            let (abs_diff, pct_diff, exact_match) = match (z, r) {
                (Some(zv), Some(rv)) => {
                    let ad = zv - rv;
                    let pd = if rv.abs() > 1e-12 {
                        Some((ad / rv.abs()) * 100.0)
                    } else if ad.abs() <= 1e-9 {
                        Some(0.0)
                    } else {
                        None
                    };
                    let eq = ad.abs() <= 1e-9 * rv.abs().max(1.0);
                    (Some(ad), pd, eq)
                }
                (None, None) => (None, None, true),
                _ => (None, None, false),
            };
            MetricDiff {
                metric: name.to_string(),
                zero_pob: z,
                ref_pack: r,
                abs_diff,
                pct_diff,
                exact_match,
            }
        })
        .collect()
}

/// Rank the top structural and numeric gaps between the zero-PoB pack and reference pack.
// @spec CAP-01#5, CAP-01#12.2
pub fn diagnose_top_gaps(
    zero_pack: &Pack,
    zero: &EvalMetrics,
    refm: &EvalMetrics,
    diffs: &[MetricDiff],
) -> Vec<String> {
    let mut gaps = Vec::new();
    let syms = zero_pack.symbols();

    if zero.class != refm.class || zero.ascendancy != refm.ascendancy {
        gaps.push(format!(
            "Class/Ascendancy mismatch: zero-PoB={}/{:?} vs ref={}/{:?}",
            zero.class, zero.ascendancy, refm.class, refm.ascendancy
        ));
    }
    if zero.active_tree_nodes != refm.active_tree_nodes {
        gaps.push(format!(
            "Tree active nodes delta: zero-PoB={} vs ref={} (allocated {} vs {})",
            zero.active_tree_nodes, refm.active_tree_nodes, zero.allocated_nodes, refm.allocated_nodes
        ));
    }
    if zero.unparsed_tree_lines > refm.unparsed_tree_lines {
        gaps.push(format!(
            "Unparsed passive stat lines: zero-PoB={} vs ref={}",
            zero.unparsed_tree_lines, refm.unparsed_tree_lines
        ));
    }
    if zero_pack.skills().globals.to_json(syms).is_null() {
        gaps.push(
            "SkillsSection::globals (`SkillType`/`ModFlag`/`KeywordFlag`) is null -> gem support matching, skill flags, Frost Bomb DPS, Spirit reservation, and minion summoning cannot resolve yet"
                .into(),
        );
    }
    if zero_pack
        .skill_details()
        .map(|sd| sd.stat_map.to_json(syms).is_null())
        .unwrap_or(true)
    {
        gaps.push(
            "SkillDetailsSection::stat_map (`SkillStatMap` + per-skill `statSets`) is null -> active/support skill stats do not translate into ModDB mods yet"
                .into(),
        );
    }
    if zero_pack.monsters().minions.is_empty() {
        gaps.push(
            "MonstersSection::minions is empty & Spectre stats/reservation fields are null -> PlagueBringer (group 4) / BogCorpse (group 8) / Infernal Legion DPS are absent"
                .into(),
        );
    }
    if zero_pack
        .constants()
        .ok()
        .and_then(|c| c.get(syms, "data_lua"))
        .is_none()
    {
        gaps.push(
            "Constants `data_lua` (`misc`, `weaponTypeInfo`, `nonDamagingAilment`, `unarmedWeaponData`) & `world.bosses` absent -> defaults used for caps/EHP/ailments"
                .into(),
        );
    }
    if zero_pack.config().options.is_empty() {
        gaps.push(
            "ConfigSection::options is empty -> config toggles/quest-flag UI options not yet wired into zero-PoB pack"
                .into(),
        );
    }

    // Check bases item_type/tags/implicits differences if Phase 1 pools diverged
    let phase1_diverged: Vec<&MetricDiff> = diffs
        .iter()
        .filter(|d| !d.exact_match && d.zero_pob.is_some() && d.ref_pack.is_some())
        .collect();
    if !phase1_diverged.is_empty() {
        let mut ranked = phase1_diverged.clone();
        ranked.sort_by(|a, b| {
            let pa = a.pct_diff.map(f64::abs).unwrap_or(f64::INFINITY);
            let pb = b.pct_diff.map(f64::abs).unwrap_or(f64::INFINITY);
            pb.total_cmp(&pa)
        });
        for d in ranked.into_iter().take(6) {
            let z = d.zero_pob.unwrap_or(0.0);
            let r = d.ref_pack.unwrap_or(0.0);
            let ad = d.abs_diff.unwrap_or(0.0);
            let pd = d
                .pct_diff
                .map(|p| format!("{p:+.2}%"))
                .unwrap_or_else(|| "n/a".into());
            gaps.push(format!(
                "Metric delta {}: zero-PoB={z:.2} vs ref={r:.2} (diff={ad:+.2}, {pd})",
                d.metric
            ));
        }
    }
    if zero.import_errors > refm.import_errors || zero.import_warnings > refm.import_warnings {
        gaps.push(format!(
            "Import diagnostics: zero-PoB errors={} warnings={} vs ref errors={} warnings={}",
            zero.import_errors, zero.import_warnings, refm.import_errors, refm.import_warnings
        ));
    }
    gaps
}

/// Run end-to-end live `smoke-calc`: build zero-PoB pack from `--poe2`, evaluate `--build` on BOTH
/// zero-PoB pack and `--ref-pack`, and return the full comparison report.
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.1, CAP-01#12.2
#[allow(clippy::too_many_arguments)]
pub fn run_smoke_calc(
    poe2_dir: &Path,
    schema_path: &Path,
    build_path: &Path,
    ref_pack_path: &Path,
    rules_dir_opt: Option<&Path>,
    uniques_catalog: Option<&Path>,
    semantics_path: Option<&Path>,
    overlays: &[PathBuf],
) -> Result<SmokeCalcReport, String> {
    let ref_bytes = fs::read(ref_pack_path)
        .map_err(|e| format!("read ref pack {}: {e}", ref_pack_path.display()))?;
    let ref_pack_bytes = ref_bytes.len();
    let ref_pack =
        Pack::from_bytes(ref_bytes).map_err(|e| format!("open ref pack: {e}"))?;
    let (parser_bytes, config_bytes, rules_dir) =
        resolve_rules_bytes(rules_dir_opt, &ref_pack, ref_pack_path)?;
    let parser = ModParser::from_rules_bytes(&parser_bytes)
        .map_err(|e| format!("parse parser rules: {e:?}"))?;

    let build_text = fs::read_to_string(build_path)
        .map_err(|e| format!("read build {}: {e}", build_path.display()))?;

    let built = build_pack_from_client_with_overlays(
        poe2_dir,
        schema_path,
        uniques_catalog,
        semantics_path,
        overlays,
    )?;
    let zero_pack_bytes = built.pack_bytes.len();
    let zero_pack = Pack::from_bytes(built.pack_bytes)
        .map_err(|e| format!("open zero-PoB pack: {e}"))?;
    zero_pack
        .verify()
        .map_err(|e| format!("verify zero-PoB pack: {e}"))?;

    let zero_pob_eval = evaluate_pack_on_build(&zero_pack, &build_text, &parser, &config_bytes);
    let ref_pack_eval = evaluate_pack_on_build(&ref_pack, &build_text, &parser, &config_bytes);
    let diffs = compute_metric_diffs(&zero_pob_eval, &ref_pack_eval);
    let top_remaining_gaps =
        diagnose_top_gaps(&zero_pack, &zero_pob_eval, &ref_pack_eval, &diffs);

    Ok(SmokeCalcReport {
        build_path: build_path.display().to_string(),
        ref_pack_path: ref_pack_path.display().to_string(),
        rules_dir,
        build_pack_timing: built.timing,
        zero_pob_pack_bytes: zero_pack_bytes,
        ref_pack_bytes,
        zero_pob_eval,
        ref_pack_eval,
        diffs,
        top_remaining_gaps,
    })
}

/// Format a compact, human-readable side-by-side table for stdout.
// @spec CAP-01#5, CAP-01#12.2
pub fn format_smoke_report(rep: &SmokeCalcReport) -> String {
    let mut out = String::new();
    out.push_str("=== pob2-ggpk smoke-calc (zero-PoB 0.5.5h Pack vs reference Pack) ===\n");
    out.push_str(&format!(
        "  Build: {} | Ref pack: {} ({:.2} MB) | Zero-PoB pack: {:.2} MB (built in {:.3}s)\n",
        rep.build_path,
        rep.ref_pack_path,
        rep.ref_pack_bytes as f64 / 1_048_576.0,
        rep.zero_pob_pack_bytes as f64 / 1_048_576.0,
        rep.build_pack_timing.total_s,
    ));
    out.push_str(&format!(
        "  Zero-PoB: {}/{:?} lvl {} | active_nodes={}/{} unparsed_tree={} | items={} groups={} | import err/warn={}/{} | eval={:.1}ms\n",
        rep.zero_pob_eval.class,
        rep.zero_pob_eval.ascendancy,
        rep.zero_pob_eval.level,
        rep.zero_pob_eval.active_tree_nodes,
        rep.zero_pob_eval.allocated_nodes,
        rep.zero_pob_eval.unparsed_tree_lines,
        rep.zero_pob_eval.equipped_items,
        rep.zero_pob_eval.socket_groups,
        rep.zero_pob_eval.import_errors,
        rep.zero_pob_eval.import_warnings,
        rep.zero_pob_eval.eval_ms,
    ));
    out.push_str(&format!(
        "  Ref-Pack: {}/{:?} lvl {} | active_nodes={}/{} unparsed_tree={} | items={} groups={} | import err/warn={}/{} | eval={:.1}ms\n",
        rep.ref_pack_eval.class,
        rep.ref_pack_eval.ascendancy,
        rep.ref_pack_eval.level,
        rep.ref_pack_eval.active_tree_nodes,
        rep.ref_pack_eval.allocated_nodes,
        rep.ref_pack_eval.unparsed_tree_lines,
        rep.ref_pack_eval.equipped_items,
        rep.ref_pack_eval.socket_groups,
        rep.ref_pack_eval.import_errors,
        rep.ref_pack_eval.import_warnings,
        rep.ref_pack_eval.eval_ms,
    ));
    out.push_str(&format!(
        "\n  {:<26} {:>14} {:>14} {:>14} {:>10}\n",
        "Metric", "Zero-PoB", "Ref-Pack", "Diff", "Delta%"
    ));
    out.push_str(&format!("  {}\n", "-".repeat(82)));
    let fmt_opt = |v: Option<f64>| match v {
        Some(x) => format!("{x:.2}"),
        None => "-".into(),
    };
    for d in &rep.diffs {
        let diff_s = match d.abs_diff {
            Some(x) => format!("{x:+.2}"),
            None => "-".into(),
        };
        let pct_s = match d.pct_diff {
            Some(x) => format!("{x:+.2}%"),
            None => "-".into(),
        };
        let mark = if d.exact_match { "OK" } else { "" };
        out.push_str(&format!(
            "  {:<26} {:>14} {:>14} {:>14} {:>10} {mark}\n",
            d.metric,
            fmt_opt(d.zero_pob),
            fmt_opt(d.ref_pack),
            diff_s,
            pct_s
        ));
    }
    if !rep.zero_pob_eval.sample_diagnostics.is_empty() {
        out.push_str("\n  Zero-PoB sample diagnostics:\n");
        for diag in &rep.zero_pob_eval.sample_diagnostics {
            out.push_str(&format!("    - {diag}\n"));
        }
    }
    if !rep.zero_pob_eval.stage_errors.is_empty() {
        out.push_str("\n  Zero-PoB stage errors:\n");
        for err in &rep.zero_pob_eval.stage_errors {
            out.push_str(&format!("    - {err}\n"));
        }
    }
    out.push_str("\n  Top remaining gaps to 100% calc parity:\n");
    for (idx, g) in rep.top_remaining_gaps.iter().enumerate() {
        out.push_str(&format!("    {}. {g}\n", idx + 1));
    }
    out
}

/// Run end-to-end zero-PoB parity across `moonlaif` + all Phase 7 corpus archetypes against ONE
/// freshly compiled zero-PoB `0.5.5h` `Pack` vs `--ref-pack`.
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.1, CAP-01#12.2
#[allow(clippy::too_many_arguments)]
pub fn run_corpus_parity(
    poe2_dir: &Path,
    schema_path: &Path,
    moonlaif_path: &Path,
    corpus_path: &Path,
    ref_pack_path: &Path,
    rules_dir_opt: Option<&Path>,
    uniques_catalog: Option<&Path>,
    semantics_path: Option<&Path>,
    overlays: &[PathBuf],
) -> Result<CorpusParityReport, String> {
    let ref_bytes = fs::read(ref_pack_path)
        .map_err(|e| format!("read ref pack {}: {e}", ref_pack_path.display()))?;
    let ref_pack_bytes = ref_bytes.len();
    let ref_pack =
        Pack::from_bytes(ref_bytes).map_err(|e| format!("open ref pack: {e}"))?;
    let (parser_bytes, config_bytes, _rules_dir) =
        resolve_rules_bytes(rules_dir_opt, &ref_pack, ref_pack_path)?;
    let parser = ModParser::from_rules_bytes(&parser_bytes)
        .map_err(|e| format!("parse parser rules: {e:?}"))?;

    let built = build_pack_from_client_with_overlays(
        poe2_dir,
        schema_path,
        uniques_catalog,
        semantics_path,
        overlays,
    )?;
    let zero_pack_bytes = built.pack_bytes.len();
    let zero_pack = Pack::from_bytes(built.pack_bytes)
        .map_err(|e| format!("open zero-PoB pack: {e}"))?;
    zero_pack
        .verify()
        .map_err(|e| format!("verify zero-PoB pack: {e}"))?;

    let mut builds = Vec::new();

    // 1. Primary moonlaif benchmark (25 metrics)
    let moon_txt = fs::read_to_string(moonlaif_path)
        .map_err(|e| format!("read moonlaif {}: {e}", moonlaif_path.display()))?;
    let mz = evaluate_pack_on_build(&zero_pack, &moon_txt, &parser, &config_bytes);
    let mr = evaluate_pack_on_build(&ref_pack, &moon_txt, &parser, &config_bytes);
    let mdiffs = compute_metric_diffs(&mz, &mr);
    let mexact = mdiffs.iter().filter(|d| d.exact_match).count();
    builds.push(CorpusBuildReport {
        id: "moonlaif".into(),
        path: moonlaif_path.display().to_string(),
        class: mr.class.clone(),
        ascendancy: mr.ascendancy.clone(),
        level: mr.level,
        exact_metrics: mexact,
        total_metrics: mdiffs.len(),
        zero_pob_eval: mz,
        ref_pack_eval: mr,
        diffs: mdiffs,
    });

    // 2. All Phase 7 corpus archetypes
    let corpus_txt = fs::read_to_string(corpus_path)
        .map_err(|e| format!("read corpus {}: {e}", corpus_path.display()))?;
    let corpus: CorpusFile = serde_json::from_str(&corpus_txt)
        .map_err(|e| format!("parse corpus {}: {e}", corpus_path.display()))?;
    for entry in &corpus.entries {
        let p = Path::new(&entry.input.path);
        let txt = fs::read_to_string(p)
            .map_err(|e| format!("read archetype {} ({}): {e}", entry.id, p.display()))?;
        let az = evaluate_pack_on_archetype(&zero_pack, &txt, &parser, &config_bytes);
        let ar = evaluate_pack_on_archetype(&ref_pack, &txt, &parser, &config_bytes);
        let diffs = compute_metric_diffs_for(ARCHETYPE_METRICS, &az, &ar);
        let exact = diffs.iter().filter(|d| d.exact_match).count();
        builds.push(CorpusBuildReport {
            id: entry.id.clone(),
            path: entry.input.path.clone(),
            class: ar.class.clone(),
            ascendancy: ar.ascendancy.clone(),
            level: ar.level,
            exact_metrics: exact,
            total_metrics: diffs.len(),
            zero_pob_eval: az,
            ref_pack_eval: ar,
            diffs,
        });
    }

    let total_builds = builds.len();
    let exact_builds = builds
        .iter()
        .filter(|b| b.exact_metrics == b.total_metrics && b.total_metrics > 0)
        .count();
    let total_metrics: usize = builds.iter().map(|b| b.total_metrics).sum();
    let exact_metrics: usize = builds.iter().map(|b| b.exact_metrics).sum();

    Ok(CorpusParityReport {
        corpus_path: corpus_path.display().to_string(),
        moonlaif_path: moonlaif_path.display().to_string(),
        ref_pack_path: ref_pack_path.display().to_string(),
        build_pack_timing: built.timing,
        zero_pob_pack_bytes: zero_pack_bytes,
        ref_pack_bytes,
        total_builds,
        exact_builds,
        total_metrics,
        exact_metrics,
        builds,
    })
}

/// Format a compact multi-build parity report table for stdout.
// @spec CAP-01#5, CAP-01#12.2
pub fn format_corpus_report(rep: &CorpusParityReport) -> String {
    let mut out = String::new();
    out.push_str("=== pob2-ggpk verify-corpus (zero-PoB 0.5.5h Pack vs reference Pack) ===\n");
    out.push_str(&format!(
        "  Zero-PoB pack: {:.2} MB (built in {:.3}s) vs Ref pack: {:.2} MB | Exact builds: {}/{} | Exact metrics: {}/{}\n\n",
        rep.zero_pob_pack_bytes as f64 / 1_048_576.0,
        rep.build_pack_timing.total_s,
        rep.ref_pack_bytes as f64 / 1_048_576.0,
        rep.exact_builds,
        rep.total_builds,
        rep.exact_metrics,
        rep.total_metrics,
    ));
    out.push_str(&format!(
        "  {:<36} {:<24} {:>8} {:>12} {:>12}\n",
        "Build", "Class/Ascendancy", "Exact", "CombinedDPS", "TotalEHP"
    ));
    out.push_str(&format!("  {}\n", "-".repeat(96)));
    for b in &rep.builds {
        let cls = match &b.ascendancy {
            Some(a) => format!("{}/{}", b.class, a),
            None => b.class.clone(),
        };
        let dps = b
            .zero_pob_eval
            .values
            .get("FullDPS_4_8")
            .or_else(|| b.zero_pob_eval.values.get("CombinedDPS"))
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "-".into());
        let ehp = b
            .zero_pob_eval
            .values
            .get("TotalEHP")
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "-".into());
        let status = if b.exact_metrics == b.total_metrics {
            "OK"
        } else {
            "DELTA"
        };
        out.push_str(&format!(
            "  {:<36} {:<24} {:>3}/{:<3} {:>12} {:>12}  {status}\n",
            b.id, cls, b.exact_metrics, b.total_metrics, dps, ehp
        ));
        for d in b.diffs.iter().filter(|d| !d.exact_match) {
            out.push_str(&format!(
                "      DELTA {}: zero={:?} vs ref={:?} (diff={:?}, pct={:?})\n",
                d.metric, d.zero_pob, d.ref_pack, d.abs_diff, d.pct_diff
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.1, CAP-01#12.2
    #[test]
    fn computes_side_by_side_diffs_and_formats_report_offline() {
        let mut z = EvalMetrics {
            class: "Witch".into(),
            ascendancy: Some("Lich".into()),
            level: 97,
            active_tree_nodes: 128,
            allocated_nodes: 128,
            ..Default::default()
        };
        z.values.insert("Life".into(), 1747.0);
        z.values.insert("EnergyShield".into(), 9800.0);
        z.values.insert("FireResist".into(), 75.0);

        let mut r = z.clone();
        r.values.insert("EnergyShield".into(), 10404.0);
        r.values.insert("FullDPS_4_8".into(), 289312.37);

        let diffs = compute_metric_diffs(&z, &r);
        let life = diffs.iter().find(|d| d.metric == "Life").expect("Life");
        assert!(life.exact_match);
        assert_eq!(life.abs_diff, Some(0.0));

        let es = diffs
            .iter()
            .find(|d| d.metric == "EnergyShield")
            .expect("ES");
        assert!(!es.exact_match);
        assert_eq!(es.abs_diff, Some(-604.0));
        assert!(es.pct_diff.unwrap() < -5.0);

        let fdps = diffs
            .iter()
            .find(|d| d.metric == "FullDPS_4_8")
            .expect("FullDPS");
        assert!(!fdps.exact_match);
        assert!(fdps.zero_pob.is_none());

        let rep = SmokeCalcReport {
            build_path: "fixtures/moonlaif.char.json".into(),
            ref_pack_path: "packs/poe2-0_5.pack".into(),
            rules_dir: "packs".into(),
            build_pack_timing: BuildPackTiming {
                index_s: 1.0,
                extract_s: 0.2,
                assemble_s: 0.1,
                encode_s: 0.01,
                verify_s: 0.01,
                total_s: 1.32,
            },
            zero_pob_pack_bytes: 2_900_000,
            ref_pack_bytes: 25_000_000,
            zero_pob_eval: z,
            ref_pack_eval: r,
            diffs,
            top_remaining_gaps: vec!["SkillStatMap absent".into()],
        };
        let txt = format_smoke_report(&rep);
        assert!(txt.contains("smoke-calc"));
        assert!(txt.contains("EnergyShield"));
        assert!(txt.contains("1747.00"));
        assert!(txt.contains("SkillStatMap absent"));
    }
}
