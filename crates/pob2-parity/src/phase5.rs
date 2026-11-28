//! The Phase 5 gate (README §3 Phase 5; CAP-08 §6.5, §6.6, §6.7, §10.2, §10.4, §10.7): Full DPS,
//! defence estimations (EHP / maximum hit) and provenance breakdowns of every Phase 5 oracle build
//! — moonlaif (`<id>.phase5.oracle.json`, saved / mapping / pinnacle / uber) and every build of the
//! Phase 5 adversarial file (`pob2-oracle-phase5/1`, `p5_01`..`p5_06`) — for every variant, every
//! oracle Full DPS selection and every oracle breakdown anchor, all evaluated end to end through
//! [`CalcData`] ([`pob2_calc::evaluate_build_phase2`], [`pob2_calc::evaluate_full_dps`],
//! [`pob2_calc::breakdown::breakdown`]):
//!
//! - `phase5.fulldps` (one entry per variant × selection; `float` rel 1e-9, equal ⇒ exact):
//!   `fulldps.FullDPS`, `fulldps.FullDotDPS`, `fulldps.CullMultiplier`, the `fulldps.summary.*`
//!   totals the engine holds ([`SUMMARY_KEYS`]: Total DoT, Full DoT component, Impale, Decay and
//!   every best-of ailment), `fulldps.best.<Ailment>.dps` and `.source` (`exact`) plus
//!   `fulldps.best.keys_not_in_oracle` (`exact` `[]`), and the `SkillDPS` rows keyed by
//!   `name [skillPart]` (CAP-12 §7.1 keyed rows): `fulldps.skills.keys` (`exact` key → row count)
//!   and per row `fulldps.skills[<key>]#<i>.dps` / `.count`, rows of one key ranked by DPS
//!   descending. `CullingDPS` (the `Full Culling DPS` roll-up) is not held by the engine result;
//!   it is fully implied by `FullDPS` and `CullMultiplier`, both compared.
//! - `phase5.defence` (one entry per variant; `iterative` rel 1e-6): every `evaluation.defence`
//!   key — `named.*`, the whole `estimation.*` table, `maximum_hit.<Type>MaximumHitTaken`,
//!   `estimation_keys` PoB left nil and the `absent` list (a non-finite engine value such as the
//!   Chaos maximum hit under Chaos Inoculation matches an absent / `null` oracle value, a Lua
//!   boolean compares as 1 / 0, nil-as-false for `ChaosInoculation`), `ehpMisc.*` (the solver
//!   constants of the loaded game data) and moonlaif's EHP / maximum-hit `anchor.*` values.
//! - `phase5.breakdown` (one entry per variant × breakdown anchor; `float` rel 1e-9 and `exact`):
//!   `breakdown.value` and `breakdown.reconstruct` (the root formula re-derived from its inputs
//!   alone, CAP-08 §10.7) against the oracle output, `breakdown.formula.*` inputs, and per oracle
//!   query `breakdown.<label>.{BASE,INC,MORE}` bucket totals (`float`),
//!   `breakdown.<label>.rows.<bucket>` (`exact` sorted `(source, value)` rows) and
//!   `breakdown.<label>.sources.<bucket>` (`exact` distinct-source counts).
//! - `phase5.coverage` (one entry per variant): import errors, calculation errors (error
//!   diagnostics of every evaluation, Full DPS pass and breakdown), input sha256, fork commit.
//!
//! The Rust side is one canonical JSON document per `(build, variant)` ([`facts`]): every output
//! of the main-group evaluation, the Full DPS facts of every selection and the breakdown facts of
//! every anchor (with the sha256 of the whole SDK breakdown tree). The determinism check hashes
//! them over 2 serial + N concurrent runs and compares the Full DPS facts at 1 and
//! [`FULLDPS_THREADS_CHECK`] pass threads bit for bit (CAP-12 §7.1, §7.2).

use std::collections::{BTreeMap, BTreeSet};

use pob2_calc::breakdown::{BreakdownEval, BreakdownNode, BreakdownRow};
use pob2_calc::ehp::{EHP_CALC_MAX_DAMAGE, EHP_CALC_MAX_ITERATIONS, EHP_CALC_SPEED_UP, MAX_HIT_SMOOTHING_PASSES};
use pob2_calc::fulldps::{FullDpsOptions, FullDpsResult, FullDpsSelection, BEST_AILMENTS};
use pob2_cli::calc::CalcData;
use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_sdk::*;
use serde_json::{json, Map, Value};

use crate::phase1::{compare_float, num};
use crate::phase2::{evaluation_facts, options, CaseOutput};
use crate::{compare_exact, push, sha256_hex, Codes};

/// Schema of the Phase 5 oracle files (corpus snapshots and the adversarial file).
pub const PHASE5_SCHEMA: &str = "pob2-oracle-phase5/1";
/// Phase 5 adversarial oracle looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const ADVERSARIAL5_FILE: &str = "adversarial/phase5_adversarial.oracle.json";
/// README §5.5 `iterative` tolerance: outputs of PoB2's iterative solvers (EHP, maximum hit).
pub const ITERATIVE_REL: f64 = 1e-6;
/// Pass threads of the Full DPS bit-identity check against the 1-thread reference.
pub const FULLDPS_THREADS_CHECK: usize = 4;
/// Damage types in `dmgTypeList` order.
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];
/// Breakdown buckets compared per oracle query.
pub const BUCKETS: [&str; 3] = ["BASE", "INC", "MORE"];
/// `summary.*` keys of the oracle Full DPS record the engine result holds, besides
/// `CullMultiplier` and the best-of ailments ([`BEST_AILMENTS`]).
pub const SUMMARY_KEYS: [&str; 4] = ["TotalDotDPS", "FullDoTComponentDPS", "ImpaleDPS", "DecayDPS"];

/// One build × variant of a Phase 5 oracle.
#[derive(Debug, Clone)]
pub struct Case {
    pub corpus_id: String,
    pub variant: String,
    pub file_hash: String,
    pub want_hash: Option<String>,
    pub doc: Result<BuildDoc, Diagnostic>,
    /// Variant definition: `preset`, `config`, `custom_mods`, `weapon_set`, `main`.
    pub variant_def: Value,
    /// Oracle `evaluation`: `mainSocketGroup`, `defence`, `fulldps`, `breakdowns`.
    pub evaluation: Value,
    /// Oracle headline values of this variant (`anchor_values.<variant>`, moonlaif only).
    pub anchor: Value,
    pub oracle_fork: String,
}

impl Case {
    /// `corpus id/variant` (the `explain.build` of a metric).
    // @spec CAP-12#12
    pub fn build(&self) -> String {
        format!("{}/{}", self.corpus_id, self.variant)
    }

    /// Engine evaluations one facts run performs: the main-group evaluation, one Full DPS per
    /// selection and one breakdown per anchor.
    // @spec CAP-12#7.2, CAP-12#9
    pub fn evaluations(&self) -> usize {
        let n = |k: &str| self.evaluation[k].as_object().map_or(0, Map::len);
        1 + n("fulldps") + n("breakdowns")
    }
}

// ---------------------------------------------------------------------------
// Comparison primitives
// ---------------------------------------------------------------------------

/// `exact` comparison relaxed to `|a−b| ≤ rel · max(1, |b|)` and tagged `class`.
// @spec CAP-12#7.1, README#5.5
pub fn compare_rel(path: &str, rust: Option<&Value>, oracle: Option<&Value>, build: &str, class: ToleranceClass, rel: f64) -> (ParityMetric, Option<&'static str>) {
    let (mut m, code) = compare_exact(path, rust, oracle, build);
    m.class = Some(class);
    if code != Some("parity.value_mismatch") {
        return (m, code);
    }
    match (rust.and_then(Value::as_f64), oracle.and_then(Value::as_f64)) {
        (Some(a), Some(b)) if (a - b).abs() <= rel * b.abs().max(1.0) => {
            m.verdict = MetricVerdict::Pass;
            m.explain = None;
            (m, None)
        }
        _ => (m, code),
    }
}

/// A value PoB left nil (`math.huge` is omitted by the oracle, CAP-12 §7.1): passes when the engine
/// value is absent or non-finite (`null` in the facts), or — for a `boolean` flag — 0 (false).
// @spec CAP-12#7.1, CAP-08#6.5
pub fn compare_absent(path: &str, rust: Option<&Value>, boolean: bool, build: &str) -> (ParityMetric, Option<&'static str>) {
    let ok = match rust {
        None | Some(Value::Null) => true,
        Some(v) => boolean && v.as_f64() == Some(0.0),
    };
    let fail = !ok;
    let m = ParityMetric {
        path: path.to_owned(),
        class: Some(ToleranceClass::Iterative),
        kind: Some("absent".into()),
        rust: rust.cloned(),
        oracle: Some(Value::Null),
        abs_err: None,
        rel_err: None,
        verdict: if fail { MetricVerdict::Fail } else { MetricVerdict::Pass },
        divergence_id: None,
        explain: fail.then(|| ExplainRef { build: build.to_owned(), stat: path.to_owned(), actor: None }),
    };
    (m, fail.then_some("parity.value_mismatch"))
}

/// One defence value at `iterative` (rel 1e-6): an oracle `null` is [`compare_absent`], a Lua
/// boolean compares as 1 / 0.
// @spec CAP-08#6.5, CAP-08#10.2, README#5.5
pub fn compare_iterative(path: &str, rust: Option<&Value>, oracle: &Value, build: &str) -> (ParityMetric, Option<&'static str>) {
    match oracle {
        Value::Null => compare_absent(path, rust, false, build),
        Value::Bool(b) => compare_rel(path, rust, Some(&json!(u8::from(*b))), build, ToleranceClass::Iterative, ITERATIVE_REL),
        o => compare_rel(path, rust, Some(o), build, ToleranceClass::Iterative, ITERATIVE_REL),
    }
}

// ---------------------------------------------------------------------------
// Rust facts
// ---------------------------------------------------------------------------

/// The Full DPS selection of an oracle `fulldps` record: `saved`, `all`, `none`, a group list, or
/// `list` with its `requested` groups.
// @spec CAP-08#6.6, CAP-12#6.2
pub fn selection(want: &Value) -> Result<FullDpsSelection, String> {
    let groups = |v: &Value| -> Option<FullDpsSelection> { Some(FullDpsSelection::Groups(v.as_array()?.iter().map(|g| g.as_u64().map(|g| g as u32)).collect::<Option<Vec<_>>>()?)) };
    let mode = &want["mode"];
    match mode.as_str() {
        Some("saved") => Ok(FullDpsSelection::Saved),
        Some("all") => Ok(FullDpsSelection::All),
        Some("none") => Ok(FullDpsSelection::None),
        Some("list") => groups(&want["requested"]).ok_or_else(|| format!("fulldps mode list without requested groups: {}", want["requested"])),
        _ => groups(mode).ok_or_else(|| format!("unknown fulldps mode {mode}")),
    }
}

/// Error diagnostics as JSON.
// @spec CAP-12#9
fn errors_of(d: &[Diagnostic]) -> Vec<Value> {
    d.iter().filter(|d| d.is_error()).map(|d| json!(d)).collect()
}

/// `SkillDPS` row key: `name`, plus ` [skillPart]` when the row names one.
// @spec CAP-08#6.6, CAP-12#7.1
pub fn skill_key(name: &str, skill_part: Option<&str>) -> String {
    match skill_part.filter(|p| !p.is_empty()) {
        Some(p) => format!("{name} [{p}]"),
        None => name.to_owned(),
    }
}

/// Canonical facts of one Full DPS result: the totals, the summary keys, the best-of ailments, the
/// `SkillDPS` rows in pass order and the error diagnostics.
// @spec CAP-08#6.6, CAP-08#10.4, CAP-12#7.2
pub fn full_dps_facts(r: &FullDpsResult) -> Value {
    let mut summary = Map::new();
    for (k, v) in [("TotalDotDPS", r.total_dot_dps), ("FullDoTComponentDPS", r.dot_dps), ("ImpaleDPS", r.impale_dps), ("DecayDPS", r.decay_dps), ("CullMultiplier", r.cull_multiplier)] {
        summary.insert(k.to_owned(), num(v));
    }
    for k in BEST_AILMENTS {
        summary.insert(k.to_owned(), num(r.best_ailments.get(k).map_or(0.0, |b| b.dps)));
    }
    let best: Map<String, Value> = r.best_ailments.iter().map(|(k, b)| (k.clone(), json!({ "dps": num(b.dps), "source": b.source }))).collect();
    let skills: Vec<Value> = r
        .skills
        .iter()
        .map(|s| {
            json!({ "key": skill_key(&s.name, s.skill_part.as_deref()), "group": s.group, "name": s.name, "skillPart": s.skill_part, "dps": num(s.dps), "count": num(s.count),
                "source": s.source, "minion": s.is_minion, "derived": s.is_derived })
        })
        .collect();
    json!({ "FullDPS": num(r.full_dps), "FullDotDPS": num(r.full_dot_dps), "summary": summary, "best": best, "skills": skills, "errors": errors_of(&r.diagnostics) })
}

/// A breakdown row value as a comparison key (12 significant digits; `nil` for a valueless row).
// @spec CAP-08#6.7
pub fn row_value(v: Option<f64>) -> String {
    v.map_or_else(|| "nil".to_owned(), |v| format!("{v:.12e}"))
}

/// Sorted `(source label, value)` rows of one bucket of a query node.
// @spec CAP-08#6.7, CAP-12#7.1
fn bucket_rows(node: &BreakdownNode, kind: &str) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = node.rows.as_deref().unwrap_or_default().iter().filter(|r: &&BreakdownRow| r.mod_type.as_deref() == Some(kind)).map(|r| (r.label.clone().unwrap_or_default(), row_value(r.value))).collect();
    rows.sort();
    rows
}

/// Canonical facts of one breakdown: value, root value, `reconstruct()`, root formula and inputs,
/// every bucketed child (`BASE` / `INC` / `MORE` totals and sorted rows) by label, the sha256 of
/// the whole SDK breakdown tree and the error diagnostics.
// @spec CAP-08#6.7, CAP-08#10.7, CAP-12#7.2
pub fn breakdown_facts(b: &BreakdownEval) -> Value {
    let opt = |v: Option<f64>| v.map_or(Value::Null, num);
    let root = b.root.as_ref();
    let mut queries = Map::new();
    for c in root.and_then(|r| r.children.as_deref()).unwrap_or_default() {
        let Some(bk) = c.buckets.as_ref() else { continue };
        let rows: Map<String, Value> = BUCKETS.iter().map(|k| ((*k).to_owned(), json!(bucket_rows(c, k)))).collect();
        queries.entry(c.label.clone()).or_insert_with(|| json!({ "BASE": opt(bk.base_value()), "INC": opt(bk.inc_value()), "MORE": opt(bk.more_value()), "rows": rows }));
    }
    let inputs: Map<String, Value> = root.and_then(|r| r.inputs.as_deref()).unwrap_or_default().iter().map(|i| (i.name.clone(), opt(i.value))).collect();
    let tree = root.map(|r| sha256_hex(serde_json::to_string(&pob2_cli::calc::breakdown_node(r)).unwrap_or_default().as_bytes()));
    json!({
        "stat": b.stat, "actor": b.actor, "value": opt(b.value), "root_value": opt(root.and_then(|r| r.value)), "reconstruct": opt(root.and_then(BreakdownNode::reconstruct)),
        "formula": root.and_then(|r| r.formula.clone()), "inputs": inputs, "queries": queries, "tree_sha256": tree, "errors": errors_of(&b.diagnostics),
    })
}

/// The breakdown request of an oracle anchor: `IL` for an Infernal Legion ailment, else its stat.
// @spec CAP-08#6.7, CAP-07#4.4
pub fn entry_stat(entry: &Value) -> Option<&str> {
    if entry["kind"].as_str().is_some_and(|k| k.starts_with("il_")) {
        Some("IL")
    } else {
        entry["stat"].as_str()
    }
}

/// The EHP solver constants of the loaded game data (`ehpMisc`), CAP-08 §6.5 defaults when unset.
// @spec CAP-08#6.5
fn ehp_misc(calc: &CalcData) -> Value {
    let get = |k: &str, d: f64| num(calc.game.misc.get(k).copied().unwrap_or(d));
    json!({
        "ehpCalcMaxDamage": get("ehpCalcMaxDamage", EHP_CALC_MAX_DAMAGE),
        "ehpCalcMaxIterationsToCalc": get("ehpCalcMaxIterationsToCalc", f64::from(EHP_CALC_MAX_ITERATIONS)),
        "ehpCalcSpeedUp": get("ehpCalcSpeedUp", EHP_CALC_SPEED_UP),
        "maxHitSmoothingPasses": get("maxHitSmoothingPasses", f64::from(MAX_HIT_SMOOTHING_PASSES)),
    })
}

/// The imported document of a case (`Err` = import failure).
// @spec CAP-12#9, CAP-02#4
fn doc_of(c: &Case) -> Result<&BuildDoc, ErrorObject> {
    c.doc.as_ref().map_err(|d| ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone()))
}

/// Full DPS facts of every oracle selection of a case, `{selection id: facts}`, each evaluated
/// with `threads` pass threads.
// @spec CAP-08#6.6, CAP-08#10.4, CAP-12#7.2
pub fn fulldps_facts(calc: &CalcData, pack: &Pack, c: &Case, threads: usize) -> Result<Value, ErrorObject> {
    let doc = doc_of(c)?;
    let group = c.evaluation["mainSocketGroup"].as_u64().unwrap_or(1) as u32;
    let build = options(&c.variant_def, group).map_err(ErrorObject::bad_args)?.build;
    let mut out = Map::new();
    for (id, want) in c.evaluation["fulldps"].as_object().into_iter().flatten() {
        let sel = selection(want).map_err(ErrorObject::bad_args)?;
        let r = calc.evaluate_full_dps(pack, doc, &FullDpsOptions { build: build.clone(), selection: sel, threads })?;
        out.insert(id.clone(), full_dps_facts(&r));
    }
    Ok(Value::Object(out))
}

/// Canonical facts of one case (see the module docs). `fulldps_threads` = Full DPS pass threads.
/// `Err` = import failure, a bad preset / selection or a missing main group.
// @spec CAP-08#6.5, CAP-08#6.6, CAP-08#6.7, CAP-12#7.2
pub fn facts(calc: &CalcData, pack: &Pack, c: &Case, fulldps_threads: usize) -> Result<Value, ErrorObject> {
    let doc = doc_of(c)?;
    let group = c.evaluation["mainSocketGroup"].as_u64().ok_or_else(|| ErrorObject::bad_args(format!("{}: oracle evaluation has no mainSocketGroup", c.build())))? as u32;
    let e = calc.evaluate_phase2(pack, doc, &options(&c.variant_def, group).map_err(ErrorObject::bad_args)?)?;
    let ev = evaluation_facts(&e);
    let fulldps = fulldps_facts(calc, pack, c, fulldps_threads)?;
    let mut breakdowns = Map::new();
    for (id, entry) in c.evaluation["breakdowns"].as_object().into_iter().flatten() {
        let g = entry["mainSocketGroup"].as_u64().unwrap_or(u64::from(group)) as u32;
        let stat = entry_stat(entry).ok_or_else(|| ErrorObject::bad_args(format!("{}: breakdown {id} has no stat", c.build())))?;
        let b = calc.evaluate_breakdown(pack, doc, &options(&c.variant_def, g).map_err(ErrorObject::bad_args)?, stat, None)?;
        breakdowns.insert(id.clone(), breakdown_facts(&b));
    }
    Ok(json!({ "outputs": ev["offence"], "main_skill": ev["main_skill"], "errors": ev["errors"], "ehp_misc": ehp_misc(calc), "fulldps": fulldps, "breakdowns": breakdowns }))
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// Defence metrics of one variant (`iterative`, see the module docs): `rust` = the case facts,
/// `want` = the oracle `evaluation.defence`, `anchor` = the oracle headline values.
// @spec CAP-08#6.5, CAP-08#10.2, CAP-12#7.1
pub fn defence_metrics(rust: &Value, want: &Value, anchor: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let out = &rust["outputs"];
    for sec in ["named", "estimation"] {
        for (k, w) in want[sec].as_object().into_iter().flatten() {
            push(&mut metrics, &mut codes, compare_iterative(&format!("defence.{sec}.{k}"), out.get(k), w, build));
        }
    }
    // Estimation keys PoB wrote as nil are listed in `estimation_keys` without a value.
    for k in want["estimation_keys"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|k| want["estimation"].get(*k).is_none()) {
        push(&mut metrics, &mut codes, compare_absent(&format!("defence.estimation.{k}"), out.get(k), false, build));
    }
    for t in DMG_TYPES {
        let k = format!("{t}MaximumHitTaken");
        push(&mut metrics, &mut codes, compare_iterative(&format!("defence.maximum_hit.{k}"), out.get(&k), want["maximum_hit"].get(t).unwrap_or(&Value::Null), build));
    }
    for k in want["absent"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        push(&mut metrics, &mut codes, compare_absent(&format!("defence.absent.{k}"), out.get(k), k == "ChaosInoculation", build));
    }
    for (k, w) in want["ehpMisc"].as_object().into_iter().flatten() {
        push(&mut metrics, &mut codes, compare_iterative(&format!("defence.ehpMisc.{k}"), rust["ehp_misc"].get(k), w, build));
    }
    // Headline EHP / maximum-hit anchors; the Full DPS anchors are the `fulldps` records.
    for (k, w) in anchor.as_object().into_iter().flatten().filter(|(k, _)| !k.starts_with("FullD")) {
        push(&mut metrics, &mut codes, compare_iterative(&format!("anchor.{k}"), out.get(k), w, build));
    }
    (metrics, codes.0)
}

/// `SkillDPS` rows of a list by key, each key's `(dps, count)` ranked by DPS descending.
// @spec CAP-08#6.6, CAP-12#7.1
fn rows_by_key<'a>(rows: impl Iterator<Item = (String, &'a Value)>) -> BTreeMap<String, Vec<(Value, Value)>> {
    let mut out: BTreeMap<String, Vec<(Value, Value)>> = BTreeMap::new();
    for (k, r) in rows {
        out.entry(k).or_default().push((r["dps"].clone(), r["count"].clone()));
    }
    for v in out.values_mut() {
        v.sort_by(|a, b| b.0.as_f64().unwrap_or(f64::NEG_INFINITY).total_cmp(&a.0.as_f64().unwrap_or(f64::NEG_INFINITY)));
    }
    out
}

/// Full DPS metrics of one selection (`float` rel 1e-9; sources and row keys `exact`): `rust` =
/// the selection's [`full_dps_facts`], `want` = the oracle `fulldps.<id>` record.
// @spec CAP-08#6.6, CAP-08#10.4, CAP-12#7.1
pub fn fulldps_metrics(rust: &Value, want: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let zero = json!(0);
    for k in ["FullDPS", "FullDotDPS"] {
        push(&mut metrics, &mut codes, compare_float(&format!("fulldps.{k}"), rust.get(k), Some(want.get(k).unwrap_or(&zero)), build));
    }
    let ws = &want["summary"];
    push(&mut metrics, &mut codes, compare_float("fulldps.CullMultiplier", rust["summary"].get("CullMultiplier"), Some(ws.get("CullMultiplier").unwrap_or(&zero)), build));
    for k in SUMMARY_KEYS.iter().chain(BEST_AILMENTS.iter()).filter(|k| ws.get(**k).is_some()) {
        push(&mut metrics, &mut codes, compare_float(&format!("fulldps.summary.{k}"), rust["summary"].get(*k), ws.get(*k), build));
    }
    let best = want["best"].as_object().cloned().unwrap_or_default();
    for (k, b) in &best {
        let r = &rust["best"][k];
        push(&mut metrics, &mut codes, compare_float(&format!("fulldps.best.{k}.dps"), r.get("dps"), b.get("dps"), build));
        push(&mut metrics, &mut codes, compare_exact(&format!("fulldps.best.{k}.source"), r.get("source"), b.get("source"), build));
    }
    let extra: Vec<Value> = rust["best"].as_object().into_iter().flatten().map(|(k, _)| k).filter(|k| !best.contains_key(*k)).map(|k| json!(k)).collect();
    push(&mut metrics, &mut codes, compare_exact("fulldps.best.keys_not_in_oracle", Some(&json!(extra)), Some(&json!([])), build));
    // SkillDPS rows keyed by `name [skillPart]` (the oracle's roll-up rows are the totals above).
    let want_rows = rows_by_key(want["skills"].as_array().into_iter().flatten().filter(|r| r["rollup"].as_bool() != Some(true)).map(|r| (skill_key(r["name"].as_str().unwrap_or(""), r["skillPart"].as_str()), r)));
    let rust_rows = rows_by_key(rust["skills"].as_array().into_iter().flatten().map(|r| (r["key"].as_str().unwrap_or("").to_owned(), r)));
    let counts = |m: &BTreeMap<String, Vec<(Value, Value)>>| -> Value { Value::Object(m.iter().map(|(k, v)| (k.clone(), json!(v.len()))).collect()) };
    push(&mut metrics, &mut codes, compare_exact("fulldps.skills.keys", Some(&counts(&rust_rows)), Some(&counts(&want_rows)), build));
    for (k, rows) in &want_rows {
        for (i, (dps, count)) in rows.iter().enumerate() {
            let r = rust_rows.get(k).and_then(|v| v.get(i));
            push(&mut metrics, &mut codes, compare_float(&format!("fulldps.skills[{k}]#{i}.dps"), r.map(|x| &x.0), Some(dps), build));
            push(&mut metrics, &mut codes, compare_float(&format!("fulldps.skills[{k}]#{i}.count"), r.map(|x| &x.1), Some(count), build));
        }
    }
    (metrics, codes.0)
}

/// Breakdown metrics of one anchor (`float` rel 1e-9 values and buckets, `exact` rows and source
/// counts): `rust` = the anchor's [`breakdown_facts`], `want` = the oracle `breakdowns.<id>`.
// @spec CAP-08#6.7, CAP-08#10.7, CAP-12#7.1
pub fn breakdown_metrics(rust: &Value, want: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let output = want.get("output");
    push(&mut metrics, &mut codes, compare_float("breakdown.value", rust.get("value"), output, build));
    push(&mut metrics, &mut codes, compare_float("breakdown.root_value", rust.get("root_value"), output, build));
    // CAP-08 §10.7: the root formula re-derives the oracle output from its inputs alone.
    push(&mut metrics, &mut codes, compare_float("breakdown.reconstruct", rust.get("reconstruct"), output, build));
    for (k, w) in want["formula"].as_object().into_iter().flatten().filter(|(k, _)| *k != "value") {
        push(&mut metrics, &mut codes, compare_float(&format!("breakdown.formula.{k}"), rust["inputs"].get(k), Some(w), build));
    }
    let queries = want["queries"].as_array().map_or(&[][..], Vec::as_slice);
    push(&mut metrics, &mut codes, compare_exact("breakdown.oracle_queries_empty", Some(&json!(queries.is_empty())), Some(&json!(false)), build));
    for q in queries {
        let label = q["label"].as_str().unwrap_or("");
        let Some(node) = rust["queries"].get(label) else {
            push(&mut metrics, &mut codes, compare_exact(&format!("breakdown.{label}"), None, Some(&json!("query")), build));
            continue;
        };
        for k in BUCKETS {
            push(&mut metrics, &mut codes, compare_float(&format!("breakdown.{label}.{k}"), node.get(k), q["sums"].get(k), build));
            let mut want_rows: Vec<(String, String)> = q["rows"][k].as_array().into_iter().flatten().map(|r| (r["source"].as_str().unwrap_or("").to_owned(), row_value(r["value"].as_f64()))).collect();
            want_rows.sort();
            push(&mut metrics, &mut codes, compare_exact(&format!("breakdown.{label}.rows.{k}"), node["rows"].get(k), Some(&json!(want_rows)), build));
            let sources: BTreeSet<&str> = node["rows"][k].as_array().into_iter().flatten().filter_map(|r| r[0].as_str()).collect();
            push(&mut metrics, &mut codes, compare_exact(&format!("breakdown.{label}.sources.{k}"), Some(&json!(sources.len())), Some(q["source_count"].get(k).unwrap_or(&json!(0))), build));
        }
    }
    (metrics, codes.0)
}

// ---------------------------------------------------------------------------
// Cases, entries, determinism
// ---------------------------------------------------------------------------

/// Evaluate and compare one case: the `phase5.defence` entry, one `phase5.fulldps` entry per
/// selection, one `phase5.breakdown` entry per anchor, then the `phase5.coverage` entry (CAP-12
/// §6.3, §9). The facts are the 1-thread reference run.
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-08#6.5, CAP-08#6.6, CAP-08#6.7
pub fn run_case(calc: &CalcData, pack: &Pack, pack_fork: &str, c: &Case) -> CaseOutput {
    compare_case(c, pack_fork, facts(calc, pack, c, 1))
}

/// The entries of one case from its `facts` (see [`run_case`]).
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-12#12
pub fn compare_case(c: &Case, pack_fork: &str, facts: Result<Value, ErrorObject>) -> CaseOutput {
    let build = c.build();
    let mut codes = BTreeSet::new();
    let mut entries = Vec::new();
    let variant_query = {
        let mut v = c.variant_def.as_object().cloned().unwrap_or_default();
        v.remove("id");
        v
    };
    let group = c.evaluation["mainSocketGroup"].clone();
    let input = |id: &str, extra: Value| {
        let mut q = Map::new();
        q.insert("id".into(), json!(id));
        q.insert("command".into(), json!(id.trim_start_matches("phase5.")));
        q.extend(variant_query.clone());
        q.extend(extra.as_object().cloned().unwrap_or_default());
        ParityInput { corpus_id: Some(c.corpus_id.clone()), file_hash: Some(c.file_hash.clone()), variant: Some(c.variant.clone()), query: Some(Value::Object(q)) }
    };
    let mut errors: Vec<Diagnostic> = Vec::new();
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut collect = |v: &Value| {
        for d in v.as_array().into_iter().flatten().filter_map(|d| serde_json::from_value::<Diagnostic>(d.clone()).ok()) {
            if seen.insert((d.code.clone(), d.subject.clone(), d.message.clone())) {
                errors.push(d);
            }
        }
    };
    match &facts {
        Ok(f) => {
            collect(&f["errors"]);
            let (m, cs) = defence_metrics(f, &c.evaluation["defence"], &c.anchor, &build);
            codes.extend(cs);
            entries.push(ParityEntry::new(input("phase5.defence", json!({ "group": group })), m));
            for (id, want) in c.evaluation["fulldps"].as_object().into_iter().flatten() {
                let rust = &f["fulldps"][id];
                collect(&rust["errors"]);
                let (m, cs) = fulldps_metrics(rust, want, &build);
                codes.extend(cs);
                entries.push(ParityEntry::new(input("phase5.fulldps", json!({ "selection": id, "mode": want["mode"], "requested": want.get("requested") })), m));
            }
            for (id, want) in c.evaluation["breakdowns"].as_object().into_iter().flatten() {
                let rust = &f["breakdowns"][id];
                collect(&rust["errors"]);
                let (m, cs) = breakdown_metrics(rust, want, &build);
                codes.extend(cs);
                entries.push(ParityEntry::new(input("phase5.breakdown", json!({ "breakdown": id, "stat": entry_stat(want), "group": want["mainSocketGroup"] })), m));
            }
        }
        Err(err) => {
            let (m, cd) = compare_exact("phase5.evaluate", Some(&json!({ "error": err })), Some(&json!("ok")), &build);
            codes.extend(cd.map(str::to_owned));
            entries.push(ParityEntry::new(input("phase5.evaluate", json!({ "group": group })), vec![m]));
        }
    }

    // Coverage (CAP-12 §9, CAP-01): import, calculation errors, input hash, fork commit.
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
    let mut e = ParityEntry::new(input("phase5.coverage", json!({})), cov);
    e.rust_diagnostics = errors;
    entries.push(e);
    CaseOutput { entries, codes, facts }
}

/// Canonical hash of the facts of every case, in case order (CAP-12 §7.2).
// @spec CAP-12#7.2
pub fn facts_hash(facts: &[Result<Value, ErrorObject>]) -> String {
    crate::phase1::facts_hash(facts)
}

/// Canonical hash of the Full DPS facts alone (the `fulldps` member of full case facts, or
/// [`fulldps_facts`] results), in case order.
// @spec CAP-12#7.2, CAP-08#10.4
pub fn fulldps_hash(facts: &[Result<Value, ErrorObject>]) -> String {
    let only: Vec<Result<Value, ErrorObject>> = facts.iter().map(|f| f.as_ref().map(|v| v.get("fulldps").cloned().unwrap_or_else(|| v.clone())).map_err(Clone::clone)).collect();
    facts_hash(&only)
}

/// Facts of every case from scratch (one determinism run), Full DPS at `fulldps_threads`.
// @spec CAP-12#7.2, CAP-11#7.3
pub fn all_facts(calc: &CalcData, pack: &Pack, cases: &[Case], fulldps_threads: usize) -> Vec<Result<Value, ErrorObject>> {
    cases.iter().map(|c| facts(calc, pack, c, fulldps_threads)).collect()
}

/// Full DPS facts of every case from scratch at `threads` pass threads.
// @spec CAP-12#7.2, CAP-08#10.4
pub fn all_fulldps(calc: &CalcData, pack: &Pack, cases: &[Case], threads: usize) -> Vec<Result<Value, ErrorObject>> {
    cases.iter().map(|c| fulldps_facts(calc, pack, c, threads)).collect()
}

/// The `phase5.determinism` entry (CAP-12 §7.1, §7.2): the reference facts hash against a second
/// serial run and `threads` concurrent runs ([`crate::determinism_entry`]), plus the reference
/// Full DPS facts (1 pass thread) against a fresh run at [`FULLDPS_THREADS_CHECK`] pass threads,
/// bit for bit. Returns the entry and whether any run differed.
// @spec CAP-12#7.1, CAP-12#7.2, CAP-11#7.3, CAP-08#10.4
pub fn determinism(calc: &CalcData, pack: &Pack, cases: &[Case], reference: &[Result<Value, ErrorObject>], threads: usize) -> (ParityEntry, bool) {
    let evaluations: usize = cases.iter().map(Case::evaluations).sum();
    let (mut entry, mut nondeterministic) = crate::determinism_entry("phase5", &facts_hash(reference), threads, cases.len(), evaluations, || facts_hash(&all_facts(calc, pack, cases, 1)));
    let h4 = fulldps_hash(&all_fulldps(calc, pack, cases, FULLDPS_THREADS_CHECK));
    let (mut m, c) = compare_exact(&format!("determinism.phase5.fulldps_threads_1_vs_{FULLDPS_THREADS_CHECK}_sha256"), Some(&json!(h4)), Some(&json!(fulldps_hash(reference))), "phase5/all");
    m.kind = Some("hash".into());
    nondeterministic |= c.is_some();
    entry.metrics.push(m);
    if let Some(q) = entry.query.as_mut() {
        q["fulldps_threads"] = json!([1, FULLDPS_THREADS_CHECK]);
    }
    if let Some(q) = entry.input.as_mut().and_then(|i| i.query.as_mut()) {
        q["fulldps_threads"] = json!([1, FULLDPS_THREADS_CHECK]);
    }
    (entry, nondeterministic)
}

/// Cases of one Phase 5 oracle build (`input`, `variant_order`, `variants`, optional
/// `anchor_values`) whose input text was already read.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn build_cases(id: &str, b: &Value, text: &str, file_hash: &str, want_hash: Option<String>, fork: &str, pack: &Pack) -> Result<Vec<Case>, String> {
    let doc = pob2_model::import(text, Some(pack), &Default::default()).map_err(|e| Diagnostic::error(e.code.clone(), "CAP-02", id, e.to_string()));
    let mut out = Vec::new();
    for v in b.get("variant_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let vd = &b["variants"][v];
        if !vd["evaluation"].is_object() {
            return Err(format!("phase 5 oracle {id}: variant {v} listed but has no evaluation"));
        }
        out.push(Case {
            corpus_id: id.to_owned(),
            variant: v.to_owned(),
            file_hash: file_hash.to_owned(),
            want_hash: want_hash.clone(),
            doc: doc.clone(),
            variant_def: vd.get("variant").cloned().unwrap_or(Value::Null),
            evaluation: vd["evaluation"].clone(),
            anchor: b.pointer(&format!("/anchor_values/{v}")).cloned().unwrap_or(Value::Null),
            oracle_fork: fork.to_owned(),
        });
    }
    Ok(out)
}

/// Cases of a `pob2-oracle-phase5/1` adversarial file, in `build_order` × `variant_order`. Input
/// paths resolve through `resolve`; a missing input is a harness setup error.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_cases(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Case>, String> {
    if file.get("schema").and_then(Value::as_str) != Some(PHASE5_SCHEMA) {
        return Err(format!("phase 5 adversarial oracle is not {PHASE5_SCHEMA}"));
    }
    let fork = file.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut out = Vec::new();
    for b in file.get("build_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let bd = &file["builds"][b];
        let rel = bd.pointer("/input/path").and_then(Value::as_str).ok_or_else(|| format!("phase 5 adversarial {b}: no input.path"))?;
        let p = resolve(rel).ok_or_else(|| format!("phase 5 adversarial {b}: input {rel} not found"))?;
        let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let hash = sha256_hex(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", p.display()))?;
        let want = bd.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
        out.extend(build_cases(b, bd, &text, &hash, want, &fork, pack)?);
    }
    Ok(out)
}

/// Per-surface counts of a case set: `(defence variants, Full DPS selections, breakdown anchors)`.
// @spec CAP-12#9, CAP-12#12
pub fn surface_counts(cases: &[Case]) -> (usize, usize, usize) {
    let n = |c: &Case, k: &str| c.evaluation[k].as_object().map_or(0, Map::len);
    (cases.len(), cases.iter().map(|c| n(c, "fulldps")).sum(), cases.iter().map(|c| n(c, "breakdowns")).sum())
}

/// Number of metrics in the Phase 5 comparison entries (`phase5.defence` / `.fulldps` /
/// `.breakdown`), by entry id: for the run summary.
// @spec CAP-12#9, CAP-12#12
pub fn comparisons(entries: &[ParityEntry]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for e in entries {
        if let Some(id) = e.query.as_ref().and_then(|q| q["id"].as_str()).filter(|id| matches!(*id, "phase5.defence" | "phase5.fulldps" | "phase5.breakdown")) {
            *out.entry(id.to_owned()).or_default() += e.metrics.len();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal oracle defence record and the matching Rust facts: a finite physical maximum hit,
    /// a Chaos maximum hit PoB left nil (CI ⇒ `math.huge`), a Lua boolean, a nil estimation key
    /// and the absent `ChaosInoculation` flag.
    // @spec CAP-12#16.2
    fn defence_fixture() -> (Value, Value) {
        let want = json!({
            "named": { "TotalEHP": 30655.75203249933, "PhysicalDamageReduction": 0 },
            "estimation": { "AnyBypass": true, "EnemyCritChance": 4.85 },
            "estimation_keys": ["AnyBypass", "EnemyCritChance", "LifeLossLostOverTime"],
            "maximum_hit": { "Physical": 13987 },
            "absent": ["AverageDamageTaken", "ChaosInoculation"],
            "ehpMisc": { "ehpCalcSpeedUp": 8 }
        });
        let rust = json!({
            "outputs": { "TotalEHP": 30655.75203249933, "PhysicalDamageReduction": 0, "AnyBypass": 1, "EnemyCritChance": 4.85, "PhysicalMaximumHitTaken": 13987,
                "LightningMaximumHitTaken": null, "ChaosInoculation": 0 },
            "ehp_misc": { "ehpCalcSpeedUp": 8 }
        });
        (want, rust)
    }

    // @spec CAP-08#6.5, CAP-08#10.2, CAP-12#7.1, README#5.5
    #[test]
    fn defence_metrics_are_iterative_with_nil_and_boolean_rules() {
        let (want, rust) = defence_fixture();
        let anchor = json!({ "TotalEHP": 30655.75203249933, "FullDPS_all": 1.0 });
        let (m, c) = defence_metrics(&rust, &want, &anchor, "moonlaif/saved");
        assert!(c.is_empty(), "{m:#?}");
        assert!(m.iter().all(|x| x.class == Some(ToleranceClass::Iterative)), "{m:#?}");
        let paths: Vec<&str> = m.iter().map(|x| x.path.as_str()).collect();
        for p in ["defence.named.TotalEHP", "defence.estimation.AnyBypass", "defence.estimation.LifeLossLostOverTime", "defence.maximum_hit.PhysicalMaximumHitTaken",
            "defence.maximum_hit.ChaosMaximumHitTaken", "defence.absent.ChaosInoculation", "defence.ehpMisc.ehpCalcSpeedUp", "anchor.TotalEHP"] {
            assert!(paths.contains(&p), "{p} missing from {paths:?}");
        }
        assert!(!paths.contains(&"anchor.FullDPS_all"), "Full DPS anchors are the fulldps records");
        // Within rel 1e-6 passes (iterative), beyond fails; a finite value where PoB has nil fails.
        let mut r = rust.clone();
        r["outputs"]["TotalEHP"] = json!(30655.75203249933 * (1.0 + 5e-7));
        assert!(defence_metrics(&r, &want, &Value::Null, "b").1.is_empty());
        r["outputs"]["TotalEHP"] = json!(30655.75203249933 * (1.0 + 2e-6));
        r["outputs"]["ChaosMaximumHitTaken"] = json!(31468);
        r["outputs"]["AnyBypass"] = json!(0);
        r["outputs"]["ChaosInoculation"] = json!(1);
        let (m, c) = defence_metrics(&r, &want, &Value::Null, "b");
        assert!(c.contains("parity.value_mismatch"));
        let failed: Vec<&str> = m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.as_str()).collect();
        assert_eq!(failed, vec!["defence.named.TotalEHP", "defence.estimation.AnyBypass", "defence.maximum_hit.ChaosMaximumHitTaken", "defence.absent.ChaosInoculation"]);
    }

    // @spec CAP-08#6.6, CAP-08#10.4, CAP-12#7.1
    #[test]
    fn fulldps_metrics_key_rows_and_flag_extra_best_sources() {
        let want = json!({
            "FullDPS": 1797.5529214977962, "FullDotDPS": 665.4160308454179,
            "summary": { "CullMultiplier": 1.0526315789473684, "TotalDotDPS": 665.4160308454179, "IgniteDPS": 10.1, "CullingDPS": 89.9 },
            "best": { "IgniteDPS": { "dps": 10.1, "source": "Flameblast" } },
            "skills": [
                { "name": "Best Ignite DPS", "dps": 10.1, "count": 1, "rollup": true, "source": "Flameblast" },
                { "name": "Poisonburst Arrow", "dps": 190.0, "count": 1, "rollup": false },
                { "name": "Poisonburst Arrow", "dps": 222.0, "count": 1, "rollup": false },
                { "name": "Skeletal Warrior Minion", "skillPart": "Skeletal Warrior: Basic Attack", "dps": 5.0, "count": 2, "rollup": false }
            ]
        });
        let rust = json!({
            "FullDPS": 1797.5529214977962, "FullDotDPS": 665.4160308454179,
            "summary": { "CullMultiplier": 1.0526315789473684, "TotalDotDPS": 665.4160308454179, "IgniteDPS": 10.1 },
            "best": { "IgniteDPS": { "dps": 10.1, "source": "Flameblast" } },
            "skills": [
                { "key": "Poisonburst Arrow", "dps": 222.0, "count": 1 },
                { "key": "Skeletal Warrior Minion [Skeletal Warrior: Basic Attack]", "dps": 5.0, "count": 2 },
                { "key": "Poisonburst Arrow", "dps": 190.0, "count": 1 }
            ]
        });
        let (m, c) = fulldps_metrics(&rust, &want, "p5_01/saved");
        assert!(c.is_empty(), "{m:#?}");
        let paths: Vec<&str> = m.iter().map(|x| x.path.as_str()).collect();
        for p in ["fulldps.FullDPS", "fulldps.CullMultiplier", "fulldps.summary.TotalDotDPS", "fulldps.summary.IgniteDPS", "fulldps.best.IgniteDPS.source", "fulldps.skills.keys",
            "fulldps.skills[Poisonburst Arrow]#0.dps", "fulldps.skills[Poisonburst Arrow]#1.dps", "fulldps.skills[Skeletal Warrior Minion [Skeletal Warrior: Basic Attack]]#0.count"] {
            assert!(paths.contains(&p), "{p} missing from {paths:?}");
        }
        assert_eq!(m.iter().find(|x| x.path == "fulldps.skills[Poisonburst Arrow]#0.dps").unwrap().rust, Some(json!(222.0)), "rows of one key rank by DPS desc");
        // Fault injection: a nudged FullDPS, a wrong best source, an extra best ailment, a lost row.
        let mut r = rust.clone();
        r["FullDPS"] = json!(1797.5529214977962 * (1.0 + 1e-6));
        r["best"]["IgniteDPS"]["source"] = json!("Fireball");
        r["best"]["PoisonDPS"] = json!({ "dps": 1.0, "source": "Gas Arrow" });
        r["skills"].as_array_mut().unwrap().pop();
        let (m, c) = fulldps_metrics(&r, &want, "b");
        assert!(c.contains("parity.value_mismatch") && c.contains("parity.missing_key"), "{c:?}");
        let failed: Vec<&str> = m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.as_str()).collect();
        assert_eq!(failed, vec!["fulldps.FullDPS", "fulldps.best.IgniteDPS.source", "fulldps.best.keys_not_in_oracle", "fulldps.skills.keys", "fulldps.skills[Poisonburst Arrow]#1.dps", "fulldps.skills[Poisonburst Arrow]#1.count"]);
    }

    // @spec CAP-08#6.7, CAP-08#10.7, CAP-12#7.1
    #[test]
    fn breakdown_metrics_compare_buckets_rows_sources_and_reconstruct() {
        let want = json!({
            "output": 1747, "formula": { "base": 1657, "inc": 11, "value": 1747 },
            "queries": [{ "label": "Life", "sums": { "BASE": 1657, "INC": 11, "MORE": 1, "FLAG": false },
                "rows": { "BASE": [{ "source": "Base", "value": 1180 }, { "source": "Strength", "value": 477 }], "INC": [{ "source": "Tree:1", "value": 11 }], "MORE": [] },
                "source_count": { "BASE": 2, "INC": 1, "MORE": 0 } }]
        });
        let rows = |v: &[(&str, f64)]| -> Value { json!(v.iter().map(|(s, x)| (s.to_string(), row_value(Some(*x)))).collect::<Vec<_>>()) };
        let rust = json!({
            "value": 1747, "root_value": 1747, "reconstruct": 1747, "inputs": { "base": 1657, "inc": 11 },
            "queries": { "Life": { "BASE": 1657, "INC": 11, "MORE": 1, "rows": { "BASE": rows(&[("Base", 1180.0), ("Strength", 477.0)]), "INC": rows(&[("Tree:1", 11.0)]), "MORE": rows(&[]) } } }
        });
        let (m, c) = breakdown_metrics(&rust, &want, "moonlaif/saved");
        assert!(c.is_empty(), "{m:#?}");
        let paths: Vec<&str> = m.iter().map(|x| x.path.as_str()).collect();
        for p in ["breakdown.value", "breakdown.reconstruct", "breakdown.formula.base", "breakdown.Life.BASE", "breakdown.Life.MORE", "breakdown.Life.rows.INC", "breakdown.Life.sources.BASE"] {
            assert!(paths.contains(&p), "{p} missing from {paths:?}");
        }
        assert!(!paths.contains(&"breakdown.formula.value"));
        // Fault injection: a nudged INC bucket, a reconstruct off by one, a row moved to another source.
        let mut r = rust.clone();
        r["queries"]["Life"]["INC"] = json!(11.0 * (1.0 + 1e-6));
        r["reconstruct"] = json!(1748);
        r["queries"]["Life"]["rows"]["BASE"] = rows(&[("Base", 1180.0), ("Base", 477.0)]);
        let (m, c) = breakdown_metrics(&r, &want, "b");
        assert!(c.contains("parity.value_mismatch"));
        let failed: Vec<&str> = m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.as_str()).collect();
        assert_eq!(failed, vec!["breakdown.reconstruct", "breakdown.Life.rows.BASE", "breakdown.Life.sources.BASE", "breakdown.Life.INC"]);
        // A query the engine did not produce is a missing key.
        let mut r = rust.clone();
        r["queries"] = json!({});
        assert!(breakdown_metrics(&r, &want, "b").1.contains("parity.missing_key"));
    }

    // @spec CAP-08#6.6, CAP-12#6.2
    #[test]
    fn oracle_fulldps_modes_become_selections() {
        assert_eq!(selection(&json!({ "mode": "saved" })), Ok(FullDpsSelection::Saved));
        assert_eq!(selection(&json!({ "mode": "all" })), Ok(FullDpsSelection::All));
        assert_eq!(selection(&json!({ "mode": [4, 8] })), Ok(FullDpsSelection::Groups(vec![4, 8])));
        assert_eq!(selection(&json!({ "mode": "list", "requested": [2, 3] })), Ok(FullDpsSelection::Groups(vec![2, 3])));
        assert!(selection(&json!({ "mode": "list" })).is_err());
        assert!(selection(&json!({ "mode": "weird" })).is_err());
        assert_eq!(skill_key("Spark", None), "Spark");
        assert_eq!(skill_key("Skeletal Reaver Minion", Some("Skeletal Reaver: Basic Attack")), "Skeletal Reaver Minion [Skeletal Reaver: Basic Attack]");
    }
}
