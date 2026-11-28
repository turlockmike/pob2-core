//! CAP-12 §12 `ParityReport` (`pob2-parity/1`): typed so `pob2-parity` emits schema-valid JSON
//! directly, plus [`validate_parity_report`], the same checks as the TS SDK's
//! `validateParityReport` (a report failing them is `parity.report_invalid`).
//!
//! Ordering is deterministic: [`ParityReport::normalize`] sorts entries by corpus id, variant,
//! query and metrics by path. Within `pob2-parity/1` changes are additive only.

use crate::protocol::{same_major, PARITY_SCHEMA};
use pob2_data::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

// @spec CAP-12#12
fn parity_tag() -> String {
    PARITY_SCHEMA.to_owned()
}

/// Snapshot (frozen oracle outputs) or live oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ParityMode {
    Snapshot,
    Live,
}

/// Gate phase: a number (`0`) or a label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PhaseTag {
    Number(u32),
    Label(String),
}

/// `header`: provenance of the run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParityHeader {
    /// `pob2-parity/1`.
    #[serde(default = "parity_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_fork_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_commit: Option<String>,
    /// Snapshot precision in significant digits (17 = round-trip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ParityMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<PhaseTag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lanes: Option<Vec<String>>,
}

impl Default for ParityHeader {
    // @spec CAP-12#12
    fn default() -> ParityHeader {
        ParityHeader {
            schema: parity_tag(),
            harness_version: None,
            git_sha: None,
            pack_hash: None,
            pack_fork_commit: None,
            oracle_commit: None,
            precision: None,
            mode: None,
            phase: None,
            lanes: None,
        }
    }
}

/// Overall run status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum VerdictStatus {
    Green,
    Red,
}

/// Metric verdict counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VerdictCounts {
    #[serde(default)]
    pub pass: u64,
    #[serde(default)]
    pub fail: u64,
    #[serde(default)]
    pub divergence: u64,
    #[serde(default)]
    pub oracle_error: u64,
}

/// Detailed verdict section (what `pob2-parity` emits).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VerdictDetail {
    pub status: VerdictStatus,
    #[serde(default)]
    pub counts: VerdictCounts,
    /// Sorted, de-duplicated diagnostic codes of failing metrics / entries.
    #[serde(default)]
    pub failing_codes: Vec<String>,
}

/// `verdict`: a bare status string or the detailed object (both accepted by readers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ParityVerdict {
    Status(VerdictStatus),
    Detail(VerdictDetail),
}

impl ParityVerdict {
    // @spec CAP-12#12
    pub fn status(&self) -> VerdictStatus {
        match self {
            ParityVerdict::Status(s) => *s,
            ParityVerdict::Detail(d) => d.status,
        }
    }
}

/// Tolerance class of a metric (CAP-12 §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ToleranceClass {
    Exact,
    Float,
    Iterative,
}

impl ToleranceClass {
    // @spec CAP-12#12, README#5.5
    pub fn as_str(self) -> &'static str {
        match self {
            ToleranceClass::Exact => "exact",
            ToleranceClass::Float => "float",
            ToleranceClass::Iterative => "iterative",
        }
    }
}

/// Verdict of one metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricVerdict {
    Pass,
    Fail,
    /// Mismatch covered by a divergence registry entry.
    Divergence,
    /// Oracle crashed, timed out or errored on the query.
    OracleError,
}

/// CAP-11 `breakdown_tree` request reproducing the Rust provenance of a metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExplainRef {
    /// Corpus id + variant.
    pub build: String,
    pub stat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

/// `metrics[]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParityMetric {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<ToleranceClass>,
    /// Comparison kind (`number`, `string`, `set`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle: Option<Value>,
    /// `null` for non-numeric comparisons.
    #[serde(default)]
    pub abs_err: Option<f64>,
    #[serde(default)]
    pub rel_err: Option<f64>,
    pub verdict: MetricVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence_id: Option<String>,
    /// Present for every non-pass numeric metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<ExplainRef>,
}

/// The input reference of an entry: corpus id, file hash, config variant, query as run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParityInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<Value>,
}

/// `entries[]`: one corpus entry × variant × query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParityEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ParityInput>,
    pub metrics: Vec<ParityMetric>,
    #[serde(default)]
    pub rust_diagnostics: Vec<Diagnostic>,
    #[serde(default)]
    pub oracle_diagnostics: Vec<Diagnostic>,
}

impl ParityEntry {
    /// Entry with its input reference in both the top-level and `input` forms.
    // @spec CAP-12#12
    pub fn new(input: ParityInput, metrics: Vec<ParityMetric>) -> ParityEntry {
        ParityEntry {
            corpus_id: input.corpus_id.clone(),
            file_hash: input.file_hash.clone(),
            variant: input.variant.clone(),
            query: input.query.clone(),
            input: Some(input),
            metrics,
            rust_diagnostics: Vec::new(),
            oracle_diagnostics: Vec::new(),
        }
    }
    // @spec CAP-12#12
    fn key(&self) -> (String, String, String) {
        let inp = self.input.as_ref();
        let corpus = self.corpus_id.clone().or_else(|| inp.and_then(|i| i.corpus_id.clone())).unwrap_or_default();
        let variant = self.variant.clone().or_else(|| inp.and_then(|i| i.variant.clone())).unwrap_or_default();
        let query = self.query.as_ref().or_else(|| inp.and_then(|i| i.query.as_ref())).map(|q| q.to_string()).unwrap_or_default();
        (corpus, variant, query)
    }
}

/// Output hash of one (entry, variant, query) on a platform lane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OutputHash {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<Value>,
    pub hash: String,
}

/// Output hashes of a lane: the per-(entry, variant, query) list `pob2-parity` emits, or a
/// `key → hash` map (both accepted by the TS validator and the UI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PlatformHashes {
    List(Vec<OutputHash>),
    Map(BTreeMap<String, String>),
}

/// First differing output path between lanes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FirstMismatch {
    pub path: String,
    /// Value per lane target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, Value>>,
}

/// `platforms[]`: one cross-platform lane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlatformRun {
    pub target: String,
    /// `native` or `emulated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hashes: Option<PlatformHashes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_mismatch: Option<FirstMismatch>,
}

/// `worst[class]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorstMetric {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_err: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

/// One divergence registry id used by the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DivergenceUse {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// `divergences`: registry ids used and stale ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Divergences {
    #[serde(default)]
    pub used: Vec<DivergenceUse>,
    #[serde(default)]
    pub stale: Vec<String>,
}

/// CAP-12 §12 ParityReport.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParityReport {
    pub header: ParityHeader,
    pub verdict: ParityVerdict,
    pub entries: Vec<ParityEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<PlatformRun>>,
    /// Keyed by tolerance class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst: Option<BTreeMap<String, WorstMetric>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergences: Option<Divergences>,
    /// Unparsed lines, unsupported hooks, import warnings; delta vs the previous run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<BTreeMap<String, Value>>,
    /// BenchRecords (CAP-12 §10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bench: Option<Vec<Value>>,
    /// Capture and run times; the only section excluded when two reports are diffed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Value>,
}

impl ParityReport {
    /// Report over `entries`, normalized, with the verdict and `worst` computed from them.
    // @spec CAP-12#12
    pub fn new(header: ParityHeader, entries: Vec<ParityEntry>) -> ParityReport {
        let mut r = ParityReport {
            header,
            verdict: ParityVerdict::Status(VerdictStatus::Green),
            entries,
            platforms: None,
            worst: None,
            divergences: None,
            coverage: None,
            bench: None,
            timing: None,
        };
        r.normalize();
        r.verdict = ParityVerdict::Detail(r.compute_verdict());
        r.worst = Some(r.compute_worst());
        r
    }

    /// Deterministic ordering: entries by (corpus id, variant, query), metrics by path.
    // @spec CAP-12#12
    pub fn normalize(&mut self) {
        for e in &mut self.entries {
            e.metrics.sort_by(|a, b| a.path.cmp(&b.path));
        }
        self.entries.sort_by_key(|e| e.key());
    }

    /// Counts and status from the metrics: red on any `fail` or `oracle_error`, or any
    /// platform lane whose verdict is not `green`/`pass`.
    // @spec CAP-12#12
    pub fn compute_verdict(&self) -> VerdictDetail {
        let mut counts = VerdictCounts::default();
        let mut codes = std::collections::BTreeSet::new();
        for e in &self.entries {
            for m in &e.metrics {
                match m.verdict {
                    MetricVerdict::Pass => counts.pass += 1,
                    MetricVerdict::Divergence => counts.divergence += 1,
                    MetricVerdict::Fail => {
                        counts.fail += 1;
                        codes.insert("parity.value_mismatch".to_owned());
                    }
                    MetricVerdict::OracleError => {
                        counts.oracle_error += 1;
                        codes.insert("parity.oracle_error".to_owned());
                    }
                }
            }
        }
        let lanes_red = self
            .platforms
            .iter()
            .flatten()
            .any(|p| p.verdict.as_deref().is_some_and(|v| v != "green" && v != "pass"));
        if lanes_red {
            codes.insert("parity.platform_divergence".to_owned());
        }
        let red = counts.fail > 0 || counts.oracle_error > 0 || lanes_red;
        VerdictDetail {
            status: if red { VerdictStatus::Red } else { VerdictStatus::Green },
            counts,
            failing_codes: codes.into_iter().collect(),
        }
    }

    /// Worst relative error per tolerance class.
    // @spec CAP-12#12, README#5.5
    pub fn compute_worst(&self) -> BTreeMap<String, WorstMetric> {
        let mut out: BTreeMap<String, WorstMetric> = BTreeMap::new();
        for e in &self.entries {
            let entry = e.key().0;
            for m in &e.metrics {
                let (Some(class), Some(rel)) = (m.class, m.rel_err) else { continue };
                if !rel.is_finite() {
                    continue;
                }
                let w = out.entry(class.as_str().to_owned()).or_insert(WorstMetric { rel_err: None, path: None, entry: None });
                if w.rel_err.is_none_or(|cur| rel > cur) {
                    *w = WorstMetric { rel_err: Some(rel), path: Some(m.path.clone()), entry: Some(entry.clone()) };
                }
            }
        }
        out
    }

    // @spec CAP-12#12
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// One validation failure: JSON path (`$.entries[2].metrics[0].verdict`) and message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

/// Overall verdict string of a `verdict` section (string or object), as the TS `reportVerdict`.
// @spec CAP-12#12
pub fn report_verdict(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        // `status ?? verdict ?? result`: the first non-null member decides, string or not.
        Value::Object(m) => ["status", "verdict", "result"].iter().find_map(|k| m.get(*k).filter(|v| !v.is_null())).and_then(Value::as_str),
        _ => None,
    }
}

// @spec CAP-12#12
fn json_str(v: Option<&Value>) -> String {
    serde_json::to_string(v.unwrap_or(&Value::Null)).unwrap_or_default()
}

/// Validate a `pob2-parity/1` report: exactly the checks of the TS SDK's
/// `validateParityReport` (unknown fields tolerated; at most 50 errors).
// @spec CAP-12#12
pub fn validate_parity_report(r: &Value) -> Result<(), Vec<ValidationError>> {
    let mut errors = Vec::new();
    let mut err = |path: String, message: String| {
        if errors.len() < 50 {
            errors.push(ValidationError { path, message });
        }
    };
    let Some(obj) = r.as_object() else {
        err("$".into(), "report must be a JSON object".into());
        return Err(errors);
    };
    match obj.get("header").and_then(Value::as_object) {
        None => err("$.header".into(), "missing header object".into()),
        Some(h) => {
            let ok = h.get("schema").and_then(Value::as_str).is_some_and(|s| same_major(s, PARITY_SCHEMA));
            if !ok {
                err("$.header.schema".into(), format!("expected {PARITY_SCHEMA}, got {}", json_str(h.get("schema"))));
            }
        }
    }
    let verdict = obj.get("verdict").and_then(report_verdict);
    if !matches!(verdict, Some("green") | Some("red")) {
        err("$.verdict".into(), format!("expected green or red, got {}", json_str(verdict.map(|v| Value::String(v.into())).as_ref())));
    }
    match obj.get("entries").and_then(Value::as_array) {
        None => err("$.entries".into(), "missing entries array".into()),
        Some(entries) => {
            for (i, e) in entries.iter().enumerate() {
                let p = format!("$.entries[{i}]");
                let Some(e) = e.as_object() else {
                    err(p, "entry must be an object".into());
                    continue;
                };
                let Some(metrics) = e.get("metrics").and_then(Value::as_array) else {
                    err(format!("{p}.metrics"), "missing metrics array".into());
                    continue;
                };
                for (j, m) in metrics.iter().enumerate() {
                    let q = format!("{p}.metrics[{j}]");
                    let Some(m) = m.as_object() else {
                        err(q, "metric must be an object".into());
                        continue;
                    };
                    if !m.get("path").is_some_and(Value::is_string) {
                        err(format!("{q}.path"), "path must be a string".into());
                    }
                    if !m.get("verdict").is_some_and(Value::is_string) {
                        err(format!("{q}.verdict"), "verdict must be a string".into());
                    }
                    if let Some(c) = m.get("class") {
                        if !matches!(c.as_str(), Some("exact" | "float" | "iterative")) {
                            err(format!("{q}.class"), format!("class must be exact, float or iterative, got {}", json_str(Some(c))));
                        }
                    }
                    for k in ["abs_err", "rel_err"] {
                        if let Some(v) = m.get(k) {
                            let ok = v.is_null() || v.as_f64().is_some_and(f64::is_finite);
                            if !ok {
                                err(format!("{q}.{k}"), format!("{k} must be a number or null"));
                            }
                        }
                    }
                }
                for k in ["rust_diagnostics", "oracle_diagnostics"] {
                    if e.get(k).is_some_and(|v| !v.is_array()) {
                        err(format!("{p}.{k}"), format!("{k} must be an array"));
                    }
                }
            }
        }
    }
    if obj.get("platforms").is_some_and(|v| !v.is_array()) {
        err("$.platforms".into(), "platforms must be an array".into());
    }
    if obj.get("coverage").is_some_and(|v| !v.is_object()) {
        err("$.coverage".into(), "coverage must be an object".into());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
