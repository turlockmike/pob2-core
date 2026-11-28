//! The calculation side of the CLI and server (CAP-11 §6.4, §5.3; CAP-08): the mod parser rules
//! (`parser-rules.json`) and config rules (`config-rules.json`) shipped beside the Data Pack, the
//! decoded game data and one parsed tree context per tree version, plus the builders of the
//! `summary` result and the Phase 1 `inspect` item facts.
//!
//! Loading the rules and parsing a tree takes seconds, so nothing here runs at engine boot:
//! [`CalcData::shared`] loads on first use and caches process-wide by `(rules dir, pack hash)`,
//! so every engine in a process (server listeners, parity runs) shares one immutable copy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use pob2_calc::config::ConfigOverrides;
use pob2_calc::inspect::{item_details, unparsed_line_count, ItemDetail};
use pob2_calc::{evaluate_build_phase1, BuildEvaluation, BuildOptions, GameData, TreeData};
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
// @spec CAP-11#10.3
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
// @spec CAP-11#10.3
pub fn find_rules_dir(pack_path: Option<&Path>) -> Option<PathBuf> {
    rules_candidates(pack_path).into_iter().find(|d| d.join(PARSER_RULES).is_file())
}

/// Loaded rule tables, game data and parsed trees for one Data Pack.
pub struct CalcData {
    pub parser: ModParser,
    pub game: GameData,
    pub rules_dir: PathBuf,
    /// Time to load the parser rules, game data and config rules.
    pub load_ms: f64,
    trees: Mutex<BTreeMap<String, Arc<TreeData>>>,
}

/// `pack` error for missing / unreadable rule files (`pack.rules_missing`).
// @spec CAP-11#9, CAP-11#10.3
pub fn rules_error(msg: String, dir: Option<&Path>) -> ErrorObject {
    ErrorObject::new(ErrorCode::Pack, msg.clone()).with_data(json!({
        "diagnostic": Diagnostic::error("pack.rules_missing", "CAP-11", "rules", msg),
        "dir": dir.map(|d| d.display().to_string()),
    }))
}

type Cache = Mutex<BTreeMap<(PathBuf, String), Arc<CalcData>>>;

impl CalcData {
    /// Load `parser-rules.json` and `config-rules.json` from `dir` for `pack`.
    // @spec CAP-03#6.1, CAP-10#9, CAP-08#9
    pub fn load(pack: &Pack, dir: &Path) -> Result<CalcData, ErrorObject> {
        let t0 = Instant::now();
        let read = |name: &str| std::fs::read(dir.join(name)).map_err(|e| rules_error(format!("cannot read {}: {e}", dir.join(name).display()), Some(dir)));
        let parser = ModParser::from_rules_json(&read(PARSER_RULES)?).map_err(|e| rules_error(format!("{PARSER_RULES}: {e:?}"), Some(dir)))?;
        let game = GameData::from_pack(pack)
            .and_then(|g| g.with_config_rules(&read(CONFIG_RULES).map_err(|e| e.message)?))
            .map_err(|e| rules_error(format!("game data / {CONFIG_RULES}: {e}"), Some(dir)))?;
        Ok(CalcData { parser, game, rules_dir: dir.to_path_buf(), load_ms: t0.elapsed().as_secs_f64() * 1000.0, trees: Mutex::new(BTreeMap::new()) })
    }

    /// Process-wide shared [`CalcData`] for `(dir, pack)`, loaded on first use.
    // @spec CAP-11#7.3, CAP-08#7
    pub fn shared(pack: &Pack, dir: &Path) -> Result<Arc<CalcData>, ErrorObject> {
        static CACHE: OnceLock<Cache> = OnceLock::new();
        let key = (dir.to_path_buf(), pack.pack_hash().to_owned());
        let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = c.get(&key) {
            return Ok(Arc::clone(d));
        }
        let d = Arc::new(CalcData::load(pack, dir)?);
        c.insert(key, Arc::clone(&d));
        Ok(d)
    }

    /// The parsed tree context of `version` (built once).
    // @spec CAP-04#4.1, CAP-04#8
    pub fn tree(&self, pack: &Pack, version: &str) -> Result<Arc<TreeData>, ErrorObject> {
        let mut trees = self.trees.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = trees.get(version) {
            return Ok(Arc::clone(t));
        }
        let t = Arc::new(TreeData::new(pack, version, &self.parser).map_err(|d| {
            ErrorObject::not_found(format!("tree version {version} is not in the Data Pack")).with_data(json!({ "diagnostic": d }))
        })?);
        trees.insert(version.to_owned(), Arc::clone(&t));
        Ok(t)
    }

    /// End-to-end Phase 1 evaluation of `doc`.
    // @spec CAP-08#5, CAP-11#6.4
    pub fn evaluate(&self, pack: &Pack, doc: &BuildDoc, opts: &BuildOptions) -> Result<BuildEvaluation, ErrorObject> {
        let tree = self.tree(pack, &doc.tree_version)?;
        Ok(evaluate_build_phase1(pack, &self.game, &self.parser, &tree, doc, opts))
    }
}

/// v0 `--config k=v` coercion: `true` / `false`, numbers, else the string.
// @spec CAP-11#6.2, CAP-10#6.7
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

/// JSON config value → BuildDoc config value (`null` resets the var to its default).
// @spec CAP-10#6.7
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
// @spec CAP-10#6.7, CAP-11#6.4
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

/// Active-node stat lines of the effective tree that are not fully parsed.
// @spec CAP-11#6.4, CAP-04#6.3
fn unparsed_tree_lines(e: &BuildEvaluation) -> usize {
    e.tree.active.keys().map(|&i| e.tree.stats(i).parse.iter().filter(|p| p.status != pob2_mods::ParseStatus::Parsed).count()).sum()
}

/// The CAP-11 §6.4 `summary` of an evaluation. `player` holds the §6.4 keys the engine computes
/// (or exactly `fields` when given); keys it does not compute yet are listed in one
/// `calc.phase1_scope` info diagnostic; a non-finite value is `null` with `output.non_finite`.
// @spec CAP-11#6.4, CAP-11#6.3, CAP-08#5
pub fn summary(e: &BuildEvaluation, items: &[ItemDetail], build: BuildSummaryRef, identity: Identity, pack_hash: &str, p: &SummaryParams) -> SummaryResult {
    let mut diagnostics = e.diagnostics();
    let keys: Vec<String> = match &p.fields {
        Some(f) => f.clone(),
        None => SUMMARY_PLAYER_KEYS.iter().map(|k| (*k).to_owned()).collect(),
    };
    let mut player = BTreeMap::new();
    let mut missing = Vec::new();
    for k in keys {
        match e.output(&k) {
            Some(v) if v.is_finite() => {
                player.insert(k, Some(v));
            }
            Some(_) => {
                diagnostics.push(Diagnostic::warning("output.non_finite", "CAP-11", format!("player.{k}"), "non-finite value emitted as null"));
                player.insert(k, None);
            }
            None => missing.push(k),
        }
    }
    if !missing.is_empty() {
        diagnostics.push(
            Diagnostic::info("calc.phase1_scope", "CAP-08", "summary", format!("{} player keys are not computed by the Phase 1 engine", missing.len())).with_data(json!({ "keys": missing })),
        );
    }
    let overrides: BTreeMap<String, Value> = p.config.clone().unwrap_or_default();
    let unsupported_hooks = diagnostics.iter().filter(|d| d.code == "calc.unsupported_hook").cloned().collect();
    SummaryResult {
        schema: SCHEMA.to_owned(),
        pack_hash: Some(pack_hash.to_owned()),
        identity,
        build,
        player,
        minion: None,
        full_dps: None,
        infernal_legion_ignite_dps: None,
        unparsed_count: (unparsed_line_count(items) + unparsed_tree_lines(e)) as u32,
        unsupported_hooks,
        config: SummaryConfig { preset: p.preset.clone(), context_hash: format!("{:016x}", e.config.context_hash), overrides },
        diagnostics,
    }
}

/// Item facts of an evaluation's BuildDoc.
// @spec CAP-11#6.2, CAP-05#4.4
pub fn items_of(c: &CalcData, doc: &BuildDoc, e: &BuildEvaluation) -> Vec<ItemDetail> {
    item_details(&c.game, &c.parser, doc, &e.equipment)
}

/// Phase 1 `inspect` growth: per-item weapon set, env activity, lines (scope / section / parse
/// status), computed local values and per-item augments.
// @spec CAP-11#6.2, CAP-13#5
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

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#6.2, CAP-10#6.7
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

    // @spec CAP-11#10.3
    #[test]
    fn rules_are_searched_beside_the_pack_first() {
        let c = rules_candidates(Some(Path::new("/opt/pob2/poe2-0_5.pack")));
        assert_eq!(c[0], PathBuf::from("/opt/pob2"));
        assert_eq!(c[1], PathBuf::from("packs"));
        assert_eq!(rules_candidates(Some(Path::new("x.pack")))[0], PathBuf::from("."));
    }
}
