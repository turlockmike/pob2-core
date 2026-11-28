//! Decoding of mods in the oracle snapshot JSON form (`{name, type, value, flags, keywordFlags,
//! source, tags: [...]}`), used by the tree adapter (allocated-node mod lists captured from
//! PoB2) and by parity tests. The array-of-tags form is rewritten into PoB's table form
//! (`[1..n] = tags`) and decoded losslessly through [`pob2_mods::Mod::from_lit`].

use pob2_mods::lit::Lit;
use pob2_mods::Mod;
use serde_json::{Map, Value as J};

/// Rewrite one oracle mod object (and a wrapped `value.mod`) into PoB table form.
// @spec CAP-03#4.1, CAP-08#4
fn to_table_form(v: &J) -> J {
    let Some(o) = v.as_object() else { return v.clone() };
    let mut out = Map::new();
    for (k, x) in o {
        match k.as_str() {
            "tags" => {
                for (i, t) in x.as_array().into_iter().flatten().enumerate() {
                    out.insert((i + 1).to_string(), t.clone());
                }
            }
            "value" => {
                let inner = match x.as_object() {
                    Some(vo) if vo.contains_key("mod") => {
                        let mut vo2 = vo.clone();
                        if let Some(m) = vo.get("mod") {
                            vo2.insert("mod".into(), to_table_form(m));
                        }
                        J::Object(vo2)
                    }
                    _ => x.clone(),
                };
                out.insert(k.clone(), inner);
            }
            _ => {
                out.insert(k.clone(), x.clone());
            }
        }
    }
    J::Object(out)
}

/// Decode one oracle-snapshot mod; `source` becomes the mod's source label.
// @spec CAP-03#4.1, CAP-08#4
pub fn mod_from_oracle_json(v: &J) -> Option<Mod> {
    let lit = Lit::from_json(&to_table_form(v));
    let mut m = Mod::from_lit(&lit)?;
    if m.source_label.is_none() {
        m.source_label = v.get("source").and_then(J::as_str).map(str::to_string);
    }
    Some(m)
}

/// Decode a list of oracle-snapshot mods, skipping malformed entries.
// @spec CAP-03#4.1, CAP-08#4
pub fn mods_from_oracle_json(v: &J) -> Vec<Mod> {
    v.as_array().into_iter().flatten().filter_map(mod_from_oracle_json).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_mods::{ModKind, ModValue, TagKind};

    // @spec CAP-03#4.1, CAP-08#4
    #[test]
    fn oracle_mod_json_decodes_tags_wrappers_and_sources() {
        let j = serde_json::json!({"flags": 0, "keywordFlags": 0, "name": "ManaCost", "source": "Tree:17788",
            "tags": [{"neg": true, "type": "Condition", "var": "HaveEnergyShield"}], "type": "MORE", "value": 50});
        let m = mod_from_oracle_json(&j).unwrap();
        assert_eq!(m.kind, ModKind::More);
        assert_eq!(m.tags[0].kind, Some(TagKind::Condition));
        assert!(m.tags[0].flag("neg"));
        assert_eq!(m.source_label.as_deref(), Some("Tree:17788"));
        let w = serde_json::json!([{"flags": 0, "keywordFlags": 0, "name": "ExtraAura", "tags": [], "type": "LIST",
            "value": {"mod": {"flags": 0, "keywordFlags": 0, "name": "Condition:UnholyMight", "type": "FLAG", "value": true}}}, 5]);
        let list = mods_from_oracle_json(&w);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].inner().map(|i| i.value.clone()), Some(ModValue::Bool(true)));
    }
}
