//! Shared helpers: repo paths, the real 0.5 pack, and a small JSON Schema validator covering
//! the keywords `generate_schema` emits ($ref, type, properties, required,
//! additionalProperties, items, anyOf, oneOf, enum, const, minimum, maximum).
#![allow(dead_code)]

use serde_json::Value;
use std::path::PathBuf;
use std::sync::OnceLock;

// @spec CAP-11#15.4
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// @spec CAP-11#15.4
pub fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

// @spec CAP-11#15.4
pub fn read_json(rel: &str) -> Value {
    serde_json::from_str(&read(rel)).unwrap()
}

/// `packs/poe2-0_5.pack` (gitignored; built by `pob2-pack build`). Missing ⇒ loud failure.
// @spec CAP-12#6.4
pub fn pack() -> &'static pob2_data::Pack {
    static PACK: OnceLock<pob2_data::Pack> = OnceLock::new();
    PACK.get_or_init(|| {
        let p = repo_root().join("packs/poe2-0_5.pack");
        pob2_data::Pack::open(&p).unwrap_or_else(|e| {
            panic!("cannot open {}: {e}; build it with `cargo run --release -p pob2-pack -- build --fork vendor/PathOfBuilding-PoE2 --ir-out packs/ir --out packs/poe2-0_5.pack --coverage packs/coverage.json`", p.display())
        })
    })
}

// @spec CAP-12#6.4
pub fn moonlaif() -> &'static pob2_model::BuildDoc {
    static DOC: OnceLock<pob2_model::BuildDoc> = OnceLock::new();
    DOC.get_or_init(|| pob2_model::import(&read("fixtures/moonlaif.char.json"), Some(pack()), &Default::default()).unwrap())
}

// @spec CAP-11#15.4
pub fn full_schema() -> &'static Value {
    static S: OnceLock<Value> = OnceLock::new();
    S.get_or_init(|| pob2_sdk::generate_schema(None))
}

/// Validate `v` against `$defs/<def>` of `doc`; returns the list of violations.
// @spec CAP-11#15.4
pub fn validate_def(doc: &Value, def: &str, v: &Value) -> Vec<String> {
    let mut errs = Vec::new();
    let schema = doc["$defs"].get(def).unwrap_or_else(|| panic!("no $defs/{def}"));
    check(doc, schema, v, "$", &mut errs);
    errs
}

// @spec CAP-11#15.4
pub fn assert_valid(def: &str, v: &Value) {
    let errs = validate_def(full_schema(), def, v);
    assert!(errs.is_empty(), "{def} schema violations: {errs:#?}\nvalue: {v}");
}

// @spec CAP-11#15.4
fn type_ok(t: &str, v: &Value) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "number" => v.is_number(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        other => panic!("validator: unknown type {other}"),
    }
}

// @spec CAP-11#15.4
pub fn check(doc: &Value, schema: &Value, v: &Value, path: &str, errs: &mut Vec<String>) {
    let s = match schema {
        Value::Bool(true) => return,
        Value::Bool(false) => {
            errs.push(format!("{path}: false schema"));
            return;
        }
        Value::Object(s) => s,
        _ => panic!("validator: bad schema at {path}"),
    };
    for k in s.keys() {
        let known = [
            "$ref", "type", "properties", "required", "additionalProperties", "items", "anyOf", "oneOf", "enum", "const",
            "minimum", "maximum", "format", "description", "default", "title", "$schema",
        ];
        assert!(known.contains(&k.as_str()) || k.starts_with("x-pob2-") || k == "$defs", "validator: unsupported keyword {k}");
    }
    if let Some(r) = s.get("$ref").and_then(Value::as_str) {
        let name = r.strip_prefix("#/$defs/").unwrap_or_else(|| panic!("validator: non-local ref {r}"));
        let target = doc["$defs"].get(name).unwrap_or_else(|| panic!("dangling $ref {r}"));
        check(doc, target, v, path, errs);
    }
    if let Some(t) = s.get("type") {
        let ok = match t {
            Value::String(t) => type_ok(t, v),
            Value::Array(ts) => ts.iter().any(|t| type_ok(t.as_str().unwrap(), v)),
            _ => panic!("validator: bad type"),
        };
        if !ok {
            errs.push(format!("{path}: expected type {t}, got {v}"));
            return;
        }
    }
    if let Some(c) = s.get("const") {
        if c != v {
            errs.push(format!("{path}: expected const {c}, got {v}"));
        }
    }
    if let Some(e) = s.get("enum").and_then(Value::as_array) {
        if !e.contains(v) {
            errs.push(format!("{path}: {v} not in enum {e:?}"));
        }
    }
    if let (Some(m), Some(n)) = (s.get("minimum").and_then(Value::as_f64), v.as_f64()) {
        if n < m {
            errs.push(format!("{path}: {n} < minimum {m}"));
        }
    }
    if let (Some(m), Some(n)) = (s.get("maximum").and_then(Value::as_f64), v.as_f64()) {
        if n > m {
            errs.push(format!("{path}: {n} > maximum {m}"));
        }
    }
    if let Some(alts) = s.get("anyOf").and_then(Value::as_array) {
        if !alts.iter().any(|a| {
            let mut e = Vec::new();
            check(doc, a, v, path, &mut e);
            e.is_empty()
        }) {
            errs.push(format!("{path}: matches no anyOf alternative: {v}"));
        }
    }
    if let Some(alts) = s.get("oneOf").and_then(Value::as_array) {
        let n = alts
            .iter()
            .filter(|a| {
                let mut e = Vec::new();
                check(doc, a, v, path, &mut e);
                e.is_empty()
            })
            .count();
        if n != 1 {
            errs.push(format!("{path}: matches {n} oneOf alternatives: {v}"));
        }
    }
    if let Some(obj) = v.as_object() {
        let props = s.get("properties").and_then(Value::as_object);
        for req in s.get("required").and_then(Value::as_array).into_iter().flatten() {
            let k = req.as_str().unwrap();
            if !obj.contains_key(k) {
                errs.push(format!("{path}: missing required {k}"));
            }
        }
        for (k, val) in obj {
            match props.and_then(|p| p.get(k)) {
                Some(ps) => check(doc, ps, val, &format!("{path}.{k}"), errs),
                None => match s.get("additionalProperties") {
                    Some(Value::Bool(false)) => errs.push(format!("{path}: unexpected property {k}")),
                    Some(ap @ Value::Object(_)) => check(doc, ap, val, &format!("{path}.{k}"), errs),
                    _ => {}
                },
            }
        }
    }
    if let (Some(items), Some(arr)) = (s.get("items"), v.as_array()) {
        for (i, x) in arr.iter().enumerate() {
            check(doc, items, x, &format!("{path}[{i}]"), errs);
        }
    }
}
