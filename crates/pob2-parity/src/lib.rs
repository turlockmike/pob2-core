//! CAP-12 parity gate runner (Phases 0 to 6).
//!
//! Drives the Rust engine in-process through the same RPC dispatcher every `pob2` transport uses
//! ([`pob2_cli::Engine`]) and compares it with frozen oracle snapshots (`pob2-oracle-snapshot/1`):
//!
//! - **Parity** (CAP-12 §6.3 item 1, §7.1): the phase's structural queries (`info`, `groups`),
//!   every oracle key compared `exact`, groups keyed by index, missing keys ⇒ `parity.missing_key`.
//! - **Determinism** (§7.1, §7.2): two serial runs and N concurrent runs must produce
//!   byte-identical canonical JSON (timing fields removed) ⇒ else `parity.nondeterministic`.
//! - **Coverage** (§9, CAP-01): zero `import.*` errors on gating builds, no allocated node outside
//!   the tree, input file hash = corpus hash, pack `fork_commit` = oracle `fork_commit`.
//!
//! - **Phase 1** (README §3; [`phase1`]): every gating corpus entry and every adversarial build
//!   variant evaluated end to end (real tree, equipment and pipeline) against the
//!   `pob2-oracle-phase1/1` probes — player pools / defences, tree facts (allocation, points,
//!   every `pathDist`, every `depends` set) and per-slot equipment — plus a determinism check of
//!   the canonical facts of all builds (2 serial + N concurrent runs).
//!
//! - **Phase 2** (README §3; [`phase2`]): the Phase 1 gate plus the main-skill offence and
//!   ailment outputs of every Phase 2 oracle build (moonlaif groups 5/2/6/9, `phase2_attack`,
//!   `phase2_dot` and the eight `p2_*` adversarial builds) for every variant, at `float` rel 1e-9
//!   (equal ⇒ exact), with the resolved main skill `exact`, and a determinism check of their
//!   canonical facts. Corpus entries gating at Phase 2 have no Phase 0 snapshot: their
//!   structural / coverage / determinism checks read the Phase 2 snapshot's header instead.
//!
//! - **Phase 3** (README §3; [`phase3`]): the Phase 2 gate plus buffs, curses, marks, charges,
//!   flasks / charms, regeneration and Spirit / Mana / Life reservation of every Phase 3 oracle
//!   build (moonlaif groups 5/9/2 and the eight `p3_*` adversarial builds) for every variant —
//!   every Phase 3 player / named / enemy / pool output and every per-group reservation at
//!   `float` rel 1e-9 (equal ⇒ exact) — with a determinism check of their canonical facts.
//!
//! - **Phase 4** (README §3; [`phase4`]): the Phase 3 gate plus the minion / spectre / companion /
//!   totem actors and the Infernal Legion derived actors of every Phase 4 oracle build (moonlaif
//!   groups 1/3/4/7/8/10 and the eight `p4_*` adversarial builds) for every variant, and the
//!   CAP-07 §10.4 template sweep (every minion / spectre / companion template at every swept
//!   level) — `float` rel 1e-9 (equal ⇒ exact), ids / skill lists / base-row keys `exact` — with a
//!   determinism check of the canonical facts of every case and every swept template.
//!
//! - **Phase 5** (README §3; [`phase5`]): the Phase 4 gate plus Full DPS (every oracle selection:
//!   totals, best-of ailments and sources, keyed `SkillDPS` rows; `float` rel 1e-9), every defence
//!   estimation output (EHP, maximum hit, hits-to-die; `iterative` rel 1e-6) and every breakdown
//!   anchor (values, `reconstruct()`, bucket totals `float`; rows and source counts `exact`) of
//!   moonlaif and the six `p5_*` adversarial builds for every variant, with a determinism check of
//!   their canonical facts and a 1- vs 4-thread Full DPS bit-identity check.
//!
//! - **Phase 6** (README §3; [`phase6`]): the Phase 5 gate plus every op of every Phase 6 oracle
//!   unit (moonlaif's `g4_whatif` / `g4_full` / `g4_sweeps` / `g8` / `g4_fd48` and the four
//!   `p6_*` adversarial builds) replayed on a base snapshot of the unit's setup: what-if overlays
//!   (with `debug_verify`) and request errors, candidate selection with the Patch-0002 cache keys
//!   (radius-jewel split included), Node Power, the Full Power Report (equal-length shortest-path
//!   tie-breaks re-scored on both sides) and the anoint / support / item / rune / config upgrade
//!   sweeps (`float` rel 1e-9, `iterative` rel 1e-6 for EHP selectors; counts, ids, keys and
//!   error codes `exact`); the same queries through the `pob2` RPC dispatcher (`whatif` with the
//!   Scorecard and Red Flags, `hover_delta`, `nodepower`, `heatmap`, `upgrade`, `search`); and a
//!   determinism check of the bounded ops and RPC facts plus a 1- vs 4-thread sweep byte-identity
//!   check.
//!
//! The result is a `pob2-parity/1` [`ParityReport`] validated with
//! [`pob2_sdk::validate_parity_report`]; a report failing validation is red (`parity.report_invalid`).

#![forbid(unsafe_code)]

pub mod divergences;
mod gate;
pub mod phase1;
pub mod phase2;
pub mod phase3;
pub mod phase4;
pub mod phase5;
pub mod phase6;

use pob2_cli::{Engine, EngineOptions};
use pob2_data::Pack;
use pob2_sdk::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use gate::run;

pub const HARNESS_VERSION: &str = concat!("pob2-parity/", env!("CARGO_PKG_VERSION"));
pub const SNAPSHOT_SCHEMA: &str = "pob2-oracle-snapshot/1";
pub const CORPUS_SCHEMA: &str = "pob2-corpus/1";
/// Highest phase whose gate this runner implements.
pub const MAX_PHASE: u32 = 6;
/// Adversarial oracle file looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const ADVERSARIAL_FILE: &str = "adversarial/phase1_adversarial.oracle.json";

/// Queries a Phase 0 Rust build can answer (CAP-12 §6.3 item 1; README §3 Phase 0 gate).
pub const PHASE0_QUERIES: [&str; 2] = ["info", "groups"];
/// Engine methods hashed by the determinism check: the structural set, plus the Phase 1
/// calculation reads from Phase 1 on.
pub const DETERMINISM_QUERIES: [&str; 3] = ["info", "groups", "inspect"];
pub const DETERMINISM_QUERIES_PHASE1: [&str; 2] = ["summary", "tree_state"];
/// Result keys excluded from canonical output hashes (CAP-12 §7.2: envelope minus timings).
pub const TIMING_KEYS: [&str; 3] = ["ms", "wall_ms", "load_ms"];
/// Oracle-absent Rust additions allow-listed by name (CAP-12 §7.1).
pub const RUST_ONLY_KEYS: [&str; 7] = ["schema", "pack_hash", "diagnostics", "build_id", "snapshot_id", "mainSkill", "name"];

/// Runner inputs.
#[derive(Debug, Clone)]
pub struct Options {
    pub phase: u32,
    pub corpus: PathBuf,
    pub snapshots: PathBuf,
    pub pack: PathBuf,
    /// Concurrent runs for the 1-vs-N determinism check (≥ 2).
    pub threads: usize,
    /// Phase 1 adversarial oracle (`pob2-oracle-phase1/1`); `None` = `<corpus dir>/`
    /// [`ADVERSARIAL_FILE`] when present.
    pub adversarial: Option<PathBuf>,
    /// Phase 2 adversarial oracle (`pob2-oracle-phase2/1`); `None` = `<corpus dir>/`
    /// [`phase2::ADVERSARIAL2_FILE`] when present.
    pub adversarial2: Option<PathBuf>,
    /// Phase 3 adversarial oracle (`pob2-oracle-phase3/1`); `None` = `<corpus dir>/`
    /// [`phase3::ADVERSARIAL3_FILE`] when present.
    pub adversarial3: Option<PathBuf>,
    /// Phase 4 adversarial oracle (`pob2-oracle-phase4/1`); `None` = `<corpus dir>/`
    /// [`phase4::ADVERSARIAL4_FILE`] when present.
    pub adversarial4: Option<PathBuf>,
    /// Phase 4 template-sweep oracle (`pob2-oracle-phase4/1`); `None` = `<corpus dir>/`
    /// [`phase4::TEMPLATES4_FILE`] when present.
    pub templates4: Option<PathBuf>,
    /// Phase 5 adversarial oracle (`pob2-oracle-phase5/1`); `None` = `<corpus dir>/`
    /// [`phase5::ADVERSARIAL5_FILE`] when present.
    pub adversarial5: Option<PathBuf>,
    /// Phase 6 adversarial oracle (`pob2-oracle-phase6/1`); `None` = `<corpus dir>/`
    /// [`phase6::ADVERSARIAL6_FILE`] when present.
    pub adversarial6: Option<PathBuf>,
}

/// A finished run.
pub struct RunOutput {
    pub report: ParityReport,
    pub json: Value,
    pub validation: Result<(), Vec<ValidationError>>,
}

impl RunOutput {
    pub fn green(&self) -> bool {
        self.validation.is_ok() && self.report.verdict.status() == VerdictStatus::Green
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn read_json(p: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", p.display()))
}

/// Resolve a corpus-relative path: as given, else relative to the corpus's repository root
/// (`<root>/fixtures/corpus.json` ⇒ `<root>`), else relative to the corpus directory.
fn resolve(corpus: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    let dir = corpus.parent().unwrap_or(Path::new("."));
    [p.to_path_buf(), dir.parent().unwrap_or(dir).join(p), dir.join(p)].into_iter().find(|c| c.is_file())
}

// ---------------------------------------------------------------------------
// Metric construction
// ---------------------------------------------------------------------------

/// Failure code attached to a non-pass metric (beyond the generic `parity.value_mismatch`).
#[derive(Default)]
pub(crate) struct Codes(pub(crate) BTreeSet<String>);

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Bool(_) => "bool",
        Value::Array(_) => "sequence",
        Value::Object(_) => "object",
        Value::Null => "null",
    }
}

/// `exact` comparison (CAP-12 §7.1): numbers equal as f64, everything else by JSON equality.
pub fn compare_exact(path: &str, rust: Option<&Value>, oracle: Option<&Value>, explain_build: &str) -> (ParityMetric, Option<&'static str>) {
    let mut m = ParityMetric {
        path: path.to_owned(),
        class: Some(ToleranceClass::Exact),
        kind: oracle.or(rust).map(|v| kind_of(v).to_owned()),
        rust: rust.cloned(),
        oracle: oracle.cloned(),
        abs_err: None,
        rel_err: None,
        verdict: MetricVerdict::Pass,
        divergence_id: None,
        explain: None,
    };
    let code = match (rust, oracle) {
        (Some(r), Some(o)) => match (r.as_f64(), o.as_f64()) {
            (Some(a), Some(b)) if r.is_number() && o.is_number() => {
                let abs = (a - b).abs();
                m.abs_err = Some(abs);
                m.rel_err = Some(abs / b.abs().max(1.0));
                (a != b).then_some("parity.value_mismatch")
            }
            _ => (r != o).then_some("parity.value_mismatch"),
        },
        (None, Some(_)) | (Some(_), None) => Some("parity.missing_key"),
        (None, None) => None,
    };
    if code.is_some() {
        m.verdict = MetricVerdict::Fail;
        if m.kind.as_deref() == Some("number") {
            m.explain = Some(ExplainRef { build: explain_build.to_owned(), stat: path.to_owned(), actor: None });
        }
    }
    (m, code)
}

pub(crate) fn push(metrics: &mut Vec<ParityMetric>, codes: &mut Codes, (m, code): (ParityMetric, Option<&'static str>)) {
    if let Some(c) = code {
        codes.0.insert(c.to_owned());
    }
    metrics.push(m);
}

/// Compare an `info` result with the oracle's `info` outputs, key by key.
pub fn compare_info(rust: &Value, oracle: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let o = oracle.as_object().cloned().unwrap_or_default();
    for (k, ov) in &o {
        push(&mut metrics, &mut codes, compare_exact(&format!("info.{k}"), rust.get(k), Some(ov), build));
    }
    if let Some(r) = rust.as_object() {
        for (k, rv) in r {
            if !o.contains_key(k) && !RUST_ONLY_KEYS.contains(&k.as_str()) && !TIMING_KEYS.contains(&k.as_str()) {
                push(&mut metrics, &mut codes, compare_exact(&format!("info.{k}"), Some(rv), None, build));
            }
        }
    }
    (metrics, codes.0)
}

/// Compare `groups` rows keyed by `index` (never by position, CAP-12 §7.1).
pub fn compare_groups(rust: &Value, oracle: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let rows = |v: &Value| -> Vec<(u64, Map<String, Value>)> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| Some((g.get("index")?.as_u64()?, g.as_object()?.clone())))
            .collect()
    };
    let (r, o) = (rows(rust), rows(oracle));
    let count = |n: usize| json!(n);
    push(&mut metrics, &mut codes, compare_exact("groups.count", Some(&count(r.len())), Some(&count(o.len())), build));
    let keys: BTreeSet<u64> = r.iter().chain(o.iter()).map(|(i, _)| *i).collect();
    for idx in keys {
        let rg = r.iter().find(|(i, _)| *i == idx).map(|(_, g)| g);
        let og = o.iter().find(|(i, _)| *i == idx).map(|(_, g)| g);
        let fields: BTreeSet<&String> = og.into_iter().flat_map(|g| g.keys()).chain(rg.into_iter().flat_map(|g| g.keys())).collect();
        for f in fields {
            if f == "index" {
                continue;
            }
            let path = format!("groups[{idx:02}].{f}");
            push(&mut metrics, &mut codes, compare_exact(&path, rg.and_then(|g| g.get(f)), og.and_then(|g| g.get(f)), build));
        }
    }
    (metrics, codes.0)
}

// ---------------------------------------------------------------------------
// Engine runs
// ---------------------------------------------------------------------------

/// Remove timing keys at every depth of a result (canonical output, CAP-12 §7.2): `summary`
/// nests the build's `load_ms` in its `build` block.
pub fn strip_timing(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| !TIMING_KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), strip_timing(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_timing).collect()),
        other => other.clone(),
    }
}

/// Engine options of every run.
pub fn engine_options(pack_path: &Path) -> EngineOptions {
    EngineOptions { pack_path: Some(pack_path.display().to_string()), ..EngineOptions::default() }
}

/// Canonical outputs of one fresh-engine run over an entry: `(query id, canonical JSON)`.
/// serde_json maps are ordered, so `to_string` is the canonical byte form. `queries` are the
/// engine methods called after `load` ([`DETERMINISM_QUERIES`], plus the Phase 1 reads).
pub fn canonical_run(pack: &Arc<Pack>, opts: &EngineOptions, member: &str, text: &str, name: &str, queries: &[&str]) -> Result<Vec<(String, String)>, ErrorObject> {
    let engine = Engine::new(pack.clone(), opts.clone());
    let mut out = Vec::new();
    let load = engine.call("load", json!({ member: text, "name": name }))?;
    out.push(("load".to_owned(), serde_json::to_string(&strip_timing(&load)).unwrap_or_default()));
    for &q in queries {
        let r = engine.call(q, json!({}))?;
        out.push((q.to_owned(), serde_json::to_string(&strip_timing(&r)).unwrap_or_default()));
    }
    Ok(out)
}

fn run_hash(run: &[(String, String)]) -> String {
    let mut h = Sha256::new();
    for (q, s) in run {
        h.update(q.as_bytes());
        h.update(b"\n");
        h.update(s.as_bytes());
        h.update(b"\n");
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn load_member(format: &str) -> &'static str {
    match format {
        "xml" | "pob_xml" => "xml",
        "code" | "share_code" => "code",
        _ => "json",
    }
}

fn git_sha(dir: &Path) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["rev-parse", "HEAD"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|s| !s.is_empty())
}

/// Snapshot of a corpus entry for `phase`: the file name the corpus records under
/// `snapshots.<phase>`, else `<id>.phase<phase>.oracle.json`, inside the `--snapshots` dir.
pub fn snapshot_path(entry: &Value, snapshots: &Path, id: &str, phase: u32) -> PathBuf {
    let name = entry
        .pointer(&format!("/snapshots/{phase}"))
        .and_then(Value::as_str)
        .and_then(|s| Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("{id}.phase{phase}.oracle.json"));
    snapshots.join(name)
}

fn query_value(q: &Value) -> Value {
    json!({ "id": q.get("id").cloned().unwrap_or(Value::Null), "command": q.get("command").cloned().unwrap_or(Value::Null) })
}

/// `reference` against the hash of one more serial run and of `threads` concurrent runs, and
/// whether any differed.
fn determinism_metrics(prefix: &str, reference: &str, threads: usize, build: &str, rerun: impl Fn(usize) -> String + Sync) -> (Vec<ParityMetric>, bool) {
    let serial = rerun(threads);
    let concurrent: BTreeSet<String> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..threads).map(|_| s.spawn(|| rerun(1))).collect();
        runs.into_iter().map(|h| h.join().unwrap_or_else(|_| "error: thread panicked".to_owned())).collect()
    });
    let concurrent = if concurrent.len() == 1 { json!(concurrent.first()) } else { json!(concurrent) };
    let mut nondeterministic = false;
    let metrics = [("serial_run2".to_owned(), json!(serial)), (format!("threads_{threads}"), concurrent)]
        .into_iter()
        .map(|(run, hash)| {
            let (m, code) = compare_exact(&format!("{prefix}{run}_sha256"), Some(&hash), Some(&json!(reference)), build);
            nondeterministic |= code.is_some();
            ParityMetric { kind: Some("hash".into()), ..m }
        })
        .collect();
    (metrics, nondeterministic)
}

/// Determinism entry of a per-group gate (CAP-12 §7.1, §7.2): the facts hash `reference` of the
/// reference run against one more serial run and `threads` concurrent runs of `rerun` (each
/// returns the canonical facts hash of every case). Returns the `<label>.determinism` entry and
/// whether any run differed.
pub fn determinism_entry(label: &str, reference: &str, threads: usize, cases: usize, evaluations: impl Into<Option<usize>>, rerun: impl Fn() -> String + Sync) -> (ParityEntry, bool) {
    determinism_entry_with(label, reference, threads, cases, evaluations, |_| rerun())
}

/// [`determinism_entry`] whose `rerun(workers)` may spread one run over `workers` threads: the
/// serial second run gets all `threads`, each of the `threads` concurrent runs gets 1 (never
/// more than `threads` busy threads; every run still evaluates everything from scratch).
pub fn determinism_entry_with(label: &str, reference: &str, threads: usize, cases: usize, evaluations: impl Into<Option<usize>>, rerun: impl Fn(usize) -> String + Sync) -> (ParityEntry, bool) {
    let (det, nondeterministic) = determinism_metrics(&format!("determinism.{label}."), reference, threads, &format!("{label}/all"), rerun);
    let mut query = json!({ "id": format!("{label}.determinism"), "command": "determinism", "cases": cases, "threads": threads });
    if let Some(n) = evaluations.into() {
        query["evaluations"] = json!(n);
    }
    let input = ParityInput { corpus_id: Some(label.to_owned()), file_hash: None, variant: Some("all".into()), query: Some(query) };
    (ParityEntry::new(input, det), nondeterministic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn determinism_entry_fails_when_any_run_differs() {
        let (entry, failed) = determinism_entry("p", "h", 2, 3, 4, || "h".to_owned());
        assert!(!failed);
        assert_eq!(entry.metrics.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), ["determinism.p.serial_run2_sha256", "determinism.p.threads_2_sha256"]);
        assert!(entry.metrics.iter().all(|m| m.verdict == MetricVerdict::Pass));

        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (entry, failed) = determinism_entry("p", "h", 2, 3, None, || if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 { "x" } else { "h" }.to_owned());
        assert!(failed);
        assert_eq!(entry.metrics[0].verdict, MetricVerdict::Pass);
        assert_eq!((entry.metrics[1].verdict, entry.metrics[1].rust.clone()), (MetricVerdict::Fail, Some(json!(["h", "x"]))));
        assert_eq!(entry.input.unwrap().query, Some(json!({ "id": "p.determinism", "command": "determinism", "cases": 3, "threads": 2 })));
    }

    #[test]
    fn exact_numbers_strings_and_missing_keys() {
        let (m, c) = compare_exact("info.level", Some(&json!(97)), Some(&json!(97)), "b/saved");
        assert_eq!((m.verdict, c, m.abs_err, m.rel_err), (MetricVerdict::Pass, None, Some(0.0), Some(0.0)));
        // Fault injection: a 1-ulp-scale perturbation fails `exact` and carries an explain request.
        let (m, c) = compare_exact("info.level", Some(&json!(97.000000001)), Some(&json!(97)), "b/saved");
        assert_eq!((m.verdict, c), (MetricVerdict::Fail, Some("parity.value_mismatch")));
        assert_eq!(m.explain.unwrap().stat, "info.level");
        let (m, c) = compare_exact("info.class", Some(&json!("Ranger")), Some(&json!("Witch")), "b/saved");
        assert_eq!((m.verdict, c), (MetricVerdict::Fail, Some("parity.value_mismatch")));
        assert!(m.explain.is_none(), "explain is for numeric metrics");
        let (m, c) = compare_exact("info.class", None, Some(&json!("Witch")), "b/saved");
        assert_eq!((m.verdict, c), (MetricVerdict::Fail, Some("parity.missing_key")));
    }

    #[test]
    fn info_allows_rust_additions_but_not_unknown_keys() {
        let oracle = json!({ "class": "Witch", "level": 97 });
        let rust = json!({ "class": "Witch", "level": 97, "schema": "pob2/1", "load_ms": 3.0, "mainSkill": "x" });
        let (m, c) = compare_info(&rust, &oracle, "b");
        assert_eq!(m.len(), 2);
        assert!(c.is_empty());
        let (m, c) = compare_info(&json!({ "class": "Witch", "level": 97, "surprise": 1 }), &oracle, "b");
        assert_eq!(m.len(), 3);
        assert!(c.contains("parity.missing_key"));
    }

    #[test]
    fn groups_match_by_index_not_position() {
        let g = |i: u64, label: &str| json!({ "index": i, "label": label, "gems": ["A"] });
        let (m, c) = compare_groups(&json!([g(2, "b"), g(1, "a")]), &json!([g(1, "a"), g(2, "b")]), "b");
        assert!(c.is_empty(), "{m:#?}");
        let (_, c) = compare_groups(&json!([g(1, "a")]), &json!([g(1, "a"), g(2, "b")]), "b");
        assert!(c.contains("parity.missing_key"));
        assert!(c.contains("parity.value_mismatch"), "count differs");
    }

    #[test]
    fn strip_timing_removes_only_timing_keys() {
        let v = strip_timing(&json!({ "load_ms": 1, "ms": 2, "wall_ms": 3, "class": "Witch" }));
        assert_eq!(v, json!({ "class": "Witch" }));
        let v = strip_timing(&json!({ "build": { "load_ms": 3.6, "level": 97 }, "rows": [{ "ms": 1, "id": 2 }], "player": { "Life": 1747 } }));
        assert_eq!(v, json!({ "build": { "level": 97 }, "rows": [{ "id": 2 }], "player": { "Life": 1747 } }));
    }
}
