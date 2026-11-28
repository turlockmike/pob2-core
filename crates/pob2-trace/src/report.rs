//! Text summary and deterministic JSON traceability matrix (DESIGN → spec → anchor → fns).

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::lint::{uncovered, valid_anchors};
use crate::spec::README_KEY;
use crate::{Analysis, Kind, Rule};

/// Schema tag of the JSON report.
pub const SCHEMA: &str = "pob2-trace/1";

/// Per-anchor citations: anchor id → kind → sorted function identities.
// @spec README#5.8, README#5.4
fn citations(a: &Analysis) -> BTreeMap<String, BTreeMap<Kind, Vec<String>>> {
    let mut m: BTreeMap<String, BTreeMap<Kind, Vec<String>>> = BTreeMap::new();
    for f in &a.fns {
        for id in valid_anchors(&a.spec, f) {
            m.entry(id.to_string()).or_default().entry(f.kind).or_default().push(f.ident());
        }
    }
    for kinds in m.values_mut() {
        for v in kinds.values_mut() {
            v.sort();
            v.dedup();
        }
    }
    m
}

/// Anchors of one document with their citing code fns, test helpers and tests.
// @spec README#5.8, README#5.4
fn doc_json(a: &Analysis, cites: &BTreeMap<String, BTreeMap<Kind, Vec<String>>>, key: &str) -> Value {
    let Some(doc) = a.spec.docs.get(key) else { return Value::Null };
    let mut anchors = Map::new();
    for (id, line) in &doc.anchors {
        let k = cites.get(id);
        let get = |kind: Kind| json!(k.and_then(|m| m.get(&kind)).cloned().unwrap_or_default());
        anchors.insert(
            id.clone(),
            json!({ "line": line, "code": get(Kind::Code), "test_helpers": get(Kind::TestHelper), "tests": get(Kind::Test) }),
        );
    }
    json!({ "file": doc.file, "anchors": anchors })
}

/// Counts of functions by kind and how many of each carry a valid tag.
// @spec README#5.8, README#5.8.3, README#5.8.4
fn fn_counts(a: &Analysis) -> BTreeMap<Kind, (usize, usize)> {
    let mut m: BTreeMap<Kind, (usize, usize)> = BTreeMap::new();
    for f in &a.fns {
        let e = m.entry(f.kind).or_default();
        e.0 += 1;
        if !valid_anchors(&a.spec, f).is_empty() {
            e.1 += 1;
        }
    }
    m
}

/// The full traceability matrix. Keys are sorted and no absolute paths or times are included, so
/// the same tree always yields byte-identical JSON (README §5.4).
// @spec README#5.8, README#5.4, README#5.8.5
pub fn to_json(a: &Analysis) -> Value {
    let cites = citations(a);
    let mut design = Map::new();
    for (id, title) in &a.spec.design_caps {
        let mut cap = match doc_json(a, &cites, id) {
            Value::Object(o) => o,
            _ => Map::new(),
        };
        cap.insert("title".into(), json!(title));
        design.insert(id.clone(), Value::Object(cap));
    }
    let orphan_specs: Vec<&String> = a.spec.docs.keys().filter(|k| *k != README_KEY && !a.spec.design_caps.contains_key(*k)).collect();
    let counts = fn_counts(a);
    let count = |k: Kind| {
        let (total, tagged) = counts.get(&k).copied().unwrap_or_default();
        json!({ "total": total, "tagged": tagged })
    };
    let mut by_rule = Map::new();
    for r in Rule::ALL {
        by_rule.insert(r.code().into(), json!(a.count(r)));
    }
    let violations: Vec<Value> = a
        .violations
        .iter()
        .map(|v| json!({ "rule": v.rule.code(), "file": v.file, "line": v.line, "message": v.message }))
        .collect();
    json!({
        "schema": SCHEMA,
        "constraints": a.spec.constraints,
        "design": design,
        "conventions": doc_json(a, &cites, README_KEY),
        "orphan_specs": orphan_specs,
        "functions": { "code": count(Kind::Code), "test_helpers": count(Kind::TestHelper), "tests": count(Kind::Test) },
        "uncovered_code_anchors": uncovered(&a.spec, &a.fns).keys().collect::<Vec<_>>(),
        "violations_by_rule": by_rule,
        "violations": violations,
        "ok": a.is_clean(),
    })
}

/// Human summary printed after the diagnostics.
// @spec README#5.8, README#5.3
pub fn summary(a: &Analysis) -> String {
    let counts = fn_counts(a);
    let c = |k: Kind| counts.get(&k).copied().unwrap_or_default();
    let (code, helpers, tests) = (c(Kind::Code), c(Kind::TestHelper), c(Kind::Test));
    let cites = citations(a);
    let cited_by = |k: Kind| cites.values().filter(|m| m.contains_key(&k)).count();
    let unc = uncovered(&a.spec, &a.fns);
    let cap_specs = a.spec.docs.keys().filter(|k| *k != README_KEY).count();
    let mut s = String::new();
    s.push_str("pob2-trace: Code -> Test -> Spec -> Design\n");
    s.push_str(&format!(
        "  Design CAPs     {} (constraints: {})\n",
        a.spec.design_caps.len(),
        a.spec.constraints.keys().cloned().collect::<Vec<_>>().join(", ")
    ));
    s.push_str(&format!(
        "  Spec documents  {cap_specs} CAP specs{}\n",
        if a.spec.docs.contains_key(README_KEY) { " + README conventions" } else { "" }
    ));
    s.push_str(&format!("  Spec anchors    {}\n", a.spec.anchor_count()));
    s.push_str(&format!("  Code fns        {} ({} tagged)\n", code.0, code.1));
    s.push_str(&format!("  Test helpers    {} ({} tagged)\n", helpers.0, helpers.1));
    s.push_str(&format!("  Test cases      {} ({} tagged)\n", tests.0, tests.1));
    s.push_str(&format!(
        "  Anchors cited   {} by code, {} by tests, {} uncovered\n",
        cited_by(Kind::Code),
        cited_by(Kind::Test),
        unc.len()
    ));
    s.push_str("  Violations\n");
    for r in Rule::ALL {
        s.push_str(&format!("    {}  {:<30} {}\n", r.code(), r.title(), a.count(r)));
    }
    if !unc.is_empty() {
        s.push_str("  Uncovered code-spec anchors\n");
        for (anchor, f) in &unc {
            s.push_str(&format!("    {anchor}  (first cited by {})\n", f.ident()));
        }
    }
    if a.is_clean() {
        s.push_str("RESULT: PASS\n");
    } else {
        s.push_str(&format!("RESULT: FAIL ({} violations)\n", a.violations.len()));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{extract_anchors, SpecDoc, SpecIndex};
    use crate::{lint, FnRecord, Lang, Tag};

    // @spec README#5.8, README#5.4, README#5.3, README#5.8.3, README#5.8.4, README#5.8.5
    #[test]
    fn matrix_is_deterministic_and_summary_counts_rules() {
        let mut spec = SpecIndex::default();
        spec.design_caps.insert("CAP-01".into(), "Data".into());
        spec.constraints.insert("C1".into(), "Pure Rust".into());
        spec.docs.insert(
            "CAP-01".into(),
            SpecDoc { file: "docs/specs/CAP-01-x.md".into(), anchors: extract_anchors("CAP-01", "# CAP-01\n## 6. A\n## 7. B\n") },
        );
        let f = |line, name: &str, kind, ids: &[&str]| FnRecord {
            file: "crates/a/src/lib.rs".into(),
            line,
            name: name.into(),
            kind,
            lang: Lang::Rust,
            tags: ids.iter().map(|i| Tag { id: i.to_string(), line: line - 1 }).collect(),
        };
        let fns = vec![
            f(2, "covered", Kind::Code, &["CAP-01#6"]),
            f(4, "uncovered", Kind::Code, &["CAP-01#7"]),
            f(6, "t", Kind::Test, &["CAP-01#6"]),
        ];
        let violations = lint::check(&spec, &fns);
        let a = Analysis { spec, fns, violations };
        let j1 = serde_json::to_string_pretty(&to_json(&a)).expect("json");
        let j2 = serde_json::to_string_pretty(&to_json(&a)).expect("json");
        assert_eq!(j1, j2);
        let v = to_json(&a);
        assert_eq!(v["schema"], SCHEMA);
        assert_eq!(v["design"]["CAP-01"]["anchors"]["CAP-01#6"]["code"][0], "crates/a/src/lib.rs:2 covered");
        assert_eq!(v["design"]["CAP-01"]["anchors"]["CAP-01#6"]["tests"][0], "crates/a/src/lib.rs:6 t");
        assert_eq!(v["uncovered_code_anchors"][0], "CAP-01#7");
        assert_eq!(v["violations_by_rule"]["R5"], 1);
        assert_eq!(v["functions"]["code"]["tagged"], 2);
        assert_eq!(v["ok"], false);
        let s = summary(&a);
        assert!(s.contains("Code fns        2 (2 tagged)"), "{s}");
        assert!(s.contains("CAP-01#7  (first cited by crates/a/src/lib.rs:4 uncovered)"), "{s}");
        assert!(s.ends_with("RESULT: FAIL (1 violations)\n"), "{s}");
    }
}
