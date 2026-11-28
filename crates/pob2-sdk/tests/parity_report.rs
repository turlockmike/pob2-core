//! `ParityReport` construction (deterministic ordering, verdict, worst error per class) and the
//! `pob2-parity/1` validator (CAP-12 §12, §16 item 5).

use pob2_sdk::*;
use serde_json::{json, Value};

// @spec CAP-12#12
fn metric(path: &str, class: ToleranceClass, rel: f64, verdict: MetricVerdict) -> ParityMetric {
    ParityMetric {
        path: path.to_owned(),
        class: Some(class),
        kind: Some("number".into()),
        rust: Some(json!(1.0)),
        oracle: Some(json!(1.0)),
        abs_err: Some(rel),
        rel_err: Some(rel),
        verdict,
        divergence_id: None,
        explain: None,
    }
}

// @spec CAP-12#12
fn input(corpus: &str, query: &str) -> ParityInput {
    ParityInput { corpus_id: Some(corpus.into()), file_hash: None, variant: Some("saved".into()), query: Some(json!(query)) }
}

// @spec CAP-12#12, README#5.5, CAP-12#16.5
#[test]
fn new_report_is_ordered_with_verdict_and_worst() {
    let entries = vec![
        ParityEntry::new(input("b", "info"), vec![metric("z", ToleranceClass::Exact, 0.0, MetricVerdict::Pass)]),
        ParityEntry::new(input("a", "info"), vec![
            metric("y", ToleranceClass::Float, 1e-12, MetricVerdict::Pass),
            metric("x", ToleranceClass::Float, 3e-10, MetricVerdict::Divergence),
        ]),
    ];
    let r = ParityReport::new(ParityHeader::default(), entries);
    assert_eq!(r.header.schema, PARITY_SCHEMA);
    assert_eq!(r.entries[0].corpus_id.as_deref(), Some("a"), "entries sorted by corpus id");
    assert_eq!(r.entries[0].metrics[0].path, "x", "metrics sorted by path");
    let ParityVerdict::Detail(d) = &r.verdict else { panic!("detail verdict") };
    assert_eq!((d.status, d.counts.pass, d.counts.divergence, d.counts.fail), (VerdictStatus::Green, 2, 1, 0));
    let worst = r.worst.as_ref().unwrap();
    assert_eq!(worst["float"].rel_err, Some(3e-10));
    assert_eq!(worst["float"].path.as_deref(), Some("x"));
    assert_eq!(worst["exact"].entry.as_deref(), Some("b"));
    assert!(validate_parity_report(&r.to_value()).is_ok());

    let red = ParityReport::new(ParityHeader::default(), vec![ParityEntry::new(input("a", "info"), vec![
        metric("x", ToleranceClass::Exact, 1.0, MetricVerdict::Fail),
        metric("y", ToleranceClass::Exact, 0.0, MetricVerdict::OracleError),
    ])]);
    let ParityVerdict::Detail(d) = &red.verdict else { panic!("detail verdict") };
    assert_eq!(d.status, VerdictStatus::Red);
    assert_eq!(d.failing_codes, ["parity.oracle_error", "parity.value_mismatch"]);
    assert_eq!(report_verdict(&red.to_value()["verdict"]), Some("red"));
}

// @spec CAP-12#12, CAP-12#16.5
#[test]
fn validator_names_each_contract_violation() {
    let paths = |v: Value| -> Vec<String> { validate_parity_report(&v).unwrap_err().into_iter().map(|e| e.path).collect() };
    assert_eq!(paths(json!([])), ["$"]);
    assert_eq!(paths(json!({})), ["$.header", "$.verdict", "$.entries"]);
    let bad = json!({
        "header": { "schema": "pob2-parity/2" },
        "verdict": { "status": "amber" },
        "entries": [
            7,
            { "metrics": [{ "path": 1, "verdict": "pass", "class": "fuzzy", "rel_err": "big" }], "rust_diagnostics": {} },
            {}
        ],
        "platforms": {},
        "coverage": []
    });
    assert_eq!(paths(bad), [
        "$.header.schema",
        "$.verdict",
        "$.entries[0]",
        "$.entries[1].metrics[0].path",
        "$.entries[1].metrics[0].class",
        "$.entries[1].metrics[0].rel_err",
        "$.entries[1].rust_diagnostics",
        "$.entries[2].metrics",
        "$.platforms",
        "$.coverage",
    ]);
    let ok = json!({ "header": { "schema": "pob2-parity/1.3" }, "verdict": "green", "entries": [], "extra": true });
    assert!(validate_parity_report(&ok).is_ok(), "minor versions and unknown fields are tolerated");
}
