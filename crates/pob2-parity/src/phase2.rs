//! The Phase 2 gate (README §3 Phase 2; CAP-08 §10.2, CAP-06 §10.4): the main-skill offence and
//! ailment outputs of every Phase 2 oracle build — moonlaif and the `phase2_attack` /
//! `phase2_dot` corpus entries (`<id>.phase2.oracle.json`) plus every build of the Phase 2
//! adversarial file (`pob2-oracle-phase2/1`) — for every variant (saved / presets / config /
//! custom modifiers) and every evaluated socket group, evaluated end to end through
//! [`pob2_calc::evaluate_build_phase2`]:
//!
//! - `phase2.offence`: every oracle offence key, `float` (rel 1e-9; equal values are exact),
//!   every `offence_absent` key must stay absent, and the resolved main skill (granted effect id,
//!   gem level, quality, applied supports) `exact`.
//! - `phase2.coverage`: import errors, input hash and the oracle's fork commit per build.
//!
//! The Rust side is one canonical JSON document per `(build, variant, group)` ([`facts`]), which
//! the determinism check hashes (CAP-12 §7.1, §7.2).

use std::collections::{BTreeMap, BTreeSet};

use pob2_calc::{ConfigOverrides, Phase2Evaluation, Phase2Options};
use pob2_cli::calc::CalcData;
use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_sdk::*;
use serde_json::{json, Map, Value};

use crate::phase1::{compare_float, num, variant_options};
use crate::{compare_exact, push, sha256_hex, Codes};

/// Schema of the Phase 2 oracle files (corpus snapshots and the adversarial file).
pub const PHASE2_SCHEMA: &str = "pob2-oracle-phase2/1";
/// Phase 2 adversarial oracle looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const ADVERSARIAL2_FILE: &str = "adversarial/phase2_adversarial.oracle.json";

/// One build × variant with the socket groups the oracle evaluated.
#[derive(Debug, Clone)]
pub struct Case {
    pub corpus_id: String,
    pub variant: String,
    pub file_hash: String,
    pub want_hash: Option<String>,
    pub doc: Result<BuildDoc, Diagnostic>,
    /// Variant definition: `preset`, `config`, `custom_mods`, `weapon_set`.
    pub variant_def: Value,
    /// Evaluated groups in oracle order.
    pub groups: Vec<u32>,
    /// Oracle evaluation per group (`offence`, `offence_absent`, `main_skill`).
    pub evaluations: BTreeMap<u32, Value>,
    pub oracle_fork: String,
}

impl Case {
    /// `corpus id/variant` (the `explain.build` of a metric).
    // @spec CAP-12#12
    pub fn build(&self) -> String {
        format!("{}/{}", self.corpus_id, self.variant)
    }
}

/// Phase 2 options of a variant and main group: its config / custom modifiers / weapon set, plus
/// the named preset (CAP-10 §6.7) as an `enemyIsBoss` override.
// @spec CAP-10#6.4, CAP-10#6.7, CAP-06#5, CAP-12#6.2
pub fn options(variant: &Value, group: u32) -> Result<Phase2Options, String> {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(Value::as_str) {
        build.overrides.values.extend(ConfigOverrides::preset(p).map_err(|d| format!("{}: {}", d.code, d.message))?.values);
    }
    Ok(Phase2Options { build, main_socket_group: Some(group), main_active_skill: None })
}

/// Accepted, non-superseded supports of an oracle main skill, sorted.
// @spec CAP-06#10.4, CAP-06#10.5
fn oracle_supports(ms: &Value) -> Vec<String> {
    let mut v: Vec<String> = ms["supports"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["accepted"].as_bool() == Some(true) && s["superseded"].as_bool() != Some(true))
        .filter_map(|s| s["id"].as_str().map(str::to_owned))
        .collect();
    v.sort();
    v
}

/// Canonical Rust facts of one evaluation: `env.player.output` as PoB holds it — the perform
/// outputs (pools, defences, the non-damaging ailment step's `Current*` / `Maximum*`) overlaid
/// with the main skill's offence outputs ([`Phase2Evaluation::output`]) — and the resolved main
/// skill.
// @spec CAP-08#10.2, CAP-08#6.4, CAP-06#10.4, CAP-12#7.2
pub fn evaluation_facts(e: &Phase2Evaluation) -> Value {
    let mut offence: Map<String, Value> = e.player.iter().map(|(k, v)| (k.to_owned(), num(v))).collect();
    offence.extend(e.offence.output.iter().map(|(k, v)| (k.to_owned(), num(v))));
    let main = e.main_skill.as_ref().map(|m| {
        let mut sup = m.supports.clone();
        sup.sort();
        json!({ "group": m.group, "id": m.effect_id, "level": m.level, "quality": num(m.quality), "supports": sup })
    });
    let diags: Vec<Value> = e.diagnostics.iter().filter(|d| d.is_error()).map(|d| json!(d)).collect();
    json!({ "offence": offence, "main_skill": main, "errors": diags })
}

/// Facts of every evaluated group of a case: `{group: facts}`. `Err` = import failure or a bad
/// preset name.
// @spec CAP-08#10.2, CAP-12#7.2
pub fn facts(calc: &CalcData, pack: &Pack, c: &Case) -> Result<Value, ErrorObject> {
    let doc = c.doc.as_ref().map_err(|d| ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone()))?;
    let mut out = Map::new();
    for &g in &c.groups {
        let opts = options(&c.variant_def, g).map_err(ErrorObject::bad_args)?;
        let e = calc.evaluate_phase2(pack, doc, &opts)?;
        out.insert(g.to_string(), evaluation_facts(&e));
    }
    Ok(Value::Object(out))
}

/// Offence metrics of one group: oracle `offence` keys (`float`), `offence_absent` keys and the
/// main skill (`exact`).
// @spec CAP-08#10.2, CAP-06#10.4, CAP-06#10.5, CAP-12#7.1
pub fn offence_metrics(rust: &Value, want: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    for (k, w) in want["offence"].as_object().into_iter().flatten() {
        push(&mut metrics, &mut codes, compare_float(&format!("offence.{k}"), rust["offence"].get(k), Some(w), build));
    }
    let present: Vec<Value> = want["offence_absent"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|k| rust["offence"].get(*k).is_some()).map(|k| json!(k)).collect();
    push(&mut metrics, &mut codes, compare_exact("offence.absent_keys_present", Some(&json!(present)), Some(&json!([])), build));
    let ms = &want["main_skill"];
    if ms["id"].is_string() {
        let r = &rust["main_skill"];
        push(&mut metrics, &mut codes, compare_exact("main_skill.id", r.get("id"), ms.get("id"), build));
        push(&mut metrics, &mut codes, compare_exact("main_skill.level", r.get("level"), ms.get("level"), build));
        push(&mut metrics, &mut codes, compare_exact("main_skill.quality", r.get("quality"), ms.get("quality"), build));
        push(&mut metrics, &mut codes, compare_exact("main_skill.supports", r.get("supports"), Some(&json!(oracle_supports(ms))), build));
    }
    (metrics, codes.0)
}

/// Result of one case: its report entries, the failure codes raised and the Rust facts.
pub struct CaseOutput {
    pub entries: Vec<ParityEntry>,
    pub codes: BTreeSet<String>,
    pub facts: Result<Value, ErrorObject>,
}

/// Evaluate and compare one case: one `phase2.offence` entry per evaluated group, then the
/// `phase2.coverage` entry (CAP-12 §6.3, §9).
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-08#10.2
pub fn run_case(calc: &CalcData, pack: &Pack, pack_fork: &str, c: &Case) -> CaseOutput {
    run_case_with(c, pack_fork, "phase2", "phase2.offence", facts(calc, pack, c), offence_metrics)
}

/// One case of a per-group gate (Phase 2 / Phase 3): one `<entry_id>` entry per evaluated group
/// comparing the group's Rust facts (`facts[group]`) with its oracle evaluation through
/// `metrics`, then the `<phase>.coverage` entry — import errors, calculation errors (the facts'
/// `errors`), input hash and fork commit (CAP-12 §6.3, §9).
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9
pub fn run_case_with(
    c: &Case,
    pack_fork: &str,
    phase: &str,
    entry_id: &str,
    facts: Result<Value, ErrorObject>,
    metrics: impl Fn(&Value, &Value, &str) -> (Vec<ParityMetric>, BTreeSet<String>),
) -> CaseOutput {
    let build = c.build();
    let prefix = format!("{phase}.");
    let mut codes = BTreeSet::new();
    let mut entries = Vec::new();
    let variant_query = {
        let mut v = c.variant_def.as_object().cloned().unwrap_or_default();
        v.remove("id");
        v
    };
    let input = |id: &str, extra: Map<String, Value>| {
        let mut q = Map::new();
        q.insert("id".into(), json!(id));
        q.insert("command".into(), json!(id.trim_start_matches(prefix.as_str())));
        q.extend(variant_query.clone());
        q.extend(extra);
        ParityInput { corpus_id: Some(c.corpus_id.clone()), file_hash: Some(c.file_hash.clone()), variant: Some(c.variant.clone()), query: Some(Value::Object(q)) }
    };
    let mut errors: Vec<Diagnostic> = Vec::new();
    for &g in &c.groups {
        let want = c.evaluations.get(&g).cloned().unwrap_or(Value::Null);
        let mut extra = Map::new();
        extra.insert("group".into(), json!(g));
        let (metrics, cs) = match &facts {
            Ok(f) => {
                let rust = &f[g.to_string()];
                errors.extend(rust["errors"].as_array().into_iter().flatten().filter_map(|d| serde_json::from_value::<Diagnostic>(d.clone()).ok()));
                metrics(rust, &want, &build)
            }
            Err(err) => {
                let (m, cd) = compare_exact(&format!("{phase}.evaluate"), Some(&json!({ "error": err })), Some(&json!("ok")), &build);
                (vec![m], cd.into_iter().map(str::to_owned).collect())
            }
        };
        codes.extend(cs);
        entries.push(ParityEntry::new(input(entry_id, extra), metrics));
    }

    // Coverage (CAP-12 §9, CAP-01): import, input hash, calculation errors, fork commit.
    let mut cov = Vec::new();
    let mut cc = Codes::default();
    let import_errors = match &c.doc {
        Ok(doc) => doc.diagnostics.iter().filter(|d| d.is_error() && d.code.starts_with("import.")).count(),
        Err(_) => 1,
    };
    push(&mut cov, &mut cc, compare_exact("coverage.import_errors", Some(&json!(import_errors)), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.calc_errors", Some(&json!(errors.len())), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.input_sha256", Some(&json!(c.file_hash)), c.want_hash.as_ref().map(|h| json!(h)).as_ref(), &build));
    let (m, code) = compare_exact("coverage.pack_fork_commit", Some(&json!(pack_fork)), Some(&json!(c.oracle_fork)), &build);
    if code.is_some() {
        cc.0.insert("parity.commit_mismatch".into());
    }
    cov.push(m);
    if cc.0.contains("parity.value_mismatch") {
        cc.0.insert("parity.coverage_regression".into());
    }
    codes.extend(cc.0);
    let mut e = ParityEntry::new(input(&format!("{phase}.coverage"), Map::new()), cov);
    e.rust_diagnostics = errors;
    entries.push(e);
    CaseOutput { entries, codes, facts }
}

/// Canonical hash of the facts of every case, in case order (CAP-12 §7.2).
// @spec CAP-12#7.2
pub fn facts_hash(facts: &[Result<Value, ErrorObject>]) -> String {
    crate::phase1::facts_hash(facts)
}

/// Facts of every case from scratch (one determinism run).
// @spec CAP-12#7.2, CAP-11#7.3
pub fn all_facts(calc: &CalcData, pack: &Pack, cases: &[Case]) -> Vec<Result<Value, ErrorObject>> {
    cases.iter().map(|c| facts(calc, pack, c)).collect()
}

/// Cases of one Phase 2 oracle build (`input`, `variant_order`, `variants`) whose input text was
/// already read.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
#[allow(clippy::too_many_arguments)]
pub fn build_cases(id: &str, b: &Value, text: &str, file_hash: &str, want_hash: Option<String>, fork: &str, pack: &Pack) -> Result<Vec<Case>, String> {
    let doc = pob2_model::import(text, Some(pack), &Default::default()).map_err(|e| Diagnostic::error(e.code.clone(), "CAP-02", id, e.to_string()));
    let mut out = Vec::new();
    for v in b.get("variant_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let vd = &b["variants"][v];
        if !vd.is_object() {
            return Err(format!("oracle {id}: variant {v} listed but missing"));
        }
        let groups: Vec<u32> = vd["evaluated_groups"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|g| g as u32).collect();
        let evaluations = groups.iter().map(|g| (*g, vd["evaluations"][g.to_string()].clone())).collect();
        out.push(Case {
            corpus_id: id.to_owned(),
            variant: v.to_owned(),
            file_hash: file_hash.to_owned(),
            want_hash: want_hash.clone(),
            doc: doc.clone(),
            variant_def: vd.get("variant").cloned().unwrap_or(Value::Null),
            groups,
            evaluations,
            oracle_fork: fork.to_owned(),
        });
    }
    Ok(out)
}

/// Cases of a `pob2-oracle-phase2/1` adversarial file, in `build_order` × `variant_order`. Input
/// paths resolve through `resolve`; a missing input is a harness setup error.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_cases(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Case>, String> {
    adversarial_cases_of(file, PHASE2_SCHEMA, 2, pack, resolve)
}

/// Cases of a per-group adversarial oracle of `schema` (`pob2-oracle-phase2/1` or
/// `pob2-oracle-phase3/1`: the same `build_order` / `builds.<id>.{input, variant_order,
/// variants}` layout), in `build_order` × `variant_order`.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_cases_of(file: &Value, schema: &str, phase: u32, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Case>, String> {
    if file.get("schema").and_then(Value::as_str) != Some(schema) {
        return Err(format!("phase {phase} adversarial oracle is not {schema}"));
    }
    let fork = file.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut out = Vec::new();
    for b in file.get("build_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let bd = &file["builds"][b];
        let rel = bd.pointer("/input/path").and_then(Value::as_str).ok_or_else(|| format!("phase {phase} adversarial {b}: no input.path"))?;
        let p = resolve(rel).ok_or_else(|| format!("phase {phase} adversarial {b}: input {rel} not found"))?;
        let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let hash = sha256_hex(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", p.display()))?;
        let want = bd.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
        out.extend(build_cases(b, bd, &text, &hash, want, &fork, pack)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-10#6.4, CAP-10#6.7, CAP-12#6.2
    #[test]
    fn variant_presets_become_enemy_is_boss_with_config_kept() {
        let o = options(&json!({ "id": "uber_exposed", "preset": "uber", "config": { "conditionEnemyColdExposure": true } }), 2).unwrap();
        assert_eq!(o.main_socket_group, Some(2));
        let v = &o.build.overrides.values;
        assert_eq!(v.get("enemyIsBoss"), Some(&Some(pob2_model::ConfigValue::String("Uber".into()))));
        assert_eq!(v.get("conditionEnemyColdExposure"), Some(&Some(pob2_model::ConfigValue::Bool(true))));
        assert!(options(&json!({ "preset": "nightmare" }), 1).is_err());
        let low = options(&json!({ "custom_mods": "-400 to Accuracy Rating" }), 1).unwrap();
        assert_eq!(low.build.overrides.custom_mods.as_deref(), Some("-400 to Accuracy Rating"));
    }

    // @spec CAP-08#10.2, CAP-06#10.4, CAP-12#7.1, CAP-12#16.2
    #[test]
    fn offence_metrics_compare_float_absent_keys_and_main_skill() {
        let want = json!({
            "offence": { "TotalDPS": 575.6031666666668, "CritChance": 13 },
            "offence_absent": ["IgniteDPS"],
            "main_skill": { "id": "FrostBombPlayer", "level": 23, "quality": 20, "supports": [
                { "id": "B", "accepted": true }, { "id": "A", "accepted": true }, { "id": "X", "accepted": false }, { "id": "Y", "accepted": true, "superseded": true }] }
        });
        let rust = json!({ "offence": { "TotalDPS": 575.6031666666668, "CritChance": 13 }, "main_skill": { "id": "FrostBombPlayer", "level": 23, "quality": 20, "supports": ["A", "B"] } });
        let (m, c) = offence_metrics(&rust, &want, "moonlaif/saved");
        assert!(c.is_empty(), "{m:#?}");
        assert!(m.iter().all(|x| x.verdict == MetricVerdict::Pass));
        assert_eq!(m.iter().find(|x| x.path == "offence.TotalDPS").unwrap().class, Some(ToleranceClass::Float));
        // Fault injection: a 1e-6 relative nudge, an extra ailment key and a wrong support fail.
        let mut bad = rust.clone();
        bad["offence"]["TotalDPS"] = json!(575.6031666666668 * (1.0 + 1e-6));
        bad["offence"]["IgniteDPS"] = json!(1.0);
        bad["main_skill"]["supports"] = json!(["A"]);
        let (m, c) = offence_metrics(&bad, &want, "moonlaif/saved");
        assert!(c.contains("parity.value_mismatch"));
        let failed: Vec<&str> = m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.as_str()).collect();
        assert_eq!(failed, vec!["offence.TotalDPS", "offence.absent_keys_present", "main_skill.supports"]);
        // Within rel 1e-9 passes as float.
        let mut close = rust.clone();
        close["offence"]["TotalDPS"] = json!(575.6031666666668 * (1.0 + 1e-12));
        assert!(offence_metrics(&close, &want, "b").1.is_empty());
    }
}
