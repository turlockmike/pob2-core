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

pub mod divergences;
pub mod phase1;
pub mod phase2;
pub mod phase3;
pub mod phase4;
pub mod phase5;
pub mod phase6;

use pob2_cli::calc::{find_rules_dir, CalcData};
use pob2_cli::{Engine, EngineOptions};
use pob2_data::{Diagnostic, Pack};
use pob2_sdk::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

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
    // @spec CAP-12#12
    pub fn green(&self) -> bool {
        self.validation.is_ok() && self.report.verdict.status() == VerdictStatus::Green
    }
}

// @spec CAP-12#7.2
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

// @spec CAP-12#5
fn read_json(p: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", p.display()))
}

/// Resolve a corpus-relative path: as given, else relative to the corpus's repository root
/// (`<root>/fixtures/corpus.json` ⇒ `<root>`), else relative to the corpus directory.
// @spec CAP-12#6.1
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

// @spec CAP-12#12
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
// @spec CAP-12#7.1, README#5.5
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

// @spec CAP-12#12
pub(crate) fn push(metrics: &mut Vec<ParityMetric>, codes: &mut Codes, (m, code): (ParityMetric, Option<&'static str>)) {
    if let Some(c) = code {
        codes.0.insert(c.to_owned());
    }
    metrics.push(m);
}

/// Compare an `info` result with the oracle's `info` outputs, key by key.
// @spec CAP-12#7.1, CAP-12#6.3.1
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
// @spec CAP-12#7.1, CAP-12#6.3.1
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
// @spec CAP-12#7.2
pub fn strip_timing(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| !TIMING_KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), strip_timing(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_timing).collect()),
        other => other.clone(),
    }
}

/// Engine options of every run: the pack path and the rule directory beside it, so results never
/// depend on the working directory.
// @spec CAP-12#7.2, CAP-11#10.3
pub fn engine_options(pack_path: &Path) -> EngineOptions {
    EngineOptions { pack_path: Some(pack_path.display().to_string()), rules_dir: find_rules_dir(Some(pack_path)), ..EngineOptions::default() }
}

/// Canonical outputs of one fresh-engine run over an entry: `(query id, canonical JSON)`.
/// serde_json maps are ordered, so `to_string` is the canonical byte form. `queries` are the
/// engine methods called after `load` ([`DETERMINISM_QUERIES`], plus the Phase 1 reads).
// @spec CAP-12#7.1, CAP-12#7.2, CAP-11#7.3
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

// @spec CAP-12#7.2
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

// @spec CAP-12#6.1
fn load_member(format: &str) -> &'static str {
    match format {
        "xml" | "pob_xml" => "xml",
        "code" | "share_code" => "code",
        _ => "json",
    }
}

// @spec CAP-12#12
fn git_sha(dir: &Path) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["rev-parse", "HEAD"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|s| !s.is_empty())
}

/// Snapshot of a corpus entry for `phase`: the file name the corpus records under
/// `snapshots.<phase>`, else `<id>.phase<phase>.oracle.json`, inside the `--snapshots` dir.
// @spec CAP-12#6.1, CAP-12#11
pub fn snapshot_path(entry: &Value, snapshots: &Path, id: &str, phase: u32) -> PathBuf {
    let name = entry
        .pointer(&format!("/snapshots/{phase}"))
        .and_then(Value::as_str)
        .and_then(|s| Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("{id}.phase{phase}.oracle.json"));
    snapshots.join(name)
}

// @spec CAP-12#12
fn query_value(q: &Value) -> Value {
    json!({ "id": q.get("id").cloned().unwrap_or(Value::Null), "command": q.get("command").cloned().unwrap_or(Value::Null) })
}

/// Determinism entry of a per-group gate (CAP-12 §7.1, §7.2): the facts hash `reference` of the
/// reference run against one more serial run and `threads` concurrent runs of `rerun` (each
/// returns the canonical facts hash of every case). Returns the `<label>.determinism` entry and
/// whether any run differed.
// @spec CAP-12#7.1, CAP-12#7.2, CAP-11#7.3
pub fn determinism_entry(label: &str, reference: &str, threads: usize, cases: usize, evaluations: usize, rerun: impl Fn() -> String + Sync) -> (ParityEntry, bool) {
    determinism_entry_with(label, reference, threads, cases, evaluations, |_| rerun())
}

/// [`determinism_entry`] whose `rerun(workers)` may spread one run over `workers` threads: the
/// serial second run gets all `threads`, each of the `threads` concurrent runs gets 1 (never
/// more than `threads` busy threads; every run still evaluates everything from scratch).
// @spec CAP-12#7.1, CAP-12#7.2, CAP-11#7.3
pub fn determinism_entry_with(label: &str, reference: &str, threads: usize, cases: usize, evaluations: usize, rerun: impl Fn(usize) -> String + Sync) -> (ParityEntry, bool) {
    let hb = rerun(threads);
    let hn: BTreeSet<String> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads).map(|_| s.spawn(|| rerun(1))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| "error: thread panicked".to_owned())).collect()
    });
    let rn = if hn.len() == 1 { json!(hn.iter().next().cloned().unwrap_or_default()) } else { json!(hn.into_iter().collect::<Vec<_>>()) };
    let mut det = Vec::new();
    let mut nondeterministic = false;
    for (path, rust) in [(format!("determinism.{label}.serial_run2_sha256"), json!(hb)), (format!("determinism.{label}.threads_{threads}_sha256"), rn)] {
        let (mut m, c) = compare_exact(&path, Some(&rust), Some(&json!(reference)), &format!("{label}/all"));
        m.kind = Some("hash".into());
        nondeterministic |= c.is_some();
        det.push(m);
    }
    let input = ParityInput {
        corpus_id: Some(label.to_owned()),
        file_hash: None,
        variant: Some("all".into()),
        query: Some(json!({ "id": format!("{label}.determinism"), "command": "determinism", "cases": cases, "evaluations": evaluations, "threads": threads })),
    };
    (ParityEntry::new(input, det), nondeterministic)
}

/// Run the gate. `Err` is a harness setup failure (missing files, malformed corpus): exit 2.
// @spec CAP-12#11, CAP-12#4, CAP-12#7.1, CAP-12#9, CAP-12#12
pub fn run(o: &Options) -> Result<RunOutput, String> {
    let t0 = Instant::now();
    let corpus = read_json(&o.corpus)?;
    if corpus.get("schema").and_then(Value::as_str) != Some(CORPUS_SCHEMA) {
        return Err(format!("{} is not {CORPUS_SCHEMA}", o.corpus.display()));
    }
    let corpus_fork = corpus.pointer("/fork/commit").and_then(Value::as_str).unwrap_or_default().to_owned();
    let pack = Arc::new(Pack::open(&o.pack).map_err(|e| format!("cannot open pack {}: {}: {}", o.pack.display(), e.code, e.message))?);
    pack.verify().map_err(|e| format!("pack {} failed verification: {}: {}", o.pack.display(), e.code, e.message))?;
    let pack_fork = pack.header().fork_commit.clone();
    if o.phase > MAX_PHASE {
        return Err(format!("the Phase {} gate is not implemented (phases 0..={MAX_PHASE})", o.phase));
    }
    let phase_key = o.phase.to_string();
    let eopts = engine_options(&o.pack);
    let calc = match o.phase {
        0 => None,
        _ => {
            let dir = if pack.has_embedded_rules() {
                None
            } else {
                Some(eopts.rules_dir.clone().ok_or_else(|| format!("{} not embedded in {} and not found beside it (needed from Phase 1)", pob2_cli::calc::PARSER_RULES, o.pack.display()))?)
            };
            let src = dir.as_ref().map_or_else(|| "the pack".to_owned(), |d| d.display().to_string());
            Some(CalcData::shared(&pack, dir.as_deref()).map_err(|e| format!("cannot load calculation data from {src}: {}", e.message))?)
        }
    };
    let det_queries: Vec<&str> = DETERMINISM_QUERIES.iter().chain(DETERMINISM_QUERIES_PHASE1.iter().filter(|_| o.phase >= 1)).copied().collect();
    let mut phase1_cases: Vec<phase1::Case> = Vec::new();
    let mut phase2_cases: Vec<phase2::Case> = Vec::new();
    let mut phase3_cases: Vec<phase2::Case> = Vec::new();
    let mut phase4_cases: Vec<phase2::Case> = Vec::new();
    let mut phase5_cases: Vec<phase5::Case> = Vec::new();
    let mut phase6_units: Vec<phase6::Unit> = Vec::new();
    let mut rpc_plan: Option<phase6::RpcPlan> = None;
    let variant = "saved";
    let target = Platform::current().target.unwrap_or_else(|| format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS));

    let mut entries = Vec::new();
    let mut extra_codes = BTreeSet::new();
    let mut lane_hashes = Vec::new();
    let mut lane_ok = true;
    let mut skipped = Vec::new();
    let mut oracle_commit = None;
    let mut precision = None;
    let mut import_errors = 0usize;
    let mut warnings: std::collections::BTreeMap<(String, String), usize> = Default::default();
    let mut capture_times = Vec::new();
    let mut gated = 0usize;

    for e in corpus.get("entries").and_then(Value::as_array).into_iter().flatten() {
        let gating = e.get("gating_phase").and_then(Value::as_u64).unwrap_or(u64::MAX);
        if gating > o.phase as u64 {
            continue;
        }
        gated += 1;
        let id = e.get("id").and_then(Value::as_str).ok_or("corpus entry without id")?.to_owned();
        let build = format!("{id}/{variant}");
        let rel = e.pointer("/input/path").and_then(Value::as_str).ok_or_else(|| format!("{id}: no input.path"))?;
        let input = resolve(&o.corpus, rel).ok_or_else(|| format!("{id}: input {rel} not found"))?;
        let bytes = std::fs::read(&input).map_err(|e| format!("{}: {e}", input.display()))?;
        let file_hash = sha256_hex(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", input.display()))?;
        let format = e.get("format").or_else(|| e.pointer("/input/format")).and_then(Value::as_str).unwrap_or("ggg_json");
        let member = load_member(format);

        // The structural queries compare with the Phase 0 snapshot (`pob2-oracle-snapshot/1`) at
        // every phase; Phase 1 probes are read below. An entry gating at Phase 2 (3, 4) has only
        // its Phase 2 (3, 4) snapshot (`pob2-oracle-phase2/1`, `pob2-oracle-phase3/1`,
        // `pob2-oracle-phase4/1`, no structural queries): its header drives the coverage and
        // determinism checks.
        let base_phase: u32 = match gating {
            0 | 1 => 0,
            2 => 2,
            3 => 3,
            _ => 4,
        };
        let base_schema = match base_phase {
            4 => phase4::PHASE4_SCHEMA,
            3 => phase3::PHASE3_SCHEMA,
            2 => phase2::PHASE2_SCHEMA,
            _ => SNAPSHOT_SCHEMA,
        };
        let snap_path = snapshot_path(e, &o.snapshots, &id, base_phase);
        let snap = read_json(&snap_path)?;
        if snap.get("schema").and_then(Value::as_str) != Some(base_schema) {
            return Err(format!("{} is not {base_schema}", snap_path.display()));
        }
        if snap.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
            return Err(format!("{} is for corpus id {}, not {id}", snap_path.display(), snap["corpus_id"]));
        }
        oracle_commit = oracle_commit.or_else(|| snap.get("oracle_commit").and_then(Value::as_str).map(str::to_owned));
        let snap_precision = snap.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
        precision = Some(precision.map_or(snap_precision, |p: u32| p.min(snap_precision)));
        if let Some(t) = snap.get("capture_time").and_then(Value::as_str) {
            capture_times.push(json!({ "entry": id, "capture_time": t }));
        }
        let snap_fork = snap.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned();
        let oracle_diags: Vec<Diagnostic> = snap
            .pointer("/oracle_diagnostics/errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|x| match serde_json::from_value::<Diagnostic>(x.clone()) {
                Ok(d) => d,
                Err(_) => Diagnostic::error("parity.oracle_error", "CAP-12", id.clone(), x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())),
            })
            .collect();
        let snap_query = |qid: &str| -> Option<Value> {
            snap.get("queries")?.as_array()?.iter().find(|q| q.get("id").and_then(Value::as_str) == Some(qid)).and_then(|q| q.get("outputs").cloned())
        };
        let input_ref = |query: Value| ParityInput {
            corpus_id: Some(id.clone()),
            file_hash: Some(file_hash.clone()),
            variant: Some(variant.to_owned()),
            query: Some(query),
        };

        // -- reference run (also the parity system under test) -----------------
        let reference = canonical_run(&pack, &eopts, member, &text, &id, &det_queries);
        let engine = Engine::new(pack.clone(), eopts.clone());
        let load = engine.call("load", json!({ member: text, "name": id }));
        let rust_diags: Vec<Diagnostic> = match &load {
            Ok(v) => serde_json::from_value(v.get("diagnostics").cloned().unwrap_or(json!([]))).unwrap_or_default(),
            Err(err) => err.diagnostics(),
        };
        let load_error_count = match &load {
            Ok(_) => rust_diags.iter().filter(|d| d.is_error() && d.code.starts_with("import.")).count(),
            Err(err) => err.diagnostics().len().max(1),
        };
        import_errors += load_error_count;
        for d in rust_diags.iter().filter(|d| !d.is_error()) {
            *warnings.entry((d.severity.as_str().to_owned(), d.code.clone())).or_default() += 1;
        }

        // -- parity queries ----------------------------------------------------
        let queries: Vec<Value> = e.pointer(&format!("/queries/{phase_key}")).or_else(|| e.pointer("/queries/0")).and_then(Value::as_array).cloned().unwrap_or_default();
        for q in &queries {
            let qid = q.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let cmd = q.get("command").and_then(Value::as_str).unwrap_or_default();
            if !PHASE0_QUERIES.contains(&cmd) {
                skipped.push(json!({ "entry": id, "query": qid, "command": cmd,
                    "reason": match o.phase {
                        0 => "`summary` DPS needs the CAP-08 calculation engine (gating from Phase 2); the Phase 0 gate covers the structural queries (CAP-12 §6.3 item 1)".to_owned(),
                        1 => format!("`{cmd}` with a main skill / Full DPS needs CAP-06 offence (gating from Phase 2); the Phase 1 gate covers the structural queries and the player pools / defence (phase1.* entries)"),
                        2 => format!("`{cmd}` with Full DPS (`fulldps`) needs the Full DPS aggregation, which is not computed yet; the Phase 2 gate compares every main-skill offence / ailment output per group (phase2.* entries)"),
                        3 => format!("`{cmd}` with Full DPS (`fulldps`) needs the Full DPS aggregation, which is not computed yet; the Phase 3 gate compares every main-skill offence / ailment output (phase2.* entries) and every buff / curse / charge / flask / regeneration / reservation output (phase3.* entries) per group"),
                        p => format!("`{cmd}` with Full DPS (`fulldps`) needs the Phase 5 Full DPS aggregation; the Phase {p} gate compares every main-skill offence / ailment output (phase2.* entries), every buff / curse / charge / flask / regeneration / reservation output (phase3.* entries) and every minion / derived actor / totem output (phase4.* entries) per group"),
                    } }));
                continue;
            }
            let Some(oracle_out) = snap_query(&qid) else {
                let mut entry = ParityEntry::new(input_ref(query_value(q)), vec![ParityMetric {
                    path: qid.clone(),
                    class: Some(ToleranceClass::Exact),
                    kind: None,
                    rust: None,
                    oracle: None,
                    abs_err: None,
                    rel_err: None,
                    verdict: MetricVerdict::OracleError,
                    divergence_id: None,
                    explain: None,
                }]);
                entry.oracle_diagnostics = vec![Diagnostic::error("parity.oracle_error", "CAP-12", id.clone(), format!("snapshot has no query {qid}"))];
                entries.push(entry);
                continue;
            };
            let rust = load.as_ref().map_err(Clone::clone).and_then(|_| engine.call(cmd, json!({})));
            let (metrics, codes) = match (&rust, cmd) {
                (Ok(r), "info") => compare_info(r, &oracle_out, &build),
                (Ok(r), _) => compare_groups(r.get("groups").unwrap_or(&Value::Null), &oracle_out, &build),
                (Err(err), _) => {
                    let (m, c) = compare_exact(&format!("{qid}.result"), Some(&json!({ "error": err })), Some(&oracle_out), &build);
                    (vec![m], c.into_iter().map(str::to_owned).collect())
                }
            };
            extra_codes.extend(codes);
            let mut entry = ParityEntry::new(input_ref(query_value(q)), metrics);
            entry.rust_diagnostics = rust.as_ref().ok().and_then(|r| serde_json::from_value(r.get("diagnostics").cloned()?).ok()).unwrap_or_default();
            entry.oracle_diagnostics = oracle_diags.clone();
            entries.push(entry);
        }

        // -- coverage gate (CAP-12 §9, CAP-01) -----------------------------------
        let mut cov = Vec::new();
        let mut cov_codes = Codes::default();
        push(&mut cov, &mut cov_codes, compare_exact("coverage.import_errors", Some(&json!(load_error_count)), Some(&json!(0)), &build));
        let unknown_allocated = engine.call("inspect", json!({})).ok().and_then(|v| v.pointer("/tree/unknown").and_then(Value::as_array).map(Vec::len));
        let oracle_unknown = snap.pointer("/oracle_diagnostics/unresolved_tree_nodes_allocated").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        push(&mut cov, &mut cov_codes, compare_exact("coverage.unresolved_tree_nodes_allocated", unknown_allocated.map(|n| json!(n)).as_ref(), Some(&json!(oracle_unknown)), &build));
        let want_hash = e.pointer("/input/sha256").and_then(Value::as_str).map(|s| json!(s));
        push(&mut cov, &mut cov_codes, compare_exact("coverage.input_sha256", Some(&json!(file_hash)), want_hash.as_ref(), &build));
        let (m, c) = compare_exact("coverage.pack_fork_commit", Some(&json!(pack_fork)), Some(&json!(snap_fork)), &build);
        if c.is_some() {
            extra_codes.insert("parity.commit_mismatch".into());
        }
        cov.push(m);
        let (m, c) = compare_exact("coverage.corpus_fork_commit", Some(&json!(pack_fork)), Some(&json!(corpus_fork)), &build);
        if c.is_some() {
            extra_codes.insert("parity.commit_mismatch".into());
        }
        cov.push(m);
        if cov_codes.0.iter().any(|c| c == "parity.value_mismatch") {
            extra_codes.insert("parity.coverage_regression".into());
        }
        extra_codes.extend(cov_codes.0);
        let mut entry = ParityEntry::new(input_ref(json!({ "id": "coverage", "command": "coverage" })), cov);
        entry.rust_diagnostics = rust_diags.iter().filter(|d| d.is_error()).cloned().collect();
        entry.oracle_diagnostics = oracle_diags.clone();
        entries.push(entry);

        // -- determinism: 2 serial runs + N concurrent runs ------------------------
        let mut det = Vec::new();
        let mut det_codes = Codes::default();
        match &reference {
            Ok(run_a) => {
                let ha = run_hash(run_a);
                let hb = canonical_run(&pack, &eopts, member, &text, &id, &det_queries).map(|r| run_hash(&r));
                let threads = o.threads.max(2);
                let hn: Vec<Result<String, ErrorObject>> = std::thread::scope(|s| {
                    let hs: Vec<_> = (0..threads).map(|_| s.spawn(|| canonical_run(&pack, &eopts, member, &text, &id, &det_queries).map(|r| run_hash(&r)))).collect();
                    hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(ErrorObject::engine("thread panicked", "parity.thread")))).collect()
                });
                let distinct: BTreeSet<String> = hn.iter().map(|h| h.clone().unwrap_or_else(|e| format!("error: {e}"))).collect();
                let rb = json!(hb.clone().unwrap_or_else(|e| format!("error: {e}")));
                let mut push_det = |path: &str, rust: Value| {
                    let (mut m, c) = compare_exact(path, Some(&rust), Some(&json!(ha)), &build);
                    m.kind = Some("hash".into());
                    if c.is_some() {
                        det_codes.0.insert("parity.nondeterministic".into());
                    }
                    det.push(m);
                };
                push_det("determinism.serial_run2_sha256", rb);
                let rn = if distinct.len() == 1 { json!(distinct.iter().next().cloned().unwrap_or_default()) } else { json!(distinct.into_iter().collect::<Vec<_>>()) };
                push_det(&format!("determinism.threads_{threads}_sha256"), rn);
                for (q, s) in run_a {
                    lane_hashes.push(OutputHash { entry: Some(id.clone()), variant: Some(variant.to_owned()), query: Some(json!(q)), hash: sha256_hex(s.as_bytes()) });
                }
            }
            Err(err) => {
                let (mut m, _) = compare_exact("determinism.reference_run", Some(&json!({ "error": err })), Some(&json!("ok")), &build);
                m.kind = Some("hash".into());
                det.push(m);
                det_codes.0.insert("parity.nondeterministic".into());
            }
        }
        if !det_codes.0.is_empty() {
            lane_ok = false;
        }
        extra_codes.extend(det_codes.0);
        entries.push(ParityEntry::new(input_ref(json!({ "id": "determinism", "command": "determinism", "threads": o.threads.max(2) })), det));

        // -- Phase 2 oracle of this entry ------------------------------------------
        if o.phase >= 2 {
            let p2_path = snapshot_path(e, &o.snapshots, &id, 2);
            if e.pointer("/snapshots/2").is_some() || p2_path.is_file() {
                let p2 = if base_phase == 2 { snap.clone() } else { read_json(&p2_path)? };
                if p2.get("schema").and_then(Value::as_str) != Some(phase2::PHASE2_SCHEMA) {
                    return Err(format!("{} is not {}", p2_path.display(), phase2::PHASE2_SCHEMA));
                }
                if p2.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(format!("{} is for corpus id {}, not {id}", p2_path.display(), p2["corpus_id"]));
                }
                let p2_precision = p2.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
                precision = Some(precision.map_or(p2_precision, |p: u32| p.min(p2_precision)));
                if base_phase != 2 {
                    if let Some(t) = p2.get("capture_time").and_then(Value::as_str) {
                        capture_times.push(json!({ "entry": id, "phase": 2, "capture_time": t }));
                    }
                }
                let fork = p2.get("fork_commit").and_then(Value::as_str).unwrap_or_default();
                let want = e.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
                phase2_cases.extend(phase2::build_cases(&id, &p2, &text, &file_hash, want, fork, &pack)?);
            }
        }

        // -- Phase 3 oracle of this entry ------------------------------------------
        if o.phase >= 3 {
            let p3_path = snapshot_path(e, &o.snapshots, &id, 3);
            if e.pointer("/snapshots/3").is_some() || p3_path.is_file() {
                let p3 = if base_phase == 3 { snap.clone() } else { read_json(&p3_path)? };
                if p3.get("schema").and_then(Value::as_str) != Some(phase3::PHASE3_SCHEMA) {
                    return Err(format!("{} is not {}", p3_path.display(), phase3::PHASE3_SCHEMA));
                }
                if p3.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(format!("{} is for corpus id {}, not {id}", p3_path.display(), p3["corpus_id"]));
                }
                let p3_precision = p3.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
                precision = Some(precision.map_or(p3_precision, |p: u32| p.min(p3_precision)));
                if base_phase != 3 {
                    if let Some(t) = p3.get("capture_time").and_then(Value::as_str) {
                        capture_times.push(json!({ "entry": id, "phase": 3, "capture_time": t }));
                    }
                }
                let fork = p3.get("fork_commit").and_then(Value::as_str).unwrap_or_default();
                let want = e.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
                phase3_cases.extend(phase2::build_cases(&id, &p3, &text, &file_hash, want, fork, &pack)?);
            }
        }

        // -- Phase 4 oracle of this entry ------------------------------------------
        if o.phase >= 4 {
            let p4_path = snapshot_path(e, &o.snapshots, &id, 4);
            if e.pointer("/snapshots/4").is_some() || p4_path.is_file() {
                let p4 = if base_phase == 4 { snap.clone() } else { read_json(&p4_path)? };
                if p4.get("schema").and_then(Value::as_str) != Some(phase4::PHASE4_SCHEMA) {
                    return Err(format!("{} is not {}", p4_path.display(), phase4::PHASE4_SCHEMA));
                }
                if p4.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(format!("{} is for corpus id {}, not {id}", p4_path.display(), p4["corpus_id"]));
                }
                let p4_precision = p4.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
                precision = Some(precision.map_or(p4_precision, |p: u32| p.min(p4_precision)));
                if base_phase != 4 {
                    if let Some(t) = p4.get("capture_time").and_then(Value::as_str) {
                        capture_times.push(json!({ "entry": id, "phase": 4, "capture_time": t }));
                    }
                }
                let fork = p4.get("fork_commit").and_then(Value::as_str).unwrap_or_default();
                let want = e.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
                phase4_cases.extend(phase2::build_cases(&id, &p4, &text, &file_hash, want, fork, &pack)?);
            }
        }

        // -- Phase 5 oracle of this entry ------------------------------------------
        if o.phase >= 5 {
            let p5_path = snapshot_path(e, &o.snapshots, &id, 5);
            if e.pointer("/snapshots/5").is_some() || p5_path.is_file() {
                let p5 = read_json(&p5_path)?;
                if p5.get("schema").and_then(Value::as_str) != Some(phase5::PHASE5_SCHEMA) {
                    return Err(format!("{} is not {}", p5_path.display(), phase5::PHASE5_SCHEMA));
                }
                if p5.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(format!("{} is for corpus id {}, not {id}", p5_path.display(), p5["corpus_id"]));
                }
                let p5_precision = p5.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
                precision = Some(precision.map_or(p5_precision, |p: u32| p.min(p5_precision)));
                if let Some(t) = p5.get("capture_time").and_then(Value::as_str) {
                    capture_times.push(json!({ "entry": id, "phase": 5, "capture_time": t }));
                }
                let fork = p5.get("fork_commit").and_then(Value::as_str).unwrap_or_default();
                let want = e.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
                phase5_cases.extend(phase5::build_cases(&id, &p5, &text, &file_hash, want, fork, &pack)?);
            }
        }

        // -- Phase 6 oracle of this entry ------------------------------------------
        if o.phase >= 6 {
            let p6_path = snapshot_path(e, &o.snapshots, &id, 6);
            if e.pointer("/snapshots/6").is_some() || p6_path.is_file() {
                let p6 = read_json(&p6_path)?;
                if p6.get("schema").and_then(Value::as_str) != Some(phase6::PHASE6_SCHEMA) {
                    return Err(format!("{} is not {}", p6_path.display(), phase6::PHASE6_SCHEMA));
                }
                if p6.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
                    return Err(format!("{} is for corpus id {}, not {id}", p6_path.display(), p6["corpus_id"]));
                }
                let p6_precision = p6.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
                precision = Some(precision.map_or(p6_precision, |p: u32| p.min(p6_precision)));
                if let Some(t) = p6.get("capture_time").and_then(Value::as_str) {
                    capture_times.push(json!({ "entry": id, "phase": 6, "capture_time": t }));
                }
                let want = e.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned);
                phase6_units.extend(phase6::corpus_units(&id, &p6, &text, &file_hash, want, &pack)?);
                if rpc_plan.is_none() {
                    rpc_plan = phase6::rpc_plan(&id, &p6, &text, member, &file_hash);
                }
            }
        }

        // -- Phase 1 probe of this entry (entries gating at Phase 0 / 1) ------------
        if o.phase >= 1 && gating <= 1 {
            let p1_path = snapshot_path(e, &o.snapshots, &id, 1);
            let p1 = read_json(&p1_path)?;
            if p1.get("schema").and_then(Value::as_str) != Some(phase1::PHASE1_SCHEMA) {
                return Err(format!("{} is not {}", p1_path.display(), phase1::PHASE1_SCHEMA));
            }
            if p1.get("corpus_id").and_then(Value::as_str) != Some(id.as_str()) {
                return Err(format!("{} is for corpus id {}, not {id}", p1_path.display(), p1["corpus_id"]));
            }
            let p1_precision = p1.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(p1_precision, |p: u32| p.min(p1_precision)));
            if let Some(t) = p1.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": id, "phase": 1, "capture_time": t }));
            }
            let doc = pob2_model::import(&text, Some(&pack), &Default::default()).map_err(|err| Diagnostic::error(err.code.clone(), "CAP-02", id.clone(), err.message.clone()));
            let config_variant = p1.get("config_variant").and_then(Value::as_str).unwrap_or(variant);
            phase1_cases.push(phase1::Case {
                corpus_id: id.clone(),
                variant: config_variant.to_owned(),
                file_hash: file_hash.clone(),
                want_hash: e.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned),
                doc,
                variant_def: json!({ "id": config_variant }),
                probe: p1.get("probe").cloned().unwrap_or(Value::Null),
                info: p1.get("info").cloned().unwrap_or(Value::Null),
                rust_info: load.as_ref().ok().and_then(|_| engine.call("info", json!({})).ok()),
                oracle_fork: p1.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned(),
            });
        }
    }
    if gated == 0 {
        return Err(format!("no corpus entry is gating at phase {}", o.phase));
    }

    // -- Phase 1: adversarial variants, every case end to end, determinism ----------------
    let mut phase1_summary = Value::Null;
    if let Some(calc) = &calc {
        let adv_path = o.adversarial.clone().or_else(|| Some(o.corpus.parent().unwrap_or(Path::new(".")).join(ADVERSARIAL_FILE)).filter(|p| p.is_file()));
        if let Some(path) = &adv_path {
            let adv = read_json(path)?;
            oracle_commit = oracle_commit.or_else(|| adv.get("oracle_commit").and_then(Value::as_str).map(str::to_owned));
            let adv_precision = adv.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(adv_precision, |p: u32| p.min(adv_precision)));
            if let Some(t) = adv.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": "adversarial", "phase": 1, "capture_time": t }));
            }
            let res = |rel: &str| resolve(&o.corpus, rel);
            let mut cases = phase1::adversarial_cases(&adv, &pack, res)?;
            let mut infos: std::collections::BTreeMap<String, Option<Value>> = Default::default();
            for c in &mut cases {
                let info = infos.entry(c.corpus_id.clone()).or_insert_with(|| {
                    let text = phase1::adversarial_text(&adv, &c.corpus_id, res)?;
                    let fmt = adv["builds"][&c.corpus_id].pointer("/input/format").and_then(Value::as_str).unwrap_or("pob_xml");
                    let eng = Engine::new(pack.clone(), eopts.clone());
                    eng.call("load", json!({ load_member(fmt): text, "name": c.corpus_id })).ok()?;
                    eng.call("info", json!({})).ok()
                });
                c.rust_info = info.clone();
            }
            phase1_cases.extend(cases);
        }
        let mut reference_facts = Vec::new();
        for c in &phase1_cases {
            let out = phase1::run_case(calc, &pack, &pack_fork, c);
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            if let Ok(f) = &out.facts {
                lane_hashes.push(OutputHash {
                    entry: Some(c.corpus_id.clone()),
                    variant: Some(c.variant.clone()),
                    query: Some(json!("phase1.facts")),
                    hash: sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()),
                });
            }
            reference_facts.push(out.facts);
        }
        // Determinism of the end-to-end evaluation: 2 serial + N concurrent runs over every case.
        let threads = o.threads.max(2);
        let ha = phase1::facts_hash(&reference_facts);
        let hb = phase1::facts_hash(&phase1::all_facts(calc, &pack, &phase1_cases));
        let hn: BTreeSet<String> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..threads).map(|_| s.spawn(|| phase1::facts_hash(&phase1::all_facts(calc, &pack, &phase1_cases)))).collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| "error: thread panicked".to_owned())).collect()
        });
        let mut det = Vec::new();
        let mut det_codes = Codes::default();
        let rn = if hn.len() == 1 { json!(hn.iter().next().cloned().unwrap_or_default()) } else { json!(hn.into_iter().collect::<Vec<_>>()) };
        for (path, rust) in [("determinism.phase1.serial_run2_sha256".to_owned(), json!(hb)), (format!("determinism.phase1.threads_{threads}_sha256"), rn)] {
            let (mut m, c) = compare_exact(&path, Some(&rust), Some(&json!(ha)), "phase1/all");
            m.kind = Some("hash".into());
            if c.is_some() {
                det_codes.0.insert("parity.nondeterministic".into());
            }
            det.push(m);
        }
        if !det_codes.0.is_empty() {
            lane_ok = false;
        }
        extra_codes.extend(det_codes.0);
        let builds: BTreeSet<&str> = phase1_cases.iter().map(|c| c.corpus_id.as_str()).collect();
        entries.push(ParityEntry::new(
            ParityInput {
                corpus_id: Some("phase1".into()),
                file_hash: None,
                variant: Some("all".into()),
                query: Some(json!({ "id": "phase1.determinism", "command": "determinism", "cases": phase1_cases.len(), "threads": threads })),
            },
            det,
        ));
        phase1_summary = json!({
            "cases": phase1_cases.len(),
            "builds": builds.len(),
            "adversarial": adv_path.map(|p| p.display().to_string()),
            "player_keys": phase1::PLAYER_KEYS.len(),
            "rules_dir": calc.rules_source(),
            "facts_sha256": ha,
        });
    }

    // -- Phase 2: adversarial builds, every (variant, group) end to end, determinism -------
    let mut phase2_summary = Value::Null;
    if let (Some(calc), true) = (&calc, o.phase >= 2) {
        let adv_path = o.adversarial2.clone().or_else(|| Some(o.corpus.parent().unwrap_or(Path::new(".")).join(phase2::ADVERSARIAL2_FILE)).filter(|p| p.is_file()));
        if let Some(path) = &adv_path {
            let adv = read_json(path)?;
            let adv_precision = adv.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(adv_precision, |p: u32| p.min(adv_precision)));
            if let Some(t) = adv.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": "adversarial", "phase": 2, "capture_time": t }));
            }
            phase2_cases.extend(phase2::adversarial_cases(&adv, &pack, |rel: &str| resolve(&o.corpus, rel))?);
        }
        if phase2_cases.is_empty() {
            return Err("no Phase 2 oracle found (corpus snapshots.2 entries or the Phase 2 adversarial file)".to_owned());
        }
        let mut reference = Vec::new();
        for c in &phase2_cases {
            let out = phase2::run_case(calc, &pack, &pack_fork, c);
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            if let Ok(f) = &out.facts {
                lane_hashes.push(OutputHash {
                    entry: Some(c.corpus_id.clone()),
                    variant: Some(c.variant.clone()),
                    query: Some(json!("phase2.facts")),
                    hash: sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()),
                });
            }
            reference.push(out.facts);
        }
        // Determinism: 2 serial + N concurrent runs over every (build, variant, group).
        let threads = o.threads.max(2);
        let ha = phase2::facts_hash(&reference);
        let hb = phase2::facts_hash(&phase2::all_facts(calc, &pack, &phase2_cases));
        let hn: BTreeSet<String> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..threads).map(|_| s.spawn(|| phase2::facts_hash(&phase2::all_facts(calc, &pack, &phase2_cases)))).collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| "error: thread panicked".to_owned())).collect()
        });
        let mut det = Vec::new();
        let mut det_codes = Codes::default();
        let rn = if hn.len() == 1 { json!(hn.iter().next().cloned().unwrap_or_default()) } else { json!(hn.into_iter().collect::<Vec<_>>()) };
        for (path, rust) in [("determinism.phase2.serial_run2_sha256".to_owned(), json!(hb)), (format!("determinism.phase2.threads_{threads}_sha256"), rn)] {
            let (mut m, c) = compare_exact(&path, Some(&rust), Some(&json!(ha)), "phase2/all");
            m.kind = Some("hash".into());
            if c.is_some() {
                det_codes.0.insert("parity.nondeterministic".into());
            }
            det.push(m);
        }
        if !det_codes.0.is_empty() {
            lane_ok = false;
        }
        extra_codes.extend(det_codes.0);
        let evaluations: usize = phase2_cases.iter().map(|c| c.groups.len()).sum();
        let builds: BTreeSet<&str> = phase2_cases.iter().map(|c| c.corpus_id.as_str()).collect();
        let keys: usize = phase2_cases.iter().flat_map(|c| c.evaluations.values()).map(|e| e["offence"].as_object().map_or(0, Map::len)).sum();
        entries.push(ParityEntry::new(
            ParityInput {
                corpus_id: Some("phase2".into()),
                file_hash: None,
                variant: Some("all".into()),
                query: Some(json!({ "id": "phase2.determinism", "command": "determinism", "cases": phase2_cases.len(), "evaluations": evaluations, "threads": threads })),
            },
            det,
        ));
        phase2_summary = json!({
            "cases": phase2_cases.len(),
            "evaluations": evaluations,
            "builds": builds.len(),
            "offence_values": keys,
            "adversarial": adv_path.map(|p| p.display().to_string()),
            "tolerance": "float rel 1e-9 (equal = exact); main skill exact",
            "facts_sha256": ha,
        });
    }

    // -- Phase 3: adversarial builds, every (variant, group) end to end, determinism -------
    let mut phase3_summary = Value::Null;
    if let (Some(calc), true) = (&calc, o.phase >= 3) {
        let adv_path = o.adversarial3.clone().or_else(|| Some(o.corpus.parent().unwrap_or(Path::new(".")).join(phase3::ADVERSARIAL3_FILE)).filter(|p| p.is_file()));
        if let Some(path) = &adv_path {
            let adv = read_json(path)?;
            let adv_precision = adv.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(adv_precision, |p: u32| p.min(adv_precision)));
            if let Some(t) = adv.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": "adversarial", "phase": 3, "capture_time": t }));
            }
            phase3_cases.extend(phase3::adversarial_cases(&adv, &pack, |rel: &str| resolve(&o.corpus, rel))?);
        }
        if phase3_cases.is_empty() {
            return Err("no Phase 3 oracle found (corpus <id>.phase3.oracle.json snapshots or the Phase 3 adversarial file)".to_owned());
        }
        let mut reference = Vec::new();
        for c in &phase3_cases {
            let out = phase3::run_case(calc, &pack, &pack_fork, c);
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            if let Ok(f) = &out.facts {
                lane_hashes.push(OutputHash {
                    entry: Some(c.corpus_id.clone()),
                    variant: Some(c.variant.clone()),
                    query: Some(json!("phase3.facts")),
                    hash: sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()),
                });
            }
            reference.push(out.facts);
        }
        // Determinism: 2 serial + N concurrent runs over every (build, variant, group).
        let threads = o.threads.max(2);
        let ha = phase3::facts_hash(&reference);
        let evaluations: usize = phase3_cases.iter().map(|c| c.groups.len()).sum();
        let (det, nondeterministic) = determinism_entry("phase3", &ha, threads, phase3_cases.len(), evaluations, || phase3::facts_hash(&phase3::all_facts(calc, &pack, &phase3_cases)));
        if nondeterministic {
            lane_ok = false;
            extra_codes.insert("parity.nondeterministic".into());
        }
        entries.push(det);
        let builds: BTreeSet<&str> = phase3_cases.iter().map(|c| c.corpus_id.as_str()).collect();
        phase3_summary = json!({
            "cases": phase3_cases.len(),
            "evaluations": evaluations,
            "builds": builds.len(),
            "oracle_values": phase3::oracle_values(&phase3_cases),
            "adversarial": adv_path.map(|p| p.display().to_string()),
            "tolerance": "float rel 1e-9 (equal = exact); main skill, absent keys and uncounted reserving groups exact",
            "facts_sha256": ha,
        });
    }

    // -- Phase 4: adversarial builds and the template sweep end to end, determinism ----------
    let mut phase4_summary = Value::Null;
    if let (Some(calc), true) = (&calc, o.phase >= 4) {
        let beside = |rel: &str| Some(o.corpus.parent().unwrap_or(Path::new(".")).join(rel)).filter(|p| p.is_file());
        let mut read_phase4 = |path: &Path, entry: &str| -> Result<Value, String> {
            let v = read_json(path)?;
            let p = v.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(p, |q: u32| q.min(p)));
            if let Some(t) = v.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": entry, "phase": 4, "capture_time": t }));
            }
            Ok(v)
        };
        let adv_path = o.adversarial4.clone().or_else(|| beside(phase4::ADVERSARIAL4_FILE));
        if let Some(path) = &adv_path {
            let adv = read_phase4(path, "adversarial")?;
            phase4_cases.extend(phase4::adversarial_cases(&adv, &pack, |rel: &str| resolve(&o.corpus, rel))?);
        }
        let tpl_path = o.templates4.clone().or_else(|| beside(phase4::TEMPLATES4_FILE));
        let sweep = match &tpl_path {
            Some(path) => Some(phase4::sweep_from(&read_phase4(path, "templates")?, &pack, |rel: &str| resolve(&o.corpus, rel))?),
            None => None,
        };
        if phase4_cases.is_empty() && sweep.is_none() {
            return Err("no Phase 4 oracle found (corpus <id>.phase4.oracle.json snapshots, the Phase 4 adversarial file or the template-sweep file)".to_owned());
        }
        let first_entry = entries.len();
        let mut reference = Vec::new();
        for c in &phase4_cases {
            let out = phase4::run_case(calc, &pack, &pack_fork, c);
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            if let Ok(f) = &out.facts {
                lane_hashes.push(OutputHash {
                    entry: Some(c.corpus_id.clone()),
                    variant: Some(c.variant.clone()),
                    query: Some(json!("phase4.facts")),
                    hash: sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()),
                });
            }
            reference.push(out.facts);
        }
        let mut sweep_facts = Vec::new();
        if let Some(s) = &sweep {
            let out = phase4::run_sweep(calc, &pack, &pack_fork, s, o.threads.max(2));
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            for (t, f) in s.sections.iter().flat_map(|sec| &sec.templates).zip(&out.facts) {
                if let Ok(f) = f {
                    lane_hashes.push(OutputHash {
                        entry: Some(s.host_id.clone()),
                        variant: Some("templates".into()),
                        query: Some(json!({ "id": "phase4.templates.facts", "section": t.section, "template": t.id })),
                        hash: sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()),
                    });
                }
            }
            sweep_facts = out.facts;
        }
        let comparisons = phase4::comparisons(&entries[first_entry..]);
        // Determinism: 2 serial + N concurrent runs over every (build, variant, group) and every
        // swept (template, level).
        let threads = o.threads.max(2);
        let ha = phase4::facts_hash(&reference, &sweep_facts);
        let case_evaluations: usize = phase4_cases.iter().map(|c| c.groups.len()).sum();
        let evaluations = case_evaluations + sweep.as_ref().map_or(0, phase4::Sweep::evaluations);
        let det_cases = phase4_cases.len() + sweep.as_ref().map_or(0, phase4::Sweep::templates);
        let (det, nondeterministic) =
            determinism_entry_with("phase4", &ha, threads, det_cases, evaluations, |workers| phase4::all_facts_hash(calc, &pack, &phase4_cases, sweep.as_ref(), workers));
        if nondeterministic {
            lane_ok = false;
            extra_codes.insert("parity.nondeterministic".into());
        }
        entries.push(det);
        let builds: BTreeSet<&str> = phase4_cases.iter().map(|c| c.corpus_id.as_str()).collect();
        let sections: Map<String, Value> =
            sweep.as_ref().map(phase4::sweep_counts).unwrap_or_default().into_iter().map(|(k, (t, e))| (k, json!({ "templates": t, "evaluations": e }))).collect();
        phase4_summary = json!({
            "cases": phase4_cases.len(),
            "evaluations": case_evaluations,
            "builds": builds.len(),
            "build_ids": builds,
            "oracle_values": phase4::oracle_values(&phase4_cases),
            "adversarial": adv_path.map(|p| p.display().to_string()),
            "templates": sweep.as_ref().map(|s| json!({
                "file": tpl_path.as_ref().map(|p| p.display().to_string()),
                "host": s.host_id,
                "templates": s.templates(),
                "evaluations": s.evaluations(),
                "sections": sections,
            })),
            "comparisons": comparisons,
            "determinism_evaluations": evaluations,
            "tolerance": "float rel 1e-9 (equal = exact); actor ids / kinds / skill lists, base-row keys, absent keys and error diagnostics exact",
            "facts_sha256": ha,
        });
    }

    // -- Phase 5: Full DPS, EHP / maximum hit and breakdowns end to end, determinism --------
    let mut phase5_summary = Value::Null;
    if let (Some(calc), true) = (&calc, o.phase >= 5) {
        let t5 = Instant::now();
        let adv_path = o.adversarial5.clone().or_else(|| Some(o.corpus.parent().unwrap_or(Path::new(".")).join(phase5::ADVERSARIAL5_FILE)).filter(|p| p.is_file()));
        if let Some(path) = &adv_path {
            let adv = read_json(path)?;
            let adv_precision = adv.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(adv_precision, |p: u32| p.min(adv_precision)));
            if let Some(t) = adv.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": "adversarial", "phase": 5, "capture_time": t }));
            }
            phase5_cases.extend(phase5::adversarial_cases(&adv, &pack, |rel: &str| resolve(&o.corpus, rel))?);
        }
        if phase5_cases.is_empty() {
            return Err("no Phase 5 oracle found (corpus <id>.phase5.oracle.json snapshots or the Phase 5 adversarial file)".to_owned());
        }
        let first_entry = entries.len();
        let mut reference = Vec::new();
        for c in &phase5_cases {
            let out = phase5::run_case(calc, &pack, &pack_fork, c);
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            if let Ok(f) = &out.facts {
                lane_hashes.push(OutputHash {
                    entry: Some(c.corpus_id.clone()),
                    variant: Some(c.variant.clone()),
                    query: Some(json!("phase5.facts")),
                    hash: sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()),
                });
            }
            reference.push(out.facts);
        }
        let compare_ms = t5.elapsed().as_secs_f64() * 1000.0;
        let comparisons = phase5::comparisons(&entries[first_entry..]);
        let threads = o.threads.max(2);
        let td = Instant::now();
        let (det, nondeterministic) = phase5::determinism(calc, &pack, &phase5_cases, &reference, threads);
        if nondeterministic {
            lane_ok = false;
            extra_codes.insert("parity.nondeterministic".into());
        }
        entries.push(det);
        let builds: BTreeSet<&str> = phase5_cases.iter().map(|c| c.corpus_id.as_str()).collect();
        let (defence, fulldps, breakdowns) = phase5::surface_counts(&phase5_cases);
        phase5_summary = json!({
            "cases": phase5_cases.len(),
            "builds": builds.len(),
            "build_ids": builds,
            "evaluations": { "defence": defence, "fulldps": fulldps, "breakdowns": breakdowns, "total": phase5_cases.iter().map(phase5::Case::evaluations).sum::<usize>() },
            "comparisons": comparisons,
            "adversarial": adv_path.map(|p| p.display().to_string()),
            "tolerance": "Full DPS float rel 1e-9 (equal = exact); defence / EHP / maximum hit iterative rel 1e-6 (non-finite = oracle absent); breakdown values and buckets float rel 1e-9, rows / source counts / best sources / row keys exact",
            "facts_sha256": phase5::facts_hash(&reference),
            "fulldps_sha256": phase5::fulldps_hash(&reference),
            "timing_ms": { "compare": compare_ms, "determinism": td.elapsed().as_secs_f64() * 1000.0 },
        });
    }

    // -- Phase 6: overlays, sweeps, Power Report, upgrades, RPC surface, determinism --------
    let mut phase6_summary = Value::Null;
    if let (Some(calc), true) = (&calc, o.phase >= 6) {
        let t6 = Instant::now();
        let adv_path = o.adversarial6.clone().or_else(|| Some(o.corpus.parent().unwrap_or(Path::new(".")).join(phase6::ADVERSARIAL6_FILE)).filter(|p| p.is_file()));
        if let Some(path) = &adv_path {
            let adv = read_json(path)?;
            let adv_precision = adv.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
            precision = Some(precision.map_or(adv_precision, |p| p.min(adv_precision)));
            if let Some(t) = adv.get("capture_time").and_then(Value::as_str) {
                capture_times.push(json!({ "entry": "adversarial", "phase": 6, "capture_time": t }));
            }
            phase6_units.extend(phase6::adversarial_units(&adv, &pack, |rel: &str| resolve(&o.corpus, rel))?);
        }
        if phase6_units.is_empty() {
            return Err("no Phase 6 oracle found (corpus <id>.phase6.oracle.json snapshots or the Phase 6 adversarial file)".to_owned());
        }
        let first_entry = entries.len();
        let reference = phase6::all_facts(calc, &pack, &phase6_units, phase6::SWEEP_THREADS, &|_, _| true);
        for (u, f) in phase6_units.iter().zip(&reference) {
            let out = phase6::compare_unit(u, &pack_fork, f);
            extra_codes.extend(out.codes);
            entries.extend(out.entries);
            lane_hashes.push(OutputHash { entry: Some(u.corpus_id.clone()), variant: Some(u.unit.clone()), query: Some(json!("phase6.facts")), hash: phase6::facts_hash(f) });
        }
        let rpc_ref = rpc_plan.as_ref().map(|p| phase6::rpc_facts(&pack, &eopts, p));
        if let (Some(p), Some(f)) = (&rpc_plan, &rpc_ref) {
            let (e, c) = phase6::compare_rpc(p, f);
            extra_codes.extend(c);
            entries.push(e);
            lane_hashes.push(OutputHash { entry: Some(p.corpus_id.clone()), variant: Some("rpc".into()), query: Some(json!("phase6.rpc")), hash: phase6::facts_hash(f) });
        }
        let compare_ms = t6.elapsed().as_secs_f64() * 1000.0;
        let comparisons = phase6::comparisons(&entries[first_entry..]);
        let threads = o.threads.max(2);
        let td = Instant::now();
        let (det, nondeterministic) = phase6::determinism(calc, &pack, &eopts, &phase6_units, &reference, rpc_plan.as_ref().zip(rpc_ref.as_ref()), threads);
        if nondeterministic {
            lane_ok = false;
            extra_codes.insert("parity.nondeterministic".into());
        }
        entries.push(det);
        let builds: BTreeSet<&str> = phase6_units.iter().map(|u| u.corpus_id.as_str()).collect();
        let units: Vec<String> = phase6_units.iter().map(phase6::Unit::build).collect();
        phase6_summary = json!({
            "units": phase6_units.len(),
            "unit_ids": units,
            "builds": builds.len(),
            "build_ids": builds,
            "ops": phase6::op_counts(&phase6_units),
            "comparisons": comparisons,
            "rpc": rpc_plan.as_ref().map(|p| json!({ "build": p.corpus_id, "node": p.node, "methods": ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search"] })),
            "adversarial": adv_path.map(|p| p.display().to_string()),
            "sweep_threads": phase6::SWEEP_THREADS,
            "tolerance": "sweep / what-if / upgrade values float rel 1e-9 (EHP and maximum-hit selectors iterative rel 1e-6); counts, ids, cache keys, modKey text, ranked order (value ties allowed), split reports, request error codes / messages exact; equal-length shortest-path tie-breaks re-scored on both sides",
            "facts_sha256": phase6::facts_hash(&json!(reference)),
            "bounded_facts_sha256": phase6::facts_hash(&json!({ "units": phase6::subset(&phase6_units, &reference, phase6::bounded), "rpc": rpc_ref })),
            "timing_ms": { "compare": compare_ms, "determinism": td.elapsed().as_secs_f64() * 1000.0 },
        });
    }

    let header = ParityHeader {
        schema: PARITY_SCHEMA.to_owned(),
        harness_version: Some(HARNESS_VERSION.to_owned()),
        git_sha: git_sha(o.corpus.parent().unwrap_or(Path::new("."))),
        pack_hash: Some(pack.pack_hash().to_owned()),
        pack_fork_commit: Some(pack_fork.clone()),
        oracle_commit,
        precision,
        mode: Some(ParityMode::Snapshot),
        phase: Some(PhaseTag::Number(o.phase)),
        lanes: Some(vec![target.clone()]),
    };
    let mut report = ParityReport::new(header, entries);
    report.platforms = Some(vec![PlatformRun {
        target,
        runner_kind: Some("native".into()),
        verdict: Some(if lane_ok { "green" } else { "red" }.into()),
        hashes: Some(PlatformHashes::List(lane_hashes)),
        first_mismatch: None,
    }]);
    divergences::apply(&mut report, &divergences::load_for_corpus(&o.corpus));
    let mut coverage = std::collections::BTreeMap::new();
    coverage.insert("import_errors".to_owned(), json!(import_errors));
    for (key, sev) in [("import_warnings", "warning"), ("import_infos", "info")] {
        let list: Vec<Value> = warnings.iter().filter(|((s, _), _)| s == sev).map(|((_, c), n)| json!({ "code": c, "count": n })).collect();
        coverage.insert(key.to_owned(), json!(list));
    }
    coverage.insert("skipped_queries".to_owned(), json!(skipped));
    if o.phase >= 1 {
        coverage.insert("phase1".to_owned(), phase1_summary);
    }
    if o.phase >= 2 {
        coverage.insert("phase2".to_owned(), phase2_summary);
    }
    if o.phase >= 3 {
        coverage.insert("phase3".to_owned(), phase3_summary);
    }
    if o.phase >= 4 {
        coverage.insert("phase4".to_owned(), phase4_summary);
    }
    if o.phase >= 5 {
        coverage.insert("phase5".to_owned(), phase5_summary);
    }
    if o.phase >= 6 {
        coverage.insert("phase6".to_owned(), phase6_summary);
    }
    coverage.insert("pack".to_owned(), json!({ "pack_hash": pack.pack_hash(), "fork_commit": pack_fork, "game_version": pack.header().game_version,
        "tree_versions": pack.header().tree_versions }));
    report.coverage = Some(coverage);
    report.timing = Some(json!({ "run_ms": t0.elapsed().as_secs_f64() * 1000.0, "snapshots": capture_times }));

    let mut detail = report.compute_verdict();
    detail.failing_codes.extend(extra_codes.into_iter().filter(|_| detail.status == VerdictStatus::Red));
    detail.failing_codes.sort();
    detail.failing_codes.dedup();
    report.verdict = ParityVerdict::Detail(detail);

    let mut json = report.to_value();
    let validation = validate_parity_report(&json);
    if validation.is_err() {
        if let ParityVerdict::Detail(d) = &mut report.verdict {
            d.status = VerdictStatus::Red;
            d.failing_codes.push("parity.report_invalid".into());
            d.failing_codes.sort();
            d.failing_codes.dedup();
        }
        json = report.to_value();
    }
    Ok(RunOutput { report, json, validation })
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-12#7.1, README#5.5, CAP-12#16.2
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

    // @spec CAP-12#7.1, CAP-12#6.3.1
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

    // @spec CAP-12#7.1, CAP-12#6.3.1
    #[test]
    fn groups_match_by_index_not_position() {
        let g = |i: u64, label: &str| json!({ "index": i, "label": label, "gems": ["A"] });
        let (m, c) = compare_groups(&json!([g(2, "b"), g(1, "a")]), &json!([g(1, "a"), g(2, "b")]), "b");
        assert!(c.is_empty(), "{m:#?}");
        let (_, c) = compare_groups(&json!([g(1, "a")]), &json!([g(1, "a"), g(2, "b")]), "b");
        assert!(c.contains("parity.missing_key"));
        assert!(c.contains("parity.value_mismatch"), "count differs");
    }

    // @spec CAP-12#7.2
    #[test]
    fn strip_timing_removes_only_timing_keys() {
        let v = strip_timing(&json!({ "load_ms": 1, "ms": 2, "wall_ms": 3, "class": "Witch" }));
        assert_eq!(v, json!({ "class": "Witch" }));
        let v = strip_timing(&json!({ "build": { "load_ms": 3.6, "level": 97 }, "rows": [{ "ms": 1, "id": 2 }], "player": { "Life": 1747 } }));
        assert_eq!(v, json!({ "build": { "level": 97 }, "rows": [{ "id": 2 }], "player": { "Life": 1747 } }));
    }
}
