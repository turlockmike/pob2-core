//! `Lit`: a lossless model of the Lua values PoB2 stores inside mods (tag parameters, LIST
//! payloads, parser rule tables). Lua tables have an array part and a hash part; `LitTable`
//! keeps both, with the hash part in a `BTreeMap` so iteration order is deterministic (C2).
//!
//! JSON convention (shared with the pack exporter, CAP-01): a pure sequence is a JSON array, any
//! other table is an object whose array-part keys are `"1"`, `"2"`, …; non-finite numbers are
//! `{"$num": "inf" | "-inf" | "nan"}`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// One Lua value.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum Lit {
    #[default]
    Nil,
    Bool(bool),
    Num(f64),
    Str(String),
    Table(LitTable),
}

/// A Lua table: array part `seq` (indices 1..=n) plus a sorted hash part `map`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LitTable {
    pub seq: Vec<Lit>,
    pub map: BTreeMap<String, Lit>,
}

impl LitTable {
    /// Empty table.
    // @spec CAP-03#4.2
    pub fn new() -> Self {
        Self::default()
    }

    /// Field lookup by string key (`t.key`).
    // @spec CAP-03#4.2
    pub fn get(&self, key: &str) -> Option<&Lit> {
        self.map.get(key).filter(|v| !v.is_nil())
    }

    /// Set a string-keyed field; `Nil` removes it (Lua assignment semantics).
    // @spec CAP-03#4.2
    pub fn set(&mut self, key: &str, v: Lit) {
        if v.is_nil() {
            self.map.remove(key);
        } else {
            self.map.insert(key.to_string(), v);
        }
    }

    /// Array element `t[i]` (1-based).
    // @spec CAP-03#4.2
    pub fn at(&self, i: usize) -> Option<&Lit> {
        if i == 0 {
            return None;
        }
        self.seq.get(i - 1).filter(|v| !v.is_nil())
    }

    /// `true` when the table has neither array nor hash entries.
    // @spec CAP-03#4.2
    pub fn is_empty(&self) -> bool {
        self.seq.is_empty() && self.map.is_empty()
    }

    /// Builder: add a string-keyed field.
    // @spec CAP-03#4.2
    pub fn with(mut self, key: &str, v: impl Into<Lit>) -> Self {
        self.set(key, v.into());
        self
    }
}

impl Lit {
    /// `true` for `Nil`.
    // @spec CAP-03#4.2
    pub fn is_nil(&self) -> bool {
        matches!(self, Lit::Nil)
    }

    /// Lua truthiness: everything except `nil` and `false`.
    // @spec CAP-03#4.2
    pub fn truthy(&self) -> bool {
        !matches!(self, Lit::Nil | Lit::Bool(false))
    }

    /// Number value, if this is a number.
    // @spec CAP-03#4.2
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Lit::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// String value, if this is a string.
    // @spec CAP-03#4.2
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Lit::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Boolean value, if this is a boolean.
    // @spec CAP-03#4.2
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Lit::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Table value, if this is a table.
    // @spec CAP-03#4.2
    pub fn as_table(&self) -> Option<&LitTable> {
        match self {
            Lit::Table(t) => Some(t),
            _ => None,
        }
    }

    /// Mutable table value, if this is a table.
    // @spec CAP-03#4.2
    pub fn as_table_mut(&mut self) -> Option<&mut LitTable> {
        match self {
            Lit::Table(t) => Some(t),
            _ => None,
        }
    }

    /// Field lookup on a table value (`v.key`); `None` for non-tables.
    // @spec CAP-03#4.2
    pub fn get(&self, key: &str) -> Option<&Lit> {
        self.as_table().and_then(|t| t.get(key))
    }

    /// Decode the exporter's JSON convention into a `Lit`.
    // @spec CAP-03#4.2, CAP-03#11.1
    pub fn from_json(v: &serde_json::Value) -> Lit {
        use serde_json::Value as J;
        match v {
            J::Null => Lit::Nil,
            J::Bool(b) => Lit::Bool(*b),
            J::Number(n) => Lit::Num(n.as_f64().unwrap_or(f64::NAN)),
            J::String(s) => Lit::Str(s.clone()),
            J::Array(a) => Lit::Table(LitTable { seq: a.iter().map(Lit::from_json).collect(), map: BTreeMap::new() }),
            J::Object(o) => {
                if o.len() == 1 {
                    if let Some(J::String(tag)) = o.get("$num") {
                        return Lit::Num(match tag.as_str() {
                            "inf" => f64::INFINITY,
                            "-inf" => f64::NEG_INFINITY,
                            _ => f64::NAN,
                        });
                    }
                }
                let mut t = LitTable::new();
                let mut ints: BTreeMap<usize, Lit> = BTreeMap::new();
                for (k, x) in o {
                    match k.parse::<usize>() {
                        Ok(i) if i >= 1 && k == &i.to_string() => {
                            ints.insert(i, Lit::from_json(x));
                        }
                        _ => {
                            t.map.insert(k.clone(), Lit::from_json(x));
                        }
                    }
                }
                // Consecutive 1..n integer keys form the array part; the rest stay hashed.
                let mut next = 1;
                for (i, x) in ints {
                    if i == next {
                        t.seq.push(x);
                        next += 1;
                    } else {
                        t.map.insert(i.to_string(), x);
                    }
                }
                Lit::Table(t)
            }
        }
    }

    /// Encode with the exporter's JSON convention (deterministic key order).
    // @spec CAP-03#4.2, CAP-03#11.1
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Lit::Nil => J::Null,
            Lit::Bool(b) => J::Bool(*b),
            Lit::Num(n) => num_json(*n),
            Lit::Str(s) => J::String(s.clone()),
            Lit::Table(t) => {
                if t.map.is_empty() {
                    J::Array(t.seq.iter().map(Lit::to_json).collect())
                } else {
                    let mut o = serde_json::Map::new();
                    for (i, x) in t.seq.iter().enumerate() {
                        if !x.is_nil() {
                            o.insert((i + 1).to_string(), x.to_json());
                        }
                    }
                    for (k, x) in &t.map {
                        o.insert(k.clone(), x.to_json());
                    }
                    J::Object(o)
                }
            }
        }
    }

    /// Structural equality used by the CAP-03 §11.1 cache-parity gate: numbers compare exactly
    /// (NaN equals NaN), tables compare by content with `nil` entries ignored.
    // @spec CAP-03#11.1
    pub fn same(&self, other: &Lit) -> bool {
        match (self, other) {
            (Lit::Num(a), Lit::Num(b)) => a == b || (a.is_nan() && b.is_nan()),
            (Lit::Table(a), Lit::Table(b)) => {
                let la = a.seq.iter().rposition(|x| !x.is_nil()).map_or(0, |i| i + 1);
                let lb = b.seq.iter().rposition(|x| !x.is_nil()).map_or(0, |i| i + 1);
                if la != lb {
                    return false;
                }
                if !a.seq[..la].iter().zip(&b.seq[..lb]).all(|(x, y)| x.same(y)) {
                    return false;
                }
                let ma = a.map.iter().filter(|(_, v)| !v.is_nil());
                let mb = b.map.iter().filter(|(_, v)| !v.is_nil());
                let (va, vb): (Vec<_>, Vec<_>) = (ma.collect(), mb.collect());
                va.len() == vb.len() && va.iter().zip(&vb).all(|((ka, xa), (kb, xb))| ka == kb && xa.same(xb))
            }
            _ => self == other,
        }
    }
}

/// JSON number with the exporter's non-finite convention.
// @spec CAP-03#4.2
fn num_json(n: f64) -> serde_json::Value {
    if n.is_finite() {
        if n == n.trunc() && n.abs() < 9.007_199_254_740_992e15 {
            serde_json::Value::from(n as i64)
        } else {
            serde_json::Number::from_f64(n).map_or(serde_json::Value::Null, serde_json::Value::Number)
        }
    } else {
        let tag = if n.is_nan() { "nan" } else if n > 0.0 { "inf" } else { "-inf" };
        serde_json::json!({ "$num": tag })
    }
}

impl From<f64> for Lit {
    // @spec CAP-03#4.2
    fn from(v: f64) -> Self {
        Lit::Num(v)
    }
}
impl From<bool> for Lit {
    // @spec CAP-03#4.2
    fn from(v: bool) -> Self {
        Lit::Bool(v)
    }
}
impl From<&str> for Lit {
    // @spec CAP-03#4.2
    fn from(v: &str) -> Self {
        Lit::Str(v.to_string())
    }
}
impl From<String> for Lit {
    // @spec CAP-03#4.2
    fn from(v: String) -> Self {
        Lit::Str(v)
    }
}
impl From<LitTable> for Lit {
    // @spec CAP-03#4.2
    fn from(v: LitTable) -> Self {
        Lit::Table(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#4.2, CAP-03#11.1
    #[test]
    fn json_roundtrip_keeps_array_and_hash_parts() {
        let j = serde_json::json!({"1": {"type": "Condition", "var": "X"}, "name": "Life", "value": {"$num": "inf"}});
        let l = Lit::from_json(&j);
        let t = l.as_table().unwrap();
        assert_eq!(t.seq.len(), 1);
        assert_eq!(t.get("value").unwrap().as_f64(), Some(f64::INFINITY));
        assert_eq!(l.to_json(), j);
        assert!(Lit::from_json(&serde_json::json!([1, 2])).same(&Lit::from_json(&serde_json::json!({"1": 1, "2": 2}))));
    }

    // @spec CAP-03#4.2
    #[test]
    fn table_set_nil_removes_and_truthiness_follows_lua() {
        let mut t = LitTable::new().with("a", 1.0).with("b", "x");
        t.set("a", Lit::Nil);
        assert!(t.get("a").is_none());
        assert!(t.at(1).is_none() && !t.is_empty());
        assert!(Lit::Num(0.0).truthy() && !Lit::Bool(false).truthy() && !Lit::Nil.truthy());
        assert_eq!(Lit::from(true).as_bool(), Some(true));
        assert_eq!(Lit::from(String::from("s")).as_str(), Some("s"));
        let mut v = Lit::from(LitTable::new());
        v.as_table_mut().unwrap().set("k", Lit::from(2.0));
        assert_eq!(v.get("k").and_then(Lit::as_f64), Some(2.0));
        assert_eq!(num_json(f64::NEG_INFINITY), serde_json::json!({"$num": "-inf"}));
    }
}
