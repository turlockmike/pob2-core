//! Declarative templates for PoB2's Lua-function parser rules (CAP-03 §6.2).
//!
//! `gen/extract_rules.lua` compiles every function rule in `specialModList`, `modTagList` and
//! `preFlagList` into a template over the pattern's captures: literals, exact affine numeric
//! forms, capture-string transforms, tables, and switches over a string capture (with shared
//! key→value tables). This module decodes those templates and evaluates them; evaluation is a
//! pure function of the captures, so the parser needs no Lua runtime.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value as J;

use crate::lit::{Lit, LitTable};

/// Numeric template operator (`extract_rules.lua` `eval_num`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumOp {
    /// `(Σ cᵢ·xᵢ + Σ cᵢⱼ·(xᵢ·xⱼ) + b) / d [/ x_div]`
    Rat,
    /// `b + Σ xᵢ·cᵢ` (accumulated in capture order)
    Mul,
    /// `floor(rat)`
    Floor,
    /// `ceil(rat)`
    Ceil,
}

/// Capture-string transform (PoB's `firstToUpper`, `combineToUpper`, title case, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StrTr {
    Id,
    Upper,
    First,
    Title,
    Camel,
    NoSpace,
    FirstNoSpace,
}

/// One part of a string template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StrPart {
    Lit(String),
    Cap { cap: usize, tr: StrTr },
}

/// Table key of a template field: array index (1-based) or string key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Key {
    Index(usize),
    Name(String),
}

/// A compiled rule template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Tpl {
    Lit(Lit),
    /// Numeric form: linear terms `c`, product terms `c2` (`(i, j, cᵢⱼ)`, e.g. `num*var/100`),
    /// offset `b`, denominator `d` and an optional capture divisor `div` (e.g. `1000 / num`).
    Num { op: NumOp, c: Vec<(usize, f64)>, c2: Vec<(usize, usize, f64)>, b: f64, d: f64, div: Option<usize> },
    Str(Vec<StrPart>),
    Tbl(Vec<(Key, Tpl)>),
    Switch { cap: usize, cases: BTreeMap<String, Tpl>, group: Option<(String, Box<Tpl>)>, default: Box<Tpl> },
    /// Lookup of the enclosing switch key in a shared table.
    Map(String),
    /// The rule fails for this input (PoB's function errored or was not reproducible).
    Fail,
}

/// Why a template could not produce a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    /// A `fail` template was reached.
    Fail,
    /// Arithmetic on a missing / non-numeric capture (a Lua runtime error in PoB).
    BadNumber(usize),
    /// Malformed template data.
    Malformed(String),
}

/// Decode a template from the rules JSON.
// @spec CAP-03#6.2
pub fn decode(v: &J) -> Result<Tpl, String> {
    let o = v.as_object().ok_or("template is not an object")?;
    let kind = o.get("$tpl").and_then(J::as_str).ok_or("template without $tpl")?;
    Ok(match kind {
        "lit" => Tpl::Lit(lit_value(o.get("v").unwrap_or(&J::Null))),
        "num" => {
            let op = match o.get("op").and_then(J::as_str) {
                Some("rat") => NumOp::Rat,
                Some("mul") => NumOp::Mul,
                Some("floor") => NumOp::Floor,
                Some("ceil") => NumOp::Ceil,
                other => return Err(format!("unknown num op {other:?}")),
            };
            let mut c: Vec<(usize, f64)> = Vec::new();
            if let Some(J::Object(m)) = o.get("c") {
                for (k, x) in m {
                    let i: usize = k.parse().map_err(|_| format!("bad coefficient key {k}"))?;
                    c.push((i, num(x)?));
                }
            }
            c.sort_by_key(|p| p.0);
            let mut c2 = Vec::new();
            if let Some(J::Array(a)) = o.get("c2") {
                for q in a {
                    let q = q.as_array().filter(|q| q.len() == 3).ok_or("product term is not [i, j, c]")?;
                    let idx = |x: &J| x.as_u64().map(|i| i as usize).ok_or_else(|| "bad product index".to_string());
                    c2.push((idx(&q[0])?, idx(&q[1])?, num(&q[2])?));
                }
            }
            let b = o.get("b").map(num).transpose()?.unwrap_or(0.0);
            let d = o.get("d").map(num).transpose()?.unwrap_or(1.0);
            let div = match o.get("div") {
                None | Some(J::Null) => None,
                Some(x) => Some(x.as_u64().ok_or("bad divisor capture")? as usize),
            };
            Tpl::Num { op, c, c2, b, d, div }
        }
        "str" => {
            let mut parts = Vec::new();
            for p in o.get("parts").and_then(J::as_array).ok_or("str template without parts")? {
                match p {
                    J::String(s) => parts.push(StrPart::Lit(s.clone())),
                    J::Object(m) => {
                        let cap = m.get("cap").and_then(J::as_u64).ok_or("str part without cap")? as usize;
                        let tr = match m.get("tr").and_then(J::as_str) {
                            Some("id") => StrTr::Id,
                            Some("upper") => StrTr::Upper,
                            Some("first") => StrTr::First,
                            Some("title") => StrTr::Title,
                            Some("camel") => StrTr::Camel,
                            Some("nospace") => StrTr::NoSpace,
                            Some("firstnospace") => StrTr::FirstNoSpace,
                            other => return Err(format!("unknown transform {other:?}")),
                        };
                        parts.push(StrPart::Cap { cap, tr });
                    }
                    _ => return Err("bad str part".into()),
                }
            }
            Tpl::Str(parts)
        }
        "tbl" => Tpl::Tbl(fields(o.get("fields").unwrap_or(&J::Null))?),
        "switch" => {
            let cap = o.get("cap").and_then(J::as_u64).ok_or("switch without cap")? as usize;
            let mut cases = BTreeMap::new();
            if let Some(J::Object(m)) = o.get("cases") {
                for (k, x) in m {
                    cases.insert(k.clone(), decode(x)?);
                }
            }
            let group = match o.get("group") {
                Some(J::Object(g)) => {
                    let keys = g.get("keys").and_then(J::as_str).ok_or("group without keys")?.to_string();
                    Some((keys, Box::new(decode(g.get("body").ok_or("group without body")?)?)))
                }
                _ => None,
            };
            let default = Box::new(match o.get("default") {
                Some(d) => decode(d)?,
                None => Tpl::Fail,
            });
            Tpl::Switch { cap, cases, group, default }
        }
        "map" => Tpl::Map(o.get("table").and_then(J::as_str).ok_or("map without table")?.to_string()),
        "fail" => Tpl::Fail,
        other => return Err(format!("unknown template kind {other}")),
    })
}

/// `"$nil"` → nil, otherwise the exporter's JSON convention.
// @spec CAP-03#6.2
pub fn lit_value(v: &J) -> Lit {
    match v {
        J::String(s) if s == "$nil" => Lit::Nil,
        other => Lit::from_json(other),
    }
}

// @spec CAP-03#6.2
fn num(v: &J) -> Result<f64, String> {
    match v {
        J::Number(n) => n.as_f64().ok_or_else(|| "bad number".to_string()),
        J::Object(_) => Lit::from_json(v).as_f64().ok_or_else(|| "bad number".to_string()),
        _ => Err("expected number".into()),
    }
}

// @spec CAP-03#6.2
fn fields(v: &J) -> Result<Vec<(Key, Tpl)>, String> {
    let mut out = Vec::new();
    match v {
        J::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                out.push((Key::Index(i + 1), decode(x)?));
            }
        }
        J::Object(m) => {
            for (k, x) in m {
                let key = match k.parse::<usize>() {
                    Ok(i) if i >= 1 && *k == i.to_string() => Key::Index(i),
                    _ => Key::Name(k.clone()),
                };
                out.push((key, decode(x)?));
            }
        }
        J::Null => {}
        _ => return Err("bad tbl fields".into()),
    }
    Ok(out)
}

/// Lua `tonumber` on a capture string (decimal forms accepted by `strtod`, surrounding spaces ok).
// @spec CAP-03#6.2
pub fn lua_tonumber(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'));
    if t.is_empty() {
        return None;
    }
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        let v = u64::from_str_radix(hex, 16).ok()? as f64;
        return Some(if t.starts_with('-') { -v } else { v });
    }
    let ok = body.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
        || matches!(body.to_ascii_lowercase().as_str(), "inf" | "infinity" | "nan");
    if !ok {
        return None;
    }
    t.parse::<f64>().ok()
}

/// Number value of a capture (Lua `tonumber(cap)`).
// @spec CAP-03#6.2
pub fn cap_number(c: Option<&Lit>) -> Option<f64> {
    match c? {
        Lit::Num(n) => Some(*n),
        Lit::Str(s) => lua_tonumber(s),
        _ => None,
    }
}

/// `str:gsub("^%l", string.upper)`.
// @spec CAP-03#6.2
pub fn first_to_upper(s: &str) -> String {
    let mut b = s.as_bytes().to_vec();
    if let Some(c) = b.first_mut() {
        if c.is_ascii_lowercase() {
            *c = c.to_ascii_uppercase();
        }
    }
    String::from_utf8_lossy(&b).into_owned()
}

/// PoB `combineToUpper(str)`: split on whitespace runs, upper-case each word's first letter, join.
// @spec CAP-03#6.2
pub fn combine_to_upper(s: &str) -> String {
    s.split([' ', '\t', '\n', '\r', '\x0b', '\x0c']).filter(|w| !w.is_empty()).map(first_to_upper).collect()
}

/// Apply a capture transform.
// @spec CAP-03#6.2
pub fn transform(s: &str, tr: StrTr) -> String {
    match tr {
        StrTr::Id => s.to_string(),
        StrTr::Upper => s.to_ascii_uppercase(),
        StrTr::First => first_to_upper(s),
        StrTr::Title => {
            let mut b = first_to_upper(s).into_bytes();
            for i in 1..b.len() {
                if b[i - 1] == b' ' && b[i].is_ascii_lowercase() {
                    b[i] = b[i].to_ascii_uppercase();
                }
            }
            String::from_utf8_lossy(&b).into_owned()
        }
        StrTr::Camel => combine_to_upper(s),
        StrTr::NoSpace => s.replace(' ', ""),
        StrTr::FirstNoSpace => first_to_upper(s).replace(' ', ""),
    }
}

/// Evaluation context: captures (1-based in templates) and the shared tables.
pub struct Ctx<'a> {
    pub caps: &'a [Lit],
    pub tables: &'a HashMap<String, Lit>,
}

impl Ctx<'_> {
    /// Capture `i` (1-based).
    // @spec CAP-03#6.2
    fn cap(&self, i: usize) -> Option<&Lit> {
        self.caps.get(i.wrapping_sub(1)).filter(|c| !c.is_nil())
    }
}

/// Evaluate a template against captures.
// @spec CAP-03#6.2
pub fn eval(t: &Tpl, cx: &Ctx<'_>) -> Result<Lit, EvalError> {
    eval_in(t, cx, None)
}

// @spec CAP-03#6.2
fn eval_in(t: &Tpl, cx: &Ctx<'_>, key: Option<&str>) -> Result<Lit, EvalError> {
    match t {
        Tpl::Lit(l) => Ok(l.clone()),
        Tpl::Num { op, c, c2, b, d, div } => {
            let x = |i: usize| cap_number(cx.cap(i)).ok_or(EvalError::BadNumber(i));
            Ok(match op {
                NumOp::Mul => {
                    let mut v = *b;
                    for &(i, k) in c {
                        // `xs[i] * c + v` in eval_num; IEEE addition commutes, so `+=` is identical
                        v += x(i)? * k;
                    }
                    v
                }
                _ => {
                    // same operand order as extract_rules.lua `eval_num` (bit-identical results)
                    let mut s = 0.0;
                    for &(i, k) in c {
                        s += k * x(i)?;
                    }
                    for &(i, j, k) in c2 {
                        s += k * (x(i)? * x(j)?);
                    }
                    s += *b;
                    let mut v = s / *d;
                    if let Some(i) = div {
                        v /= x(*i)?;
                    }
                    match op {
                        NumOp::Floor => libm::floor(v),
                        NumOp::Ceil => libm::ceil(v),
                        _ => v,
                    }
                }
            }
            .into())
        }
        Tpl::Str(parts) => {
            let mut out = String::new();
            for p in parts {
                match p {
                    StrPart::Lit(s) => out.push_str(s),
                    StrPart::Cap { cap, tr } => match cx.cap(*cap) {
                        Some(Lit::Str(s)) => out.push_str(&transform(s, *tr)),
                        Some(Lit::Num(n)) => out.push_str(&transform(&lua_num_str(*n), *tr)),
                        _ => return Err(EvalError::Malformed(format!("missing capture {cap}"))),
                    },
                }
            }
            Ok(Lit::Str(out))
        }
        Tpl::Tbl(fields) => {
            let mut ints: BTreeMap<usize, Lit> = BTreeMap::new();
            let mut t = LitTable::new();
            for (k, sub) in fields {
                let v = eval_in(sub, cx, key)?;
                if v.is_nil() {
                    continue;
                }
                match k {
                    Key::Index(i) => {
                        ints.insert(*i, v);
                    }
                    Key::Name(n) => {
                        t.map.insert(n.clone(), v);
                    }
                }
            }
            let mut next = 1;
            for (i, v) in ints {
                if i == next {
                    t.seq.push(v);
                    next += 1;
                } else {
                    t.map.insert(i.to_string(), v);
                }
            }
            Ok(Lit::Table(t))
        }
        Tpl::Switch { cap, cases, group, default } => {
            let k = match cx.cap(*cap) {
                Some(Lit::Str(s)) => Some(s.as_str()),
                _ => None,
            };
            if let Some(k) = k {
                if let Some(c) = cases.get(k) {
                    return eval_in(c, cx, Some(k));
                }
                if let Some((keys, body)) = group {
                    if cx.tables.get(keys).and_then(|t| t.get(k)).is_some_and(Lit::truthy) {
                        return eval_in(body, cx, Some(k));
                    }
                }
            }
            eval_in(default, cx, k)
        }
        Tpl::Map(table) => {
            let k = key.ok_or_else(|| EvalError::Malformed("map outside switch".into()))?;
            let tbl = cx.tables.get(table).ok_or_else(|| EvalError::Malformed(format!("unknown table {table}")))?;
            Ok(match tbl.get(k) {
                Some(Lit::Str(s)) if s == "$nil" => Lit::Nil,
                Some(v) => v.clone(),
                None => Lit::Nil,
            })
        }
        Tpl::Fail => Err(EvalError::Fail),
    }
}

/// Lua's `tostring(number)` (`%.14g`).
// @spec CAP-03#6.2
pub fn lua_num_str(n: f64) -> String {
    if n.is_nan() {
        return if n.is_sign_negative() { "-nan".into() } else { "nan".into() };
    }
    if n.is_infinite() {
        return if n > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if n == n.trunc() && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    fmt_g14(n)
}

/// C `printf("%.14g")`.
// @spec CAP-03#6.2, CAP-03#11.1
pub fn fmt_g14(n: f64) -> String {
    if n == 0.0 {
        return if n.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let e = format!("{:.13e}", n);
    let (mant, exp) = e.split_once('e').expect("exponent form");
    let exp: i32 = exp.parse().expect("exponent");
    if (-4..14).contains(&exp) {
        let decimals = (13 - exp).max(0) as usize;
        let s = format!("{:.*}", decimals, n);
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
        s
    } else {
        let m = if mant.contains('.') { mant.trim_end_matches('0').trim_end_matches('.') } else { mant };
        format!("{}e{}{:02}", m, if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // @spec CAP-03#6.2
    #[test]
    fn templates_decode_and_evaluate_like_the_lua_rules() {
        let tables: HashMap<String, Lit> = [
            ("keys".to_string(), Lit::from_json(&json!({"fire": true, "cold": true}))),
            ("ids".to_string(), Lit::from_json(&json!({"fire": "Fire", "cold": "$nil"}))),
        ]
        .into_iter()
        .collect();
        let t = decode(&json!({"$tpl": "tbl", "fields": [{"$tpl": "tbl", "fields": {
            "name": {"$tpl": "str", "parts": ["Damage", {"cap": 2, "tr": "camel"}]},
            "value": {"$tpl": "num", "op": "rat", "c": {"1": 1}, "b": 0, "d": 100},
            "type": {"$tpl": "lit", "v": "INC"},
            "gone": {"$tpl": "lit", "v": "$nil"},
            "1": {"$tpl": "switch", "cap": 3, "cases": {"x": {"$tpl": "lit", "v": 1}},
                  "group": {"keys": "keys", "body": {"$tpl": "map", "table": "ids"}}, "default": {"$tpl": "fail"}}}}]}))
        .unwrap();
        let caps = [Lit::Str("25".into()), Lit::Str("fire and ice".into()), Lit::Str("fire".into())];
        let cx = Ctx { caps: &caps, tables: &tables };
        let v = eval(&t, &cx).unwrap();
        let m = v.as_table().unwrap().at(1).unwrap();
        assert_eq!(m.get("name").and_then(Lit::as_str), Some("DamageFireAndIce"));
        assert_eq!(m.get("value").and_then(Lit::as_f64), Some(0.25));
        assert!(m.get("gone").is_none());
        assert_eq!(m.as_table().unwrap().at(1).and_then(Lit::as_str), Some("Fire"));
        // group key mapped to nil drops the field; unknown key hits the fail default
        let caps2 = [Lit::Str("1".into()), Lit::Str("a".into()), Lit::Str("cold".into())];
        let v2 = eval(&t, &Ctx { caps: &caps2, tables: &tables }).unwrap();
        assert!(v2.as_table().unwrap().at(1).unwrap().as_table().unwrap().seq.is_empty());
        let caps3 = [Lit::Str("1".into()), Lit::Str("a".into()), Lit::Str("lightning".into())];
        assert_eq!(eval(&t, &Ctx { caps: &caps3, tables: &tables }), Err(EvalError::Fail));
        // numeric operators and bad numbers
        let fl = decode(&json!({"$tpl": "num", "op": "floor", "c": {"1": 1}, "b": 0, "d": 3})).unwrap();
        assert_eq!(eval(&fl, &cx).unwrap().as_f64(), Some(8.0));
        let ce = decode(&json!({"$tpl": "num", "op": "ceil", "c": {"1": 1}, "b": 0, "d": 3})).unwrap();
        assert_eq!(eval(&ce, &cx).unwrap().as_f64(), Some(9.0));
        let mu = decode(&json!({"$tpl": "num", "op": "mul", "c": {"1": 0.5}, "b": 1})).unwrap();
        assert_eq!(eval(&mu, &cx).unwrap().as_f64(), Some(13.5));
        // product terms and capture divisor: Warcry `num*var/100`, Rampage `limit = 1000 / num`
        let prod = decode(&json!({"$tpl": "num", "op": "rat", "c": [], "c2": [[1, 3, 1]], "b": 0, "d": 100})).unwrap();
        let caps_p = [Lit::Str("15".into()), Lit::Nil, Lit::Str("3".into())];
        assert_eq!(eval(&prod, &Ctx { caps: &caps_p, tables: &tables }).unwrap().as_f64(), Some(0.45));
        let rdiv = decode(&json!({"$tpl": "num", "op": "rat", "c": [], "b": 1000, "d": 1, "div": 1})).unwrap();
        let caps_r = [Lit::Str("15".into())];
        assert_eq!(eval(&rdiv, &Ctx { caps: &caps_r, tables: &tables }).unwrap().as_f64(), Some(1000.0 / 15.0));
        assert!(decode(&json!({"$tpl": "num", "op": "rat", "c2": [[1, 2]]})).is_err());
        let bad = decode(&json!({"$tpl": "num", "op": "rat", "c": {"2": 1}, "b": 0, "d": 1})).unwrap();
        assert_eq!(eval(&bad, &cx), Err(EvalError::BadNumber(2)));
        assert!(decode(&json!({"$tpl": "nope"})).is_err());
        assert!(matches!(eval(&Tpl::Map("ids".into()), &cx), Err(EvalError::Malformed(_))));
    }

    // @spec CAP-03#6.2, CAP-03#11.1
    #[test]
    fn lua_string_and_number_helpers() {
        assert_eq!(lua_tonumber(" +5 "), Some(5.0));
        assert_eq!(lua_tonumber("5."), Some(5.0));
        assert_eq!(lua_tonumber(".5"), Some(0.5));
        assert_eq!(lua_tonumber("0x10"), Some(16.0));
        assert_eq!(lua_tonumber("1.2.3"), None);
        assert_eq!(lua_tonumber("fire"), None);
        assert_eq!(lua_tonumber(""), None);
        assert_eq!(cap_number(Some(&Lit::Num(3.0))), Some(3.0));
        assert_eq!(transform("cold snap", StrTr::Title), "Cold Snap");
        assert_eq!(transform("cold snap", StrTr::Camel), "ColdSnap");
        assert_eq!(transform("cold snap", StrTr::FirstNoSpace), "Coldsnap");
        assert_eq!(transform("cold snap", StrTr::NoSpace), "coldsnap");
        assert_eq!(transform("cold", StrTr::Upper), "COLD");
        assert_eq!(transform("cold", StrTr::First), "Cold");
        assert_eq!(transform("cold", StrTr::Id), "cold");
        assert_eq!(combine_to_upper("  a  b "), "AB");
        assert_eq!(lua_num_str(5.0), "5");
        assert_eq!(fmt_g14(0.1 + 0.2), "0.3");
        assert_eq!(fmt_g14(1.0 / 3.0), "0.33333333333333");
        assert_eq!(fmt_g14(1e20), "1e+20");
        assert_eq!(fmt_g14(-0.0), "-0");
        assert_eq!(lua_num_str(f64::INFINITY), "inf");
        assert_eq!(lua_num_str(2.5), "2.5");
        assert_eq!(lit_value(&json!("$nil")), Lit::Nil);
    }
}
