//! The Phase 6 gate (README §3 Phase 6; CAP-09 §4 – §9, §13): what-if overlays, candidate
//! selection with the Patch-0002 cache keys, Node Power, the Full Power Report and the upgrade
//! sweeps of every Phase 6 oracle unit — moonlaif's five units (`<id>.phase6.oracle.json`:
//! `g4_whatif`, `g4_full`, `g4_sweeps`, `g8`, `g4_fd48`) and every unit of the four builds of the
//! Phase 6 adversarial file (`pob2-oracle-phase6/1`, `p6_01`..`p6_04`) — replayed op by op on a
//! [`BaseSnapshot`] of the unit's `setup` through [`pob2_calc::overlay`] and
//! [`pob2_calc::sweep`], plus the `pob2` RPC surface of the same queries through
//! [`pob2_cli::Engine`]:
//!
//! - `phase6.candidates`: `(candidates, modKeys, cache keys)`, the dist histogram and every
//!   reported row (`modKey` text, cache-key suffix, dist, alloc, type, name, ascendancy) `exact`;
//!   moonlaif's `anchor` counts `exact`.
//! - `phase6.nodepower`: counts and evals `exact`; every ranked table row's `value` / `perPoint`
//!   (and for `offence/defence` the `offence` / `defence` / `defencePerPoint`) at `float`
//!   rel 1e-9 (`iterative` rel 1e-6 for EHP / maximum-hit selectors), the ranked order (same id,
//!   or a value tie), the split report (keys, suffixes, member ids, `differs` / `differs_stats`
//!   `exact`, values within tolerance) and the `verify_keys` re-evaluations (`exact`); the
//!   radius-jewel build's `min_split_differs` and radius indices in its cache keys.
//! - `phase6.path_power` (Full Power Report): per target `value`, `pathValue`, `path`, `dist`,
//!   `alloc` and the `path_steps` contract (one step per path node, last cumulative = pathValue
//!   bit for bit, step gains summing to it). Equal-length shortest paths pick a different node set
//!   in Lua (`pairs` hash order) than the Rust lowest-hash tie-break: then the oracle's path
//!   re-scored by Rust must equal the oracle `pathValue` and the Rust path's own re-score must equal
//!   the Rust `pathValue` bit for bit.
//! - `phase6.whatif`: every what-if row (`before` / `after` / `delta` / `pct` of every selector)
//!   with `debug_verify` (zero `cache.reuse_mismatch`), and `whatif == nodepower` for single-node
//!   rows (CAP-09 §13.2).
//! - `phase6.upgrade`: the anoint, support, config, rune and item sweeps — ranked rows (ties
//!   allowed), per row and selector `before` / `after` / `delta` / `pct`, pools and counts
//!   `exact`, anoint names and recipes `exact`.
//! - `phase6.errors`: every oracle request error's `code` and `message` `exact`.
//! - `phase6.invariants`: the exact no-op overlay, the depth-1 top candidate, `whatif ==
//!   nodepower` bit for bit and a real allocation's delta (rel 1e-6 of Node Power, 1e-9 of the
//!   oracle).
//! - `phase6.rpc`: `whatif` (with the 5-Dimension Scorecard and Red Flags), `hover_delta`,
//!   `nodepower`, `heatmap`, `upgrade` and `search` dispatched by [`pob2_cli::Engine`] on moonlaif,
//!   compared with the same oracle rows.
//! - `phase6.coverage` (one entry per unit): import errors, op errors, oracle failures, input
//!   sha256, fork commit.
//!
//! The Rust side is one canonical JSON document per unit ([`unit_facts`]: the outputs of every op,
//! op id → facts) plus the RPC facts. The determinism check ([`determinism`]) hashes the bounded
//! ops of every unit (every op but the full-tree Node Power sweeps, which the comparison pass runs
//! once) and the RPC facts over 2 serial + N concurrent runs, and compares moonlaif's `g4_sweeps`
//! ops and depth-2 Node Power at 1 sweep thread with the [`SWEEP_THREADS`] reference byte for byte
//! (CAP-12 §7.1, §7.2; CAP-09 §8).

// `Diagnostic` is the engine's error type, returned unchanged (as in `pob2_calc::overlay`).
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_calc::fulldps::FullDpsSelection;
use pob2_calc::model::{BuildDoc, ConfigValue};
use pob2_calc::overlay::{edits_from_json, offence_defence};
use pob2_calc::sweep::{anoint_pool, anoint_sweep, config_sweep, item_sweep, node_power_multi, power_report_multi, row_json, rune_sweep, select_candidates, support_pool, support_sweep, CandidateSet, ItemCandidate, SweepResult, SweepSpec, UpgradeResult, UpgradeSpec, PAIR};
use pob2_calc::{whatif, BaseSnapshot, BuildOptions, OverlayEdit, Phase2Options, TreeEdit, WhatifOptions, WhatifResult};
use pob2_cli::calc::CalcData;
use pob2_cli::{Engine, EngineOptions};
use pob2_data::{Diagnostic, Pack};
use pob2_sdk::*;
use serde_json::{json, Map, Value};

use crate::{compare_exact, push, sha256_hex, strip_timing, Codes};

/// Schema of the Phase 6 oracle files (corpus snapshots and the adversarial file).
pub const PHASE6_SCHEMA: &str = "pob2-oracle-phase6/1";
/// Phase 6 adversarial oracle looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const ADVERSARIAL6_FILE: &str = "adversarial/phase6_adversarial.oracle.json";
/// README §5.5 `float` tolerance of every sweep / what-if value.
pub const FLOAT_REL: f64 = 1e-9;
/// README §5.5 `iterative` tolerance: EHP / maximum-hit selectors.
pub const ITERATIVE_REL: f64 = 1e-6;
/// Sweep worker threads of the comparison pass and of the RPC queries (CAP-09 §8 4-core target);
/// the determinism check compares it with 1 thread.
pub const SWEEP_THREADS: usize = 4;
/// Request ids of the oracle `errors` op per build: `(corpus id, unallocated node, plain node
/// without an Instill recipe, socket group)` — the probe's own request, not recorded in the file.
pub const ERROR_REQUESTS: [(&str, u32, u32, u32); 2] = [("moonlaif", 4, 229, 1), ("p6_03_item_rune_support_upgrades", 4, 4739, 1)];
/// Selector names of the 5-Dimension Scorecard, in order (CAP-09 §5).
pub const SCORECARD_DIMENSIONS: [&str; 5] = ["damage", "ehp", "sustain", "resources", "speed"];

/// One unit of a Phase 6 oracle (a build × base-snapshot setup and its ops).
#[derive(Debug, Clone)]
pub struct Unit {
    pub corpus_id: String,
    pub unit: String,
    pub file_hash: String,
    pub want_hash: Option<String>,
    pub doc: Arc<Result<BuildDoc, Diagnostic>>,
    /// Oracle unit: `setup`, `unit.ops`, `results`.
    pub oracle: Value,
    /// Build expectations (`expect.min_split_differs`).
    pub expect: Value,
    /// moonlaif's `anchor` counts (first unit only).
    pub anchor: Value,
    /// Oracle-side failures of the file (`build_failures`, `anchor_failures`, `invariant_failures`).
    pub oracle_failures: usize,
    pub oracle_fork: String,
}

impl Unit {
    /// `corpus id/unit` (the `explain.build` of a metric).
    // @spec CAP-12#12
    pub fn build(&self) -> String {
        format!("{}/{}", self.corpus_id, self.unit)
    }

    /// The unit's ops (`unit.ops`).
    // @spec CAP-12#6.2
    pub fn ops(&self) -> &[Value] {
        self.oracle.pointer("/unit/ops").and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
}

// ---------------------------------------------------------------------------
// Comparison primitives
// ---------------------------------------------------------------------------

/// Oracle tolerance of a selector: `iterative` 1e-6 for EHP / maximum-hit selectors, else
/// `float` 1e-9.
// @spec CAP-12#6.3, README#5.5
pub fn tol_of(stat: &str) -> f64 {
    if stat.contains("EHP") || stat.ends_with("MaximumHitTaken") {
        ITERATIVE_REL
    } else {
        FLOAT_REL
    }
}

/// Numeric oracle value (`null` = 0, as the probe's `P.stat_value`).
// @spec CAP-12#6.3
fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// Oracle id of a row as a string (anoint node ids are numbers, config ids strings).
// @spec CAP-09#9
fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A numeric metric: passes when `|rust − oracle| ≤ tol · max(|scale|, 1)` (README §5.5); `tol`
/// above [`FLOAT_REL`] is the `iterative` class. A missing Rust value is `parity.missing_key`.
// @spec CAP-12#7.1, README#5.5
pub fn num_metric(path: &str, rust: Option<f64>, oracle: f64, tol: f64, scale: f64, build: &str) -> (ParityMetric, Option<&'static str>) {
    let sc = scale.abs().max(1.0);
    let abs = rust.map(|a| (a - oracle).abs());
    let ok = abs.is_some_and(|d| d <= tol * sc) || (rust.is_some_and(f64::is_nan) && oracle.is_nan());
    let code = match (rust, ok) {
        (_, true) => None,
        (None, false) => Some("parity.missing_key"),
        (Some(_), false) => Some("parity.value_mismatch"),
    };
    let m = ParityMetric {
        path: path.to_owned(),
        class: Some(if tol > FLOAT_REL { ToleranceClass::Iterative } else { ToleranceClass::Float }),
        kind: Some("number".into()),
        rust: rust.map(|v| json!(v)),
        oracle: Some(json!(oracle)),
        abs_err: abs.filter(|d| d.is_finite()),
        rel_err: abs.filter(|d| d.is_finite()).map(|d| d / sc),
        verdict: if ok { MetricVerdict::Pass } else { MetricVerdict::Fail },
        divergence_id: None,
        explain: (!ok).then(|| ExplainRef { build: build.to_owned(), stat: path.to_owned(), actor: None }),
    };
    (m, code)
}

/// An `exact` check whose pass rule is `ok` (a ranked-order position that may hold a value tie,
/// a `>=` bound, a bit-identity): `rust` / `oracle` are recorded as given.
// @spec CAP-12#7.1
pub fn check_metric(path: &str, kind: &str, rust: Value, oracle: Value, ok: bool, build: &str) -> (ParityMetric, Option<&'static str>) {
    let m = ParityMetric {
        path: path.to_owned(),
        class: Some(ToleranceClass::Exact),
        kind: Some(kind.to_owned()),
        rust: Some(rust),
        oracle: Some(oracle),
        abs_err: None,
        rel_err: None,
        verdict: if ok { MetricVerdict::Pass } else { MetricVerdict::Fail },
        divergence_id: None,
        explain: (!ok).then(|| ExplainRef { build: build.to_owned(), stat: path.to_owned(), actor: None }),
    };
    (m, (!ok).then_some("parity.value_mismatch"))
}

/// `pct` of a delta: absent on both sides passes; present on one side only is
/// `parity.missing_key`; else [`num_metric`] at `scale`.
// @spec CAP-09#4, CAP-12#7.1
fn pct_metric(path: &str, rust: Option<f64>, oracle: Option<f64>, tol: f64, scale: f64, build: &str) -> (ParityMetric, Option<&'static str>) {
    match (rust, oracle) {
        (Some(_), Some(o)) => num_metric(path, rust, o, tol, scale, build),
        (r, o) => compare_exact(path, Some(&json!(r)), Some(&json!(o)), build),
    }
}

/// Metric collector of one entry.
struct Acc<'a> {
    build: &'a str,
    metrics: Vec<ParityMetric>,
    codes: Codes,
}

impl<'a> Acc<'a> {
    // @spec CAP-12#12
    fn new(build: &'a str) -> Acc<'a> {
        Acc { build, metrics: Vec::new(), codes: Codes::default() }
    }

    // @spec CAP-12#7.1, README#5.5
    fn num(&mut self, path: &str, rust: Option<f64>, oracle: f64, tol: f64, scale: f64) {
        push(&mut self.metrics, &mut self.codes, num_metric(path, rust, oracle, tol, scale, self.build));
    }

    // @spec CAP-12#7.1
    fn exact(&mut self, path: &str, rust: &Value, oracle: &Value) {
        push(&mut self.metrics, &mut self.codes, compare_exact(path, Some(rust), Some(oracle), self.build));
    }

    // @spec CAP-12#7.1
    fn check(&mut self, path: &str, kind: &str, rust: Value, oracle: Value, ok: bool) {
        push(&mut self.metrics, &mut self.codes, check_metric(path, kind, rust, oracle, ok, self.build));
    }

    // @spec CAP-09#4, CAP-12#7.1
    fn pct(&mut self, path: &str, rust: Option<f64>, oracle: Option<f64>, tol: f64, scale: f64) {
        push(&mut self.metrics, &mut self.codes, pct_metric(path, rust, oracle, tol, scale, self.build));
    }

    /// An op that failed to evaluate (`facts.error`) against the oracle's success.
    // @spec CAP-12#7.1, CAP-12#9
    fn op_error(&mut self, path: &str, facts: &Value) -> bool {
        match facts.get("error") {
            Some(e) => {
                self.check(path, "error", json!({ "error": e }), json!("ok"), false);
                true
            }
            None => false,
        }
    }
}

/// The `before` / `after` / `delta` / `pct` of every oracle selector of one row (`stats` map)
/// against a Rust result in the same shape (`before` / `after` / `delta` / `pct` maps):
/// `before` / `after` relative to their own magnitude, `delta` / `pct` to the magnitude of the
/// values they are computed from (CAP-09 §4).
// @spec CAP-09#4, CAP-09#9, CAP-12#6.3
fn compare_stats(acc: &mut Acc, prefix: &str, ours: &Value, theirs: &Value) {
    for (stat, o) in theirs.as_object().into_iter().flatten() {
        let tol = tol_of(stat);
        let (ob, oa, od) = (f(&o["before"]), f(&o["after"]), f(&o["delta"]));
        let scale = ob.abs().max(oa.abs());
        let get = |k: &str| ours[k][stat].as_f64();
        acc.num(&format!("{prefix}.{stat}.before"), get("before"), ob, tol, ob);
        acc.num(&format!("{prefix}.{stat}.after"), get("after"), oa, tol, oa);
        acc.num(&format!("{prefix}.{stat}.delta"), get("delta"), od, tol, scale);
        let sc = if ob != 0.0 { 100.0 * scale / ob.abs() } else { 1.0 };
        acc.pct(&format!("{prefix}.{stat}.pct"), get("pct"), o["pct"].as_f64(), tol, sc);
    }
}

/// One ranked Node Power table (oracle `tables[stat]`) against our wire rows of that selector:
/// row count, rows matched by id (`value`, `perPoint`, and for the pair `offence` / `defence` /
/// `defencePerPoint`) and the ranked order (same id at the same position, or a value tie).
// @spec CAP-09#7.3, CAP-09#7.5, CAP-12#6.3
fn compare_table(acc: &mut Acc, prefix: &str, stat: &str, ours: &[Value], theirs: &[Value]) {
    let tol = tol_of(stat);
    let by_id: BTreeMap<u64, &Value> = ours.iter().filter_map(|r| Some((r["id"].as_u64()?, r))).collect();
    acc.exact(&format!("{prefix}.{stat}.rows"), &json!(ours.len()), &json!(theirs.len()));
    for (pos, t) in theirs.iter().enumerate() {
        let id = t["id"].as_u64().unwrap_or_default();
        let p = format!("{prefix}.{stat}[{id}]");
        let Some(r) = by_id.get(&id) else {
            push(&mut acc.metrics, &mut acc.codes, compare_exact(&format!("{p}.id"), None, Some(&json!(id)), acc.build));
            continue;
        };
        acc.num(&format!("{p}.value"), r["value"].as_f64(), f(&t["value"]), tol, f(&t["value"]));
        acc.num(&format!("{p}.perPoint"), r["perPoint"].as_f64(), f(&t["perPoint"]), tol, f(&t["perPoint"]));
        if stat == PAIR {
            let def = r["defence"].as_f64();
            let dist = r["dist"].as_u64().unwrap_or(0);
            acc.num(&format!("{p}.offence"), r["offence"].as_f64(), f(&t["offence"]), tol, f(&t["offence"]));
            acc.num(&format!("{p}.defence"), def, f(&t["defence"]), tol, f(&t["defence"]));
            let dpp = def.map(|d| if dist > 0 { d / dist as f64 } else { d });
            acc.num(&format!("{p}.defencePerPoint"), dpp, f(&t["defencePerPoint"]), tol, f(&t["defencePerPoint"]));
        }
        let at = ours.get(pos);
        let at_id = at.and_then(|o| o["id"].as_u64());
        let tie = at.and_then(|o| o["value"].as_f64()).is_some_and(|v| (v - f(&t["value"])).abs() <= tol * f(&t["value"]).abs().max(1.0));
        acc.check(&format!("{prefix}.{stat}.rank[{}]", pos + 1), "rank", json!(at_id), json!(id), at_id == Some(id) || tie);
    }
}

/// An upgrade sweep (our wire-shaped rows) against the oracle rows: row count, ranked order
/// (same id, or a tie on the ranking selector) and per row and selector `before` / `after` /
/// `delta` / `pct`.
// @spec CAP-09#9, CAP-09#7.5, CAP-12#6.3
fn compare_upgrade(acc: &mut Acc, prefix: &str, ours: &Value, theirs: &[Value]) {
    let rows = ours["rows"].as_array().map_or(&[][..], Vec::as_slice);
    acc.exact(&format!("{prefix}.rows"), &json!(rows.len()), &json!(theirs.len()));
    let rank_stat = ours["stat"].as_str().unwrap_or("AllDPS");
    let by_id: BTreeMap<String, usize> = rows.iter().enumerate().map(|(i, r)| (id_str(&r["id"]), i)).collect();
    for (pos, t) in theirs.iter().enumerate() {
        let id = id_str(&t["id"]);
        let p = format!("{prefix}[{id}]");
        let Some(&i) = by_id.get(&id) else {
            push(&mut acc.metrics, &mut acc.codes, compare_exact(&format!("{p}.id"), None, Some(&json!(id)), acc.build));
            continue;
        };
        let tv = f(&t["stats"][rank_stat]["delta"]);
        let tie = rows.get(pos).and_then(|o| o["value"].as_f64()).is_some_and(|v| (v - tv).abs() <= tol_of(rank_stat) * tv.abs().max(1.0));
        acc.check(&format!("{prefix}.rank[{}]", pos + 1), "rank", rows.get(pos).map_or(Value::Null, |o| o["id"].clone()), json!(id), i == pos || tie);
        compare_stats(acc, &p, &rows[i], &t["stats"]);
    }
}

// ---------------------------------------------------------------------------
// Rust facts
// ---------------------------------------------------------------------------

/// The calculation context of one build: pack, game data, parser, tree and skill catalog.
struct Ctx<'a> {
    pack: &'a Pack,
    calc: &'a CalcData,
    tree: Arc<pob2_calc::TreeData>,
    cat: Arc<pob2_calc::SkillCatalog>,
}

impl Ctx<'_> {
    // @spec CAP-09#5
    fn eng(&self) -> pob2_calc::Engine<'_> {
        pob2_calc::Engine { pack: self.pack, game: &self.calc.game, parser: &self.calc.parser, tree: &self.tree, cat: &self.cat }
    }

    /// The base snapshot of an oracle unit `setup`: main group, `enemyIsBoss` preset, Full DPS
    /// groups (weapon set left to the BuildDoc, as the oracle probe does).
    // @spec CAP-09#6.2, CAP-10#6.7
    fn snapshot(&self, doc: &BuildDoc, setup: &Value) -> Result<Arc<BaseSnapshot>, String> {
        let main = setup["main"].as_u64().ok_or("setup without main")? as u32;
        let boss = setup["enemyIsBoss"].as_str().unwrap_or("Pinnacle");
        let groups: Vec<u32> = setup["fulldps"].as_array().ok_or("setup without fulldps")?.iter().filter_map(|v| v.as_u64().map(|g| g as u32)).collect();
        let mut build = BuildOptions::default();
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(boss.to_owned()));
        let opts = Phase2Options { main_socket_group: Some(main), build, ..Default::default() };
        Ok(BaseSnapshot::build(self.pack, &self.calc.game, &self.calc.parser, &self.tree, &self.cat, doc, &opts, FullDpsSelection::Groups(groups)))
    }
}

/// A diagnostic as `{code, message}`.
// @spec CAP-09#11
fn diag(d: &Diagnostic) -> Value {
    json!({ "code": d.code, "message": d.message })
}

/// Selector list of an oracle op (`stats`, default the `offence/defence` pair).
// @spec CAP-09#7.3
fn op_stats(op: &Value) -> Vec<String> {
    op["stats"].as_array().map_or_else(|| vec![PAIR.to_owned()], |a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
}

/// SweepSpec of an oracle `nodepower` / `candidates` op.
// @spec CAP-09#5, CAP-09#7.1
fn op_spec(op: &Value, threads: usize) -> SweepSpec<'static> {
    SweepSpec { max_depth: op["max_depth"].as_u64().map(|d| d as u32), allocated: op["allocated"].as_bool().unwrap_or(false), threads, ..Default::default() }
}

/// `UpgradeSpec` of an oracle upgrade op (its `stats`, rank `AllDPS`).
// @spec CAP-09#9
fn upgrade_spec(stats: Vec<String>, rank: Option<&str>, threads: usize) -> UpgradeSpec<'static> {
    UpgradeSpec { stats, rank_stat: rank.unwrap_or("AllDPS").to_owned(), threads, ..Default::default() }
}

/// A selector map as JSON (`null` = no value).
// @spec CAP-09#4
fn stat_map(m: &BTreeMap<String, Option<f64>>) -> Value {
    Value::Object(m.iter().map(|(k, v)| (k.clone(), v.map_or(Value::Null, |x| json!(x)))).collect())
}

/// An upgrade result in wire shape (rows with `before` / `after` / `delta` / `pct`).
// @spec CAP-09#9
pub fn upgrade_json(r: &UpgradeResult) -> Value {
    let rows: Vec<Value> = r
        .rows
        .iter()
        .map(|x| {
            json!({ "id": x.id, "label": x.label, "value": x.value, "rank": x.rank, "before": x.before.as_ref().map(stat_map), "after": x.after.as_ref().map(stat_map),
                "delta": stat_map(&x.delta), "pct": stat_map(&x.pct), "recipe": x.recipe, "requirements_failed": x.requirements_failed })
        })
        .collect();
    json!({ "kind": r.kind, "stat": r.stat, "candidates": r.candidates, "evals": r.evals, "skipped": r.skipped, "partial": r.partial, "rows": rows, "diagnostics": r.diagnostics.iter().map(diag).collect::<Vec<_>>() })
}

/// A what-if result's selector maps, overlay path and `cache.reuse_mismatch` count.
// @spec CAP-09#4, CAP-09#6.2
fn whatif_json(r: &WhatifResult) -> Value {
    json!({ "path": r.path.map(|p| format!("{p:?}")), "before": stat_map(&r.before), "after": stat_map(&r.after), "delta": stat_map(&r.delta), "pct": stat_map(&r.pct),
        "reuse_mismatch": r.diagnostics.iter().filter(|d| d.code == "cache.reuse_mismatch").count() })
}

/// The overlay edits of one oracle row (`edits` list or single `edit`).
// @spec CAP-09#4
fn row_edits(row: &Value) -> Result<Vec<OverlayEdit>, Diagnostic> {
    let list: Vec<&Value> = match row.get("edits").and_then(Value::as_array) {
        Some(a) => a.iter().collect(),
        None => vec![&row["edit"]],
    };
    let mut out = Vec::new();
    for e in list {
        out.extend(edits_from_json(e)?);
    }
    Ok(out)
}

/// Our Patch-0002 split report in the oracle's `split_keys` shape: every effect key whose
/// candidates fall into more than one cache key, ordered by first member id; per cache key the
/// suffix, member ids and measured values; `differs_stats` = selectors whose value differs from
/// the first cache key's.
// @spec CAP-09#7.2, CAP-04#10.5
fn split_report(set: &CandidateSet, results: &[SweepResult], stats: &[String]) -> Vec<Value> {
    let value_of: Vec<BTreeMap<u32, &pob2_calc::SweepRow>> = results.iter().map(|r| r.rows.iter().map(|x| (x.id, x)).collect()).collect();
    let mut order: Vec<&str> = Vec::new();
    let mut by_key: BTreeMap<&str, Vec<(&str, Vec<u32>)>> = BTreeMap::new();
    for c in &set.rows {
        let e = by_key.entry(c.effect_key.as_str()).or_insert_with(|| {
            order.push(c.effect_key.as_str());
            Vec::new()
        });
        match e.iter_mut().find(|(s, _)| *s == c.key_suffix) {
            Some((_, ids)) => ids.push(c.id),
            None => e.push((c.key_suffix.as_str(), vec![c.id])),
        }
    }
    let mut out = Vec::new();
    for key in order {
        let groups = &by_key[key];
        if groups.len() < 2 {
            continue;
        }
        let vals = |id: u32| -> Vec<(String, f64, Option<f64>)> {
            stats
                .iter()
                .enumerate()
                .map(|(si, s)| {
                    let r = value_of[si].get(&id);
                    (s.clone(), r.and_then(|r| r.value).unwrap_or(f64::NAN), r.and_then(|r| r.defence.flatten()))
                })
                .collect()
        };
        let reference = vals(groups[0].1[0]);
        let mut differ = BTreeSet::new();
        let mut rows = Vec::new();
        for (suffix, ids) in groups {
            let v = vals(ids[0]);
            let mut m = Map::new();
            for ((s, x, d), (_, rx, rd)) in v.iter().zip(&reference) {
                if s == PAIR {
                    m.insert("offence".into(), json!(x));
                    m.insert("defence".into(), json!(d));
                } else {
                    m.insert(s.clone(), json!(x));
                }
                if x.to_bits() != rx.to_bits() || d.map(f64::to_bits) != rd.map(f64::to_bits) {
                    differ.insert(s.clone());
                }
            }
            rows.push(json!({ "suffix": suffix, "ids": ids, "values": m }));
        }
        out.push(json!({ "key": key, "cache_keys": rows, "differs": !differ.is_empty(), "differs_stats": differ.into_iter().collect::<Vec<_>>() }));
    }
    out
}

/// Score one unallocated node set the way the Power Report does: the `whatif(add_nodes)` delta of
/// a plain selector; for the `offence/defence` pair `CalculateCombinedOffDefStat` of the tree
/// delta against the no-EHP base.
// @spec CAP-09#7.3, CAP-09#7.4
fn score_added_set(ctx: &Ctx, s: &BaseSnapshot, stat: &str, ids: &[u32]) -> Result<f64, Diagnostic> {
    let eng = ctx.eng();
    if stat == PAIR {
        let edit = TreeEdit { add: ids.to_vec(), ..Default::default() };
        let r = s.evaluate_tree_delta(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &edit, false, false);
        let ev = r.eval.ok_or_else(|| Diagnostic::error("sweep.no_eval", "CAP-09", "path", "tree delta without a main evaluation"))?;
        return Ok(offence_defence(&s.main_no_ehp_eval, &ev).0);
    }
    let w = whatif(&eng, s, &[OverlayEdit::AddNodes { ids: ids.to_vec(), mode: 0 }], &WhatifOptions { stats: vec![stat.to_owned()], ..Default::default() })?;
    Ok(w.delta.get(stat).copied().flatten().unwrap_or(0.0))
}

/// Facts of an oracle `candidates` op.
// @spec CAP-09#7.1, CAP-09#7.2
fn candidates_facts(s: &BaseSnapshot, op: &Value, threads: usize) -> Result<Value, Diagnostic> {
    let set = select_candidates(s, &op_spec(op, threads))?;
    let mut hist: BTreeMap<String, u64> = BTreeMap::new();
    let mut rows = Map::new();
    for c in &set.rows {
        *hist.entry(c.dist.to_string()).or_default() += 1;
        rows.insert(c.id.to_string(), json!({ "modKey": c.mod_key, "key_suffix": c.key_suffix, "dist": c.dist, "alloc": c.alloc, "type": c.node_type, "name": c.name, "asc": c.asc }));
    }
    Ok(json!({ "counts": [set.rows.len(), set.unique_keys, set.unique_cache_keys()], "dist_histogram": hist, "rows": rows }))
}

/// Facts of an oracle `nodepower` op: counts, every table, the split report, the `verify_keys`
/// re-evaluations (the last member of a multi-member cache key alone reproduces the shared value
/// bit for bit) and the number of cache keys carrying radius-jewel indices.
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#7.3, CAP-09#8
fn nodepower_facts(ctx: &Ctx, s: &BaseSnapshot, op: &Value, threads: usize) -> Result<Value, Diagnostic> {
    let eng = ctx.eng();
    let spec = op_spec(op, threads);
    let stats = op_stats(op);
    let set = select_candidates(s, &spec)?;
    let results = node_power_multi(&eng, s, &spec, &stats)?;
    let tables: Map<String, Value> = stats.iter().zip(&results).map(|(st, r)| (st.clone(), Value::Array(r.rows.iter().map(row_json).collect()))).collect();
    let splits = split_report(&set, &results, &stats);
    let differs = splits.iter().filter(|x| x["differs"] == json!(true)).count();
    let mut checks = Vec::new();
    let nverify = op["verify_keys"].as_u64().unwrap_or(0) as usize;
    if nverify > 0 {
        let members = set.members();
        let mut multi: Vec<&Vec<usize>> = members.iter().filter(|m| m.len() > 1).collect();
        multi.sort_by_key(|m| set.rows[m[0]].id);
        let step = multi.len().checked_div(nverify).unwrap_or(0).max(1);
        for m in multi.iter().step_by(step).take(nverify) {
            let (first, last) = (&set.rows[m[0]], &set.rows[m[m.len() - 1]]);
            let alone = node_power_multi(&eng, s, &SweepSpec { ids: Some(vec![last.id]), threads: 1, ..Default::default() }, &stats)?;
            let shared: Vec<_> = results.iter().map(|r| r.rows.iter().find(|x| x.id == last.id).map(|x| (x.value.map(f64::to_bits), x.defence.flatten().map(f64::to_bits)))).collect();
            let single: Vec<_> = alone.iter().map(|r| r.rows.first().map(|x| (x.value.map(f64::to_bits), x.defence.flatten().map(f64::to_bits)))).collect();
            checks.push(json!({ "first": first.id, "last": last.id, "members": m.len(), "same": shared == single }));
        }
    }
    let radius = set.cache_keys.iter().filter(|k| k.contains("|r1|r2|r3")).count();
    Ok(json!({ "counts": [set.rows.len(), set.unique_keys, set.unique_cache_keys(), results.first().map_or(0, |r| r.evals)], "stats": stats, "tables": tables,
        "split_keys": splits, "split_counts": [splits.len(), differs], "key_checks": checks, "radius_cache_keys": radius }))
}

/// Facts of an oracle `path_power` op (the Full Power Report with `path_steps` over the oracle's
/// targets) plus the equal-length tie-break re-scores: for every target whose Rust path differs
/// from the oracle's but has its length and dist, both paths re-scored with [`score_added_set`].
// @spec CAP-09#7.4, CAP-09#7.3
fn path_power_facts(ctx: &Ctx, s: &BaseSnapshot, op: &Value, res: &[Value], threads: usize) -> Result<Value, Diagnostic> {
    let stats = op_stats(op);
    let ids: Vec<u32> = res.iter().filter_map(|r| r["id"].as_u64().map(|i| i as u32)).collect();
    let spec = SweepSpec { ids: Some(ids), path_steps: true, threads, ..Default::default() };
    let results = power_report_multi(&ctx.eng(), s, &spec, &stats)?;
    let mut rescored = Map::new();
    for t in res {
        let id = t["id"].as_u64().unwrap_or_default() as u32;
        if t["kind"] != "path" || t["alloc"] == true {
            continue;
        }
        let want: Vec<u32> = t["path"].as_array().into_iter().flatten().filter_map(|v| v.as_u64().map(|x| x as u32)).collect();
        for (st, r) in stats.iter().zip(&results) {
            let Some(row) = r.rows.iter().find(|x| x.id == id) else { continue };
            let ours = row.path.clone().unwrap_or_default();
            if ours != want && ours.len() == want.len() && ours.contains(&id) && u64::from(row.dist) == t["dist"].as_u64().unwrap_or(u64::MAX) {
                rescored.insert(format!("{id}/{st}"), json!({ "oracle_path": score_added_set(ctx, s, st, &want)?, "rust_path": score_added_set(ctx, s, st, &ours)? }));
            }
        }
    }
    let tables: Map<String, Value> = stats.iter().zip(&results).map(|(st, r)| (st.clone(), Value::Array(r.rows.iter().map(row_json).collect()))).collect();
    Ok(json!({ "stats": stats, "tables": tables, "rescored": rescored }))
}

/// Facts of an oracle `whatif_batch` op: every row with `debug_verify`, and Node Power with
/// explicit ids for the single-node `add_nodes` / `remove_nodes` rows.
// @spec CAP-09#4, CAP-09#6.2, CAP-09#13
fn whatif_facts(ctx: &Ctx, s: &BaseSnapshot, rows: &[Value], threads: usize) -> Result<Value, Diagnostic> {
    let eng = ctx.eng();
    let mut out = Vec::new();
    for row in rows {
        let stats: Vec<String> = row["stats"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        let r = row_edits(row).and_then(|edits| whatif(&eng, s, &edits, &WhatifOptions { stats, debug_verify: true, ..Default::default() }));
        out.push(match r {
            Ok(r) => whatif_json(&r),
            Err(d) => json!({ "error": diag(&d) }),
        });
    }
    let single: Vec<(u32, &Value)> = rows
        .iter()
        .filter_map(|r| {
            let e = r["edits"].as_array()?;
            let ids = e.first()?["ids"].as_array()?;
            (e.len() == 1 && ids.len() == 1 && matches!(e[0]["op"].as_str(), Some("add_nodes" | "remove_nodes"))).then(|| Some((ids[0].as_u64()? as u32, r)))?
        })
        .collect();
    let mut np = Map::new();
    if let Some((_, first)) = single.first() {
        let stats: Vec<String> = first["stats"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        let res = node_power_multi(&eng, s, &SweepSpec { ids: Some(single.iter().map(|x| x.0).collect()), threads, ..Default::default() }, &stats)?;
        for (st, r) in stats.iter().zip(&res) {
            for x in &r.rows {
                let e = np.entry(x.id.to_string()).or_insert_with(|| json!({}));
                e[st] = x.value.map_or(Value::Null, |v| json!(v));
            }
        }
    }
    Ok(json!({ "rows": out, "nodepower": np }))
}

/// The socket group of an oracle support op: a number, or a socket-group label of the unit's
/// `setup.labels` (index + 1).
// @spec CAP-09#9
fn op_group(op: &Value, setup: &Value) -> Option<u32> {
    match &op["group"] {
        Value::Number(n) => n.as_u64().map(|g| g as u32),
        Value::String(l) => setup["labels"].as_array()?.iter().position(|x| x.as_str() == Some(l)).map(|i| i as u32 + 1),
        _ => None,
    }
}

/// A config value from JSON (`null` = unset).
// @spec CAP-10#6.4
fn config_value(v: &Value) -> Option<ConfigValue> {
    match v {
        Value::Bool(b) => Some(ConfigValue::Bool(*b)),
        Value::Number(n) => n.as_f64().map(ConfigValue::Number),
        Value::String(x) => Some(ConfigValue::String(x.clone())),
        _ => None,
    }
}

/// The oracle's request-error cases of a build (moonlaif `g4_sweeps.errors`, p6_03
/// `spark.errors`): `(name, edits, stats, fulldps)`.
// @spec CAP-09#4, CAP-09#11
fn error_cases(unalloc: u32, plain: u32, group: u32) -> Vec<(&'static str, Value, Vec<&'static str>, bool)> {
    vec![
        ("unknown_stat", json!([]), vec!["NoSuchStat"], true),
        ("stat_needs_fulldps", json!([]), vec!["FullDPS"], false),
        ("unknown_node", json!([{"op": "add_nodes", "ids": [999_999_999]}]), vec!["AllDPS"], true),
        ("remove_unallocated", json!([{"op": "remove_nodes", "ids": [unalloc]}]), vec!["AllDPS"], true),
        ("grant_no_recipe", json!([{"op": "grant_passive", "node": plain}]), vec!["AllDPS"], true),
        ("unknown_edit_op", json!([{"op": "frobnicate"}]), vec!["AllDPS"], true),
        (
            "two_replacements",
            json!([{"op": "replace_item", "slot": "Amulet", "raw": "Rarity: NORMAL\nGold Amulet"}, {"op": "replace_item", "slot": "Ring 1", "raw": "Rarity: NORMAL\nRuby Ring"}]),
            vec!["AllDPS"],
            true,
        ),
        ("unknown_item_base", json!([{"op": "replace_item", "slot": "Amulet", "raw": "Rarity: NORMAL\nNo Such Base"}]), vec!["AllDPS"], true),
        ("unknown_gem", json!([{"op": "add_support", "group": group, "name": "No Such Support"}]), vec!["AllDPS"], true),
        ("no_socket_group", json!([{"op": "set_main", "group": 999}]), vec!["AllDPS"], true),
    ]
}

/// Facts of an oracle `errors` op: every case's `{code, message}` (`<ok>` when no error is raised).
// @spec CAP-09#4, CAP-09#11
fn errors_facts(ctx: &Ctx, s: &BaseSnapshot, corpus_id: &str) -> Result<Value, Diagnostic> {
    let Some(&(_, unalloc, plain, group)) = ERROR_REQUESTS.iter().find(|r| r.0 == corpus_id) else {
        return Err(Diagnostic::error("parity.no_request", "CAP-12", corpus_id, format!("no errors-op request ids for {corpus_id}")));
    };
    let eng = ctx.eng();
    let mut out = Map::new();
    for (name, edits, stats, fulldps) in error_cases(unalloc, plain, group) {
        let r = (|| {
            let mut list = Vec::new();
            for e in edits.as_array().into_iter().flatten() {
                list.extend(edits_from_json(e)?);
            }
            whatif(&eng, s, &list, &WhatifOptions { stats: stats.iter().map(|x| (*x).to_owned()).collect(), fulldps, debug_verify: true, ..Default::default() })
        })();
        out.insert(name.to_owned(), match r {
            Ok(_) => json!({ "code": "<ok>", "message": "no error raised" }),
            Err(d) => diag(&d),
        });
    }
    Ok(Value::Object(out))
}

/// Facts of an oracle `invariants` op: the no-op overlay delta is exactly 0; the top depth-1
/// AllDPS candidate's Node Power, `whatif(add)` delta and the AllDPS change of a real allocation
/// (rebuilt snapshot).
// @spec CAP-09#13, CAP-09#7.3
fn invariants_facts(ctx: &Ctx, doc: &BuildDoc, setup: &Value, s: &BaseSnapshot, threads: usize) -> Result<Value, Diagnostic> {
    let eng = ctx.eng();
    let noop = whatif(&eng, s, &[], &WhatifOptions::default())?;
    let noop_exact = noop.delta.values().all(|d| d.map(f64::to_bits) == Some(0.0f64.to_bits()));
    let all = vec!["AllDPS".to_owned()];
    let np = node_power_multi(&eng, s, &SweepSpec { max_depth: Some(1), threads, ..Default::default() }, &all)?.remove(0);
    let Some(top) = np.rows.first() else { return Ok(json!({ "noop_exact": noop_exact, "top": null })) };
    let wi = whatif(&eng, s, &[OverlayEdit::AddNodes { ids: vec![top.id], mode: 0 }], &WhatifOptions { stats: all.clone(), ..Default::default() })?;
    let mut alloc_doc = doc.clone();
    let proto = alloc_doc.passives.nodes.values().find(|n| n.weapon_set == 0).cloned().ok_or_else(|| Diagnostic::error("parity.no_alloc", "CAP-12", "invariants", "no allocated node"))?;
    alloc_doc.passives.nodes.insert(top.id, proto);
    let s2 = ctx.snapshot(&alloc_doc, setup).map_err(|e| Diagnostic::error("parity.setup", "CAP-12", "invariants", e))?;
    let after = whatif(&eng, &s2, &[], &WhatifOptions { stats: all, ..Default::default() })?;
    let real = after.before["AllDPS"].zip(wi.before["AllDPS"]).map(|(a, b)| a - b);
    Ok(json!({ "noop_exact": noop_exact, "top": top.id, "value": top.value, "whatif": wi.delta["AllDPS"], "allocate": real }))
}

/// Facts of an upgrade op (`anoint_sweep`, `support_sweep`, `config_sweep`).
// @spec CAP-09#9
fn upgrade_facts(ctx: &Ctx, s: &BaseSnapshot, op: &Value, setup: &Value, threads: usize) -> Result<Value, Diagnostic> {
    let eng = ctx.eng();
    let spec = upgrade_spec(op_stats(op), op["rank_stat"].as_str(), threads);
    match op["op"].as_str().unwrap_or_default() {
        "anoint_sweep" => {
            let ids: Option<Vec<u32>> = op["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64().map(|i| i as u32)).collect());
            let r = anoint_sweep(&eng, s, ids.as_deref(), op["sample"].as_u64().map(|n| n as usize), &spec)?;
            let mut v = upgrade_json(&r);
            v["pool"] = json!(anoint_pool(s).len());
            Ok(v)
        }
        "support_sweep" => {
            let group = op_group(op, setup).ok_or_else(|| Diagnostic::error("parity.setup", "CAP-12", "support_sweep", format!("unknown group {}", op["group"])))?;
            let pool = support_pool(&eng, s, group, None)?;
            let r = support_sweep(&eng, s, group, &spec)?;
            let mut v = upgrade_json(&r);
            v["pool"] = json!({ "group": group, "eligible": pool.names.len(), "skipped": pool.skipped, "already_socketed": pool.already_socketed });
            Ok(v)
        }
        _ => {
            let values: Option<Vec<Option<ConfigValue>>> = op["values"].as_array().map(|a| a.iter().map(config_value).collect());
            Ok(upgrade_json(&config_sweep(&eng, s, op["var"].as_str(), values.as_deref(), &spec)?))
        }
    }
}

/// A rune sweep candidate `(slot, socket, rune)` with the oracle row it reproduces.
type RuneRow = ((String, usize, String), Value);
/// An item sweep candidate with the oracle row it reproduces.
type ItemRow = (ItemCandidate, Value);

/// The single-edit `replace_rune` / `replace_item` rows of a `whatif_batch` result, as rune and
/// item sweep candidates with the oracle row each one reproduces (row `id` rewritten to the sweep
/// candidate id): `(rune rows, item rows)`.
// @spec CAP-09#9, CAP-05#10.1
fn replacement_rows(rows: &[Value]) -> (Vec<RuneRow>, Vec<ItemRow>) {
    let (mut runes, mut items) = (Vec::new(), Vec::new());
    for r in rows {
        if r["edits"].as_array().is_none_or(|e| e.len() != 1) {
            continue;
        }
        let Ok(e) = edits_from_json(&r["edits"][0]) else { continue };
        match e.first() {
            Some(OverlayEdit::ReplaceRune { slot, socket, rune }) if e.len() == 1 => {
                let mut row = r.clone();
                row["id"] = json!(format!("{slot}#{}:{rune}", socket + 1));
                runes.push(((slot.clone(), *socket, rune.clone()), row));
            }
            Some(OverlayEdit::ReplaceItem { slot, raw }) if e.len() == 1 => {
                let mut row = r.clone();
                row["id"] = json!(format!("{:04}", items.len()));
                items.push((ItemCandidate { label: id_str(&r["id"]), slot: slot.clone(), raw: raw.clone() }, row));
            }
            _ => {}
        }
    }
    (runes, items)
}

/// Oracle rows sorted as an upgrade sweep ranks them (AllDPS delta descending, then id).
// @spec CAP-09#9, CAP-09#7.5
fn ranked(mut rows: Vec<Value>) -> Vec<Value> {
    rows.sort_by(|a, b| f(&b["stats"]["AllDPS"]["delta"]).total_cmp(&f(&a["stats"]["AllDPS"]["delta"])).then(id_str(&a["id"]).cmp(&id_str(&b["id"]))));
    rows
}

/// Facts of the rune and item sweeps derived from a `whatif_batch` op's replacement rows.
// @spec CAP-09#9, CAP-05#10.1
fn replacement_facts(ctx: &Ctx, s: &BaseSnapshot, rows: &[Value], threads: usize) -> Result<(Option<Value>, Option<Value>), Diagnostic> {
    let eng = ctx.eng();
    let (runes, items) = replacement_rows(rows);
    let stats = |r: &Value| r["stats"].as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
    let rune = match runes.first() {
        Some((_, r0)) => Some(upgrade_json(&rune_sweep(&eng, s, &runes.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), &upgrade_spec(stats(r0), None, threads))?)),
        None => None,
    };
    let item = match items.first() {
        Some((_, r0)) => Some(upgrade_json(&item_sweep(&eng, s, &items.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), &upgrade_spec(stats(r0), None, threads))?)),
        None => None,
    };
    Ok((rune, item))
}

/// `true` for a full-tree Node Power op (no `max_depth`): run once by the comparison pass, never
/// by the determinism reruns.
// @spec CAP-09#8, CAP-12#7.2
pub fn is_full_sweep(op: &Value) -> bool {
    op["op"] == "nodepower" && op.get("max_depth").is_none_or(Value::is_null)
}

/// Canonical facts of one unit (op id → facts; `{error}` for an op that failed), the ops kept by
/// `keep` only, sweeps on `threads` workers; `snaps` caches base snapshots by setup within a run.
// @spec CAP-09#4, CAP-09#7, CAP-09#9, CAP-09#13, CAP-12#7.2
fn unit_facts_with(calc: &CalcData, pack: &Pack, u: &Unit, threads: usize, keep: &dyn Fn(&Value) -> bool, snaps: &mut BTreeMap<(String, String), Arc<BaseSnapshot>>) -> Value {
    let doc = match u.doc.as_ref() {
        Ok(d) => d,
        Err(e) => return json!({ "error": diag(e) }),
    };
    let ctx = match (calc.tree(pack, &doc.tree_version), calc.catalog(pack)) {
        (Ok(tree), Ok(cat)) => Ctx { pack, calc, tree, cat },
        (Err(e), _) | (_, Err(e)) => return json!({ "error": { "code": e.code.to_string(), "message": e.message } }),
    };
    let setup = &u.oracle["setup"];
    let key = (u.corpus_id.clone(), serde_json::to_string(&json!([setup["main"], setup["enemyIsBoss"], setup["fulldps"]])).unwrap_or_default());
    let s = match snaps.get(&key) {
        Some(s) => s.clone(),
        None => match ctx.snapshot(doc, setup) {
            Ok(s) => snaps.entry(key).or_insert(s).clone(),
            Err(e) => return json!({ "error": { "code": "parity.setup", "message": e } }),
        },
    };
    let mut out = Map::new();
    for op in u.ops().iter().filter(|op| keep(op)) {
        let id = op["id"].as_str().unwrap_or_default().to_owned();
        let res = &u.oracle["results"][&id];
        let rows = res.as_array().map_or(&[][..], Vec::as_slice);
        let r = match op["op"].as_str().unwrap_or_default() {
            "candidates" => candidates_facts(&s, op, threads),
            "nodepower" => nodepower_facts(&ctx, &s, op, threads),
            "path_power" => path_power_facts(&ctx, &s, op, rows, threads),
            "whatif_batch" => {
                let r = whatif_facts(&ctx, &s, rows, threads);
                match replacement_facts(&ctx, &s, rows, threads) {
                    Ok((rune, item)) => {
                        for (k, v) in [("rune_sweep", rune), ("item_sweep", item)] {
                            if let Some(v) = v {
                                out.insert(format!("{id}.{k}"), v);
                            }
                        }
                    }
                    Err(d) => {
                        out.insert(format!("{id}.replacements"), json!({ "error": diag(&d) }));
                    }
                }
                r
            }
            "anoint_sweep" | "support_sweep" | "config_sweep" => upgrade_facts(&ctx, &s, op, setup, threads),
            "errors" => errors_facts(&ctx, &s, &u.corpus_id),
            "invariants" => invariants_facts(&ctx, doc, setup, &s, threads),
            other => Err(Diagnostic::error("parity.unknown_op", "CAP-12", id.as_str(), format!("unknown Phase 6 oracle op {other}"))),
        };
        out.insert(id, r.unwrap_or_else(|d| json!({ "error": diag(&d) })));
    }
    Value::Object(out)
}

/// Canonical facts of every unit (see [`unit_facts_with`]); one snapshot cache per run.
// @spec CAP-12#7.2, CAP-09#6.2
pub fn all_facts(calc: &CalcData, pack: &Pack, units: &[Unit], threads: usize, keep: &dyn Fn(&Unit, &Value) -> bool) -> Vec<Value> {
    let mut snaps = BTreeMap::new();
    units.iter().map(|u| unit_facts_with(calc, pack, u, threads, &|op| keep(u, op), &mut snaps)).collect()
}

/// Canonical facts of one unit, every op.
// @spec CAP-12#7.2
pub fn unit_facts(calc: &CalcData, pack: &Pack, u: &Unit, threads: usize) -> Value {
    unit_facts_with(calc, pack, u, threads, &|_| true, &mut BTreeMap::new())
}

// ---------------------------------------------------------------------------
// Comparison of one unit
// ---------------------------------------------------------------------------

/// Result of one unit: its report entries and the failure codes raised.
pub struct UnitOutput {
    pub entries: Vec<ParityEntry>,
    pub codes: BTreeSet<String>,
}

/// The entry id of an oracle op kind.
// @spec CAP-12#12
fn entry_id(kind: &str) -> &'static str {
    match kind {
        "candidates" => "phase6.candidates",
        "nodepower" => "phase6.nodepower",
        "path_power" => "phase6.path_power",
        "whatif_batch" => "phase6.whatif",
        "anoint_sweep" | "support_sweep" | "config_sweep" | "rune_sweep" | "item_sweep" => "phase6.upgrade",
        "errors" => "phase6.errors",
        "invariants" => "phase6.invariants",
        _ => "phase6.op",
    }
}

/// `candidates` op metrics (moonlaif's `anchor` counts on its unallocated candidate op).
// @spec CAP-09#7.1, CAP-09#7.2, CAP-12#6.3
fn compare_candidates(acc: &mut Acc, u: &Unit, op: &Value, r: &Value, res: &Value) {
    let want = json!([res["candidates"], res["unique_keys"], res["unique_cache_keys"]]);
    acc.exact("candidates.counts", &r["counts"], &want);
    if u.anchor.is_object() && op["allocated"] != true {
        acc.exact("candidates.anchor", &r["counts"], &json!([u.anchor["candidates"], u.anchor["unique_keys"], u.anchor["unique_cache_keys"]]));
    }
    acc.exact("candidates.dist_histogram", &r["dist_histogram"], &res["dist_histogram"]);
    for t in res["rows"].as_array().into_iter().flatten() {
        let id = t["id"].as_u64().unwrap_or_default();
        let ours = &r["rows"][id.to_string()];
        for k in ["modKey", "key_suffix", "dist", "alloc", "type", "name", "asc"] {
            push(&mut acc.metrics, &mut acc.codes, compare_exact(&format!("candidates[{id}].{k}"), ours.get(k), t.get(k), acc.build));
        }
    }
}

/// `nodepower` op metrics.
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#7.3, CAP-09#7.5, CAP-09#8, CAP-04#10.5, CAP-12#6.3
fn compare_nodepower(acc: &mut Acc, u: &Unit, op: &Value, r: &Value, res: &Value) {
    acc.exact("nodepower.counts", &r["counts"], &json!([res["candidates"], res["unique_keys"], res["unique_cache_keys"], res["evals"]]));
    for st in op_stats(op) {
        let ours = r["tables"][&st].as_array().map_or(&[][..], Vec::as_slice);
        compare_table(acc, "nodepower", &st, ours, res["tables"][&st].as_array().map_or(&[][..], Vec::as_slice));
    }
    let (ours, theirs) = (r["split_keys"].as_array().map_or(&[][..], Vec::as_slice), res["split_keys"].as_array().map_or(&[][..], Vec::as_slice));
    acc.exact("nodepower.split_keys.count", &json!(ours.len()), &json!(theirs.len()));
    for (o, t) in ours.iter().zip(theirs) {
        let k = t["key"].as_str().unwrap_or_default();
        let p = format!("nodepower.split_keys[{k}]");
        acc.exact(&format!("{p}.key"), &o["key"], &t["key"]);
        acc.exact(&format!("{p}.differs"), &o["differs"], &t["differs"]);
        acc.exact(&format!("{p}.differs_stats"), &o["differs_stats"], &t["differs_stats"]);
        let (oc, tc) = (o["cache_keys"].as_array().map_or(&[][..], Vec::as_slice), t["cache_keys"].as_array().map_or(&[][..], Vec::as_slice));
        acc.exact(&format!("{p}.cache_keys"), &json!(oc.len()), &json!(tc.len()));
        for (a, b) in oc.iter().zip(tc) {
            let q = format!("{p}{}", b["suffix"].as_str().unwrap_or_default());
            acc.exact(&format!("{q}.suffix"), &a["suffix"], &b["suffix"]);
            acc.exact(&format!("{q}.ids"), &a["ids"], &b["ids"]);
            for (s, v) in b["values"].as_object().into_iter().flatten() {
                acc.num(&format!("{q}.{s}"), Some(f(&a["values"][s])), f(v), tol_of(s), f(v));
            }
        }
    }
    acc.exact("nodepower.split_counts", &r["split_counts"], &json!([res["split_count"], res["split_differs"]]));
    if op["verify_keys"].as_u64().unwrap_or(0) > 0 {
        acc.exact("nodepower.key_checks", &r["key_checks"], &res["key_checks"]);
    }
    if let (Some(min), true) = (u.expect["min_split_differs"].as_u64(), is_full_sweep(op) && op["allocated"] != true) {
        let d = r["split_counts"][1].as_u64().unwrap_or(0);
        acc.check("nodepower.split_differs_min", "count", json!(d), json!(min), d >= min);
        let radius = r["radius_cache_keys"].as_u64().unwrap_or(0);
        acc.check("nodepower.radius_cache_keys", "count", json!(radius), json!(">0"), radius > 0);
    }
}

/// `path_power` op metrics (see the module docs for the tie-break rule).
// @spec CAP-09#7.4, CAP-12#6.3
fn compare_path_power(acc: &mut Acc, op: &Value, r: &Value, res: &[Value]) {
    for t in res {
        let id = t["id"].as_u64().unwrap_or_default();
        let kind = t["kind"].as_str().unwrap_or_default();
        let alloc = t["alloc"].as_bool().unwrap_or(false);
        let dist = t["dist"].as_u64().unwrap_or(u64::MAX);
        for st in op_stats(op) {
            let p = format!("path_power[{id}].{st}");
            let Some(row) = r["tables"][&st].as_array().into_iter().flatten().find(|x| x["id"].as_u64() == Some(id)) else {
                push(&mut acc.metrics, &mut acc.codes, compare_exact(&format!("{p}.id"), None, Some(&json!(id)), acc.build));
                continue;
            };
            let want_path: Vec<u64> = if kind == "single" { vec![id] } else { t["path"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect() };
            let ours: Vec<u64> = row["path"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
            let rescore = &r["rescored"][format!("{id}/{st}")];
            let tie = ours != want_path && rescore.is_object();
            acc.check(&format!("{p}.path"), "path", json!(ours), json!(want_path), ours == want_path || tie);
            acc.exact(&format!("{p}.dist"), &row["dist"], &json!(dist));
            acc.exact(&format!("{p}.alloc"), &row["alloc"], &json!(alloc));
            let key = if st == PAIR { "offence" } else { st.as_str() };
            let tol = tol_of(&st);
            let (v, pv) = (f(&t["values"][key]), f(&t["pathValues"][key]));
            let ours_pv = row["pathValue"].as_f64();
            acc.num(&format!("{p}.value"), row["value"].as_f64(), v, tol, v);
            if tie {
                acc.num(&format!("{p}.pathValue.oracle_path_rescored"), rescore["oracle_path"].as_f64(), pv, tol, pv);
                let rp = rescore["rust_path"].as_f64();
                acc.check(&format!("{p}.pathValue.rust_path_rescored"), "bits", json!(ours_pv), json!(rp), ours_pv.map(f64::to_bits) == rp.map(f64::to_bits) && rp.is_some());
            } else {
                acc.num(&format!("{p}.pathValue"), ours_pv, pv, tol, pv);
            }
            if st == PAIR {
                acc.num(&format!("{p}.defence"), row["defence"].as_f64(), f(&t["values"]["defence"]), tol, f(&t["values"]["defence"]));
            }
            let steps = row["path_steps"].as_array().map_or(&[][..], Vec::as_slice);
            let last = steps.last().and_then(|x| x["cumulative"].as_f64());
            let sum: f64 = steps.iter().filter_map(|x| x["value"].as_f64()).sum();
            let dists_ok = steps.iter().enumerate().all(|(k, x)| x["dist"].as_u64() == Some(k as u64 + 1));
            let target = ours_pv.unwrap_or(f64::NAN);
            let ok = steps.len() == want_path.len() && last.map(f64::to_bits) == ours_pv.map(f64::to_bits) && (sum - target).abs() <= FLOAT_REL * target.abs().max(1.0) && dists_ok;
            acc.check(&format!("{p}.path_steps"), "path_steps", json!({ "steps": steps.len(), "last_cumulative": last, "step_sum": sum }), json!({ "steps": want_path.len(), "pathValue": ours_pv }), ok);
        }
    }
}

/// `whatif_batch` op metrics: every row, zero `cache.reuse_mismatch`, `whatif == nodepower`.
// @spec CAP-09#4, CAP-09#6.2, CAP-09#13, CAP-12#6.3
fn compare_whatif(acc: &mut Acc, r: &Value, res: &[Value]) {
    let ours = r["rows"].as_array().map_or(&[][..], Vec::as_slice);
    acc.exact("whatif.rows", &json!(ours.len()), &json!(res.len()));
    let mut mismatches = 0;
    for (o, t) in ours.iter().zip(res) {
        let p = format!("whatif[{}]", id_str(&t["id"]));
        if acc.op_error(&format!("{p}.evaluate"), o) {
            continue;
        }
        mismatches += o["reuse_mismatch"].as_u64().unwrap_or(0);
        compare_stats(acc, &p, o, &t["stats"]);
    }
    acc.exact("whatif.cache.reuse_mismatch", &json!(mismatches), &json!(0));
    for t in res {
        let Some(id) = t["edits"].as_array().filter(|e| e.len() == 1).and_then(|e| e[0]["ids"].as_array()).filter(|a| a.len() == 1).and_then(|a| a[0].as_u64()) else { continue };
        if !matches!(t["edits"][0]["op"].as_str(), Some("add_nodes" | "remove_nodes")) {
            continue;
        }
        for (st, o) in t["stats"].as_object().into_iter().flatten() {
            let scale = f(&o["before"]).abs().max(f(&o["after"]).abs());
            acc.num(&format!("whatif_equals_nodepower[{id}].{st}"), r["nodepower"][id.to_string()][st].as_f64(), f(&o["delta"]), tol_of(st), scale);
        }
    }
}

/// Upgrade op metrics: the ranked rows plus the pools / counts / recipes of the op kind.
// @spec CAP-09#9, CAP-12#6.3
fn compare_upgrade_op(acc: &mut Acc, kind: &str, r: &Value, res: &Value) {
    let rows = res["rows"].as_array().map_or(&[][..], Vec::as_slice);
    compare_upgrade(acc, kind, r, rows);
    match kind {
        "anoint_sweep" => {
            acc.exact("anoint_sweep.pool", &r["pool"], &res["pool"]);
            acc.exact("anoint_sweep.evaluated", &r["evals"], &res["evaluated"]);
            for t in rows {
                let id = id_str(&t["id"]);
                let ours = r["rows"].as_array().into_iter().flatten().find(|x| id_str(&x["id"]) == id);
                acc.exact(&format!("anoint_sweep[{id}].name"), ours.map_or(&Value::Null, |o| &o["label"]), &t["name"]);
                acc.exact(&format!("anoint_sweep[{id}].recipe"), ours.map_or(&Value::Null, |o| &o["recipe"]), &t["recipe"]);
            }
        }
        "support_sweep" => {
            acc.exact("support_sweep.group", &r["pool"]["group"], &res["group"]);
            acc.exact("support_sweep.eligible", &r["pool"]["eligible"], &res["eligible"]);
            acc.exact("support_sweep.skipped", &r["pool"]["skipped"], &res["skipped"]);
            acc.exact("support_sweep.already_socketed", &r["pool"]["already_socketed"], &res["already_socketed"]);
            acc.exact("support_sweep.result_skipped", &json!(r["skipped"].as_u64().unwrap_or(0)), &res["skipped"]);
        }
        _ => {}
    }
}

/// `invariants` op metrics.
// @spec CAP-09#13, CAP-09#7.3, CAP-12#6.3
fn compare_invariants(acc: &mut Acc, r: &Value, res: &Value) {
    let w = &res["whatif_equals_nodepower"];
    acc.exact("invariants.noop_exact", &r["noop_exact"], &res["noop"]["ok"]);
    acc.exact("invariants.top", &r["top"], &w["top"]);
    let value = r["value"].as_f64();
    acc.num("invariants.value", value, f(&w["value"]), FLOAT_REL, f(&w["value"]));
    let wd = r["whatif"].as_f64();
    acc.check("invariants.whatif_equals_nodepower", "bits", json!(wd), json!(value), wd.is_some() && wd.map(f64::to_bits) == value.map(f64::to_bits));
    let real = r["allocate"].as_f64();
    acc.num("invariants.allocate_equals_nodepower", real, value.unwrap_or(f64::NAN), ITERATIVE_REL, value.unwrap_or(0.0));
    acc.num("invariants.allocate_delta", real, f(&w["allocate_delta"]), FLOAT_REL, f(&w["allocate_delta"]));
}

/// Compare one unit's facts with its oracle: one entry per op (plus the rune / item sweeps derived
/// from replacement rows), then the `phase6.coverage` entry.
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-09#4, CAP-09#7, CAP-09#9, CAP-09#13
pub fn compare_unit(u: &Unit, pack_fork: &str, facts: &Value) -> UnitOutput {
    let build = u.build();
    let mut codes = BTreeSet::new();
    let mut entries = Vec::new();
    let input = |id: &str, op_id: &str, command: &str, compared: usize| ParityInput {
        corpus_id: Some(u.corpus_id.clone()),
        file_hash: Some(u.file_hash.clone()),
        variant: Some(u.unit.clone()),
        query: Some(json!({ "id": id, "command": command, "op": op_id, "unit": u.unit, "setup": { "main": u.oracle["setup"]["main"], "fulldps": u.oracle["setup"]["fulldps"], "enemyIsBoss": u.oracle["setup"]["enemyIsBoss"] }, "compared": compared })),
    };
    let mut op_errors = 0usize;
    let unit_error = facts.get("error").cloned();
    let mut finish = |acc: Acc, id: &str, op_id: &str, command: &str, entries: &mut Vec<ParityEntry>| {
        codes.extend(acc.codes.0);
        let n = acc.metrics.len();
        entries.push(ParityEntry::new(input(id, op_id, command, n), acc.metrics));
    };
    for op in u.ops() {
        let id = op["id"].as_str().unwrap_or_default();
        let kind = op["op"].as_str().unwrap_or_default();
        let res = &u.oracle["results"][id];
        let r = facts.get(id).cloned().unwrap_or_else(|| json!({ "error": unit_error.clone().unwrap_or_else(|| json!("op not evaluated")) }));
        let mut acc = Acc::new(&build);
        if acc.op_error(&format!("{kind}.evaluate"), &r) {
            op_errors += 1;
        } else {
            let rows = res.as_array().map_or(&[][..], Vec::as_slice);
            match kind {
                "candidates" => compare_candidates(&mut acc, u, op, &r, res),
                "nodepower" => compare_nodepower(&mut acc, u, op, &r, res),
                "path_power" => compare_path_power(&mut acc, op, &r, rows),
                "whatif_batch" => compare_whatif(&mut acc, &r, rows),
                "anoint_sweep" | "support_sweep" | "config_sweep" => compare_upgrade_op(&mut acc, kind, &r, res),
                "errors" => {
                    for (name, e) in res.as_object().into_iter().flatten() {
                        acc.exact(&format!("errors.{name}.code"), &r[name]["code"], &e["code"]);
                        acc.exact(&format!("errors.{name}.message"), &r[name]["message"], &e["message"]);
                    }
                }
                "invariants" => compare_invariants(&mut acc, &r, res),
                other => acc.check("op.kind", "op", json!(other), json!("known Phase 6 op"), false),
            }
        }
        finish(acc, entry_id(kind), id, kind, &mut entries);
        if kind == "whatif_batch" {
            let (runes, items) = replacement_rows(res.as_array().map_or(&[][..], Vec::as_slice));
            if let Some(e) = facts.get(format!("{id}.replacements")) {
                let mut acc = Acc::new(&build);
                acc.op_error("replacements.evaluate", e);
                op_errors += 1;
                finish(acc, "phase6.upgrade", id, "replacements", &mut entries);
            }
            for (sweep, want) in [("rune_sweep", ranked(runes.into_iter().map(|x| x.1).collect())), ("item_sweep", ranked(items.into_iter().map(|x| x.1).collect()))] {
                if want.is_empty() {
                    continue;
                }
                let mut acc = Acc::new(&build);
                match facts.get(format!("{id}.{sweep}")) {
                    Some(r) => compare_upgrade(&mut acc, sweep, r, &want),
                    None => acc.check(&format!("{sweep}.evaluate"), "error", json!("not evaluated"), json!("ok"), false),
                }
                finish(acc, "phase6.upgrade", &format!("{id}.{sweep}"), sweep, &mut entries);
            }
        }
    }

    // Coverage (CAP-12 §9, CAP-01): import, op errors, oracle failures, input hash, fork commit.
    let mut cov = Vec::new();
    let mut cc = Codes::default();
    let import_errors = match u.doc.as_ref() {
        Ok(doc) => doc.diagnostics.iter().filter(|d| d.is_error() && d.code.starts_with("import.")).count(),
        Err(_) => 1,
    };
    push(&mut cov, &mut cc, compare_exact("coverage.import_errors", Some(&json!(import_errors)), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.op_errors", Some(&json!(op_errors + usize::from(unit_error.is_some()))), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.oracle_failures", Some(&json!(u.oracle_failures)), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.ops", Some(&json!(u.ops().len())), Some(&json!(u.oracle["results"].as_object().map_or(0, Map::len))), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.input_sha256", Some(&json!(u.file_hash)), u.want_hash.as_ref().map(|h| json!(h)).as_ref(), &build));
    let (m, code) = compare_exact("coverage.pack_fork_commit", Some(&json!(pack_fork)), Some(&json!(u.oracle_fork)), &build);
    if code.is_some() {
        cc.0.insert("parity.commit_mismatch".into());
    }
    cov.push(m);
    if cc.0.contains("parity.value_mismatch") {
        cc.0.insert("parity.coverage_regression".into());
    }
    codes.extend(cc.0);
    entries.push(ParityEntry::new(input("phase6.coverage", "", "coverage", cov.len()), cov));
    UnitOutput { entries, codes }
}

// ---------------------------------------------------------------------------
// RPC surface (pob2_cli::Engine)
// ---------------------------------------------------------------------------

/// The RPC queries of one Phase 6 corpus build and the oracle rows they are compared with.
#[derive(Debug, Clone)]
pub struct RpcPlan {
    pub corpus_id: String,
    pub file_hash: String,
    pub text: String,
    /// `load` member (`json`, `xml`, `code`).
    pub member: &'static str,
    /// Base-snapshot selectors of every query (`main`, `fulldps_groups`, `config`).
    pub base: Value,
    /// The depth-1 unallocated node of the `whatif` / `hover_delta` queries and its oracle row.
    pub node: u64,
    pub whatif_row: Value,
    /// Oracle depth-2 AllDPS Node Power table (`nodepower`, `heatmap`).
    pub np_table: Vec<Value>,
    /// Oracle config sweep op and result (`upgrade kind = config`).
    pub config_op: Value,
    pub config_res: Value,
}

/// The RPC plan of a Phase 6 corpus oracle: its first unit with a depth-1 single-node
/// `whatif_batch` row and a depth-2 AllDPS Node Power table, and a unit with a `config_sweep`
/// on the same setup. `None` when the oracle has no such units.
// @spec CAP-11#5.3, CAP-09#4, CAP-09#7.3, CAP-09#9
pub fn rpc_plan(id: &str, p6: &Value, text: &str, member: &'static str, file_hash: &str) -> Option<RpcPlan> {
    let units = p6["units"].as_object()?;
    for u in units.values() {
        let res = &u["results"];
        let cands: BTreeMap<u64, &Value> = res["candidates"]["rows"].as_array().into_iter().flatten().filter_map(|r| Some((r["id"].as_u64()?, r))).collect();
        let Some(np) = res["np_d2_alldps"]["tables"]["AllDPS"].as_array() else { continue };
        let row = u["unit"]["ops"].as_array()?.iter().filter(|op| op["op"] == "whatif_batch").filter_map(|op| res[op["id"].as_str()?].as_array()).flatten().find(|r| {
            let ids = r["edits"][0]["ids"].as_array();
            r["edits"][0]["op"] == "add_nodes" && ids.is_some_and(|a| a.len() == 1) && ids.and_then(|a| a[0].as_u64()).and_then(|i| cands.get(&i)).is_some_and(|c| c["dist"] == 1)
        })?;
        let setup = &u["setup"];
        let cfg = units.values().find(|v| v["setup"] == *setup && v["results"]["config_sweep"].is_object())?;
        let config_op = cfg["unit"]["ops"].as_array()?.iter().find(|op| op["op"] == "config_sweep")?.clone();
        return Some(RpcPlan {
            corpus_id: id.to_owned(),
            file_hash: file_hash.to_owned(),
            text: text.to_owned(),
            member,
            base: json!({ "main": setup["main"], "fulldps_groups": setup["fulldps"], "config": { "enemyIsBoss": setup["enemyIsBoss"] } }),
            node: row["edits"][0]["ids"][0].as_u64()?,
            whatif_row: row.clone(),
            np_table: np.clone(),
            config_res: cfg["results"][config_op["id"].as_str()?].clone(),
            config_op,
        });
    }
    None
}

/// Merge the plan's base selectors into `params`.
// @spec CAP-11#5.3, CAP-10#6.7
fn with_base(plan: &RpcPlan, mut params: Value) -> Value {
    for (k, v) in plan.base.as_object().into_iter().flatten() {
        params[k] = v.clone();
    }
    params
}

/// Canonical RPC facts of one fresh engine (CAP-11 §5.3): `load`, then `whatif` (Scorecard + Red
/// Flags), `hover_delta`, `nodepower`, `heatmap`, `upgrade` (config) and `search`, timing fields
/// removed (CAP-12 §7.2); a failed call records `{error}`.
// @spec CAP-11#5.3, CAP-11#7.2, CAP-09#4, CAP-09#5, CAP-09#7.3, CAP-09#7.5, CAP-09#9, CAP-12#7.2
pub fn rpc_facts(pack: &Arc<Pack>, eopts: &EngineOptions, plan: &RpcPlan) -> Value {
    let eng = Engine::new(pack.clone(), eopts.clone());
    let call = |method: &str, params: Value| -> Value {
        match eng.call(method, params) {
            Ok(v) => strip_timing(&v),
            Err(e) => json!({ "error": e }),
        }
    };
    let load = call("load", json!({ plan.member: plan.text, "name": plan.corpus_id }));
    let stats: Vec<String> = plan.whatif_row["stats"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    let threads = SWEEP_THREADS;
    let np = |method: &str| call(method, with_base(plan, json!({ "stat": "AllDPS", "max_depth": 2, "limit": 100_000, "threads": threads })));
    json!({
        "load": load.get("error").cloned().unwrap_or(json!("ok")),
        "whatif": call("whatif", with_base(plan, json!({ "add": [plan.node], "stats": stats, "scorecard": true }))),
        "hover_delta": call("hover_delta", with_base(plan, json!({ "node": plan.node, "stats": stats, "scorecard": true }))),
        "nodepower": np("nodepower"),
        "heatmap": np("heatmap"),
        "upgrade": call("upgrade", with_base(plan, json!({ "kind": "config", "stats": op_stats(&plan.config_op), "threads": threads }))),
        "search": call("search", json!({ "query": "Kalandra", "in": "uniques", "limit": 5 })),
    })
}

/// The `phase6.rpc` entry: every RPC result against the oracle rows of the plan.
// @spec CAP-11#5.3, CAP-09#4, CAP-09#5, CAP-09#7.3, CAP-09#7.5, CAP-09#9, CAP-12#6.3
pub fn compare_rpc(plan: &RpcPlan, facts: &Value) -> (ParityEntry, BTreeSet<String>) {
    let build = format!("{}/rpc", plan.corpus_id);
    let mut acc = Acc::new(&build);
    acc.exact("rpc.load", &facts["load"], &json!("ok"));
    // whatif: the oracle row of the node, the 5-Dimension Scorecard and the Red Flags list.
    let w = &facts["whatif"];
    if !acc.op_error("rpc.whatif.evaluate", w) {
        compare_stats(&mut acc, &format!("rpc.whatif[{}]", plan.node), w, &plan.whatif_row["stats"]);
        let dims: Vec<Value> = w["scorecard"]["dimensions"].as_array().into_iter().flatten().map(|d| d["dimension"].clone()).collect();
        acc.exact("rpc.whatif.scorecard.dimensions", &json!(dims), &json!(SCORECARD_DIMENSIONS));
        acc.check("rpc.whatif.red_flags", "array", json!(w["red_flags"].is_array()), json!(true), w["red_flags"].is_array());
    }
    // hover_delta on the same unallocated depth-1 node: path [node], delta == whatif.
    let h = &facts["hover_delta"];
    if !acc.op_error("rpc.hover_delta.evaluate", h) {
        acc.exact("rpc.hover_delta.path", &h["path"], &json!([plan.node]));
        for k in ["before", "after", "delta", "pct"] {
            acc.exact(&format!("rpc.hover_delta.{k}_equals_whatif"), &h[k], &w[k]);
        }
    }
    // nodepower / heatmap: the oracle depth-2 AllDPS table.
    let n = &facts["nodepower"];
    if !acc.op_error("rpc.nodepower.evaluate", n) {
        compare_table(&mut acc, "rpc.nodepower", "AllDPS", n["rows"].as_array().map_or(&[][..], Vec::as_slice), &plan.np_table);
    }
    let hm = &facts["heatmap"];
    if !acc.op_error("rpc.heatmap.evaluate", hm) {
        acc.exact("rpc.heatmap.sweep_equals_nodepower", &hm["rows"], &n["rows"]);
        let vals: Vec<f64> = plan.np_table.iter().map(|r| f(&r["value"])).collect();
        let (mx, mn) = (vals.iter().copied().fold(f64::MIN, f64::max), vals.iter().copied().fold(f64::MAX, f64::min));
        acc.num("rpc.heatmap.scale.max", hm["scale"]["max"].as_f64(), mx, FLOAT_REL, mx);
        acc.num("rpc.heatmap.scale.min", hm["scale"]["min"].as_f64(), mn, FLOAT_REL, mn);
        acc.exact("rpc.heatmap.scale.field", &hm["scale"]["field"], &json!("value"));
    }
    // upgrade kind = config: the oracle config sweep.
    let up = &facts["upgrade"];
    if !acc.op_error("rpc.upgrade.evaluate", up) {
        compare_upgrade(&mut acc, "rpc.upgrade.config", up, plan.config_res["rows"].as_array().map_or(&[][..], Vec::as_slice));
    }
    // search: catalog hits for a known unique.
    let s = &facts["search"];
    if !acc.op_error("rpc.search.evaluate", s) {
        let first = s["results"][0]["name"].as_str().unwrap_or_default();
        acc.check("rpc.search.first_hit", "string", json!(first), json!("*Kalandra*"), first.to_lowercase().contains("kalandra"));
    }
    let input = ParityInput {
        corpus_id: Some(plan.corpus_id.clone()),
        file_hash: Some(plan.file_hash.clone()),
        variant: Some("rpc".into()),
        query: Some(json!({ "id": "phase6.rpc", "command": "rpc", "methods": ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search"], "node": plan.node, "base": plan.base, "compared": acc.metrics.len() })),
    };
    (ParityEntry::new(input, acc.metrics), acc.codes.0)
}

// ---------------------------------------------------------------------------
// Determinism
// ---------------------------------------------------------------------------

/// Canonical hash of a facts document (CAP-12 §7.2).
// @spec CAP-12#7.2
pub fn facts_hash(v: &Value) -> String {
    sha256_hex(serde_json::to_string(v).unwrap_or_default().as_bytes())
}

/// `true` for the ops the determinism reruns repeat: every op but the full-tree sweeps.
// @spec CAP-12#7.2, CAP-09#8
pub fn bounded(_u: &Unit, op: &Value) -> bool {
    !is_full_sweep(op)
}

/// `true` for the ops of the 1- vs [`SWEEP_THREADS`]-thread byte-identity check: every op of
/// moonlaif's `g4_sweeps` (Power Report, anoint / support / config sweeps) and the depth-2 Node
/// Power ops of `g4_whatif`.
// @spec CAP-09#8, CAP-12#7.2
pub fn thread_check(u: &Unit, op: &Value) -> bool {
    u.corpus_id == "moonlaif" && (u.unit == "g4_sweeps" || (u.unit == "g4_whatif" && op["op"] == "nodepower"))
}

/// The ops of `facts` (one document per unit) that `keep` selects, as one document.
// @spec CAP-12#7.2
pub fn subset(units: &[Unit], facts: &[Value], keep: impl Fn(&Unit, &Value) -> bool) -> Value {
    let mut out = Map::new();
    for (u, f) in units.iter().zip(facts) {
        let mut m = Map::new();
        if let Some(e) = f.get("error") {
            m.insert("error".into(), e.clone());
        }
        for op in u.ops().iter().filter(|op| keep(u, op)) {
            let id = op["id"].as_str().unwrap_or_default();
            for (k, v) in f.as_object().into_iter().flatten() {
                if k == id || k.starts_with(&format!("{id}.")) {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        out.insert(u.build(), Value::Object(m));
    }
    Value::Object(out)
}

/// The `phase6.determinism` entry (CAP-12 §7.1, §7.2): the bounded facts of every unit plus the
/// RPC facts against a second serial run and `threads` concurrent runs, each from scratch
/// ([`crate::determinism_entry_with`]: fresh snapshots and engines), plus the
/// [`thread_check`] ops re-run at 1 sweep thread against the [`SWEEP_THREADS`] reference, byte
/// for byte. `reference` is the comparison pass (every op at [`SWEEP_THREADS`]). Returns the
/// entry and whether any run differed.
// @spec CAP-12#7.1, CAP-12#7.2, CAP-11#7.3, CAP-09#8
pub fn determinism(calc: &CalcData, pack: &Arc<Pack>, eopts: &EngineOptions, units: &[Unit], reference: &[Value], rpc: Option<(&RpcPlan, &Value)>, threads: usize) -> (ParityEntry, bool) {
    let bounded_ref = json!({ "units": subset(units, reference, bounded), "rpc": rpc.map(|r| r.1.clone()) });
    let ops: usize = units.iter().map(|u| u.ops().iter().filter(|op| bounded(u, op)).count()).sum();
    let rerun = |workers: usize| {
        let f = all_facts(calc, pack, units, workers, &bounded);
        facts_hash(&json!({ "units": subset(units, &f, bounded), "rpc": rpc.map(|r| rpc_facts(pack, eopts, r.0)) }))
    };
    let (mut entry, mut nondeterministic) = crate::determinism_entry_with("phase6", &facts_hash(&bounded_ref), threads, units.len(), ops, rerun);
    let one = all_facts(calc, pack, units, 1, &thread_check);
    let (h1, h4) = (facts_hash(&subset(units, &one, thread_check)), facts_hash(&subset(units, reference, thread_check)));
    let (mut m, c) = compare_exact(&format!("determinism.phase6.sweep_threads_1_vs_{SWEEP_THREADS}_sha256"), Some(&json!(h1)), Some(&json!(h4)), "phase6/all");
    m.kind = Some("hash".into());
    nondeterministic |= c.is_some();
    entry.metrics.push(m);
    let checked: Vec<String> = units.iter().flat_map(|u| u.ops().iter().filter(|op| thread_check(u, op)).map(|op| format!("{}/{}", u.build(), op["id"].as_str().unwrap_or_default()))).collect();
    for q in [entry.query.as_mut(), entry.input.as_mut().and_then(|i| i.query.as_mut())].into_iter().flatten() {
        q["sweep_threads"] = json!([1, SWEEP_THREADS]);
        q["thread_checked_ops"] = json!(checked);
        q["rpc"] = json!(rpc.is_some());
    }
    (entry, nondeterministic)
}

// ---------------------------------------------------------------------------
// Oracle files
// ---------------------------------------------------------------------------

/// Oracle-side failure count of a Phase 6 file.
// @spec CAP-12#4, CAP-12#9
fn oracle_failures(file: &Value) -> usize {
    ["build_failures", "anchor_failures", "invariant_failures", "unparsed_failures"].iter().map(|k| file[k].as_array().map_or(0, Vec::len)).sum()
}

/// Units of one Phase 6 build (`unit_order` × `units`) whose input text was already read.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
#[allow(clippy::too_many_arguments)]
pub fn build_units(id: &str, b: &Value, text: &str, file_hash: &str, want_hash: Option<String>, fork: &str, failures: usize, anchor: &Value, pack: &Pack) -> Result<Vec<Unit>, String> {
    let doc = Arc::new(pob2_model::import(text, Some(pack), &Default::default()).map_err(|e| Diagnostic::error(e.code.clone(), "CAP-02", id, e.to_string())));
    let mut out = Vec::new();
    for (i, u) in b.get("unit_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).enumerate() {
        let ud = &b["units"][u];
        if !ud["setup"].is_object() || !ud.pointer("/unit/ops").is_some_and(Value::is_array) {
            return Err(format!("phase 6 oracle {id}: unit {u} listed but has no setup / ops"));
        }
        out.push(Unit {
            corpus_id: id.to_owned(),
            unit: u.to_owned(),
            file_hash: file_hash.to_owned(),
            want_hash: want_hash.clone(),
            doc: doc.clone(),
            oracle: ud.clone(),
            expect: b.get("expect").cloned().unwrap_or(Value::Null),
            anchor: if i == 0 { anchor.clone() } else { Value::Null },
            oracle_failures: failures,
            oracle_fork: fork.to_owned(),
        });
    }
    if out.is_empty() {
        return Err(format!("phase 6 oracle {id}: no units"));
    }
    Ok(out)
}

/// Units of a corpus Phase 6 snapshot (`pob2-oracle-phase6/1`, one build).
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn corpus_units(id: &str, p6: &Value, text: &str, file_hash: &str, want_hash: Option<String>, pack: &Pack) -> Result<Vec<Unit>, String> {
    let fork = p6.get("fork_commit").and_then(Value::as_str).unwrap_or_default();
    build_units(id, p6, text, file_hash, want_hash, fork, oracle_failures(p6), &p6["anchor"], pack)
}

/// Units of a `pob2-oracle-phase6/1` adversarial file, in `build_order` × `unit_order`. Input
/// paths resolve through `resolve`; a missing input is a harness setup error.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_units(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Unit>, String> {
    if file.get("schema").and_then(Value::as_str) != Some(PHASE6_SCHEMA) {
        return Err(format!("phase 6 adversarial oracle is not {PHASE6_SCHEMA}"));
    }
    let fork = file.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned();
    let failures = oracle_failures(file);
    let mut out = Vec::new();
    for b in file.get("build_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let bd = &file["builds"][b];
        let rel = bd.pointer("/input/path").and_then(Value::as_str).ok_or_else(|| format!("phase 6 adversarial {b}: no input.path"))?;
        let p = resolve(rel).ok_or_else(|| format!("phase 6 adversarial {b}: input {rel} not found"))?;
        let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let hash = sha256_hex(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", p.display()))?;
        let want = bd.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
        out.extend(build_units(b, bd, &text, &hash, want, &fork, failures, &Value::Null, pack)?);
    }
    Ok(out)
}

/// Number of metrics in the Phase 6 comparison entries, by entry id: for the run summary.
// @spec CAP-12#9, CAP-12#12
pub fn comparisons(entries: &[ParityEntry]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for e in entries {
        if let Some(id) = e.query.as_ref().and_then(|q| q["id"].as_str()).filter(|id| id.starts_with("phase6.") && *id != "phase6.coverage" && *id != "phase6.determinism") {
            *out.entry(id.to_owned()).or_default() += e.metrics.len();
        }
    }
    out
}

/// Op counts of a unit set, by oracle op kind (plus the derived rune / item sweeps).
// @spec CAP-12#9, CAP-12#12
pub fn op_counts(units: &[Unit]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for u in units {
        for op in u.ops() {
            *out.entry(op["op"].as_str().unwrap_or_default().to_owned()).or_default() += 1;
            if op["op"] == "whatif_batch" {
                let (r, i) = replacement_rows(u.oracle["results"][op["id"].as_str().unwrap_or_default()].as_array().map_or(&[][..], Vec::as_slice));
                *out.entry("rune_sweep".to_owned()).or_default() += usize::from(!r.is_empty());
                *out.entry("item_sweep".to_owned()).or_default() += usize::from(!i.is_empty());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-12#7.1, README#5.5, CAP-12#16.2
    #[test]
    fn num_metric_classes_and_tolerances() {
        let (m, c) = num_metric("x", Some(1.0 + 5e-10), 1.0, FLOAT_REL, 1.0, "b");
        assert_eq!((m.verdict, c, m.class), (MetricVerdict::Pass, None, Some(ToleranceClass::Float)));
        let (m, c) = num_metric("x", Some(1.0 + 2e-9), 1.0, FLOAT_REL, 1.0, "b");
        assert_eq!((m.verdict, c), (MetricVerdict::Fail, Some("parity.value_mismatch")));
        assert!(m.explain.is_some());
        let (m, c) = num_metric("TotalEHP", Some(1000.0 * (1.0 + 5e-7)), 1000.0, tol_of("TotalEHP"), 1000.0, "b");
        assert_eq!((m.verdict, c, m.class), (MetricVerdict::Pass, None, Some(ToleranceClass::Iterative)));
        let (_, c) = num_metric("x", None, 1.0, FLOAT_REL, 1.0, "b");
        assert_eq!(c, Some("parity.missing_key"));
        let (_, c) = pct_metric("x.pct", None, None, FLOAT_REL, 1.0, "b");
        assert_eq!(c, None);
        let (_, c) = pct_metric("x.pct", Some(1.0), None, FLOAT_REL, 1.0, "b");
        assert_eq!(c, Some("parity.value_mismatch"));
    }

    // @spec CAP-09#7.3, CAP-09#7.5, CAP-12#6.3
    #[test]
    fn ranked_tables_allow_value_ties_only() {
        let row = |id: u64, v: f64| json!({ "id": id, "value": v, "perPoint": v, "dist": 1 });
        let mut acc = Acc::new("b");
        compare_table(&mut acc, "np", "AllDPS", &[row(2, 5.0), row(1, 5.0)], &[row(1, 5.0), row(2, 5.0)]);
        assert!(acc.codes.0.is_empty(), "{:?}", acc.metrics.iter().filter(|m| m.verdict != MetricVerdict::Pass).collect::<Vec<_>>());
        let mut acc = Acc::new("b");
        compare_table(&mut acc, "np", "AllDPS", &[row(2, 4.0), row(1, 5.0)], &[row(1, 5.0), row(2, 4.0)]);
        assert!(acc.codes.0.contains("parity.value_mismatch"), "rank swap without a tie fails");
    }
}
