//! Registry matching for `docs/divergences.json` (entries with explicit corpus IDs).

use pob2_sdk::{DivergenceUse, Divergences, MetricVerdict, ParityReport};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// One parsed entry from `docs/divergences.json`.
#[derive(Debug, Clone)]
pub struct RegistryEntry {
    pub id: String,
    pub kind: String,
    pub scope: RegistryScope,
}

/// Target corpus IDs and metric path patterns for one divergence entry.
#[derive(Debug, Clone)]
pub struct RegistryScope {
    pub corpus: Vec<String>,
    pub metrics: Vec<String>,
    /// Limits the entry to the report queries carrying these values, e.g. one monster template of
    /// the template sweep or one Full DPS selection (empty = any query).
    pub query: serde_json::Map<String, Value>,
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Load `docs/divergences.json` relative to `--corpus` (falling back to the working directory).
pub fn load_for_corpus(corpus: &Path) -> Vec<RegistryEntry> {
    let from_corpus = corpus.parent().and_then(Path::parent).map(|r| r.join("docs/divergences.json"));
    let fallback = Path::new("docs/divergences.json");
    let path = from_corpus.filter(|p| p.is_file()).unwrap_or_else(|| fallback.to_path_buf());
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    doc.get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let id = e.get("id")?.as_str()?.to_owned();
            let kind = e.get("kind")?.as_str()?.to_owned();
            let scope = e.get("scope")?;
            Some(RegistryEntry {
                id,
                kind,
                scope: RegistryScope {
                    corpus: str_list(scope.get("corpus")?),
                    metrics: str_list(scope.get("metrics")?),
                    query: scope.get("query").and_then(Value::as_object).cloned().unwrap_or_default(),
                },
            })
        })
        .collect()
}

/// Simple glob matcher supporting `*` wildcards.
fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut rest = text;
    if let Some(first) = parts.first() {
        let Some(tail) = rest.strip_prefix(first) else {
            return false;
        };
        rest = tail;
    }
    if let Some(last) = parts.last() {
        let Some(head) = rest.strip_suffix(last) else {
            return false;
        };
        rest = head;
    }
    for mid in &parts[1..parts.len() - 1] {
        if mid.is_empty() {
            continue;
        }
        let Some(pos) = rest.find(mid) else {
            return false;
        };
        rest = &rest[pos + mid.len()..];
    }
    true
}

/// Reclassify failing metrics covered by explicit entries as `MetricVerdict::Divergence`.
///
/// An entry with a `"*"` corpus never suppresses a failure. `beyond_pob` and
/// `known_gap` entries only do so when they name every build and every metric exactly.
pub fn apply(report: &mut ParityReport, entries: &[RegistryEntry]) {
    let eligible: Vec<&RegistryEntry> = entries
        .iter()
        .filter(|e| !e.scope.corpus.is_empty() && !e.scope.corpus.iter().any(|c| c == "*"))
        .filter(|e| e.kind == "oracle_bug" || (matches!(e.kind.as_str(), "beyond_pob" | "known_gap") && !e.scope.metrics.iter().any(|m| m.contains('*'))))
        .collect();

    let mut counts: BTreeMap<String, (&RegistryEntry, u64)> = BTreeMap::new();
    for entry in &mut report.entries {
        let Some(cid) = entry.corpus_id.as_deref() else { continue };
        let query = entry.query.as_ref();
        for metric in &mut entry.metrics {
            if metric.verdict != MetricVerdict::Fail {
                continue;
            }
            let Some(matched) = eligible
                .iter()
                .find(|e| e.scope.query.iter().all(|(k, v)| query.and_then(|q| q.get(k)) == Some(v)) && e.scope.corpus.iter().any(|c| c == cid) && e.scope.metrics.iter().any(|pat| glob_match(pat, &metric.path)))
            else {
                continue;
            };
            metric.verdict = MetricVerdict::Divergence;
            metric.divergence_id = Some(matched.id.clone());
            let slot = counts.entry(matched.id.clone()).or_insert((matched, 0));
            slot.1 += 1;
        }
    }

    let used = counts
        .into_values()
        .map(|(e, n)| DivergenceUse {
            id: e.id.clone(),
            kind: Some(e.kind.clone()),
            scope: Some(format!("{n} metrics")),
        })
        .collect();
    report.divergences = Some(Divergences { used, stale: Vec::new() });
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_sdk::{ParityEntry, ParityHeader, ParityMetric};

    fn entry(id: &str, kind: &str, corpus: &[&str], metrics: &[&str]) -> RegistryEntry {
        RegistryEntry {
            id: id.into(),
            kind: kind.into(),
            scope: RegistryScope {
                corpus: corpus.iter().map(|s| (*s).into()).collect(),
                metrics: metrics.iter().map(|s| (*s).into()).collect(),
                query: Default::default(),
            },
        }
    }

    fn fail_metric(path: &str) -> ParityMetric {
        ParityMetric {
            path: path.into(),
            class: None,
            kind: None,
            rust: None,
            oracle: None,
            abs_err: None,
            rel_err: None,
            verdict: MetricVerdict::Fail,
            divergence_id: None,
            explain: None,
        }
    }

    /// The Rust sources under `dir`, with each file stem written like a test name.
    fn rust_sources(dir: &Path, out: &mut String) {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() && !path.ends_with("target") {
                rust_sources(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") {
                out.push_str(&format!("\nfn {}(\n", path.file_stem().unwrap().to_str().unwrap()));
                out.push_str(&std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    /// Moving code or renaming a test must not leave the ledger pointing at nothing.
    #[test]
    fn the_ledger_names_files_and_tests_that_exist() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(root.join("docs/divergences.json")).unwrap()).unwrap();
        let mut sources = String::new();
        rust_sources(&root.join("crates"), &mut sources);
        rust_sources(&root.join("apps/pob-redux/crates"), &mut sources);
        let (mut names, mut missing) = (0, Vec::new());
        for entry in doc["entries"].as_array().unwrap() {
            let evidence = |key: &str| entry["evidence"][key].as_str().unwrap_or_default();
            for path in [evidence("rust"), evidence("rust_test")].iter().flat_map(|s| s.split([' ', ',', ';', ':', '(', ')', '`'])) {
                if path.starts_with("crates/") && path.ends_with(".rs") && !path.contains('{') && !root.join(path).is_file() {
                    missing.push(path);
                }
            }
            for name in evidence("rust_test").split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                // Shorter names are ordinary words or stat ids.
                if name.matches('_').count() >= 2 {
                    names += 1;
                    if !sources.contains(&format!("fn {name}(")) {
                        missing.push(name);
                    }
                }
            }
        }
        assert!(names > 30, "only {names} test names found: did the ledger format change?");
        assert!(missing.is_empty(), "docs/divergences.json names what does not exist: {missing:?}");
    }

    #[test]
    fn explicit_oracle_bug_suppresses_matching_fail_and_records_use() {
        let mut report = ParityReport::new(
            ParityHeader::default(),
            vec![ParityEntry {
                corpus_id: Some("adv01".into()),
                file_hash: None,
                variant: Some("saved".into()),
                query: None,
                input: None,
                metrics: vec![fail_metric("player.SpellBlockChance"), fail_metric("player.Life")],
                rust_diagnostics: Vec::new(),
                oracle_diagnostics: Vec::new(),
            }],
        );
        let reg = vec![entry("oracle_bug.block", "oracle_bug", &["adv01"], &["player.SpellBlock*"])];
        apply(&mut report, &reg);
        assert_eq!(report.entries[0].metrics[0].verdict, MetricVerdict::Fail);
        assert_eq!(report.entries[0].metrics[1].verdict, MetricVerdict::Divergence);
        assert_eq!(report.entries[0].metrics[1].divergence_id.as_deref(), Some("oracle_bug.block"));
        let div = report.divergences.as_ref().unwrap();
        assert_eq!(div.used.len(), 1);
        assert_eq!(div.used[0].id, "oracle_bug.block");
        assert_eq!(div.used[0].scope.as_deref(), Some("1 metrics"));
    }

    #[test]
    fn a_query_scope_leaves_other_queries_alone() {
        let e = |selection: &str| ParityEntry {
            corpus_id: Some("b1".into()),
            file_hash: None,
            variant: None,
            query: Some(serde_json::json!({ "id": "phase5.fulldps", "selection": selection })),
            input: None,
            metrics: vec![fail_metric("fulldps.FullDPS")],
            rust_diagnostics: Vec::new(),
            oracle_diagnostics: Vec::new(),
        };
        let mut report = ParityReport::new(ParityHeader::default(), vec![e("all"), e("il_4_8")]);
        let mut gap = entry("known_gap.rate", "known_gap", &["b1"], &["fulldps.FullDPS"]);
        gap.scope.query = serde_json::json!({ "selection": "all" }).as_object().cloned().unwrap();
        apply(&mut report, &[gap]);
        for entry in &report.entries {
            let all = entry.query.as_ref().unwrap()["selection"] == "all";
            assert_eq!(entry.metrics[0].verdict, if all { MetricVerdict::Divergence } else { MetricVerdict::Fail });
        }
    }

    #[test]
    fn beyond_pob_needs_exact_metric_names() {
        let mut report = ParityReport::new(
            ParityHeader::default(),
            vec![ParityEntry {
                corpus_id: Some("b1".into()),
                file_hash: None,
                variant: None,
                query: None,
                input: None,
                metrics: vec![fail_metric("equipment.slots"), fail_metric("player.Life"), fail_metric("fulldps.FullDPS")],
                rust_diagnostics: Vec::new(),
                oracle_diagnostics: Vec::new(),
            }],
        );
        let reg = vec![
            entry("beyond_pob.slots", "beyond_pob", &["b1"], &["equipment.slots"]),
            entry("beyond_pob.broad", "beyond_pob", &["b1"], &["player.*"]),
            entry("known_gap.rate", "known_gap", &["b1"], &["fulldps.FullDPS"]),
        ];
        apply(&mut report, &reg);
        let verdicts: Vec<MetricVerdict> = report.entries[0].metrics.iter().map(|m| m.verdict).collect();
        // The report sorts metrics by path: equipment.slots, fulldps.FullDPS, player.Life.
        assert_eq!(verdicts, [MetricVerdict::Divergence, MetricVerdict::Divergence, MetricVerdict::Fail]);
    }

    #[test]
    fn wildcard_corpus_and_beyond_pob_never_suppress_fails() {
        let mut report = ParityReport::new(
            ParityHeader::default(),
            vec![ParityEntry {
                corpus_id: Some("moonlaif".into()),
                file_hash: None,
                variant: Some("saved".into()),
                query: None,
                input: None,
                metrics: vec![fail_metric("player.SpellBlockChance"), fail_metric("offence.TotalDPS")],
                rust_diagnostics: Vec::new(),
                oracle_diagnostics: Vec::new(),
            }],
        );
        let reg = vec![
            entry("oracle_bug.wild", "oracle_bug", &["*"], &["player.*"]),
            entry("beyond_pob.skill", "beyond_pob", &["moonlaif"], &["offence.*"]),
        ];
        apply(&mut report, &reg);
        assert!(report.entries[0].metrics.iter().all(|m| m.verdict == MetricVerdict::Fail));
        assert!(report.divergences.as_ref().unwrap().used.is_empty());
    }
}
