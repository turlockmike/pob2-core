//! The calculation side of the CLI and server (CAP-11 §6.4, §5.3; CAP-08): the mod parser rules
//! (`parser-rules.json`) and config rules (`config-rules.json`) — embedded in a schema 2
//! single-file Data Pack, else shipped beside it — the
//! decoded game data, the skill catalog and one parsed tree context per tree version, plus the
//! builders of the Phase 2 `summary` (pools, defences and the main skill's offence / ailments,
//! plus the Phase 5 EHP / maximum hit taken and Full DPS roll-up), the Phase 5 `breakdown` /
//! `breakdown_tree` converters, the `config_schema` / `config_get` results and the Phase 1
//! `inspect` item facts.
//!
//! Loading the rules and parsing a tree takes seconds, so nothing here runs at engine boot:
//! [`CalcData::shared`] loads on first use and caches process-wide by `(rules dir, pack hash)`
//! (rules dir empty for embedded rules: the pack hash already covers them), so every engine in a
//! process (server listeners, parity runs) shares one immutable copy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::clock::Timer;

use pob2_calc::breakdown as bd;
use pob2_calc::config::{import_quest_rewards, ConfigContext, ConfigOption, ConfigOverrides, OptionType};
use pob2_calc::inspect::{item_details, unparsed_line_count, ItemDetail};
use pob2_calc::{FullDpsOptions, FullDpsResult, FullDpsSelection};
use pob2_calc::{evaluate_build_phase1, evaluate_build_phase2, BuildEvaluation, BuildOptions, GameData, Phase2Evaluation, Phase2Options, SkillCatalog, TreeData};
use pob2_data::{Diagnostic, Pack};
use pob2_model::{BuildDoc, ConfigValue};
use pob2_mods::ModParser;
use pob2_sdk::*;
use serde_json::{json, Value};

/// File name of the mod parser rules beside the pack.
pub const PARSER_RULES: &str = "parser-rules.json";
/// File name of the config template rules beside the pack.
pub const CONFIG_RULES: &str = "config-rules.json";

/// Directories searched for the rule files, in order: the pack's directory, `./packs`, then the
/// executable's `packs/` and own directory.
#[cfg(not(target_arch = "wasm32"))]
pub fn rules_candidates(pack_path: Option<&Path>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = pack_path {
        let dir = if p.is_dir() { p.to_path_buf() } else { p.parent().map(Path::to_path_buf).unwrap_or_default() };
        v.push(if dir.as_os_str().is_empty() { PathBuf::from(".") } else { dir });
    }
    v.push(PathBuf::from("packs"));
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.push(dir.join("packs"));
        v.push(dir);
    }
    v
}

/// First candidate directory holding `parser-rules.json`.
#[cfg(not(target_arch = "wasm32"))]
pub fn find_rules_dir(pack_path: Option<&Path>) -> Option<PathBuf> {
    rules_candidates(pack_path).into_iter().find(|d| d.join(PARSER_RULES).is_file())
}

/// Where the rules for `pack` come from: `Ok(None)` when the pack embeds them (schema 2,
/// preferred), else the first directory beside the pack holding the JSON files; `Err` with the
/// searched directories when neither exists.
#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_rules(pack: &Pack, pack_path: Option<&Path>, explicit: Option<&Path>) -> Result<Option<PathBuf>, String> {
    if pack.has_embedded_rules() {
        return Ok(None);
    }
    if let Some(d) = explicit {
        return Ok(Some(d.to_path_buf()));
    }
    find_rules_dir(pack_path).map(Some).ok_or_else(|| {
        let searched: Vec<String> = rules_candidates(pack_path).iter().map(|p| p.display().to_string()).collect();
        format!("{PARSER_RULES} not embedded in the pack and not found beside it (searched {})", searched.join(", "))
    })
}

/// Loaded rule tables, game data and parsed trees for one Data Pack.
pub struct CalcData {
    pub parser: ModParser,
    /// Parser with `poe2_extensions = true` for PoE2 1.0+ trees/rules.
    pub parser_ext: ModParser,
    pub game: GameData,
    /// Directory the rule files were read from; `None` when they came from the pack itself.
    pub rules_dir: Option<PathBuf>,
    /// Time to load the parser rules, game data and config rules.
    pub load_ms: f64,
    trees: Mutex<BTreeMap<String, Arc<TreeData>>>,
    /// The CAP-06 skill catalog, decoded on the first Phase 2 evaluation.
    catalog: OnceLock<Result<Arc<SkillCatalog>, String>>,
}

/// `pack` error for missing / unreadable rule files (`pack.rules_missing`).
pub fn rules_error(msg: String, dir: Option<&Path>) -> ErrorObject {
    ErrorObject::new(ErrorCode::Pack, msg.clone()).with_data(json!({
        "diagnostic": Diagnostic::error("pack.rules_missing", "CAP-11", "rules", msg),
        "dir": dir.map(|d| d.display().to_string()),
    }))
}

#[cfg(not(target_arch = "wasm32"))]
type Cache = Mutex<BTreeMap<(PathBuf, String), Arc<CalcData>>>;

impl CalcData {
    /// Load parser and config rules strictly from in-memory bytes (zero filesystem, `wasm32`-safe).
    /// When `parser_bytes` and `config_bytes` are both empty, reads the embedded rules from a
    /// schema 2 single-file Data Pack (CAP-11 §5.4, CAP-01 §6).
    pub fn from_bytes(pack: &Pack, parser_bytes: &[u8], config_bytes: &[u8]) -> Result<CalcData, ErrorObject> {
        let t0 = Timer::now();
        let (pb, cb) = if parser_bytes.is_empty() && config_bytes.is_empty() {
            if !pack.has_embedded_rules() {
                return Err(rules_error(
                    format!("{PARSER_RULES} / {CONFIG_RULES} not embedded in the pack and no rule bytes were supplied"),
                    None,
                ));
            }
            let pb = match pack.embedded_parser_rules() {
                Ok(Some(b)) => b,
                Ok(None) => return Err(rules_error(format!("{PARSER_RULES} section missing from the pack"), None)),
                Err(e) => return Err(rules_error(format!("embedded {PARSER_RULES}: {e}"), None)),
            };
            let cb = match pack.embedded_config_rules() {
                Ok(Some(b)) => b,
                Ok(None) => return Err(rules_error(format!("{CONFIG_RULES} section missing from the pack"), None)),
                Err(e) => return Err(rules_error(format!("embedded {CONFIG_RULES}: {e}"), None)),
            };
            (pb, cb)
        } else {
            if parser_bytes.is_empty() {
                return Err(rules_error(format!("{PARSER_RULES} bytes are empty"), None));
            }
            if config_bytes.is_empty() {
                return Err(rules_error(format!("{CONFIG_RULES} bytes are empty"), None));
            }
            (parser_bytes, config_bytes)
        };
        let parser = ModParser::from_rules_bytes(pb).map_err(|e| rules_error(format!("{PARSER_RULES}: {e:?}"), None))?;
        let parser_ext = ModParser::from_rules_bytes(pb).map_err(|e| rules_error(format!("{PARSER_RULES}: {e:?}"), None))?.with_poe2_extensions(true);
        let game = GameData::from_pack(pack)
            .and_then(|g| g.with_config_rules_bytes(cb))
            .map_err(|e| rules_error(format!("game data / {CONFIG_RULES}: {e}"), None))?;
        Ok(CalcData {
            parser,
            parser_ext,
            game,
            rules_dir: None,
            load_ms: t0.elapsed_ms(),
            trees: Mutex::new(BTreeMap::new()),
            catalog: OnceLock::new(),
        })
    }

    /// Load parser and config rules for `pack`: binary `postcard` (or JSON) rules embedded in the
    /// pack itself (schema 2 single-file pack), else external JSON files from `dir` (older packs).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load(pack: &Pack, dir: Option<&Path>) -> Result<CalcData, ErrorObject> {
        let t0 = Timer::now();
        let embedded = pack.has_embedded_rules();
        let dir = if embedded { None } else { dir };
        let mut data = if embedded {
            Self::from_bytes(pack, &[], &[])?
        } else {
            let dir = dir.ok_or_else(|| rules_error(format!("{PARSER_RULES} not embedded in the pack and no rules directory given"), None))?;
            let parser_bytes = std::fs::read(dir.join(PARSER_RULES))
                .map_err(|e| rules_error(format!("cannot read {}: {e}", dir.join(PARSER_RULES).display()), Some(dir)))?;
            let config_bytes = std::fs::read(dir.join(CONFIG_RULES))
                .map_err(|e| rules_error(format!("cannot read {}: {e}", dir.join(CONFIG_RULES).display()), Some(dir)))?;
            Self::from_bytes(pack, &parser_bytes, &config_bytes).map_err(|mut err| {
                if let Some(d) = err.data.as_mut().and_then(Value::as_object_mut) {
                    d.insert("dir".to_owned(), json!(dir.display().to_string()));
                }
                err
            })?
        };
        data.rules_dir = dir.map(Path::to_path_buf);
        data.load_ms = t0.elapsed_ms();
        Ok(data)
    }

    /// This data without the rules and actors Path of Building does not have, to compare
    /// whole-build totals with it ([`GameData::pob_model`]). For the parity gate only.
    pub fn into_pob_model(mut self) -> CalcData {
        self.parser_ext = self.parser_ext.with_poe2_extensions(false);
        self.game.pob_model = true;
        self
    }

    /// Process-wide shared [`CalcData`] for `(dir, pack)`, loaded on first use (`dir` is ignored
    /// when the pack embeds its rules).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn shared(pack: &Pack, dir: Option<&Path>) -> Result<Arc<CalcData>, ErrorObject> {
        static CACHE: OnceLock<Cache> = OnceLock::new();
        let dir = if pack.has_embedded_rules() { None } else { dir };
        let key = (dir.map(Path::to_path_buf).unwrap_or_default(), pack.pack_hash().to_owned());
        let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = c.get(&key) {
            return Ok(Arc::clone(d));
        }
        let d = Arc::new(CalcData::load(pack, dir)?);
        c.insert(key, Arc::clone(&d));
        Ok(d)
    }

    /// `"embedded"` or the rules directory, for diagnostics and selftest output.
    pub fn rules_source(&self) -> String {
        self.rules_dir.as_ref().map_or_else(|| "embedded".to_owned(), |d| d.display().to_string())
    }

    /// Whether `version` is a PoE2 `1_0`+ tree label.
    pub fn is_v1_tree(version: &str) -> bool {
        version.split('_').next().and_then(|s| s.parse::<u32>().ok()).is_some_and(|m| m >= 1)
    }

    /// Parser selected for `tree_version` and optional `rules` override (`parser_ext` for 1.0+,
    /// static PoB2 `parser` for 0.5).
    pub fn parser_for(&self, tree_version: &str, rules: Option<pob2_calc::RulesVersion>) -> &ModParser {
        if Self::is_v1_tree(tree_version) || rules == Some(pob2_calc::RulesVersion::V1_0) {
            &self.parser_ext
        } else {
            &self.parser
        }
    }

    /// The parsed tree context of `version` (built once).
    pub fn tree(&self, pack: &Pack, version: &str) -> Result<Arc<TreeData>, ErrorObject> {
        let mut trees = self.trees.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = trees.get(version) {
            return Ok(Arc::clone(t));
        }
        let parser = self.parser_for(version, None);
        let t = Arc::new(TreeData::new(pack, version, parser).map_err(|d| {
            ErrorObject::not_found(format!("tree version {version} is not in the Data Pack")).with_data(json!({ "diagnostic": d }))
        })?);
        trees.insert(version.to_owned(), Arc::clone(&t));
        Ok(t)
    }

    /// End-to-end Phase 1 evaluation of `doc`.
    pub fn evaluate(&self, pack: &Pack, doc: &BuildDoc, opts: &BuildOptions) -> Result<BuildEvaluation, ErrorObject> {
        let tree = self.tree(pack, &doc.tree_version)?;
        let parser = self.parser_for(&doc.tree_version, opts.perform.rules);
        Ok(evaluate_build_phase1(pack, &self.game, parser, &tree, doc, opts))
    }

    /// The pack's skill catalog (decoded once; `pack` error with `pack.skills_invalid` when the
    /// pack's skill section does not decode).
    pub fn catalog(&self, pack: &Pack) -> Result<Arc<SkillCatalog>, ErrorObject> {
        let load = || {
            let mut cat = SkillCatalog::from_pack(pack)?;
            cat.pob_model = self.game.pob_model;
            Ok(Arc::new(cat))
        };
        self.catalog.get_or_init(load).clone().map_err(|e| {
            let msg = format!("skill catalog: {e}");
            ErrorObject::new(ErrorCode::Pack, msg.clone()).with_data(json!({ "diagnostic": Diagnostic::error("pack.skills_invalid", "CAP-11", "skills", msg) }))
        })
    }

    /// End-to-end Phase 2 evaluation of `doc`: pools, defences and the main skill's offence and
    /// ailments ([`evaluate_build_phase2`]).
    pub fn evaluate_phase2(&self, pack: &Pack, doc: &BuildDoc, opts: &Phase2Options) -> Result<Phase2Evaluation, ErrorObject> {
        let tree = self.tree(pack, &doc.tree_version)?;
        let cat = self.catalog(pack)?;
        let parser = self.parser_for(&doc.tree_version, opts.build.perform.rules);
        Ok(evaluate_build_phase2(pack, &self.game, parser, &tree, &cat, doc, opts))
    }

    /// Full DPS of `doc` (`calcs.calcFullDPS`): every selected socket group's active skills
    /// evaluated as their own pass and merged in list order ([`pob2_calc::evaluate_full_dps`]).
    pub fn evaluate_full_dps(&self, pack: &Pack, doc: &BuildDoc, opts: &FullDpsOptions) -> Result<FullDpsResult, ErrorObject> {
        let tree = self.tree(pack, &doc.tree_version)?;
        let cat = self.catalog(pack)?;
        let parser = self.parser_for(&doc.tree_version, opts.build.perform.rules);
        Ok(pob2_calc::evaluate_full_dps(pack, &self.game, parser, &tree, &cat, doc, opts))
    }

    /// Breakdown of `stat` for `actor` (`player` default, `minion`) on one Phase 2 evaluation of
    /// `doc` ([`pob2_calc::breakdown::breakdown`]): the formula tree with its CAP-03 rows and
    /// provenance.
    pub fn evaluate_breakdown(&self, pack: &Pack, doc: &BuildDoc, opts: &Phase2Options, stat: &str, actor: Option<&str>) -> Result<bd::BreakdownEval, ErrorObject> {
        let tree = self.tree(pack, &doc.tree_version)?;
        let cat = self.catalog(pack)?;
        let parser = self.parser_for(&doc.tree_version, opts.build.perform.rules);
        Ok(bd::breakdown(pack, &self.game, parser, &tree, &cat, doc, opts, stat, actor))
    }
}

/// v0 `--config k=v` coercion: `true` / `false`, numbers, else the string.
pub fn coerce_config(s: &str) -> ConfigValue {
    match s {
        "true" => ConfigValue::Bool(true),
        "false" => ConfigValue::Bool(false),
        _ => match s.parse::<f64>() {
            Ok(n) if n.is_finite() => ConfigValue::Number(n),
            _ => ConfigValue::String(s.to_owned()),
        },
    }
}

/// Ruleset override (`"0.5"` / `"1.0"`): explicit query param, else `POB2_RULES` env var.
pub fn summary_rules(p: &SummaryParams) -> Result<Option<pob2_calc::RulesVersion>, ErrorObject> {
    let raw = p
        .rules_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("POB2_RULES").ok().filter(|s| !s.trim().is_empty()));
    raw.as_deref()
        .map(pob2_calc::RulesVersion::parse)
        .transpose()
        .map_err(ErrorObject::bad_args)
}

/// JSON config value → BuildDoc config value (`null` resets the var to its default).
pub fn json_config(v: &Value) -> Result<Option<ConfigValue>, String> {
    Ok(match v {
        Value::Null => None,
        Value::Bool(b) => Some(ConfigValue::Bool(*b)),
        Value::Number(n) => Some(ConfigValue::Number(n.as_f64().ok_or("config number out of range")?)),
        Value::String(s) => Some(ConfigValue::String(s.clone())),
        other => return Err(format!("config values are bool, number, string or null, got {other}")),
    })
}

/// Per-query config overrides of a summary: the preset bundle, then `config` vars.
pub fn summary_overrides(p: &SummaryParams) -> Result<ConfigOverrides, ErrorObject> {
    let mut ov = match &p.preset {
        Some(name) => ConfigOverrides::preset(name).map_err(|d| ErrorObject::bad_args(d.message.clone()).with_data(json!({ "diagnostic": d })))?,
        None => ConfigOverrides::default(),
    };
    for (k, v) in p.config.iter().flatten() {
        let cv = json_config(v).map_err(|e| ErrorObject::bad_args(format!("config {k}: {e}")))?;
        ov.values.insert(k.clone(), cv);
    }
    Ok(ov)
}

/// The main socket group a summary evaluates: `main` (index or gem / label substring) resolved
/// against `doc`, else the BuildDoc's own.
pub fn summary_main(doc: &BuildDoc, p: &SummaryParams) -> Result<u32, ErrorObject> {
    match &p.main {
        Some(v) => GroupRef::from_value(v)?.resolve(doc),
        None => Ok(doc.selection.main_socket_group),
    }
}

/// The `summary.player` keys of a query: exactly `fields` when given, else the v0 keys
/// ([`SUMMARY_PLAYER_KEYS`]) followed by the remaining offence / ailment keys
/// ([`SUMMARY_OFFENCE_KEYS`]), the remaining Phase 3 reservation / recovery / charge keys
/// ([`SUMMARY_PHASE3_KEYS`]) and the remaining Phase 5 EHP / max-hit / Full DPS keys
/// ([`SUMMARY_PHASE5_KEYS`]), each key once.
pub fn summary_keys(p: &SummaryParams) -> Vec<String> {
    match &p.fields {
        Some(f) => f.clone(),
        None => {
            let mut keys: Vec<String> = Vec::new();
            for k in SUMMARY_PLAYER_KEYS.iter().chain(SUMMARY_OFFENCE_KEYS.iter()).chain(SUMMARY_PHASE3_KEYS.iter()).chain(SUMMARY_PHASE5_KEYS.iter()) {
                if !keys.iter().any(|x| x == k) {
                    keys.push((*k).to_owned());
                }
            }
            keys
        }
    }
}

/// Active-node stat lines of the effective tree that are not fully parsed.
fn unparsed_tree_lines(e: &BuildEvaluation) -> usize {
    e.tree.active.keys().map(|&i| e.tree.stats(i).parse.iter().filter(|p| p.status != pob2_mods::ParseStatus::Parsed).count()).sum()
}

/// The Phase 4 members of a summary (CAP-11 §6.4; CAP-07 §6.5, §6.6, §10): `minion` — the main
/// skill's minion actor ([`SUMMARY_MINION_ID_KEYS`] then every [`SUMMARY_MINION_KEYS`] output the
/// engine produces) — and `infernalLegionIgniteDPS`, the `IgniteDPS` (× count) of the minion's
/// Infernal Legion derived actors, reported beside and never added to `minion.CombinedDPS`.
/// `None` / `None` when the main skill summons no minion. A non-finite value is `null` (the IL
/// member omitted) with `output.non_finite`.
pub fn minion_summary(e2: &Phase2Evaluation, diagnostics: &mut Vec<Diagnostic>) -> (Option<BTreeMap<String, Value>>, Option<f64>) {
    let Some(m) = &e2.minion else { return (None, None) };
    let mut non_finite = |path: String| diagnostics.push(Diagnostic::warning("output.non_finite", "CAP-11", path, "non-finite value emitted as null"));
    let mut out = BTreeMap::new();
    out.insert("MinionType".to_owned(), json!(m.actor.template.id));
    out.insert("MinionName".to_owned(), json!(m.actor.template.name));
    let level = m.actor.level;
    if !level.is_finite() {
        non_finite("minion.MinionLevel".to_owned());
    }
    out.insert("MinionLevel".to_owned(), if level.is_finite() { json!(level) } else { Value::Null });
    for k in SUMMARY_MINION_KEYS {
        match m.get(k) {
            Some(v) if v.is_finite() => {
                out.insert(k.to_owned(), json!(v));
            }
            Some(_) => {
                non_finite(format!("minion.{k}"));
                out.insert(k.to_owned(), Value::Null);
            }
            None => {}
        }
    }
    let il: Vec<f64> = m.derived.iter().filter(|a| a.skill_id == "InfernalLegion").map(|a| a.outputs.get("IgniteDPS").unwrap_or(0.0) * a.count).collect();
    let il_dps = match il.is_empty() {
        true => None,
        false => {
            let v: f64 = il.iter().sum();
            if !v.is_finite() {
                non_finite("infernalLegionIgniteDPS".to_owned());
            }
            Some(v).filter(|v| v.is_finite())
        }
    };
    (Some(out), il_dps)
}

/// The CAP-11 §6.4 `summary` of a query. `player` holds the Phase 2 outputs ([`summary_keys`]):
/// pools, defences (EHP, maximum hit taken) and attributes plus the main skill's offence and
/// ailments (`e2`); `e1` (the Phase 1 evaluation of the same query) supplies the item and tree
/// lines behind `unparsed_count`. `full` (the Full DPS roll-up, when the query selects groups or
/// the build flags any) supplies `FullDPS` / `FullDotDPS` and the `fullDPS` rows. A requested
/// `fields` key the engine does not produce is reported as `output.field_unknown`; absent v0
/// keys as one `calc.output_unavailable` info. A non-finite value is `null` with
/// `output.non_finite`.
#[allow(clippy::too_many_arguments)]
pub fn summary(
    e1: &BuildEvaluation,
    e2: &Phase2Evaluation,
    items: &[ItemDetail],
    build: BuildSummaryRef,
    identity: Identity,
    pack_hash: &str,
    p: &SummaryParams,
    full: Option<&FullDpsResult>,
) -> SummaryResult {
    let mut diagnostics = e2.diagnostics.clone();
    let mut player = BTreeMap::new();
    let mut missing = Vec::new();
    let value_of = |k: &str| match (k, full) {
        ("FullDPS", Some(f)) => Some(f.full_dps),
        ("FullDotDPS", Some(f)) => Some(f.full_dot_dps),
        ("AllDPS", _) => {
            let p_dps = e2.output("CombinedDPS").or_else(|| e2.output("TotalDPS"));
            let m_dps = e2
                .minion
                .as_ref()
                .and_then(|m| m.get("CombinedDPS").or_else(|| m.get("TotalDPS")));
            Some(
                p_dps.filter(|v| v.is_finite()).unwrap_or(0.0)
                    + m_dps.filter(|v| v.is_finite()).unwrap_or(0.0),
            )
        }
        ("MinionTotalDPS", _) => {
            let m_dps = e2
                .minion
                .as_ref()
                .and_then(|m| m.get("TotalDPS").or_else(|| m.get("CombinedDPS")));
            Some(m_dps.filter(|v| v.is_finite()).unwrap_or(0.0))
        }
        _ => e2.output(k),
    };
    for k in summary_keys(p) {
        match value_of(&k) {
            Some(v) if v.is_finite() => {
                player.insert(k, Some(v));
            }
            Some(_) => {
                diagnostics.push(Diagnostic::warning("output.non_finite", "CAP-11", format!("player.{k}"), "non-finite value emitted as null"));
                player.insert(k, None);
            }
            None if p.fields.is_some() => {
                diagnostics.push(Diagnostic::warning("output.field_unknown", "CAP-11", format!("player.{k}"), format!("{k} is not produced for this build / main skill")));
            }
            None if SUMMARY_PLAYER_KEYS.contains(&k.as_str()) => missing.push(k),
            None => {}
        }
    }
    if !missing.is_empty() {
        diagnostics.push(
            Diagnostic::info("calc.output_unavailable", "CAP-08", "summary", format!("{} v0 player keys are not produced by this engine", missing.len())).with_data(json!({ "keys": missing })),
        );
    }
    if let Some(f) = full {
        for d in &f.diagnostics {
            if !diagnostics.iter().any(|x| x.code == d.code && x.subject == d.subject && x.message == d.message) {
                diagnostics.push(d.clone());
            }
        }
    }
    let full_dps = full.map(|f| full_dps_rows(f).iter().map(|r| serde_json::to_value(r).unwrap_or(Value::Null)).collect());
    let (minion, infernal_legion_ignite_dps) = minion_summary(e2, &mut diagnostics);
    let overrides: BTreeMap<String, Value> = p.config.clone().unwrap_or_default();
    let unsupported_hooks = e2.unsupported_hooks();
    let player_spirit = e2.output("Spirit").unwrap_or(0.0);
    let reservations: Vec<Value> = e2
        .reservations
        .iter()
        .map(|r| {
            let spirit_total = r.reservation.spirit.flat
                + if r.reservation.spirit.percent > 0.0 {
                    (player_spirit * r.reservation.spirit.percent / 100.0).ceil()
                } else {
                    0.0
                };
            let count = r.reservation.spirit.count.unwrap_or(1.0).max(1.0);
            let spirit_each = if spirit_total > 0.0 {
                (spirit_total / count * 10.0).round() / 10.0
            } else {
                0.0
            };
            json!({
                "group": r.group,
                "skillId": r.skill_id,
                "name": r.name,
                "count": count,
                "spiritTotal": spirit_total,
                "spiritEach": spirit_each,
                "spirit": { "flat": r.reservation.spirit.flat, "percent": r.reservation.spirit.percent },
                "mana": { "flat": r.reservation.mana.flat, "percent": r.reservation.mana.percent },
                "life": { "flat": r.reservation.life.flat, "percent": r.reservation.life.percent },
            })
        })
        .collect();
    SummaryResult {
        schema: SCHEMA.to_owned(),
        pack_hash: Some(pack_hash.to_owned()),
        identity,
        build,
        player,
        minion,
        full_dps,
        infernal_legion_ignite_dps,
        reservations,
        unparsed_count: (unparsed_line_count(items) + unparsed_tree_lines(e1)) as u32,
        unsupported_hooks,
        checks: None,
        config: SummaryConfig { preset: p.preset.clone(), context_hash: format!("{:016x}", e2.config.context_hash), overrides },
        diagnostics,
    }
}

/// Collect all unparsed item, tree, and gem modifier lines directly for `summary.checks.unread_lines`.
fn collect_unread_lines(e1: &BuildEvaluation, e2: &Phase2Evaluation, items: &[ItemDetail]) -> Vec<UnreadLine> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut push = |source: String, line: String| {
        let line = line.trim().to_owned();
        if line.is_empty() {
            return;
        }
        if seen.insert((source.clone(), line.clone())) {
            out.push(UnreadLine { source, line });
        }
    };
    for it in items {
        for l in &it.lines {
            if l.parse_status != "parsed" {
                push(format!("item:{}", it.slot), l.text.clone());
            }
        }
    }
    for &idx in e1.tree.active.keys() {
        let hash = e1.tree.ctx.graph.hash(idx);
        let name = &e1.tree.ctx.graph.node(idx).name;
        for p in &e1.tree.stats(idx).parse {
            if p.status != pob2_mods::ParseStatus::Parsed {
                push(format!("tree:{hash}:{name}"), p.line.clone());
            }
        }
    }
    for d in &e2.diagnostics {
        if d.code == "skill.stat_unmapped" {
            push(format!("gem:{}", d.subject), d.message.clone());
        }
    }
    out
}

/// Gather lowercased enabled gem names + active item/tree lines + parsed mod names to verify
/// whether ticked PoB-warrior `<Config>` checkboxes have an actual in-build generator.
struct BuildSourceCorpus {
    texts: Vec<String>,
    mod_names: std::collections::BTreeSet<String>,
    gem_names: Vec<String>,
}

impl BuildSourceCorpus {
    fn from_build(doc: &BuildDoc, e1: &BuildEvaluation, items: &[ItemDetail]) -> Self {
        let mut texts = Vec::new();
        let mut mod_names = std::collections::BTreeSet::new();
        let mut gem_names = Vec::new();
        for g in doc.groups().iter().filter(|g| g.enabled) {
            for gem in g.gems.iter().filter(|gem| gem.enabled) {
                if !gem.name_spec.trim().is_empty() {
                    let low = gem.name_spec.to_ascii_lowercase();
                    gem_names.push(low.clone());
                    texts.push(low);
                }
            }
        }
        for it in items.iter().filter(|i| i.active) {
            for l in &it.lines {
                texts.push(l.text.to_ascii_lowercase());
            }
        }
        for &idx in e1.tree.active.keys() {
            for l in &e1.tree.stats(idx).lines {
                texts.push(l.to_ascii_lowercase());
            }
            for m in &e1.tree.stats(idx).mods {
                mod_names.insert(m.name.clone());
            }
        }
        for m in &e1.equipment.item_mods {
            mod_names.insert(m.name.clone());
        }
        Self { texts, mod_names, gem_names }
    }

    fn has_text_matching(&self, pred: impl Fn(&str) -> bool) -> bool {
        self.texts.iter().any(|t| pred(t))
    }

    fn has_mod(&self, names: &[&str]) -> bool {
        names.iter().any(|n| self.mod_names.contains(*n))
    }

    fn has_gem_containing(&self, needles: &[&str]) -> bool {
        self.gem_names.iter().any(|g| needles.iter().any(|n| g.contains(n)))
    }
}

/// Detect PoB-warrior `<Config>` checkboxes/multipliers ticked without any enabled skill, item,
/// or passive source generating them.
fn detect_padding_flags(doc: &BuildDoc, e1: &BuildEvaluation, e2: &Phase2Evaluation, items: &[ItemDetail]) -> Vec<PaddingFlag> {
    let cfg = &e2.config;
    let corpus = BuildSourceCorpus::from_build(doc, e1, items);
    let mut flags = Vec::new();

    let is_bool_on = |var: &str| {
        cfg.user_set.contains(var) && matches!(cfg.input.get(var), Some(ConfigValue::Bool(true)))
    };

    // 1. conditionEnemyShocked
    if is_bool_on("conditionEnemyShocked") {
        let shock_chance = e2.offence.output.get("ShockChance").unwrap_or(0.0);
        let lightning_hit = e2.offence.output.get("LightningAverage").unwrap_or(0.0) > 0.0
            || e2.minion.as_ref().and_then(|m| m.get("LightningAverage")).unwrap_or(0.0) > 0.0;
        let has_src = shock_chance > 0.0
            || lightning_hit
            || corpus.has_mod(&["ShockChance", "AllDamageCanShock", "ShockedGroundTrailDuration"])
            || corpus.has_gem_containing(&["shock", "lightning", "spark", "arc", "ball lightning", "storm", "voltaic", "tempest", "herald of thunder", "skeletal storm mage"])
            || corpus.has_text_matching(|t| {
                t.contains("shocked ground")
                    || t.contains("chance to shock")
                    || t.contains("always shock")
                    || t.contains("damage can shock")
                    || t.contains("lightning damage")
            });
        if !has_src {
            flags.push(PaddingFlag {
                var: "conditionEnemyShocked".into(),
                value: json!(true),
                reason: "Enemy Shocked is ticked, but no enabled skill, item, or passive appears to deal Lightning damage or inflict Shock".into(),
            });
        }
    }

    // 2. multiplierRage
    if cfg.user_set.contains("multiplierRage") {
        if let Some(ConfigValue::Number(n)) = cfg.input.get("multiplierRage") {
            if *n > 0.0 {
                let has_src = corpus.has_mod(&["RageOnHit", "RageRegen", "AlliesGainRage", "RageOnMeleeHit"])
                    || corpus.has_gem_containing(&["rage", "berserk", "raging cry", "ancestral cry"])
                    || corpus.has_text_matching(|t| {
                        t.contains("rage") && (t.contains("gain") || t.contains("grant") || t.contains("regenerate") || t.contains("per second") || t.contains("on hit") || t.contains("on melee"))
                    });
                if !has_src {
                    flags.push(PaddingFlag {
                        var: "multiplierRage".into(),
                        value: json!(*n),
                        reason: format!("Rage is set to {n}, but no enabled skill, item, or passive appears to generate Rage"),
                    });
                }
            }
        }
    }

    // 3. conditionFullEnergyShield
    if is_bool_on("conditionFullEnergyShield") {
        let es = e2.player.get("EnergyShield").unwrap_or(0.0);
        if es <= 0.0 {
            flags.push(PaddingFlag {
                var: "conditionFullEnergyShield".into(),
                value: json!(true),
                reason: "Full Energy Shield is ticked, but the character has 0 maximum Energy Shield".into(),
            });
        } else {
            let es_regen = e2.player.get("EnergyShieldRegenRecovery").unwrap_or(0.0);
            let has_sustain = es_regen > 0.0
                || corpus.has_mod(&["EnergyShieldLeech", "SacrificeESDoesNotInterruptRecharge", "GhostReaver", "ZealotsOath"])
                || corpus.has_text_matching(|t| {
                    t.contains("always on full energy shield")
                        || t.contains("leech energy shield")
                        || t.contains("energy shield recharge is not interrupted")
                        || t.contains("regenerate") && t.contains("energy shield")
                });
            if !has_sustain {
                flags.push(PaddingFlag {
                    var: "conditionFullEnergyShield".into(),
                    value: json!(true),
                    reason: "Full Energy Shield is ticked, but no continuous ES regen, ES leech, or uninterruptible recharge source was found".into(),
                });
            }
        }
    }

    // 4. conditionKilledRecently
    if is_bool_on("conditionKilledRecently") {
        let has_src = corpus.has_text_matching(|t| {
            t.contains("writhing jar")
                || t.contains("worms")
                || t.contains("kills count as your kills")
                || t.contains("counts as you killing")
        });
        if !has_src {
            flags.push(PaddingFlag {
                var: "conditionKilledRecently".into(),
                value: json!(true),
                reason: "Killed Recently is ticked; no on-kill/worm/ally-kill-attribution generator was found (unreliable vs single-target bosses)".into(),
            });
        }
    }

    // 5. Charges: usePowerCharges / useFrenzyCharges / useEnduranceCharges
    for (var, charge_word, mod_hints, gem_hints) in [
        (
            "usePowerCharges",
            "power charge",
            &["PowerChargeOnCritChance", "PowerChargeOnKillChance", "GainPowerCharge", "PowerChargesMin"][..],
            &["profane ritual", "siphoning strike", "killing palm", "lingering illusion", "charge profusion", "resonance"][..],
        ),
        (
            "useFrenzyCharges",
            "frenzy charge",
            &["FrenzyChargeOnCritChance", "FrenzyChargeOnKillChance", "GainFrenzyCharge", "FrenzyChargesMin"][..],
            &["combat frenzy", "cull the weak", "sniper's mark", "snipers mark", "charge profusion", "resonance"][..],
        ),
        (
            "useEnduranceCharges",
            "endurance charge",
            &["EnduranceChargeOnCritChance", "EnduranceChargeOnKillChance", "GainEnduranceCharge", "EnduranceChargesMin"][..],
            &["enduring cry", "break endurance", "charge profusion", "resonance", "armour explosion"][..],
        ),
    ] {
        if is_bool_on(var) {
            let has_src = corpus.has_mod(mod_hints)
                || corpus.has_gem_containing(gem_hints)
                || corpus.has_text_matching(|t| {
                    t.contains(charge_word)
                        && (t.contains("gain")
                            || t.contains("generate")
                            || t.contains("grant")
                            || t.contains("minimum")
                            || t.contains("on crit")
                            || t.contains("on kill")
                            || t.contains("on block")
                            || t.contains("on heavy stun")
                            || t.contains("every "))
                });
            if !has_src {
                flags.push(PaddingFlag {
                    var: var.into(),
                    value: json!(true),
                    reason: format!("{var} is ticked, but no enabled skill, item, or passive appears to generate {charge_word}s"),
                });
            }
        }
    }

    flags
}

/// Build pre-flight honesty checks (`summary.checks`): zero-damage fallback dealers, PoB-warrior
/// padding flags, and direct unread item/tree/gem lines.
#[allow(clippy::too_many_arguments)]
pub fn build_summary_checks(
    doc: &BuildDoc,
    e1: &BuildEvaluation,
    e2: &Phase2Evaluation,
    items: &[ItemDetail],
    main_group: u32,
    main_skill: Option<&str>,
    full: Option<&FullDpsResult>,
    all_dealers: Option<&FullDpsResult>,
) -> SummaryChecks {
    let p_dps = e2
        .output("CombinedDPS")
        .or_else(|| e2.output("TotalDPS"))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let m_dps = e2
        .minion
        .as_ref()
        .and_then(|m| m.get("CombinedDPS").or_else(|| m.get("TotalDPS")))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let main_dps = p_dps + m_dps;

    let zero_damage = if main_dps <= 0.0 {
        let src = all_dealers.or(full);
        let mut dealers: Vec<DamageDealer> = src
            .map(|f| {
                f.skills
                    .iter()
                    .filter(|s| s.dps.is_finite() && s.dps > 0.0 && !s.is_derived)
                    .map(|s| DamageDealer {
                        group: s.group,
                        name: s.name.clone(),
                        dps: (s.dps * 100.0).round() / 100.0,
                        is_minion: s.is_minion,
                    })
                    .collect()
            })
            .unwrap_or_default();
        dealers.sort_by(|a, b| {
            b.dps
                .partial_cmp(&a.dps)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.group.cmp(&b.group))
        });
        dealers.truncate(8);
        Some(ZeroDamageCheck {
            main_group,
            main_skill: main_skill.map(str::to_owned),
            dealers,
        })
    } else {
        None
    };

    SummaryChecks {
        zero_damage,
        padding_flags: detect_padding_flags(doc, e1, e2, items),
        unread_lines: collect_unread_lines(e1, e2, items),
    }
}

// ---------------------------------------------------------------------------
// Full DPS (CAP-11 §6.4, §7.2; CAP-08 §6.6)
// ---------------------------------------------------------------------------

/// A JSON Full DPS selector (`summary.fulldps`): `"all"`, `"none"`, an array of 1-based group
/// indices (numbers or digit strings) or a comma-separated string of them; `bad_args` otherwise.
pub fn fulldps_selection(v: &Value) -> Result<FullDpsSelection, ErrorObject> {
    let bad = || ErrorObject::bad_args(format!("fulldps must be \"all\", \"none\" or 1-based group indices, got {v}"));
    let index = |x: &Value| -> Result<u32, ErrorObject> {
        let n = match x {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        };
        n.filter(|n| (1..=u64::from(u32::MAX)).contains(n)).map(|n| n as u32).ok_or_else(bad)
    };
    match v {
        Value::String(s) if s.trim().eq_ignore_ascii_case("all") => Ok(FullDpsSelection::All),
        Value::String(s) if s.trim().eq_ignore_ascii_case("none") => Ok(FullDpsSelection::None),
        Value::String(s) => s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(|x| index(&json!(x))).collect::<Result<Vec<_>, _>>().map(FullDpsSelection::Groups),
        Value::Array(a) => a.iter().map(index).collect::<Result<Vec<_>, _>>().map(FullDpsSelection::Groups),
        _ => Err(bad()),
    }
}

/// `not_found` when a selected group index is not a socket group of `doc`.
pub fn check_fulldps_groups(doc: &BuildDoc, sel: &FullDpsSelection) -> Result<(), ErrorObject> {
    let n = doc.groups().len() as u32;
    match sel {
        FullDpsSelection::Groups(g) => match g.iter().find(|i| **i == 0 || **i > n) {
            Some(i) => Err(ErrorObject::not_found(format!("no socket group {i}")).with_data(json!({ "group": i, "groups": n }))),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// The Full DPS selection of a summary query: `fulldps` when given, else the build's own
/// `includeInFullDPS` flags when any group sets one, else `None` (Full DPS is not computed).
pub fn summary_fulldps(doc: &BuildDoc, p: &SummaryParams) -> Result<Option<FullDpsSelection>, ErrorObject> {
    match &p.fulldps {
        Some(v) => {
            let sel = fulldps_selection(v)?;
            check_fulldps_groups(doc, &sel)?;
            Ok(Some(sel))
        }
        None if doc.groups().iter().any(|g| g.include_in_full_dps) => Ok(Some(FullDpsSelection::Saved)),
        None => Ok(None),
    }
}

/// Display label of a non-stacking ailment output key (`IgniteDPS` → `Ignite`).
fn ailment_label(key: &str) -> String {
    let base = key.strip_suffix("DPS").unwrap_or(key);
    let mut out = String::new();
    for (i, c) in base.chars().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// `summary.fullDPS` rows of a Full DPS result (`fullDPS.skills` of `calcs.calcFullDPS`): one row
/// per pass actor, then the derived roll-ups (`Best <Ailment> DPS` with its source, `Full Impale
/// DPS`, `Full Decay DPS`, `Full DoT DPS`), ordered by DPS descending (stable; `null` last).
pub fn full_dps_rows(r: &FullDpsResult) -> Vec<FullDpsRow> {
    let finite = |v: f64| v.is_finite().then_some(v);
    let mut rows: Vec<FullDpsRow> = r
        .skills
        .iter()
        .map(|s| FullDpsRow {
            group: Some(s.group),
            name: s.name.clone(),
            dps: finite(s.dps),
            count: Some(s.count),
            source: Some(s.source.clone()),
            skill_part: s.skill_part.clone().filter(|p| !p.is_empty()),
            is_minion: s.is_minion.then_some(true),
            is_derived: s.is_derived.then_some(true),
        })
        .collect();
    let derived = |name: String, dps: f64, source: Option<String>| FullDpsRow { name, dps: finite(dps), count: Some(1.0), source, is_derived: Some(true), ..Default::default() };
    for key in pob2_calc::fulldps::BEST_AILMENTS {
        if let Some(b) = r.best_ailments.get(key) {
            rows.push(derived(format!("Best {} DPS", ailment_label(key)), b.dps, Some(b.source.clone())));
        }
    }
    for (name, v) in [("Full Impale DPS", r.impale_dps), ("Full Decay DPS", r.decay_dps), ("Full DoT DPS", r.dot_dps)] {
        if v > 0.0 {
            rows.push(derived(name.to_owned(), v, None));
        }
    }
    rows.sort_by(|a, b| b.dps.unwrap_or(f64::NEG_INFINITY).total_cmp(&a.dps.unwrap_or(f64::NEG_INFINITY)));
    rows
}

// ---------------------------------------------------------------------------
// breakdown / breakdown_tree (CAP-11 §5.3; CAP-08 §4, §6.7)
// ---------------------------------------------------------------------------

/// Wire form of a breakdown source.
pub fn breakdown_source(s: &bd::BreakdownSource) -> BreakdownSource {
    let kind = match s.kind {
        bd::BreakdownSourceKind::TreeNode => BreakdownSourceKind::TreeNode,
        bd::BreakdownSourceKind::Item => BreakdownSourceKind::Item,
        bd::BreakdownSourceKind::Rune => BreakdownSourceKind::Rune,
        bd::BreakdownSourceKind::Gem => BreakdownSourceKind::Gem,
        bd::BreakdownSourceKind::Config => BreakdownSourceKind::Config,
        bd::BreakdownSourceKind::Base => BreakdownSourceKind::Base,
        bd::BreakdownSourceKind::Buff => BreakdownSourceKind::Buff,
        bd::BreakdownSourceKind::Derived => BreakdownSourceKind::Derived,
    };
    BreakdownSource { kind, ref_id: s.ref_id.clone(), label: s.label.clone() }
}

/// Wire form of a breakdown row; a non-finite value is `null`.
pub fn breakdown_row(r: &bd::BreakdownRow) -> BreakdownRow {
    BreakdownRow { value: r.value.filter(|v| v.is_finite()), mod_text: r.mod_text.clone(), mod_type: r.mod_type.clone(), source: r.source.as_ref().map(breakdown_source), label: r.label.clone() }
}

/// Wire form of one multiplier bucket (absent / `null` / value / rows kept apart).
fn bucket(b: &Option<Option<bd::BucketValue>>) -> Option<Option<BucketValue>> {
    b.as_ref().map(|inner| {
        inner.as_ref().and_then(|v| match v {
            bd::BucketValue::Value(x) if x.is_finite() => Some(BucketValue::Value(*x)),
            bd::BucketValue::Value(_) => None,
            bd::BucketValue::Rows(rows) => Some(BucketValue::Rows(rows.iter().map(breakdown_row).collect())),
        })
    })
}

/// Wire form of the CAP-08 multiplier buckets.
pub fn breakdown_buckets(b: &bd::BreakdownBuckets) -> BreakdownBuckets {
    BreakdownBuckets { base: bucket(&b.base), inc: bucket(&b.inc), more: bucket(&b.more), override_val: bucket(&b.override_val), flags: b.flags.clone() }
}

/// Wire form of a breakdown node and its children (recursively); non-finite values are `null`.
pub fn breakdown_node(n: &bd::BreakdownNode) -> BreakdownTreeNode {
    BreakdownTreeNode {
        node_id: n.node_id.clone(),
        label: n.label.clone(),
        value: n.value.filter(|v| v.is_finite()),
        key: n.key.clone(),
        formula: n.formula.clone(),
        inputs: n.inputs.as_ref().map(|i| i.iter().map(|x| BreakdownInput { name: x.name.clone(), value: x.value.filter(|v| v.is_finite()) }).collect()),
        buckets: n.buckets.as_ref().map(breakdown_buckets),
        rows: n.rows.as_ref().map(|r| r.iter().map(breakdown_row).collect()),
        source: n.source.as_ref().map(breakdown_source),
        children: n.children.as_ref().map(|c| c.iter().map(breakdown_node).collect()),
    }
}

/// The root of a breakdown, or `bad_args` with `calc.output_unavailable` when the key is not
/// produced for the actor / main skill.
fn breakdown_root(e: &bd::BreakdownEval) -> Result<&bd::BreakdownNode, ErrorObject> {
    e.root.as_ref().ok_or_else(|| {
        let msg = format!("{} is not produced for the {} actor of this evaluation", e.stat, e.actor);
        ErrorObject::bad_args(msg.clone()).with_data(json!({ "stat": e.stat, "actor": e.actor, "diagnostic": Diagnostic::warning("calc.output_unavailable", "CAP-08", e.stat.clone(), msg) }))
    })
}

/// `breakdown_tree` result of a breakdown evaluation.
pub fn breakdown_tree_result(e: &bd::BreakdownEval, identity: Identity, pack_hash: &str) -> Result<BreakdownTreeResult, ErrorObject> {
    let root = breakdown_node(breakdown_root(e)?);
    Ok(BreakdownTreeResult {
        schema: SCHEMA.to_owned(),
        pack_hash: Some(pack_hash.to_owned()),
        identity,
        stat: e.stat.clone(),
        actor: Some(e.actor.clone()),
        value: e.value.filter(|v| v.is_finite()),
        root,
        diagnostics: e.diagnostics.clone(),
    })
}

/// `breakdown` result (the flat root, children kept) of a breakdown evaluation.
pub fn breakdown_result(e: &bd::BreakdownEval, identity: Identity, pack_hash: &str) -> Result<BreakdownResult, ErrorObject> {
    let r = breakdown_node(breakdown_root(e)?);
    Ok(BreakdownResult {
        schema: SCHEMA.to_owned(),
        pack_hash: Some(pack_hash.to_owned()),
        identity,
        stat: Some(e.stat.clone()),
        actor: Some(e.actor.clone()),
        key: r.key,
        value: e.value.filter(|v| v.is_finite()),
        formula: r.formula,
        inputs: r.inputs,
        buckets: r.buckets,
        rows: r.rows,
        source: r.source,
        children: r.children,
        diagnostics: e.diagnostics.clone(),
    })
}

// ---------------------------------------------------------------------------
// config_schema / config_get (CAP-11 §6.2, §7.2; CAP-10 §5)
// ---------------------------------------------------------------------------

/// JSON form of a config value.
pub fn config_value_json(v: &ConfigValue) -> Value {
    match v {
        ConfigValue::Bool(b) => json!(b),
        ConfigValue::Number(n) => json!(n),
        ConfigValue::String(s) => json!(s),
    }
}

/// PoB type string of an option.
fn option_type(t: &OptionType) -> String {
    match t {
        OptionType::Check => "check".into(),
        OptionType::Count => "count".into(),
        OptionType::CountAllowZero => "countAllowZero".into(),
        OptionType::Integer => "integer".into(),
        OptionType::Float => "float".into(),
        OptionType::List => "list".into(),
        OptionType::Text => "text".into(),
        OptionType::Other(o) => o.clone(),
    }
}

/// Gate status of an option for `doc` (CAP-10 §6.1): `active` when it has no visibility gate,
/// `active` / `inactive` when its only gates are `ifSkill` (a gem name in the build's socket
/// groups), `None` when a gate depends on facts not decided here (conditions, flags, …).
pub fn gate_status(o: &ConfigOption, doc: &BuildDoc) -> Option<&'static str> {
    let gates: Vec<&(String, Value)> = o.gates.iter().filter(|(k, _)| k.starts_with("if")).collect();
    if gates.is_empty() {
        return Some("active");
    }
    if !gates.iter().all(|(k, _)| k == "ifSkill") {
        return None;
    }
    let names: Vec<String> = doc.groups().iter().flat_map(|g| &g.gems).map(|x| x.name_spec.to_lowercase()).collect();
    let wanted = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.to_lowercase()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(str::to_lowercase).collect(),
            _ => Vec::new(),
        }
    };
    let hit = gates.iter().any(|(_, v)| wanted(v).iter().any(|w| names.iter().any(|n| n == w)));
    Some(if hit { "active" } else { "inactive" })
}

/// `config_schema`: every ConfigSchema option passing the filters (schema order); with `doc`,
/// options whose gate is `inactive` for that build are left out (relevant-to-build).
pub fn config_schema(c: &CalcData, p: &ConfigSchemaParams, doc: Option<&BuildDoc>, pack_hash: &str) -> ConfigSchemaResult {
    let options = c
        .game
        .config
        .options
        .iter()
        .filter(|o| p.matches(&o.var, o.label.as_deref(), o.section.as_deref()))
        .filter(|o| doc.is_none_or(|d| gate_status(o, d) != Some("inactive")))
        .map(|o| ConfigOptionInfo {
            var: o.var.clone(),
            section: o.section.clone(),
            option_type: option_type(&o.kind),
            label: o.label.clone(),
            default: o.default.as_ref().map(config_value_json).unwrap_or(Value::Null),
            placeholder: o.default_placeholder.as_ref().map(config_value_json),
            list: (o.kind == OptionType::List).then(|| o.list.iter().map(|v| ConfigListItem { val: config_value_json(v), label: None }).collect()),
            gates: o.gates.iter().map(|(k, v)| ConfigGate { kind: k.clone(), operand: v.clone() }).collect(),
            generated: o.generated,
        })
        .collect();
    ConfigSchemaResult { schema: SCHEMA.to_owned(), pack_hash: Some(pack_hash.to_owned()), options, presets: CONTEXT_PRESETS.iter().map(|s| (*s).to_owned()).collect(), diagnostics: Vec::new() }
}

/// `config_get`: the effective value of every schema option for `doc` under the query's preset /
/// config overrides (input, else placeholder, else default) with its status and gate, then
/// every set var the schema does not know (`unknown`). The `ConfigContext` diagnostics
/// (`config.unknown_option`, `config.invalid_value`, …) are carried; nothing is written back.
pub fn config_get(c: &CalcData, doc: &BuildDoc, p: &ConfigGetParams, identity: Identity, pack_hash: &str) -> Result<ConfigGetResult, ErrorObject> {
    let sp = p.summary_params();
    let ov = summary_overrides(&sp)?;
    let rules = summary_rules(&sp)?;
    let schema = &c.game.config;
    let set = doc.active_config_set();
    let cx = ConfigContext::resolve(schema, c.parser_for(&doc.tree_version, rules), set, &doc.config.quest_stats, &ov, doc.character.level);
    let mut user: std::collections::BTreeSet<String> = set.map(|s| s.inputs.keys().cloned().collect()).unwrap_or_default();
    if !doc.config.quest_stats.is_empty() {
        user.extend(import_quest_rewards(schema, &doc.config.quest_stats).input.into_keys());
    }
    for (k, v) in &ov.values {
        match v {
            Some(_) => user.insert(k.clone()),
            None => user.remove(k),
        };
    }
    let mut values: Vec<ConfigValueInfo> = schema
        .options
        .iter()
        .map(|o| {
            let (status, value) = if user.contains(&o.var) {
                ("input", cx.input.get(&o.var))
            } else if let Some(ph) = cx.placeholder.get(&o.var) {
                ("placeholder", Some(ph))
            } else {
                ("default", cx.input.get(&o.var))
            };
            ConfigValueInfo {
                var: o.var.clone(),
                value: value.map(config_value_json).unwrap_or(Value::Null),
                default: o.default.as_ref().map(config_value_json).unwrap_or(Value::Null),
                status: status.to_owned(),
                gate: gate_status(o, doc).map(str::to_owned),
                section: o.section.clone(),
            }
        })
        .collect();
    for var in user.iter().filter(|v| schema.option(v).is_none() && v.as_str() != "customMods") {
        values.push(ConfigValueInfo {
            var: var.clone(),
            value: cx.input.get(var).map(config_value_json).unwrap_or(Value::Null),
            default: Value::Null,
            status: "unknown".to_owned(),
            gate: None,
            section: None,
        });
    }
    Ok(ConfigGetResult {
        schema: SCHEMA.to_owned(),
        pack_hash: Some(pack_hash.to_owned()),
        identity,
        values,
        preset: p.preset.clone(),
        context_hash: format!("{:016x}", cx.context_hash),
        diagnostics: cx.diagnostics.clone(),
    })
}

/// Item facts of an evaluation's BuildDoc.
pub fn items_of(c: &CalcData, doc: &BuildDoc, e: &BuildEvaluation) -> Vec<ItemDetail> {
    item_details(&c.game, c.parser_for(&doc.tree_version, None), doc, &e.equipment)
}

/// Phase 1 `inspect` growth: per-item weapon set, env activity, lines (scope / section / parse
/// status), computed local values and per-item augments.
pub fn enrich_inspect(r: &mut InspectResult, details: &[ItemDetail]) {
    let runes = r.runes.clone();
    for it in &mut r.items {
        let Some(d) = details.iter().find(|d| d.slot == it.slot) else { continue };
        it.weapon_set = Some(d.weapon_set);
        it.active = Some(d.active);
        it.lines = Some(
            d.lines
                .iter()
                .map(|l| ItemLineInfo { text: l.text.clone(), scope: Some(l.scope.as_str().to_owned()), kind: Some(l.kind.to_owned()), parse_status: Some(l.parse_status.to_owned()) })
                .collect(),
        );
        it.computed = Some(d.computed.iter().map(|(k, v)| (k.clone(), v.is_finite().then_some(*v))).collect());
        it.runes = Some(runes.iter().filter(|x| x.slot == it.slot).map(|x| InspectItemRune { index: x.index, name: x.name.clone(), status: Some(x.status), lines: None }).collect());
    }
}

/// Evaluate the Phase 10 PoE2-Native Realism Layer (`CAP-08 §6.11`, `CAP-11 §7.2`).
pub fn realism(
    data: &CalcData,
    pack: &Pack,
    doc: &BuildDoc,
    p: &RealismParams,
    identity: Identity,
) -> Result<RealismResult, ErrorObject> {
    let sp = SummaryParams {
        main: p.main.clone(),
        preset: p.preset.clone(),
        config: p.config.clone(),
        weapon_set: p.weapon_set,
        rules_version: p.rules_version.clone(),
        ..Default::default()
    };
    let overrides = summary_overrides(&sp)?;
    let rules = summary_rules(&sp)?;
    let main = summary_main(doc, &sp)?;
    let tree = data.tree(pack, &doc.tree_version)?;
    let catalog = data.catalog(pack)?;

    let scenario_label = p
        .scenario
        .as_deref()
        .unwrap_or("single-boss")
        .trim()
        .to_ascii_lowercase();
    let scenario = match scenario_label.as_str() {
        "single-boss" | "single_boss" | "boss" => pob2_calc::TargetScenario::single_boss(),
        "boss-adds" | "boss_adds" | "boss_plus_adds" => pob2_calc::TargetScenario::boss_plus_adds(),
        "pack-clear" | "pack_clear" | "pack" | "mapping" => {
            pob2_calc::TargetScenario::pack_clear(p.pack_size.unwrap_or(12))
        }
        other => {
            return Err(ErrorObject::bad_args(format!(
                "unknown realism scenario {other:?} (expected single-boss | boss-adds | pack-clear)"
            )));
        }
    };
    let slam_interval = p.slam_interval.unwrap_or(4.0);
    if !slam_interval.is_finite() || slam_interval <= 0.0 {
        return Err(ErrorObject::bad_args("slam_interval must be a positive finite number"));
    }
    let mut survival_cfg = pob2_calc::SurvivalConfig {
        slam_interval_s: slam_interval,
        ..Default::default()
    };
    if let Some(raw) = p.slam_raw {
        if !raw.is_finite() || raw <= 0.0 {
            return Err(ErrorObject::bad_args("slam_raw must be a positive finite number"));
        }
        survival_cfg.slam_raw_override = Some(raw);
    }

    let opts = pob2_calc::RealismOptions {
        phase2: pob2_calc::Phase2Options {
            build: pob2_calc::BuildOptions {
                weapon_set: p.weapon_set,
                overrides,
                perform: pob2_calc::PerformOptions { rules, ..Default::default() },
                ..Default::default()
            },
            main_socket_group: Some(main),
            main_active_skill: None,
        },
        scenario,
        survival: survival_cfg,
        geometry_override: None,
    };

    let (e2, rep) =
        pob2_calc::evaluate_realism(pack, &data.game, data.parser_for(&doc.tree_version, rules), &tree, &catalog, doc, &opts);
    let red_flags = rep
        .red_flags
        .iter()
        .map(|f| RedFlag {
            code: f.code.clone(),
            severity: f.severity,
            message: f.message.clone(),
            subject: f.subject.clone(),
            stat: f.stat.clone(),
            value: f.value,
            limit: f.limit,
        })
        .collect();

    Ok(RealismResult {
        schema: SCHEMA.to_owned(),
        identity,
        pack_hash: Some(pack.pack_hash().to_owned()),
        scenario: scenario_label,
        slam_interval_s: slam_interval,
        survival: serde_json::to_value(&rep.survival).unwrap_or(Value::Null),
        resources: serde_json::to_value(&rep.resources).unwrap_or(Value::Null),
        geometry: serde_json::to_value(&rep.geometry).unwrap_or(Value::Null),
        red_flags,
        diagnostics: e2.diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_coercion_and_overrides() {
        assert_eq!(coerce_config("true"), ConfigValue::Bool(true));
        assert_eq!(coerce_config("false"), ConfigValue::Bool(false));
        assert_eq!(coerce_config("12.5"), ConfigValue::Number(12.5));
        assert_eq!(coerce_config("Pinnacle"), ConfigValue::String("Pinnacle".into()));
        assert_eq!(json_config(&Value::Null), Ok(None));
        assert!(json_config(&json!([1])).is_err());
        let p = SummaryParams { preset: Some("boss".into()), config: Some([("resistancePenalty".to_string(), json!(0))].into_iter().collect()), ..Default::default() };
        let ov = summary_overrides(&p).unwrap();
        assert_eq!(ov.values.get("enemyIsBoss"), Some(&Some(ConfigValue::String("Boss".into()))));
        assert_eq!(ov.values.get("resistancePenalty"), Some(&Some(ConfigValue::Number(0.0))));
        let bad = SummaryParams { preset: Some("nope".into()), ..Default::default() };
        assert_eq!(summary_overrides(&bad).unwrap_err().code, ErrorCode::BadArgs);
    }

    #[test]
    fn summary_keys_and_gate_status() {
        let k = summary_keys(&SummaryParams::default());
        assert_eq!(&k[..SUMMARY_PLAYER_KEYS.len()], SUMMARY_PLAYER_KEYS.map(str::to_owned).as_slice());
        assert!(k.contains(&"IgniteDPS".to_owned()) && k.iter().filter(|x| *x == "TotalDPS").count() == 1);
        // Phase 3 keys follow, once each: v0 keys (LifeUnreserved, …) keep their v0 position.
        assert!(SUMMARY_PHASE3_KEYS.iter().all(|p3| k.iter().filter(|x| x == p3).count() == 1));
        assert_eq!(k.iter().position(|x| x == "LifeUnreserved"), Some(2));
        assert!(k.iter().position(|x| x == "SpiritReserved") > k.iter().position(|x| x == "IgniteDPS"));
        assert_eq!(summary_keys(&SummaryParams { fields: Some(vec!["Life".into()]), ..Default::default() }), vec!["Life".to_owned()]);
        let mut doc = BuildDoc::empty(pob2_model::SourceFormat::Xml, "0_5");
        let opt = |gates: Vec<(String, Value)>| ConfigOption { index: 1, var: "x".into(), section: None, kind: OptionType::Check, label: None, list: vec![], default: None, default_placeholder: None, apply_hook: None, generated: false, gates };
        assert_eq!(gate_status(&opt(vec![]), &doc), Some("active"));
        assert_eq!(gate_status(&opt(vec![("ifSkill".into(), json!("Demon Form"))]), &doc), Some("inactive"));
        assert_eq!(gate_status(&opt(vec![("ifCond".into(), json!("X"))]), &doc), None);
        doc = pob2_model::import(crate::MICRO_XML, None, &Default::default()).unwrap();
        assert_eq!(gate_status(&opt(vec![("ifSkill".into(), json!(["Raise Zombie", "Other"]))]), &doc), Some("active"));
    }

    #[test]
    fn rules_are_searched_beside_the_pack_first() {
        let c = rules_candidates(Some(Path::new("/opt/pob2/poe2-0_5.pack")));
        assert_eq!(c[0], PathBuf::from("/opt/pob2"));
        assert_eq!(c[1], PathBuf::from("packs"));
        assert_eq!(rules_candidates(Some(Path::new("x.pack")))[0], PathBuf::from("."));
    }
}
