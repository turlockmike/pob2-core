//! Shared fixtures for pob2-tree integration tests: the real 0.5 Data Pack, the CAP-03 parser
//! rules and the oracle snapshots.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use pob2_data::Pack;
use pob2_mods::lit::Lit;
use pob2_mods::{Mod, ModParser};
use pob2_tree::{NodeCatalog, TreeContext};
use serde_json::{Map, Value as J};

// @spec CAP-04#10.1
pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `packs/poe2-0_5.pack` (built by `pob2-pack build`; gitignored, so a missing pack fails loudly).
// @spec CAP-04#10.1
pub fn pack() -> &'static Pack {
    static PACK: OnceLock<Pack> = OnceLock::new();
    PACK.get_or_init(|| {
        let path = repo().join("packs/poe2-0_5.pack");
        Pack::open(&path).unwrap_or_else(|e| panic!("cannot open {}: {e} (cargo run --release -p pob2-pack -- build ...)", path.display()))
    })
}

/// Parser from `packs/parser-rules.json`.
// @spec CAP-04#10.2
pub fn parser() -> &'static ModParser {
    static P: OnceLock<ModParser> = OnceLock::new();
    P.get_or_init(|| {
        let path = repo().join("packs/parser-rules.json");
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        ModParser::from_rules_json(&bytes).expect("rules load")
    })
}

/// Shared tree context for `0_5` (graph + parsed node catalog).
// @spec CAP-04#4.1, CAP-04#10.1
pub fn ctx() -> &'static Arc<TreeContext> {
    static C: OnceLock<Arc<TreeContext>> = OnceLock::new();
    C.get_or_init(|| Arc::new(TreeContext::new(pack(), "0_5", parser()).expect("tree 0_5")))
}

// @spec CAP-04#4.1
pub fn catalog() -> &'static NodeCatalog {
    &ctx().catalog
}

// @spec CAP-04#10.1
pub fn json(rel: &str) -> J {
    let path = repo().join(rel);
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).expect("fixture JSON")
}

// @spec CAP-04#10.1
pub fn text(rel: &str) -> String {
    let path = repo().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Import a fixture build (GGG JSON or PoB XML) against the pack.
// @spec CAP-04#10.1
pub fn doc(rel: &str) -> pob2_model::BuildDoc {
    pob2_model::import(&text(rel), Some(pack()), &Default::default()).expect("fixture imports")
}

/// The moonlaif phase-1 oracle tree probe.
// @spec CAP-04#10.1
pub fn moonlaif_oracle() -> &'static J {
    static O: OnceLock<J> = OnceLock::new();
    O.get_or_init(|| json("fixtures/snapshots/moonlaif.phase1.oracle.json")["probe"]["tree"].clone())
}

/// One adversarial build's tree probe for `variant`.
// @spec CAP-04#10.4, CAP-04#10.5
pub fn adversarial(build: &str, variant: &str) -> J {
    static O: OnceLock<J> = OnceLock::new();
    let all = O.get_or_init(|| json("fixtures/adversarial/phase1_adversarial.oracle.json"));
    all["builds"][build]["variants"][variant]["probe"]["tree"].clone()
}

/// Rewrite an oracle mod object (`tags: [...]`, wrapped `value.mod`) into PoB table form.
// @spec CAP-04#10.2
fn table_form(v: &J) -> J {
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
                        vo2.insert("mod".into(), table_form(&vo["mod"]));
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

/// Decode an oracle mod list.
// @spec CAP-04#10.2
pub fn oracle_mods(v: &J) -> Vec<Mod> {
    v.as_array().into_iter().flatten().map(|m| Mod::from_lit(&Lit::from_json(&table_form(m))).expect("oracle mod decodes")).collect()
}

/// Canonical comparable form of a mod (PoB table, source included).
// @spec CAP-04#10.2
pub fn canon(m: &Mod) -> String {
    format!("{:?}", m.to_lit().to_json())
}
