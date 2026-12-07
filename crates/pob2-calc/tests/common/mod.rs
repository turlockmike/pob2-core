//! Shared fixtures for the pob2-calc parity tests: the real 0.5 Data Pack, the parser and
//! config rule bytes, BuildDoc imports of moonlaif and the adversarial builds, and a test-side
//! CAP-04 adapter that fills [`TreeInput`] from the oracle's tree probe (allocated nodes with
//! PoB's own `node.modList` when captured, else the node stat lines parsed exactly like
//! `PassiveTree:ProcessStats`) plus a notable / keystone catalog parsed from the pack tree.
//! Only inputs come from the oracle files; every compared value is computed by the engine.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use pob2_calc::config::{ConfigContext, ConfigOverrides};
use pob2_calc::equipment::{equipment_state, EquipmentOptions, EquipmentState};
use pob2_calc::modjson::mods_from_oracle_json;
use pob2_calc::tree::{NodeKind, TreeInput};
use pob2_calc::{evaluate_phase1, BuildOptions, GameData, NodeInput, PerformOptions, Phase1Result, TreeData};
use pob2_data::Pack;
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use pob2_mods::{Mod, ModKind, ModParser, QueryConfig};
use serde_json::Value as J;

// @spec CAP-12#4
pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// File bytes under the repo root (loud failure with the generating command).
// @spec CAP-12#4
pub fn bytes(rel: &str) -> Vec<u8> {
    let p = repo().join(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read {}: {e} (packs/ is generated: pob2-pack build, gen/extract_rules.lua, tools/pack-exporter/gen_config_rules.py)", p.display()))
}

// @spec CAP-12#4
pub fn json(rel: &str) -> J {
    serde_json::from_slice(&bytes(rel)).expect("fixture JSON")
}

// @spec CAP-01#12.6
pub fn pack() -> &'static Pack {
    static P: OnceLock<Pack> = OnceLock::new();
    P.get_or_init(|| Pack::open(repo().join("packs/poe2-0_5.pack")).expect("packs/poe2-0_5.pack opens"))
}

// @spec CAP-03#6.1, CAP-01#6
pub fn parser() -> &'static ModParser {
    static P: OnceLock<ModParser> = OnceLock::new();
    P.get_or_init(|| {
        let pk = pack();
        if pk.has_embedded_rules() {
            let pb = pk.embedded_parser_rules().expect("embedded parser rules").expect("some");
            ModParser::from_rules_bytes(pb).expect("embedded parser rules load")
        } else {
            ModParser::from_rules_json(&bytes("packs/parser-rules.json")).expect("parser rules load")
        }
    })
}

/// Game data with the config template rules from the schema-2 pack (or `packs/config-rules.json` fallback).
// @spec CAP-05#9, CAP-08#9, CAP-10#9, CAP-10#6, CAP-01#6
pub fn game() -> &'static GameData {
    static G: OnceLock<GameData> = OnceLock::new();
    G.get_or_init(|| {
        let pk = pack();
        let g = GameData::from_pack(pk).expect("game data");
        if pk.has_embedded_rules() {
            let cb = pk.embedded_config_rules().expect("embedded config rules").expect("some");
            g.with_config_rules_bytes(cb).expect("embedded config rules")
        } else {
            g.with_config_rules(&bytes("packs/config-rules.json")).expect("config rules")
        }
    })
}

/// `PassiveTree:ProcessStats`: parse each stat line; an unparsed / partial line is retried
/// joined with the following lines; fully parsed lines contribute mods sourced `Tree:<id>`.
// @spec CAP-04#4, CAP-08#6.1
pub fn process_stats(id: u32, lines: &[String]) -> Vec<Mod> {
    let p = parser();
    let lines: Vec<String> = lines.iter().flat_map(|l| l.split('\n').map(str::to_string)).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut r = p.parse(&lines[i]);
        let mut consumed = 1;
        if !r.is_parsed() || r.extra.is_some() {
            let mut end = i + 1;
            while end < lines.len() {
                let comb = lines[i..=end].join(" ");
                let c = p.parse(&comb);
                if c.is_parsed() && c.extra.is_none() {
                    r = c;
                    consumed = end - i + 1;
                    break;
                }
                end += 1;
            }
        }
        if r.is_parsed() && r.extra.is_none() {
            for m in &r.mods {
                let mut m = m.clone();
                m.source_label = Some(format!("Tree:{id}"));
                out.push(m);
            }
        }
        i += consumed;
    }
    out
}

/// Notable / keystone catalog of tree 0_5 (`notableMap` / `keystoneMap`, lower-case names).
// @spec CAP-04#4, CAP-05#6.4
pub fn catalog() -> Arc<BTreeMap<String, NodeInput>> {
    static C: OnceLock<Arc<BTreeMap<String, NodeInput>>> = OnceLock::new();
    Arc::clone(C.get_or_init(|| {
        let pk = pack();
        let tree = pk.tree("0_5").expect("tree 0_5");
        let mut m = BTreeMap::new();
        for n in &tree.nodes {
            let kind = match n.kind {
                pob2_data::model::NodeKind::Notable => NodeKind::Notable,
                pob2_data::model::NodeKind::Keystone => NodeKind::Keystone,
                _ => continue,
            };
            let name = pk.str(n.name).to_string();
            let stats: Vec<String> = n.stats.iter().map(|s| pk.str(*s).to_string()).collect();
            let node = NodeInput { id: n.hash, name: name.clone(), kind, mods: process_stats(n.hash, &stats), ascendancy: pk.opt_str(n.ascendancy).map(str::to_string), ..Default::default() };
            m.entry(name.to_lowercase()).or_insert(node);
        }
        Arc::new(m)
    }))
}

/// Test-side CAP-04 adapter: oracle tree probe → [`TreeInput`].
// @spec CAP-04#4, CAP-08#6.1
pub fn tree_from_probe(t: &J) -> TreeInput {
    let mut nodes = Vec::new();
    let mut socketed = BTreeMap::new();
    for (id, n) in t["nodes"].as_object().into_iter().flatten() {
        let id: u32 = id.parse().expect("node id");
        let mods = match n.get("mods") {
            Some(m) => mods_from_oracle_json(m),
            None => {
                let stats: Vec<String> = n["stats"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect();
                process_stats(id, &stats)
            }
        };
        let inc: f64 = mods.iter().filter(|m| m.name == "SocketedJewelEffect" && m.kind == ModKind::Inc).filter_map(Mod::number).sum();
        if inc != 0.0 {
            socketed.insert(id, inc);
        }
        nodes.push(NodeInput {
            id,
            name: n["name"].as_str().unwrap_or("").to_string(),
            kind: NodeKind::parse(n["type"].as_str().unwrap_or("")),
            alloc_mode: n["allocMode"].as_u64().unwrap_or(0) as u8,
            is_attribute: n["isAttribute"].as_bool().unwrap_or(false),
            ascendancy: n["ascendancy"].as_str().map(str::to_string),
            mods,
            granted: false,
        });
    }
    TreeInput { tree_version: t["treeVersion"].as_str().unwrap_or("0_5").to_string(), nodes, jewel_mods: Vec::new(), socketed_jewel_effect: socketed, passive_catalog: catalog() }
}

/// Every CAP-08 Phase 1 player output key the parity tests compare with the oracle.
pub const PHASE1_KEYS: &[&str] = &[
    "Str", "Dex", "Int", "Life", "Mana", "EnergyShield", "Spirit", "Ward", "Armour", "Evasion", "BlockChance", "BlockChanceMax", "ShieldBlockChance",
    "SpellBlockChance", "SpellBlockChanceMax", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "FireResistTotal", "ColdResistTotal",
    "LightningResistTotal", "ChaosResistTotal", "FireResistOverCap", "ColdResistOverCap", "LightningResistOverCap", "ChaosResistOverCap",
    "CharmLimit", "EmptyCharms", "MovementSpeedMod", "EffectiveMovementSpeedMod", "EvadeChance", "MeleeEvadeChance", "ProjectileEvadeChance",
    "LifeUnreserved", "ManaUnreserved", "EnergyShieldRecoveryCap", "GlobalItemAttributeRequirements",
];

/// One evaluated case: inputs plus the oracle probe it is compared with.
pub struct Case {
    pub name: String,
    pub doc: BuildDoc,
    pub tree: TreeInput,
    pub config: ConfigContext,
    pub eq_opts: EquipmentOptions,
    pub probe: J,
    /// The variant definition (`config`, `custom_mods`, `weapon_set`); `null` for moonlaif.
    pub variant: J,
}

impl Case {
    /// CAP-05 equipment state of the case.
    // @spec CAP-05#5
    pub fn equipment(&self) -> EquipmentState {
        equipment_state(game(), parser(), &self.doc, &self.tree, &self.config, &self.eq_opts)
    }

    /// Phase 1 evaluation of the case.
    // @spec CAP-08#5
    pub fn evaluate(&self) -> (EquipmentState, Phase1Result) {
        let eq = self.equipment();
        let r = evaluate_phase1(game(), &self.doc, &self.tree, &self.config, &eq, &PerformOptions::default());
        (eq, r)
    }

    /// Oracle player output value.
    // @spec CAP-12#4
    pub fn oracle(&self, key: &str) -> Option<f64> {
        self.probe["player"].get(key).and_then(J::as_f64)
    }
}

/// Parsed tree 0_5 context and passive catalog for the end-to-end pipeline (built once).
// @spec CAP-04#4.1, CAP-08#4
pub fn tree_data() -> &'static TreeData {
    static T: OnceLock<TreeData> = OnceLock::new();
    T.get_or_init(|| TreeData::new(pack(), "0_5", parser()).expect("tree 0_5"))
}

/// Config overrides of an adversarial variant (`config` values and `custom_mods`).
// @spec CAP-10#6.7
pub fn variant_overrides(variant: &J) -> ConfigOverrides {
    let mut ov = ConfigOverrides::default();
    for (k, v) in variant.get("config").and_then(J::as_object).into_iter().flatten() {
        let cv = match v {
            J::Bool(b) => ConfigValue::Bool(*b),
            J::Number(n) => ConfigValue::Number(n.as_f64().unwrap_or(0.0)),
            J::String(s) => ConfigValue::String(s.clone()),
            _ => continue,
        };
        ov = ov.set(k, cv);
    }
    if let Some(t) = variant.get("custom_mods").and_then(J::as_str) {
        ov.custom_mods = Some(t.to_string());
    }
    ov
}

/// End-to-end options of a variant: its overrides and its weapon set (else the BuildDoc's).
// @spec CAP-10#6.7, CAP-05#6.1
pub fn variant_options(variant: &J) -> BuildOptions {
    BuildOptions { weapon_set: variant.get("weapon_set").and_then(J::as_u64).map(|w| w as u8), overrides: variant_overrides(variant), ..Default::default() }
}

/// Build a case from a BuildDoc, its probe and the variant's config / weapon set.
// @spec CAP-10#6.7, CAP-05#6.1
fn make_case(name: String, doc: BuildDoc, probe: J, variant: &J) -> Case {
    let ov = variant_overrides(variant);
    let config = ConfigContext::resolve(&game().config, parser(), doc.active_config_set(), &doc.config.quest_stats, &ov, doc.character.level);
    let ws = variant.get("weapon_set").and_then(J::as_u64).or_else(|| probe.pointer("/build/weaponSet").and_then(J::as_u64)).unwrap_or(1) as u8;
    let tree = tree_from_probe(&probe["tree"]);
    Case { name, doc, tree, config, eq_opts: EquipmentOptions { weapon_set: ws, ..Default::default() }, probe, variant: variant.clone() }
}

/// The moonlaif Phase 1 case (`fixtures/moonlaif.char.json` + `moonlaif.phase1.oracle.json`).
// @spec CAP-08#10.1, CAP-12#4
pub fn moonlaif() -> Case {
    let snap = json("fixtures/snapshots/moonlaif.phase1.oracle.json");
    let text = String::from_utf8(bytes("fixtures/moonlaif.char.json")).expect("utf8");
    let doc = import(&text, Some(pack()), &ImportOptions::default()).expect("moonlaif imports");
    make_case("moonlaif".into(), doc, snap["probe"].clone(), &J::Null)
}

/// The adversarial oracle file (parsed once).
// @spec CAP-12#4
pub fn adversarial_oracle() -> &'static J {
    static A: OnceLock<J> = OnceLock::new();
    A.get_or_init(|| json("fixtures/adversarial/phase1_adversarial.oracle.json"))
}

/// One adversarial build variant.
// @spec CAP-12#4
pub fn adversarial(build: &str, variant: &str) -> Case {
    let b = &adversarial_oracle()["builds"][build];
    let v = &b["variants"][variant];
    assert!(v.is_object(), "unknown variant {build}/{variant}");
    let rel = b.pointer("/input/path").and_then(J::as_str).expect("input path");
    let text = String::from_utf8(bytes(rel)).expect("utf8");
    let doc = import(&text, Some(pack()), &ImportOptions::default()).expect("adversarial build imports");
    make_case(format!("{build}/{variant}"), doc, v["probe"].clone(), &v["variant"])
}

/// Every adversarial `(build, variant)` in the oracle's order.
// @spec CAP-12#4
pub fn adversarial_variants() -> Vec<(String, String)> {
    let a = adversarial_oracle();
    let mut out = Vec::new();
    for b in a["build_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        for v in a["builds"][b]["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
            out.push((b.to_string(), v.to_string()));
        }
    }
    out
}

/// Oracle `moddb` aggregate rows of a probe: `(kind, stat) → value`.
// @spec CAP-03#11.2
pub fn oracle_moddb(probe: &J) -> BTreeMap<(String, String), J> {
    let mut m = BTreeMap::new();
    for r in probe["moddb"].as_array().into_iter().flatten() {
        let k = (r["kind"].as_str().unwrap_or("").to_string(), r["stat"].as_str().unwrap_or("").to_string());
        m.insert(k, r.get("value").cloned().unwrap_or(J::Null));
    }
    m
}

/// Empty query config (the oracle's `cfg = nil`).
// @spec CAP-03#5
pub fn q() -> QueryConfig<'static> {
    QueryConfig::new()
}
