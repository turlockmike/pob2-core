//! Generic, symbol-interned value tree for Raw IR content that the engine reads later
//! (skill levels and stat sets, constants, ModCache mod lists, config conditions, ...).
//! Keeping it lossless here is what makes "zero silent drops" checkable.

use crate::sym::{Interner, Sym, SymbolTable};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(Sym),
    Arr(Vec<Value>),
    /// Object with keys in the Raw IR's (bytewise sorted) order.
    Obj(Vec<(Sym, Value)>),
    /// Behavior hook id (`{"$hook": id}` in Raw IR).
    Hook(Sym),
}

impl Value {
    // @spec CAP-01#6
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    // @spec CAP-01#6
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Int(i) => Some(i as f64),
            Value::Num(f) => Some(f),
            _ => None,
        }
    }
    // @spec CAP-01#6
    pub fn as_sym(&self) -> Option<Sym> {
        match *self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    // @spec CAP-01#6
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }
    // @spec CAP-01#6
    pub fn as_arr(&self) -> &[Value] {
        match self {
            Value::Arr(a) => a,
            _ => &[],
        }
    }
    // @spec CAP-01#6
    pub fn as_obj(&self) -> &[(Sym, Value)] {
        match self {
            Value::Obj(o) => o,
            _ => &[],
        }
    }
    /// Field lookup by key text (objects are small; linear scan).
    // @spec CAP-01#6
    pub fn get<'a>(&'a self, syms: &SymbolTable, key: &str) -> Option<&'a Value> {
        self.as_obj().iter().find(|(k, _)| syms.get(*k) == key).map(|(_, v)| v)
    }

    /// Convert from serde_json (Raw IR). `{"$hook":id}` → Hook, `{"$num":"nan"|"inf"|"-inf"}` → Num.
    // @spec CAP-01#5.1
    pub fn from_json(v: &serde_json::Value, interner: &mut Interner) -> Value {
        match v {
            serde_json::Value::Null => Value::Null,
            serde_json::Value::Bool(b) => Value::Bool(*b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else if let Some(u) = n.as_u64() {
                    Value::Num(u as f64)
                } else {
                    Value::Num(n.as_f64().unwrap_or(f64::NAN))
                }
            }
            serde_json::Value::String(s) => Value::Str(interner.intern(s)),
            serde_json::Value::Array(a) => Value::Arr(a.iter().map(|x| Value::from_json(x, interner)).collect()),
            serde_json::Value::Object(o) => {
                if o.len() == 1 {
                    if let Some(serde_json::Value::String(h)) = o.get("$hook") {
                        return Value::Hook(interner.intern(h));
                    }
                    if let Some(serde_json::Value::String(t)) = o.get("$num") {
                        return Value::Num(match t.as_str() {
                            "inf" => f64::INFINITY,
                            "-inf" => f64::NEG_INFINITY,
                            _ => f64::NAN,
                        });
                    }
                }
                // serde_json::Map is a BTreeMap (no preserve_order feature): sorted, deterministic.
                Value::Obj(o.iter().map(|(k, x)| (interner.intern(k), Value::from_json(x, interner))).collect())
            }
        }
    }

    /// Convert back to JSON for inspection. Non-finite numbers use the Raw IR `$num` form.
    // @spec CAP-01#5.1
    pub fn to_json(&self, syms: &SymbolTable) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Value::Null => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Int(i) => J::from(*i),
            Value::Num(f) => {
                if f.is_finite() {
                    serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null)
                } else {
                    let tag = if f.is_nan() { "nan" } else if *f > 0.0 { "inf" } else { "-inf" };
                    serde_json::json!({ "$num": tag })
                }
            }
            Value::Str(s) => J::String(syms.get(*s).to_owned()),
            Value::Arr(a) => J::Array(a.iter().map(|x| x.to_json(syms)).collect()),
            Value::Obj(o) => {
                let mut m = serde_json::Map::new();
                for (k, v) in o {
                    m.insert(syms.get(*k).to_owned(), v.to_json(syms));
                }
                J::Object(m)
            }
            Value::Hook(h) => serde_json::json!({ "$hook": syms.get(*h) }),
        }
    }

    /// Number of nodes in the tree (coverage statistics).
    // @spec CAP-01#6
    pub fn node_count(&self) -> usize {
        match self {
            Value::Arr(a) => 1 + a.iter().map(Value::node_count).sum::<usize>(),
            Value::Obj(o) => 1 + o.iter().map(|(_, v)| v.node_count()).sum::<usize>(),
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec CAP-01#5.1, CAP-01#6
    fn json_roundtrip_with_hooks_and_nonfinite() {
        let src: serde_json::Value = serde_json::from_str(
            r#"{"a":[1,2.5,"x"],"f":{"$hook":"skills:X.preDamageFunc"},"n":{"$num":"inf"},"z":null}"#,
        )
        .unwrap();
        let mut i = Interner::new();
        let v = Value::from_json(&src, &mut i);
        let t = i.finish();
        assert!(matches!(v.get(&t, "f"), Some(Value::Hook(_))));
        assert_eq!(v.get(&t, "n").and_then(Value::as_f64), Some(f64::INFINITY));
        assert_eq!(v.to_json(&t), src);
        assert_eq!(v.node_count(), 8);
    }
}
