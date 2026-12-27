//! Running the gate: every corpus entry, then every phase up to the requested one, into one report.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Instant;

use pob2_cli::calc::CalcData;
use pob2_data::Diagnostic;

use super::*;

/// The saved state of a corpus build (corpus entries have no other variant).
const SAVED: &str = "saved";

/// Run the gate. `Err` is a harness setup failure (missing files, malformed corpus): exit 2.
pub fn run(o: &Options) -> Result<RunOutput, String> {
    let t0 = Instant::now();
    let corpus = read_json(&o.corpus)?;
    if text_at(&corpus, "schema") != Some(CORPUS_SCHEMA) {
        return Err(format!("{} is not {CORPUS_SCHEMA}", o.corpus.display()));
    }
    let mut gate = Gate::open(o, &corpus)?;
    let mut gated = 0usize;
    for entry in corpus.get("entries").and_then(Value::as_array).into_iter().flatten() {
        let gating = entry.get("gating_phase").and_then(Value::as_u64).unwrap_or(u64::MAX);
        if gating <= u64::from(o.phase) {
            gated += 1;
            gate.corpus_entry(entry, gating)?;
        }
    }
    if gated == 0 {
        return Err(format!("no corpus entry is gating at phase {}", o.phase));
    }
    let phases = [Gate::phase1, Gate::phase2, Gate::phase3, Gate::phase4, Gate::phase5, Gate::phase6];
    for (n, phase) in (1..=o.phase).zip(phases) {
        let summary = phase(&mut gate)?;
        gate.coverage.insert(format!("phase{n}"), summary);
    }
    Ok(gate.finish(t0))
}

/// The engine data of one run: everything the engine models, and only what PoB models. Phases 1-3
/// compare what the parser reads, and Full DPS totals, sweeps and rankings add up everything the
/// engine models, so those run without the parts PoB does not have.
struct Calc {
    full: Arc<CalcData>,
    pob: Arc<CalcData>,
}

/// The evaluations the per-phase gates compare.
#[derive(Default)]
struct Cases {
    phase1: Vec<phase1::Case>,
    phase2: Vec<phase2::Case>,
    phase3: Vec<phase2::Case>,
    phase4: Vec<phase2::Case>,
    phase5: Vec<phase5::Case>,
    phase6: Vec<phase6::Unit>,
    /// The first Phase 6 build whose queries also run through the RPC dispatcher.
    rpc: Option<phase6::RpcPlan>,
}

/// One gate run: its inputs, and the report as it fills up.
struct Gate<'a> {
    o: &'a Options,
    pack: Arc<Pack>,
    pack_fork: String,
    corpus_fork: String,
    eopts: EngineOptions,
    /// `None` at Phase 0, which calculates nothing.
    calc: Option<Calc>,
    cases: Cases,

    entries: Vec<ParityEntry>,
    /// Failure codes besides the ones the metrics carry.
    codes: BTreeSet<String>,
    lane_hashes: Vec<OutputHash>,
    /// No determinism check of this platform failed.
    lane_ok: bool,
    oracle_commit: Option<String>,
    /// Lowest number precision of the oracle files read.
    precision: Option<u32>,
    capture_times: Vec<Value>,
    skipped: Vec<Value>,
    import_errors: usize,
    /// Import warnings and infos by `(severity, code)`.
    import_notes: BTreeMap<(String, String), usize>,
    coverage: BTreeMap<String, Value>,
}

/// One corpus entry with its input read.
struct Entry<'e> {
    spec: &'e Value,
    gating: u64,
    id: String,
    /// `<id>/saved`.
    build: String,
    text: String,
    file_hash: String,
    /// Hash the corpus records for the input.
    want_hash: Option<String>,
    /// `load` argument that takes `text`.
    member: &'static str,
}

impl Entry<'_> {
    fn input(&self, query: Value) -> ParityInput {
        ParityInput { corpus_id: Some(self.id.clone()), file_hash: Some(self.file_hash.clone()), variant: Some(SAVED.to_owned()), query: Some(query) }
    }

    /// Phase of the snapshot with the header and the structural queries. Entries gating at Phase 0
    /// or 1 have the Phase 0 one; an entry gating at Phase 2 (3, 4) has only that phase's own, which
    /// has no structural queries.
    fn base_phase(&self) -> u32 {
        match self.gating {
            0 | 1 => 0,
            2 => 2,
            3 => 3,
            _ => 4,
        }
    }
}

/// Schema of a corpus snapshot of `phase`.
fn snapshot_schema(phase: u32) -> &'static str {
    match phase {
        0 => SNAPSHOT_SCHEMA,
        1 => phase1::PHASE1_SCHEMA,
        2 => phase2::PHASE2_SCHEMA,
        3 => phase3::PHASE3_SCHEMA,
        4 => phase4::PHASE4_SCHEMA,
        5 => phase5::PHASE5_SCHEMA,
        _ => phase6::PHASE6_SCHEMA,
    }
}

fn text_at<'v>(v: &'v Value, key: &str) -> Option<&'v str> {
    v.get(key).and_then(Value::as_str)
}

/// A distinct-build count over `ids`.
fn builds<'c>(ids: impl Iterator<Item = &'c String>) -> BTreeSet<&'c str> {
    ids.map(String::as_str).collect()
}

fn shown(path: &Option<PathBuf>) -> Option<String> {
    path.as_ref().map(|p| p.display().to_string())
}

impl<'a> Gate<'a> {
    fn open(o: &'a Options, corpus: &Value) -> Result<Self, String> {
        let pack = Arc::new(Pack::open(&o.pack).map_err(|e| format!("cannot open pack {}: {}: {}", o.pack.display(), e.code, e.message))?);
        pack.verify().map_err(|e| format!("pack {} failed verification: {}: {}", o.pack.display(), e.code, e.message))?;
        if o.phase > MAX_PHASE {
            return Err(format!("the Phase {} gate is not implemented (phases 0..={MAX_PHASE})", o.phase));
        }
        let load = || CalcData::load(&pack).map_err(|e| e.message);
        let calc = if o.phase == 0 { None } else { Some(Calc { full: Arc::new(load()?), pob: Arc::new(load()?.into_pob_model()) }) };
        Ok(Gate {
            o,
            pack_fork: pack.header().fork_commit.clone(),
            corpus_fork: corpus.pointer("/fork/commit").and_then(Value::as_str).unwrap_or_default().to_owned(),
            pack,
            eopts: engine_options(&o.pack),
            calc,
            cases: Cases::default(),
            entries: Vec::new(),
            codes: BTreeSet::new(),
            lane_hashes: Vec::new(),
            lane_ok: true,
            oracle_commit: None,
            precision: None,
            capture_times: Vec::new(),
            skipped: Vec::new(),
            import_errors: 0,
            import_notes: BTreeMap::new(),
            coverage: BTreeMap::new(),
        })
    }

    fn threads(&self) -> usize {
        self.o.threads.max(2)
    }

    /// Engine data of a calculating phase, and the pack.
    fn calc(&self) -> (Arc<CalcData>, Arc<CalcData>, Arc<Pack>) {
        let calc = self.calc.as_ref().expect("phases 1 and up load the engine data");
        (Arc::clone(&calc.full), Arc::clone(&calc.pob), Arc::clone(&self.pack))
    }

    // -- Oracle files -----------------------------------------------------------------------

    /// Note the header of an oracle file; `phase` is `None` for a base snapshot.
    fn note_oracle(&mut self, oracle: &Value, entry: &str, phase: Option<u32>) {
        let p = oracle.get("precision").and_then(Value::as_u64).unwrap_or(14) as u32;
        self.precision = Some(self.precision.map_or(p, |q| q.min(p)));
        if let Some(t) = text_at(oracle, "capture_time") {
            let mut row = json!({ "entry": entry, "capture_time": t });
            if let Some(n) = phase {
                row["phase"] = json!(n);
            }
            self.capture_times.push(row);
        }
    }

    fn note_oracle_commit(&mut self, oracle: &Value) {
        if self.oracle_commit.is_none() {
            self.oracle_commit = text_at(oracle, "oracle_commit").map(str::to_owned);
        }
    }

    /// The snapshot of corpus entry `e` for `phase`.
    fn snapshot(&self, e: &Entry<'_>, phase: u32) -> Result<Value, String> {
        let path = snapshot_path(e.spec, &self.o.snapshots, &e.id, phase);
        let snap = read_json(&path)?;
        let schema = snapshot_schema(phase);
        if text_at(&snap, "schema") != Some(schema) {
            return Err(format!("{} is not {schema}", path.display()));
        }
        if text_at(&snap, "corpus_id") != Some(e.id.as_str()) {
            return Err(format!("{} is for corpus id {}, not {}", path.display(), snap["corpus_id"], e.id));
        }
        Ok(snap)
    }

    /// [`Self::snapshot`] when the run gates `phase` and the entry has one. `base` is the entry's
    /// base snapshot, already noted.
    fn phase_snapshot<'v>(&mut self, e: &Entry<'_>, phase: u32, base: &'v Value) -> Result<Option<Cow<'v, Value>>, String> {
        let listed = e.spec.pointer(&format!("/snapshots/{phase}")).is_some();
        if self.o.phase < phase || !(listed || snapshot_path(e.spec, &self.o.snapshots, &e.id, phase).is_file()) {
            return Ok(None);
        }
        if phase == e.base_phase() {
            return Ok(Some(Cow::Borrowed(base)));
        }
        let snap = self.snapshot(e, phase)?;
        self.note_oracle(&snap, &e.id, Some(phase));
        Ok(Some(Cow::Owned(snap)))
    }

    /// An oracle file besides the corpus: `given`, else `default` beside the corpus when present.
    fn side_file(&mut self, given: &Option<PathBuf>, default: &str, entry: &str, phase: u32) -> Result<Option<(PathBuf, Value)>, String> {
        let beside = || Some(self.o.corpus.parent().unwrap_or(Path::new(".")).join(default)).filter(|p| p.is_file());
        let Some(path) = given.clone().or_else(beside) else { return Ok(None) };
        let file = read_json(&path)?;
        self.note_oracle(&file, entry, Some(phase));
        Ok(Some((path, file)))
    }

    /// The adversarial cases of `phase` and the file they came from.
    fn adversarial<C>(&mut self, given: &Option<PathBuf>, default: &str, phase: u32, cases: impl FnOnce(&Value, &Pack, &dyn Fn(&str) -> Option<PathBuf>) -> Result<Vec<C>, String>) -> Result<(Option<PathBuf>, Vec<C>), String> {
        let Some((path, file)) = self.side_file(given, default, "adversarial", phase)? else { return Ok((None, Vec::new())) };
        let corpus = &self.o.corpus;
        let cases = cases(&file, &self.pack, &|rel| resolve(corpus, rel))?;
        Ok((Some(path), cases))
    }

    // -- Report -----------------------------------------------------------------------------

    fn hash_output(&mut self, entry: &str, variant: &str, query: Value, hash: String) {
        self.lane_hashes.push(OutputHash { entry: Some(entry.to_owned()), variant: Some(variant.to_owned()), query: Some(query), hash });
    }

    /// Hash the canonical facts of one evaluation, unless it failed.
    fn hash_facts(&mut self, entry: &str, variant: &str, query: Value, facts: &Result<Value, ErrorObject>) {
        if let Ok(f) = facts {
            self.hash_output(entry, variant, query, sha256_hex(serde_json::to_string(f).unwrap_or_default().as_bytes()));
        }
    }

    fn nondeterministic(&mut self) {
        self.lane_ok = false;
        self.codes.insert("parity.nondeterministic".into());
    }

    fn determinism(&mut self, (entry, nondeterministic): (ParityEntry, bool)) {
        if nondeterministic {
            self.nondeterministic();
        }
        self.entries.push(entry);
    }

    /// Record a compared case under `phase`; returns its facts.
    fn case(&mut self, phase: u32, id: &str, variant: &str, entries: Vec<ParityEntry>, codes: BTreeSet<String>, facts: Result<Value, ErrorObject>) -> Result<Value, ErrorObject> {
        self.codes.extend(codes);
        self.entries.extend(entries);
        self.hash_facts(id, variant, json!(format!("phase{phase}.facts")), &facts);
        facts
    }

    // -- Corpus entries ---------------------------------------------------------------------

    /// Phase 0 checks of one corpus entry, and its cases for the later phases.
    fn corpus_entry(&mut self, spec: &Value, gating: u64) -> Result<(), String> {
        let id = text_at(spec, "id").ok_or("corpus entry without id")?.to_owned();
        let rel = spec.pointer("/input/path").and_then(Value::as_str).ok_or_else(|| format!("{id}: no input.path"))?;
        let input = resolve(&self.o.corpus, rel).ok_or_else(|| format!("{id}: input {rel} not found"))?;
        let bytes = std::fs::read(&input).map_err(|e| format!("{}: {e}", input.display()))?;
        let format = spec.get("format").or_else(|| spec.pointer("/input/format")).and_then(Value::as_str).unwrap_or("ggg_json");
        let e = Entry {
            spec,
            gating,
            build: format!("{id}/{SAVED}"),
            id,
            file_hash: sha256_hex(&bytes),
            text: String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", input.display()))?,
            want_hash: spec.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned),
            member: load_member(format),
        };
        let snap = self.snapshot(&e, e.base_phase())?;
        self.note_oracle_commit(&snap);
        self.note_oracle(&snap, &e.id, None);
        let oracle_errors: Vec<Diagnostic> = snap
            .pointer("/oracle_diagnostics/errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|x| {
                serde_json::from_value::<Diagnostic>(x.clone())
                    .unwrap_or_else(|_| Diagnostic::error("parity.oracle_error", "CAP-12", e.id.clone(), x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())))
            })
            .collect();

        // The reference run is also the parity system under test.
        let reference = self.canonical(&e);
        let engine = Engine::new(self.pack.clone(), self.eopts.clone());
        let load = engine.call("load", json!({ e.member: e.text, "name": e.id }));

        self.structural_queries(&e, &snap, &engine, &load, &oracle_errors);
        self.entry_coverage(&e, &snap, &engine, &load, oracle_errors);
        self.entry_determinism(&e, reference);
        self.collect_cases(&e, &snap)?;
        if self.o.phase >= 1 && gating <= 1 {
            let rust_info = load.ok().and_then(|_| engine.call("info", json!({})).ok());
            self.collect_phase1_case(&e, rust_info)?;
        }
        Ok(())
    }

    /// Canonical outputs of one fresh-engine run over `e`.
    fn canonical(&self, e: &Entry<'_>) -> Result<Vec<(String, String)>, ErrorObject> {
        let phase1: &[&str] = if self.o.phase >= 1 { &DETERMINISM_QUERIES_PHASE1 } else { &[] };
        let queries: Vec<&str> = DETERMINISM_QUERIES.iter().chain(phase1).copied().collect();
        canonical_run(&self.pack, &self.eopts, e.member, &e.text, &e.id, &queries)
    }

    /// Compare the entry's structural queries (`info`, `groups`) with its Phase 0 snapshot.
    fn structural_queries(&mut self, e: &Entry<'_>, snap: &Value, engine: &Engine, load: &Result<Value, ErrorObject>, oracle_errors: &[Diagnostic]) {
        let queries = e.spec.pointer(&format!("/queries/{}", self.o.phase)).or_else(|| e.spec.pointer("/queries/0")).and_then(Value::as_array);
        for q in queries.into_iter().flatten() {
            let qid = text_at(q, "id").unwrap_or_default().to_owned();
            let cmd = text_at(q, "command").unwrap_or_default();
            if !PHASE0_QUERIES.contains(&cmd) {
                self.skipped.push(json!({ "entry": e.id, "query": qid, "command": cmd, "reason": skip_reason(self.o.phase, cmd) }));
                continue;
            }
            let oracle = snap.get("queries").and_then(Value::as_array).and_then(|a| a.iter().find(|q| text_at(q, "id") == Some(&qid))).and_then(|q| q.get("outputs"));
            let input = e.input(query_value(q));
            let Some(oracle) = oracle else {
                let missing = ParityMetric { kind: None, verdict: MetricVerdict::OracleError, ..compare_exact(&qid, None, None, &e.build).0 };
                let mut entry = ParityEntry::new(input, vec![missing]);
                entry.oracle_diagnostics = vec![Diagnostic::error("parity.oracle_error", "CAP-12", e.id.clone(), format!("snapshot has no query {qid}"))];
                self.entries.push(entry);
                continue;
            };
            let rust = load.as_ref().map_err(Clone::clone).and_then(|_| engine.call(cmd, json!({})));
            let (metrics, codes) = match (&rust, cmd) {
                (Ok(r), "info") => compare_info(r, oracle, &e.build),
                (Ok(r), _) => compare_groups(r.get("groups").unwrap_or(&Value::Null), oracle, &e.build),
                (Err(err), _) => {
                    let (m, c) = compare_exact(&format!("{qid}.result"), Some(&json!({ "error": err })), Some(oracle), &e.build);
                    (vec![m], c.into_iter().map(str::to_owned).collect())
                }
            };
            self.codes.extend(codes);
            let mut entry = ParityEntry::new(input, metrics);
            entry.rust_diagnostics = rust.ok().and_then(|r| serde_json::from_value(r.get("diagnostics").cloned()?).ok()).unwrap_or_default();
            entry.oracle_diagnostics = oracle_errors.to_vec();
            self.entries.push(entry);
        }
    }

    /// Coverage gate (CAP-12 §9, CAP-01): import errors, unresolved tree nodes, and that corpus,
    /// oracle and pack are of one commit.
    fn entry_coverage(&mut self, e: &Entry<'_>, snap: &Value, engine: &Engine, load: &Result<Value, ErrorObject>, oracle_errors: Vec<Diagnostic>) {
        let (rust_diags, load_errors): (Vec<Diagnostic>, usize) = match load {
            Ok(v) => {
                let d: Vec<Diagnostic> = serde_json::from_value(v.get("diagnostics").cloned().unwrap_or(json!([]))).unwrap_or_default();
                let n = d.iter().filter(|d| d.is_error() && d.code.starts_with("import.")).count();
                (d, n)
            }
            Err(err) => {
                let d = err.diagnostics();
                let n = d.len().max(1);
                (d, n)
            }
        };
        self.import_errors += load_errors;
        for d in rust_diags.iter().filter(|d| !d.is_error()) {
            *self.import_notes.entry((d.severity.as_str().to_owned(), d.code.clone())).or_default() += 1;
        }

        let mut metrics = Vec::new();
        let mut codes = Codes::default();
        push(&mut metrics, &mut codes, compare_exact("coverage.import_errors", Some(&json!(load_errors)), Some(&json!(0)), &e.build));
        let unknown = engine.call("inspect", json!({})).ok().and_then(|v| v.pointer("/tree/unknown").and_then(Value::as_array).map(|a| json!(a.len())));
        let oracle_unknown = snap.pointer("/oracle_diagnostics/unresolved_tree_nodes_allocated").and_then(Value::as_array).map_or(0, Vec::len);
        push(&mut metrics, &mut codes, compare_exact("coverage.unresolved_tree_nodes_allocated", unknown.as_ref(), Some(&json!(oracle_unknown)), &e.build));
        let want_hash = e.want_hash.as_ref().map(|s| json!(s));
        push(&mut metrics, &mut codes, compare_exact("coverage.input_sha256", Some(&json!(e.file_hash)), want_hash.as_ref(), &e.build));
        for (path, oracle) in [("coverage.pack_fork_commit", text_at(snap, "fork_commit").unwrap_or_default()), ("coverage.corpus_fork_commit", &self.corpus_fork)] {
            let (m, c) = compare_exact(path, Some(&json!(self.pack_fork)), Some(&json!(oracle)), &e.build);
            if c.is_some() {
                self.codes.insert("parity.commit_mismatch".into());
            }
            metrics.push(m);
        }
        if codes.0.contains("parity.value_mismatch") {
            self.codes.insert("parity.coverage_regression".into());
        }
        self.codes.extend(codes.0);
        let mut entry = ParityEntry::new(e.input(json!({ "id": "coverage", "command": "coverage" })), metrics);
        entry.rust_diagnostics = rust_diags.into_iter().filter(Diagnostic::is_error).collect();
        entry.oracle_diagnostics = oracle_errors;
        self.entries.push(entry);
    }

    /// `reference` against one more serial and N concurrent runs of the entry's engine queries.
    fn entry_determinism(&mut self, e: &Entry<'_>, reference: Result<Vec<(String, String)>, ErrorObject>) {
        let threads = self.threads();
        let metrics = match reference {
            Ok(run) => {
                let rerun = || self.canonical(e).map_or_else(|err| format!("error: {err}"), |r| run_hash(&r));
                let (metrics, nondeterministic) = determinism_metrics("determinism.", &run_hash(&run), threads, &e.build, |_| rerun());
                if nondeterministic {
                    self.nondeterministic();
                }
                for (q, s) in run {
                    self.hash_output(&e.id, SAVED, json!(q), sha256_hex(s.as_bytes()));
                }
                metrics
            }
            Err(err) => {
                let (m, _) = compare_exact("determinism.reference_run", Some(&json!({ "error": err })), Some(&json!("ok")), &e.build);
                self.nondeterministic();
                vec![ParityMetric { kind: Some("hash".into()), ..m }]
            }
        };
        self.entries.push(ParityEntry::new(e.input(json!({ "id": "determinism", "command": "determinism", "threads": threads })), metrics));
    }

    /// Cases of the entry's Phase 2 to 6 snapshots.
    fn collect_cases(&mut self, e: &Entry<'_>, base: &Value) -> Result<(), String> {
        for phase in 2..=4 {
            let Some(p) = self.phase_snapshot(e, phase, base)? else { continue };
            let cases = phase2::build_cases(&e.id, &p, &e.text, &e.file_hash, e.want_hash.clone(), text_at(&p, "fork_commit").unwrap_or_default(), &self.pack)?;
            match phase {
                2 => &mut self.cases.phase2,
                3 => &mut self.cases.phase3,
                _ => &mut self.cases.phase4,
            }
            .extend(cases);
        }
        if let Some(p) = self.phase_snapshot(e, 5, base)? {
            self.cases.phase5.extend(phase5::build_cases(&e.id, &p, &e.text, &e.file_hash, e.want_hash.clone(), text_at(&p, "fork_commit").unwrap_or_default(), &self.pack)?);
        }
        if let Some(p) = self.phase_snapshot(e, 6, base)? {
            self.cases.phase6.extend(phase6::corpus_units(&e.id, &p, &e.text, &e.file_hash, e.want_hash.clone(), &self.pack)?);
            if self.cases.rpc.is_none() {
                self.cases.rpc = phase6::rpc_plan(&e.id, &p, &e.text, e.member, &e.file_hash);
            }
        }
        Ok(())
    }

    /// The entry's Phase 1 probe, which every entry gating at Phase 0 or 1 has.
    fn collect_phase1_case(&mut self, e: &Entry<'_>, rust_info: Option<Value>) -> Result<(), String> {
        let p = self.snapshot(e, 1)?;
        self.note_oracle(&p, &e.id, Some(1));
        let variant = text_at(&p, "config_variant").unwrap_or(SAVED);
        self.cases.phase1.push(phase1::Case {
            corpus_id: e.id.clone(),
            variant: variant.to_owned(),
            file_hash: e.file_hash.clone(),
            want_hash: e.want_hash.clone(),
            doc: pob2_model::import(&e.text, Some(&self.pack), &Default::default()).map_err(|err| Diagnostic::error(err.code.clone(), "CAP-02", e.id.clone(), err.message.clone())),
            variant_def: json!({ "id": variant }),
            probe: p.get("probe").cloned().unwrap_or(Value::Null),
            info: p.get("info").cloned().unwrap_or(Value::Null),
            rust_info,
            oracle_fork: text_at(&p, "fork_commit").unwrap_or_default().to_owned(),
        });
        Ok(())
    }

    // -- Phases -----------------------------------------------------------------------------
    //
    // Each compares its corpus cases and its adversarial file end to end, checks that repeated
    // runs agree, and returns its coverage summary.

    /// Player pools, defences, tree and equipment.
    fn phase1(&mut self) -> Result<Value, String> {
        let (_, calc, pack) = self.calc();
        let mut cases = std::mem::take(&mut self.cases.phase1);
        let file = self.side_file(&self.o.adversarial, ADVERSARIAL_FILE, "adversarial", 1)?;
        if let Some((_, adv)) = &file {
            self.note_oracle_commit(adv);
            cases.extend(self.adversarial_phase1(adv)?);
        }
        let mut reference = Vec::new();
        for c in &cases {
            let out = phase1::run_case(&calc, &pack, &self.pack_fork, c);
            reference.push(self.case(1, &c.corpus_id, &c.variant, out.entries, out.codes, out.facts));
        }
        let hash = phase1::facts_hash(&reference);
        self.determinism(determinism_entry("phase1", &hash, self.threads(), cases.len(), None, || phase1::facts_hash(&phase1::all_facts(&calc, &pack, &cases))));
        Ok(json!({
            "cases": cases.len(),
            "builds": builds(cases.iter().map(|c| &c.corpus_id)).len(),
            "adversarial": shown(&file.map(|(p, _)| p)),
            "player_keys": phase1::PLAYER_KEYS.len(),
            "facts_sha256": hash,
        }))
    }

    /// The adversarial variants of Phase 1 with the engine's `info` of their builds.
    fn adversarial_phase1(&self, adv: &Value) -> Result<Vec<phase1::Case>, String> {
        let res = |rel: &str| resolve(&self.o.corpus, rel);
        let mut cases = phase1::adversarial_cases(adv, &self.pack, res)?;
        let mut infos: BTreeMap<String, Option<Value>> = BTreeMap::new();
        for c in &mut cases {
            let info = infos.entry(c.corpus_id.clone()).or_insert_with(|| {
                let text = phase1::adversarial_text(adv, &c.corpus_id, res)?;
                let format = adv["builds"][&c.corpus_id].pointer("/input/format").and_then(Value::as_str).unwrap_or("pob_xml");
                let engine = Engine::new(self.pack.clone(), self.eopts.clone());
                engine.call("load", json!({ load_member(format): text, "name": c.corpus_id })).ok()?;
                engine.call("info", json!({})).ok()
            });
            c.rust_info = info.clone();
        }
        Ok(cases)
    }

    /// Main-skill offence and ailments, per variant and group.
    fn phase2(&mut self) -> Result<Value, String> {
        let (_, calc, pack) = self.calc();
        let mut cases = std::mem::take(&mut self.cases.phase2);
        let (file, adversarial) = self.adversarial(&self.o.adversarial2, phase2::ADVERSARIAL2_FILE, 2, |v, p, r| phase2::adversarial_cases(v, p, r))?;
        cases.extend(adversarial);
        if cases.is_empty() {
            return Err("no Phase 2 oracle found (corpus snapshots.2 entries or the Phase 2 adversarial file)".to_owned());
        }
        let mut reference = Vec::new();
        for c in &cases {
            let out = phase2::run_case(&calc, &pack, &self.pack_fork, c);
            reference.push(self.case(2, &c.corpus_id, &c.variant, out.entries, out.codes, out.facts));
        }
        let hash = phase2::facts_hash(&reference);
        let evaluations: usize = cases.iter().map(|c| c.groups.len()).sum();
        self.determinism(determinism_entry("phase2", &hash, self.threads(), cases.len(), evaluations, || phase2::facts_hash(&phase2::all_facts(&calc, &pack, &cases))));
        Ok(json!({
            "cases": cases.len(),
            "evaluations": evaluations,
            "builds": builds(cases.iter().map(|c| &c.corpus_id)).len(),
            "offence_values": cases.iter().flat_map(|c| c.evaluations.values()).map(|e| e["offence"].as_object().map_or(0, Map::len)).sum::<usize>(),
            "adversarial": shown(&file),
            "tolerance": "float rel 1e-9 (equal = exact); main skill exact",
            "facts_sha256": hash,
        }))
    }

    /// Buffs, curses, charges, flasks, regeneration and reservation, per variant and group.
    fn phase3(&mut self) -> Result<Value, String> {
        let (_, calc, pack) = self.calc();
        let mut cases = std::mem::take(&mut self.cases.phase3);
        let (file, adversarial) = self.adversarial(&self.o.adversarial3, phase3::ADVERSARIAL3_FILE, 3, |v, p, r| phase3::adversarial_cases(v, p, r))?;
        cases.extend(adversarial);
        if cases.is_empty() {
            return Err("no Phase 3 oracle found (corpus <id>.phase3.oracle.json snapshots or the Phase 3 adversarial file)".to_owned());
        }
        let mut reference = Vec::new();
        for c in &cases {
            let out = phase3::run_case(&calc, &pack, &self.pack_fork, c);
            reference.push(self.case(3, &c.corpus_id, &c.variant, out.entries, out.codes, out.facts));
        }
        let hash = phase3::facts_hash(&reference);
        let evaluations: usize = cases.iter().map(|c| c.groups.len()).sum();
        self.determinism(determinism_entry("phase3", &hash, self.threads(), cases.len(), evaluations, || phase3::facts_hash(&phase3::all_facts(&calc, &pack, &cases))));
        Ok(json!({
            "cases": cases.len(),
            "evaluations": evaluations,
            "builds": builds(cases.iter().map(|c| &c.corpus_id)).len(),
            "oracle_values": phase3::oracle_values(&cases),
            "adversarial": shown(&file),
            "tolerance": "float rel 1e-9 (equal = exact); main skill, absent keys and uncounted reserving groups exact",
            "facts_sha256": hash,
        }))
    }

    /// Minions, companions, totems and derived actors, and the sweep over every minion template.
    fn phase4(&mut self) -> Result<Value, String> {
        let (calc, _, pack) = self.calc();
        let mut cases = std::mem::take(&mut self.cases.phase4);
        let (file, adversarial) = self.adversarial(&self.o.adversarial4, phase4::ADVERSARIAL4_FILE, 4, |v, p, r| phase4::adversarial_cases(v, p, r))?;
        cases.extend(adversarial);
        let (templates_path, templates) = self.side_file(&self.o.templates4, phase4::TEMPLATES4_FILE, "templates", 4)?.unzip();
        let sweep = templates.map(|v| phase4::sweep_from(&v, &pack, |rel: &str| resolve(&self.o.corpus, rel))).transpose()?;
        if cases.is_empty() && sweep.is_none() {
            return Err("no Phase 4 oracle found (corpus <id>.phase4.oracle.json snapshots, the Phase 4 adversarial file or the template-sweep file)".to_owned());
        }
        let first_entry = self.entries.len();
        let mut reference = Vec::new();
        for c in &cases {
            let out = phase4::run_case(&calc, &pack, &self.pack_fork, c);
            reference.push(self.case(4, &c.corpus_id, &c.variant, out.entries, out.codes, out.facts));
        }
        let mut sweep_facts = Vec::new();
        if let Some(s) = &sweep {
            let out = phase4::run_sweep(&calc, &pack, &self.pack_fork, s, self.threads());
            self.codes.extend(out.codes);
            self.entries.extend(out.entries);
            for (t, f) in s.sections.iter().flat_map(|sec| &sec.templates).zip(&out.facts) {
                self.hash_facts(&s.host_id, "templates", json!({ "id": "phase4.templates.facts", "section": t.section, "template": t.id }), f);
            }
            sweep_facts = out.facts;
        }
        let comparisons = phase4::comparisons(&self.entries[first_entry..]);
        let hash = phase4::facts_hash(&reference, &sweep_facts);
        let case_evaluations: usize = cases.iter().map(|c| c.groups.len()).sum();
        let evaluations = case_evaluations + sweep.as_ref().map_or(0, phase4::Sweep::evaluations);
        let all_cases = cases.len() + sweep.as_ref().map_or(0, phase4::Sweep::templates);
        self.determinism(determinism_entry_with("phase4", &hash, self.threads(), all_cases, evaluations, |workers| phase4::all_facts_hash(&calc, &pack, &cases, sweep.as_ref(), workers)));
        let builds = builds(cases.iter().map(|c| &c.corpus_id));
        let sections: Map<String, Value> = sweep.as_ref().map(phase4::sweep_counts).unwrap_or_default().into_iter().map(|(k, (t, e))| (k, json!({ "templates": t, "evaluations": e }))).collect();
        Ok(json!({
            "cases": cases.len(),
            "evaluations": case_evaluations,
            "builds": builds.len(),
            "build_ids": builds,
            "oracle_values": phase4::oracle_values(&cases),
            "adversarial": shown(&file),
            "templates": sweep.as_ref().map(|s| json!({
                "file": shown(&templates_path),
                "host": s.host_id,
                "templates": s.templates(),
                "evaluations": s.evaluations(),
                "sections": sections,
            })),
            "comparisons": comparisons,
            "determinism_evaluations": evaluations,
            "tolerance": "float rel 1e-9 (equal = exact); actor ids / kinds / skill lists, base-row keys, absent keys and error diagnostics exact",
            "facts_sha256": hash,
        }))
    }

    /// Full DPS, EHP / maximum hit and breakdowns.
    fn phase5(&mut self) -> Result<Value, String> {
        let (full, pob, pack) = self.calc();
        let calc = phase5::Data { full: &full, pob: &pob };
        let t = Instant::now();
        let mut cases = std::mem::take(&mut self.cases.phase5);
        let (file, adversarial) = self.adversarial(&self.o.adversarial5, phase5::ADVERSARIAL5_FILE, 5, |v, p, r| phase5::adversarial_cases(v, p, r))?;
        cases.extend(adversarial);
        if cases.is_empty() {
            return Err("no Phase 5 oracle found (corpus <id>.phase5.oracle.json snapshots or the Phase 5 adversarial file)".to_owned());
        }
        let first_entry = self.entries.len();
        let mut reference = Vec::new();
        for c in &cases {
            let out = phase5::run_case(calc, &pack, &self.pack_fork, c);
            reference.push(self.case(5, &c.corpus_id, &c.variant, out.entries, out.codes, out.facts));
        }
        let compare_ms = t.elapsed().as_secs_f64() * 1000.0;
        let comparisons = phase5::comparisons(&self.entries[first_entry..]);
        let t = Instant::now();
        self.determinism(phase5::determinism(calc, &pack, &cases, &reference, self.threads()));
        let builds = builds(cases.iter().map(|c| &c.corpus_id));
        let (defence, fulldps, breakdowns) = phase5::surface_counts(&cases);
        Ok(json!({
            "cases": cases.len(),
            "builds": builds.len(),
            "build_ids": builds,
            "evaluations": { "defence": defence, "fulldps": fulldps, "breakdowns": breakdowns, "total": cases.iter().map(phase5::Case::evaluations).sum::<usize>() },
            "comparisons": comparisons,
            "adversarial": shown(&file),
            "tolerance": "Full DPS float rel 1e-9 (equal = exact); defence / EHP / maximum hit iterative rel 1e-6 (non-finite = oracle absent); breakdown values and buckets float rel 1e-9, rows / source counts / best sources / row keys exact",
            "facts_sha256": phase5::facts_hash(&reference),
            "fulldps_sha256": phase5::fulldps_hash(&reference),
            "timing_ms": { "compare": compare_ms, "determinism": t.elapsed().as_secs_f64() * 1000.0 },
        }))
    }

    /// Overlays, sweeps, Power Report, upgrades and the RPC surface.
    fn phase6(&mut self) -> Result<Value, String> {
        let (_, calc, pack) = self.calc();
        let t = Instant::now();
        let mut units = std::mem::take(&mut self.cases.phase6);
        let (file, adversarial) = self.adversarial(&self.o.adversarial6, phase6::ADVERSARIAL6_FILE, 6, |v, p, r| phase6::adversarial_units(v, p, r))?;
        units.extend(adversarial);
        if units.is_empty() {
            return Err("no Phase 6 oracle found (corpus <id>.phase6.oracle.json snapshots or the Phase 6 adversarial file)".to_owned());
        }
        let first_entry = self.entries.len();
        let reference = phase6::all_facts(&calc, &pack, &units, phase6::SWEEP_THREADS, &|_, _| true);
        for (u, f) in units.iter().zip(&reference) {
            let out = phase6::compare_unit(u, &self.pack_fork, f);
            self.codes.extend(out.codes);
            self.entries.extend(out.entries);
            self.hash_output(&u.corpus_id, &u.unit, json!("phase6.facts"), phase6::facts_hash(f));
        }
        let rpc = self.cases.rpc.take().map(|plan| {
            let facts = phase6::rpc_facts(&calc, &pack, &self.eopts, &plan);
            (plan, facts)
        });
        if let Some((plan, facts)) = &rpc {
            let (entry, codes) = phase6::compare_rpc(plan, facts);
            self.codes.extend(codes);
            self.entries.push(entry);
            self.hash_output(&plan.corpus_id, "rpc", json!("phase6.rpc"), phase6::facts_hash(facts));
        }
        let compare_ms = t.elapsed().as_secs_f64() * 1000.0;
        let comparisons = phase6::comparisons(&self.entries[first_entry..]);
        let t = Instant::now();
        self.determinism(phase6::determinism(&calc, &pack, &self.eopts, &units, &reference, rpc.as_ref().map(|(p, f)| (p, f)), self.threads()));
        let builds = builds(units.iter().map(|u| &u.corpus_id));
        Ok(json!({
            "units": units.len(),
            "unit_ids": units.iter().map(phase6::Unit::build).collect::<Vec<_>>(),
            "builds": builds.len(),
            "build_ids": builds,
            "ops": phase6::op_counts(&units),
            "comparisons": comparisons,
            "rpc": rpc.as_ref().map(|(p, _)| json!({ "build": p.corpus_id, "node": p.node, "methods": ["whatif", "hover_delta", "nodepower", "heatmap", "upgrade", "search"] })),
            "adversarial": shown(&file),
            "sweep_threads": phase6::SWEEP_THREADS,
            "tolerance": "sweep / what-if / upgrade values float rel 1e-9 (EHP and maximum-hit selectors iterative rel 1e-6); counts, ids, cache keys, modKey text, ranked order (value ties allowed), split reports, request error codes / messages exact; equal-length shortest-path tie-breaks re-scored on both sides",
            "facts_sha256": phase6::facts_hash(&json!(reference)),
            "bounded_facts_sha256": phase6::facts_hash(&json!({ "units": phase6::subset(&units, &reference, phase6::bounded), "rpc": rpc.as_ref().map(|(_, f)| f) })),
            "timing_ms": { "compare": compare_ms, "determinism": t.elapsed().as_secs_f64() * 1000.0 },
        }))
    }

    /// The report with its verdict, validated against the schema.
    fn finish(mut self, t0: Instant) -> RunOutput {
        let target = Platform::current().target.unwrap_or_else(|| format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS));
        let header = ParityHeader {
            schema: PARITY_SCHEMA.to_owned(),
            harness_version: Some(HARNESS_VERSION.to_owned()),
            git_sha: git_sha(self.o.corpus.parent().unwrap_or(Path::new("."))),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            pack_fork_commit: Some(self.pack_fork.clone()),
            oracle_commit: self.oracle_commit,
            precision: self.precision,
            mode: Some(ParityMode::Snapshot),
            phase: Some(PhaseTag::Number(self.o.phase)),
            lanes: Some(vec![target.clone()]),
        };
        let mut report = ParityReport::new(header, self.entries);
        report.platforms = Some(vec![PlatformRun {
            target,
            runner_kind: Some("native".into()),
            verdict: Some(if self.lane_ok { "green" } else { "red" }.into()),
            hashes: Some(PlatformHashes::List(self.lane_hashes)),
            first_mismatch: None,
        }]);
        divergences::apply(&mut report, &divergences::load_for_corpus(&self.o.corpus));

        self.coverage.insert("import_errors".to_owned(), json!(self.import_errors));
        for (key, severity) in [("import_warnings", "warning"), ("import_infos", "info")] {
            let list: Vec<Value> = self.import_notes.iter().filter(|((s, _), _)| s == severity).map(|((_, c), n)| json!({ "code": c, "count": n })).collect();
            self.coverage.insert(key.to_owned(), json!(list));
        }
        self.coverage.insert("skipped_queries".to_owned(), json!(self.skipped));
        let header = self.pack.header();
        self.coverage.insert("pack".to_owned(), json!({ "pack_hash": self.pack.pack_hash(), "fork_commit": self.pack_fork, "game_version": header.game_version, "tree_versions": header.tree_versions }));
        report.coverage = Some(self.coverage);
        report.timing = Some(json!({ "run_ms": t0.elapsed().as_secs_f64() * 1000.0, "snapshots": self.capture_times }));

        let mut detail = report.compute_verdict();
        if detail.status == VerdictStatus::Red {
            detail.failing_codes.extend(self.codes);
        }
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
        RunOutput { report, json, validation }
    }
}

/// Why a corpus query outside [`PHASE0_QUERIES`] is not compared at `phase`.
fn skip_reason(phase: u32, cmd: &str) -> String {
    match phase {
        0 => "`summary` DPS needs the CAP-08 calculation engine (gating from Phase 2); the Phase 0 gate covers the structural queries (CAP-12 §6.3 item 1)".to_owned(),
        1 => format!("`{cmd}` with a main skill / Full DPS needs CAP-06 offence (gating from Phase 2); the Phase 1 gate covers the structural queries and the player pools / defence (phase1.* entries)"),
        2 => format!("`{cmd}` with Full DPS (`fulldps`) needs the Full DPS aggregation, which is not computed yet; the Phase 2 gate compares every main-skill offence / ailment output per group (phase2.* entries)"),
        3 => format!("`{cmd}` with Full DPS (`fulldps`) needs the Full DPS aggregation, which is not computed yet; the Phase 3 gate compares every main-skill offence / ailment output (phase2.* entries) and every buff / curse / charge / flask / regeneration / reservation output (phase3.* entries) per group"),
        p => format!("`{cmd}` with Full DPS (`fulldps`) needs the Phase 5 Full DPS aggregation; the Phase {p} gate compares every main-skill offence / ailment output (phase2.* entries), every buff / curse / charge / flask / regeneration / reservation output (phase3.* entries) and every minion / derived actor / totem output (phase4.* entries) per group"),
    }
}
