//! The Phase 1 gate (README §3 Phase 1; CAP-08 §10.1, CAP-04 §10.3, CAP-05 §10.1): every build
//! is evaluated end to end — BuildDoc import → CAP-10 config → the real `pob2_tree::EffectiveTree`
//! → CAP-05 equipment → CAP-08 pools / defences ([`pob2_calc::evaluate_build_phase1`]) — and the
//! engine's facts are compared with the oracle's `pob2-oracle-phase1/1` probe:
//!
//! - `phase1.player`: the CAP-08 Phase 1 player outputs ([`PLAYER_KEYS`]), `exact`, except the
//!   movement multipliers ([`FLOAT_KEYS`], `float` 1e-9).
//! - `phase1.tree`: allocation, granted passives, class starts, point accounting, attribute
//!   choices, alloc modes, reachable / unreachable / sweep-candidate counts, `pathDist` of every
//!   reachable unallocated node (count + canonical hash + per-node mismatches) and the `depends`
//!   set of every allocated node, all `exact`.
//! - `phase1.equipment`: every equipped slot's local defences, Spirit, charm slots, requirements,
//!   per-slot requirement outputs and flask / charm activation, `exact` (PoB `or 0` semantics).
//! - `phase1.info` and `phase1.coverage`: the probe's `info` keys and the CAP-01 / CAP-12 §9
//!   coverage facts (import errors, input hash, calculation errors, fork commit).
//!
//! The Rust side of every comparison is one canonical JSON document per build ([`facts`]), which
//! is also what the determinism check hashes (CAP-12 §7.1, §7.2).

use std::collections::{BTreeMap, BTreeSet};

use pob2_calc::inspect::item_details;
use pob2_calc::{evaluate_build_phase1, BuildOptions, ConfigOverrides};
use pob2_cli::calc::CalcData;
use pob2_data::{Diagnostic, Pack};
use pob2_model::{BuildDoc, ConfigValue};
use pob2_sdk::*;
use pob2_tree::NodeSource;
use serde_json::{json, Map, Value};

use crate::{compare_exact, push, sha256_hex, Codes};

/// Schema of the Phase 1 oracle probes (moonlaif snapshot and the adversarial file).
pub const PHASE1_SCHEMA: &str = "pob2-oracle-phase1/1";

/// CAP-08 Phase 1 player outputs compared with the oracle (CAP-08 §10.1; README §3 Phase 1).
pub const PLAYER_KEYS: [&str; 38] = [
    "Str", "Dex", "Int", "Life", "Mana", "EnergyShield", "Spirit", "Ward", "Armour", "Evasion", "BlockChance", "BlockChanceMax", "ShieldBlockChance",
    "SpellBlockChance", "SpellBlockChanceMax", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "FireResistTotal", "ColdResistTotal",
    "LightningResistTotal", "ChaosResistTotal", "FireResistOverCap", "ColdResistOverCap", "LightningResistOverCap", "ChaosResistOverCap",
    "CharmLimit", "EmptyCharms", "MovementSpeedMod", "EffectiveMovementSpeedMod", "EvadeChance", "MeleeEvadeChance", "ProjectileEvadeChance",
    "LifeUnreserved", "ManaUnreserved", "EnergyShieldRecoveryCap", "GlobalItemAttributeRequirements",
];

/// Player outputs in the `float` class (non-integer multipliers); every other key is `exact`.
pub const FLOAT_KEYS: [&str; 2] = ["MovementSpeedMod", "EffectiveMovementSpeedMod"];

/// Item-computed values compared per equipped slot: (Rust `computed` key, oracle item path).
const SLOT_FIELDS: [(&str, &str); 11] = [
    ("Armour", "/armourData/Armour"),
    ("Evasion", "/armourData/Evasion"),
    ("EnergyShield", "/armourData/EnergyShield"),
    ("Ward", "/armourData/Ward"),
    ("BlockChance", "/armourData/BlockChance"),
    ("Spirit", "/spiritValue"),
    ("CharmLimit", "/charmLimit"),
    ("ReqLevel", "/requirements/level"),
    ("ReqStr", "/requirements/strMod"),
    ("ReqDex", "/requirements/dexMod"),
    ("ReqInt", "/requirements/intMod"),
];

/// At most this many per-node `pathDist` mismatches are listed individually.
const PATH_DIST_DETAIL: usize = 25;

/// One build × variant to evaluate.
#[derive(Debug, Clone)]
pub struct Case {
    pub corpus_id: String,
    pub variant: String,
    /// SHA-256 of the input file as read.
    pub file_hash: String,
    /// SHA-256 the corpus / oracle records for the input.
    pub want_hash: Option<String>,
    /// Import result (an import error is a coverage failure, not a harness error).
    pub doc: Result<BuildDoc, Diagnostic>,
    /// Variant definition: `weapon_set`, `config`, `custom_mods` (`null` = the saved build).
    pub variant_def: Value,
    /// The oracle probe (`player`, `tree`, `items`, …).
    pub probe: Value,
    /// The oracle's `info` for the build.
    pub info: Value,
    /// Rust `info` of the build through the CAP-11 engine.
    pub rust_info: Option<Value>,
    /// Fork commit of the oracle file the probe came from.
    pub oracle_fork: String,
}

impl Case {
    /// `corpus id/variant` (the `explain.build` of a metric).
    // @spec CAP-12#12
    pub fn build(&self) -> String {
        format!("{}/{}", self.corpus_id, self.variant)
    }
}

/// End-to-end options of a variant: its config values, custom modifier text and weapon set.
// @spec CAP-10#6.7, CAP-05#6.1, CAP-12#6.2
pub fn variant_options(variant: &Value) -> BuildOptions {
    let mut ov = ConfigOverrides::default();
    for (k, v) in variant.get("config").and_then(Value::as_object).into_iter().flatten() {
        let cv = match v {
            Value::Bool(b) => ConfigValue::Bool(*b),
            Value::Number(n) => ConfigValue::Number(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => ConfigValue::String(s.clone()),
            _ => continue,
        };
        ov = ov.set(k, cv);
    }
    if let Some(t) = variant.get("custom_mods").and_then(Value::as_str) {
        ov.custom_mods = Some(t.to_owned());
    }
    BuildOptions { weapon_set: variant.get("weapon_set").and_then(Value::as_u64).map(|w| w as u8), overrides: ov, ..Default::default() }
}

/// JSON number of an engine value: integral values as integers (byte-stable, oracle-shaped),
/// non-finite values as `null` (CAP-12 §7.1).
// @spec CAP-12#7.1, CAP-12#12
pub fn num(v: f64) -> Value {
    if !v.is_finite() {
        Value::Null
    } else if v.fract() == 0.0 && v.abs() < 9.007_199_254_740_992e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// The canonical Rust facts of one evaluation: every player output, the tree facts and every
/// equipped slot's computed values. `Err` carries the failure (unknown tree version).
// @spec CAP-08#10.1, CAP-04#10.3, CAP-05#10.1, CAP-12#7.2
pub fn facts(calc: &CalcData, pack: &Pack, doc: &BuildDoc, variant: &Value) -> Result<Value, ErrorObject> {
    let tree = calc.tree(pack, &doc.tree_version)?;
    let e = evaluate_build_phase1(pack, &calc.game, &calc.parser, &tree, doc, &variant_options(variant));
    let t = &e.tree;
    let g = &t.ctx.graph;
    let player: Map<String, Value> = e.result.output.iter().map(|(k, v)| (k.to_owned(), num(v))).collect();

    let allocated = t.allocated();
    let mut path_dist = Map::new();
    let mut unreachable = 0u64;
    for i in 0..g.len() as u32 {
        if t.is_allocated(i) {
            continue;
        }
        match t.path_dist(i) {
            Some(d) => {
                path_dist.insert(g.hash(i).to_string(), json!(d));
            }
            None => unreachable += 1,
        }
    }
    let depends: Map<String, Value> = allocated.iter().map(|&i| (g.hash(i).to_string(), json!(t.orphans_if_removed(i).iter().map(|&d| g.hash(d)).collect::<Vec<_>>()))).collect();
    let attributes: Map<String, Value> = allocated.iter().filter(|&&i| g.node(i).is_attribute).map(|&i| (g.hash(i).to_string(), json!(t.name(i)))).collect();
    let alloc_modes: Map<String, Value> = allocated.iter().map(|&i| (g.hash(i).to_string(), json!(t.mode.get(&i).copied().unwrap_or(0)))).collect();
    let p = &t.points;
    let tree_facts = json!({
        "treeVersion": g.version,
        "allocated": allocated.iter().map(|&i| g.hash(i)).collect::<Vec<_>>(),
        "allocated_count": allocated.len(),
        "granted": t.granted().into_iter().map(|i| json!({ "id": g.hash(i), "name": t.name(i) })).collect::<Vec<_>>(),
        "class_starts": t.active.iter().filter(|(_, s)| **s == NodeSource::ClassStart).map(|(&i, _)| g.hash(i)).collect::<Vec<_>>(),
        "points": { "normal": p.allocated, "normal_minus_min_ws": p.normal, "ascendancy": p.ascendancy, "secondary": p.secondary,
            "sockets": p.sockets, "ws1": p.ws1, "ws2": p.ws2 },
        "reachable_unallocated": path_dist.len(),
        "unreachable_unallocated": unreachable,
        "sweep_candidates": t.sweep_candidates().len(),
        "pathDist": path_dist,
        "depends": depends,
        "attributes": attributes,
        "alloc_modes": alloc_modes,
    });

    let ws = e.equipment.weapon_set;
    let mut equipment = Map::new();
    for d in item_details(&calc.game, &calc.parser, doc, &e.equipment) {
        let mut slot: Map<String, Value> = d.computed.iter().map(|(k, v)| (k.clone(), num(*v))).collect();
        // PoB `requirementsOnSlot`: the `<attr>RequirementsOn<slot>` output of the env slot of
        // that name (under Weapon Set II, `Weapon 1` holds the swap item; `… Swap` has none).
        let req_on: Map<String, Value> =
            ["Str", "Dex", "Int"].iter().filter_map(|a| e.output(&format!("{a}RequirementsOn{}", d.slot)).map(|v| ((*a).to_owned(), num(v)))).collect();
        slot.insert("RequirementsOn".into(), Value::Object(req_on));
        slot.insert("active".into(), json!(d.active));
        slot.insert("weapon_set".into(), json!(d.weapon_set));
        equipment.insert(d.slot, Value::Object(slot));
    }
    let diagnostics: Vec<Value> = e.diagnostics().iter().map(|d| json!(d)).collect();
    Ok(json!({ "weapon_set": ws, "player": player, "tree": tree_facts, "equipment": equipment, "diagnostics": diagnostics }))
}

/// `float` comparison (README §5.5): `|a − b| ≤ 1e-9 · max(1, |b|)`.
// @spec CAP-12#7.1, README#5.5
pub fn compare_float(path: &str, rust: Option<&Value>, oracle: Option<&Value>, explain_build: &str) -> (ParityMetric, Option<&'static str>) {
    let (mut m, code) = compare_exact(path, rust, oracle, explain_build);
    m.class = Some(ToleranceClass::Float);
    if code != Some("parity.value_mismatch") {
        return (m, code);
    }
    match (rust.and_then(Value::as_f64), oracle.and_then(Value::as_f64)) {
        (Some(a), Some(b)) if (a - b).abs() <= 1e-9 * b.abs().max(1.0) => {
            m.verdict = MetricVerdict::Pass;
            m.explain = None;
            (m, None)
        }
        _ => (m, code),
    }
}

/// `exact` under PoB's `or 0` reading: a value absent on one side equals a 0 on the other.
// @spec CAP-05#10.1, CAP-12#7.1
fn compare_or_zero(path: &str, rust: Option<&Value>, oracle: Option<&Value>, build: &str) -> Option<(ParityMetric, Option<&'static str>)> {
    let zero = json!(0);
    let is_zero = |v: Option<&Value>| v.and_then(Value::as_f64) == Some(0.0);
    match (rust, oracle) {
        (None, None) => None,
        (None, o) if is_zero(o) => Some(compare_exact(path, Some(&zero), o, build)),
        (r, None) if is_zero(r) => Some(compare_exact(path, r, Some(&zero), build)),
        (r, o) => Some(compare_exact(path, r, o, build)),
    }
}

/// Canonical hash of a `pathDist` map (sorted `id:dist` lines).
// @spec CAP-04#10.3, CAP-12#7.2
fn path_dist_hash(m: &Map<String, Value>) -> String {
    let mut rows: Vec<(u64, u64)> = m.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_u64()?))).collect();
    rows.sort_unstable();
    let text: String = rows.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    sha256_hex(text.as_bytes())
}

/// Player metrics of a case.
// @spec CAP-08#10.1, CAP-12#6.3, CAP-12#7.1
pub fn player_metrics(rust: &Value, probe: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    for k in PLAYER_KEYS {
        let path = format!("player.{k}");
        let (r, o) = (rust.get(k), probe.get(k));
        let m = if FLOAT_KEYS.contains(&k) { compare_float(&path, r, o, build) } else { compare_exact(&path, r, o, build) };
        push(&mut metrics, &mut codes, m);
    }
    (metrics, codes.0)
}

/// Tree facts a probe may leave uncaptured: a variant re-probing an unchanged allocation records
/// only the counts, not `pathDist` / `depends` (the first variant of the build carries them).
pub const OPTIONAL_TREE_KEYS: [&str; 2] = ["pathDist", "depends"];

/// [`OPTIONAL_TREE_KEYS`] absent from a tree probe (listed in the entry's query, never compared).
// @spec CAP-04#10.4, CAP-12#7.1
pub fn uncaptured(probe_tree: &Value) -> Vec<&'static str> {
    OPTIONAL_TREE_KEYS.into_iter().filter(|k| probe_tree.get(*k).is_none()).collect()
}

/// Tree metrics of a case.
// @spec CAP-04#10.3, CAP-04#10.4, CAP-12#7.1
pub fn tree_metrics(rust: &Value, probe: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let granted_ids = |v: Option<&Value>| v.and_then(Value::as_array).map(|a| json!(a.iter().map(|g| json!({ "id": g["id"], "name": g["name"] })).collect::<Vec<_>>()));
    push(&mut metrics, &mut codes, compare_exact("tree.granted", granted_ids(rust.get("granted")).as_ref(), granted_ids(probe.get("granted")).as_ref(), build));
    for k in ["treeVersion", "allocated", "allocated_count", "class_starts", "reachable_unallocated", "unreachable_unallocated", "sweep_candidates"] {
        push(&mut metrics, &mut codes, compare_exact(&format!("tree.{k}"), rust.get(k), probe.get(k), build));
    }
    for k in ["normal", "normal_minus_min_ws", "ascendancy", "secondary", "sockets", "ws1", "ws2"] {
        push(&mut metrics, &mut codes, compare_exact(&format!("tree.points.{k}"), rust.pointer(&format!("/points/{k}")), probe.pointer(&format!("/points/{k}")), build));
    }
    // Attribute choices: the probe lists the allocated attribute nodes PoB overrides.
    let ra = rust.get("attributes").and_then(Value::as_object).cloned().unwrap_or_default();
    let oa = probe.get("attribute_overrides").and_then(Value::as_object).cloned().unwrap_or_default();
    let picked: Map<String, Value> = oa.keys().filter_map(|k| Some((k.clone(), ra.get(k)?.clone()))).collect();
    push(&mut metrics, &mut codes, compare_exact("tree.attribute_overrides", Some(&Value::Object(picked)), Some(&Value::Object(oa)), build));
    let om: Map<String, Value> = probe.get("nodes").and_then(Value::as_object).into_iter().flatten().map(|(k, n)| (k.clone(), n.get("allocMode").cloned().unwrap_or(json!(0)))).collect();
    push(&mut metrics, &mut codes, compare_exact("tree.alloc_modes", rust.get("alloc_modes"), Some(&Value::Object(om)), build));

    let empty = Map::new();
    let skip = uncaptured(probe);
    if skip.contains(&"pathDist") {
        return depends_metrics(rust, probe, build, &skip, metrics, codes);
    }
    // pathDist: count, canonical hash, mismatch count, then the first mismatching nodes.
    let rp = rust.get("pathDist").and_then(Value::as_object).unwrap_or(&empty);
    let op = probe.get("pathDist").and_then(Value::as_object).unwrap_or(&empty);
    push(&mut metrics, &mut codes, compare_exact("tree.pathDist.count", Some(&json!(rp.len())), Some(&json!(op.len())), build));
    let (mut m, c) = compare_exact("tree.pathDist.sha256", Some(&json!(path_dist_hash(rp))), Some(&json!(path_dist_hash(op))), build);
    m.kind = Some("hash".into());
    push(&mut metrics, &mut codes, (m, c));
    let keys: BTreeSet<&String> = rp.keys().chain(op.keys()).collect();
    let bad: Vec<&String> = keys.into_iter().filter(|k| rp.get(*k) != op.get(*k)).collect();
    push(&mut metrics, &mut codes, compare_exact("tree.pathDist.mismatches", Some(&json!(bad.len())), Some(&json!(0)), build));
    for k in bad.iter().take(PATH_DIST_DETAIL) {
        push(&mut metrics, &mut codes, compare_exact(&format!("tree.pathDist[{k}]"), rp.get(*k), op.get(*k), build));
    }
    depends_metrics(rust, probe, build, &skip, metrics, codes)
}

/// `depends`: one set per allocated node, keyed by node id (never by position).
// @spec CAP-04#10.3, CAP-12#7.1
fn depends_metrics(rust: &Value, probe: &Value, build: &str, skip: &[&str], mut metrics: Vec<ParityMetric>, mut codes: Codes) -> (Vec<ParityMetric>, BTreeSet<String>) {
    if skip.contains(&"depends") {
        return (metrics, codes.0);
    }
    let empty = Map::new();
    let rd = rust.get("depends").and_then(Value::as_object).unwrap_or(&empty);
    let od = probe.get("depends").and_then(Value::as_object).unwrap_or(&empty);
    push(&mut metrics, &mut codes, compare_exact("tree.depends.count", Some(&json!(rd.len())), Some(&json!(od.len())), build));
    let keys: BTreeSet<&String> = rd.keys().chain(od.keys()).collect();
    for k in keys {
        let (mut m, c) = compare_exact(&format!("tree.depends[{k}]"), rd.get(k), od.get(k), build);
        m.kind = Some("set".into());
        push(&mut metrics, &mut codes, (m, c));
    }
    (metrics, codes.0)
}

/// Equipment metrics of a case: every oracle slot holding an item, keyed by slot name.
// @spec CAP-05#10.1, CAP-12#7.1
pub fn equipment_metrics(rust: &Value, items: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    let empty = Map::new();
    let rust_slots = rust.as_object().unwrap_or(&empty);
    let oracle_slots: Vec<&Value> = items.get("slots").and_then(Value::as_array).into_iter().flatten().filter(|s| s.get("item").is_some_and(Value::is_object)).collect();
    let mut want: Vec<&str> = oracle_slots.iter().filter_map(|s| s["slot"].as_str()).collect();
    want.sort_unstable();
    let got: Vec<&str> = rust_slots.keys().map(String::as_str).collect();
    let (mut m, c) = compare_exact("equipment.slots", Some(&json!(got)), Some(&json!(want)), build);
    m.kind = Some("set".into());
    push(&mut metrics, &mut codes, (m, c));
    for s in oracle_slots {
        let name = s["slot"].as_str().unwrap_or("?");
        let it = &s["item"];
        let r = rust_slots.get(name);
        for (rk, ok) in SLOT_FIELDS {
            if let Some(m) = compare_or_zero(&format!("equipment.{name}.{rk}"), r.and_then(|r| r.get(rk)), it.pointer(ok), build) {
                push(&mut metrics, &mut codes, m);
            }
        }
        let empty_req = Map::new();
        let ro = r.and_then(|r| r.get("RequirementsOn")).and_then(Value::as_object).unwrap_or(&empty_req);
        let oo = s.get("requirementsOnSlot").and_then(Value::as_object).unwrap_or(&empty_req);
        let attrs: BTreeSet<&String> = ro.keys().chain(oo.keys()).collect();
        for a in attrs {
            if let Some(m) = compare_or_zero(&format!("equipment.{name}.{a}RequirementsOn"), ro.get(a), oo.get(a), build) {
                push(&mut metrics, &mut codes, m);
            }
        }
        if name.starts_with("Flask ") || name.starts_with("Charm ") {
            let want_active = s["inEnvFlasks"].as_bool().unwrap_or(false) || s["inEnvCharms"].as_bool().unwrap_or(false);
            push(&mut metrics, &mut codes, compare_exact(&format!("equipment.{name}.active"), r.and_then(|r| r.get("active")), Some(&json!(want_active)), build));
        }
    }
    (metrics, codes.0)
}

/// The probe's `info` keys against the engine's `info` (only keys the probe records).
// @spec CAP-12#6.3.1, CAP-12#7.1
pub fn info_metrics(rust: Option<&Value>, oracle: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    for (k, ov) in oracle.as_object().into_iter().flatten() {
        push(&mut metrics, &mut codes, compare_exact(&format!("info.{k}"), rust.and_then(|r| r.get(k)), Some(ov), build));
    }
    (metrics, codes.0)
}

/// Result of one case: its report entries, the failure codes raised and the Rust facts.
pub struct CaseOutput {
    pub entries: Vec<ParityEntry>,
    pub codes: BTreeSet<String>,
    pub facts: Result<Value, ErrorObject>,
}

/// Evaluate and compare one case (CAP-12 §6.3 items 1 and 3, §9).
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-08#10.1, CAP-04#10.3, CAP-05#10.1
pub fn run_case(calc: &CalcData, pack: &Pack, pack_fork: &str, c: &Case) -> CaseOutput {
    let build = c.build();
    let mut codes = BTreeSet::new();
    let mut entries = Vec::new();
    let input = |id: &str, extra: Value| {
        let mut q = json!({ "id": id, "command": id.trim_start_matches("phase1.") });
        if let (Some(q), Some(x)) = (q.as_object_mut(), extra.as_object()) {
            q.extend(x.clone());
        }
        ParityInput { corpus_id: Some(c.corpus_id.clone()), file_hash: Some(c.file_hash.clone()), variant: Some(c.variant.clone()), query: Some(q) }
    };
    let facts = match &c.doc {
        Ok(doc) => facts(calc, pack, doc, &c.variant_def),
        Err(d) => Err(ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone())),
    };
    let variant_query = {
        let mut v = c.variant_def.as_object().cloned().unwrap_or_default();
        v.remove("id");
        Value::Object(v)
    };
    let mut add = |id: &str, extra: Value, (metrics, cs): (Vec<ParityMetric>, BTreeSet<String>), rust_diags: Vec<Diagnostic>| {
        codes.extend(cs);
        let mut e = ParityEntry::new(input(id, extra), metrics);
        e.rust_diagnostics = rust_diags;
        entries.push(e);
    };
    let errors: Vec<Diagnostic> = facts
        .as_ref()
        .ok()
        .and_then(|f| f.get("diagnostics").cloned())
        .and_then(|d| serde_json::from_value::<Vec<Diagnostic>>(d).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect();
    match &facts {
        Ok(f) => {
            add("phase1.player", variant_query.clone(), player_metrics(&f["player"], &c.probe["player"], &build), Vec::new());
            let mut tq = variant_query.clone();
            let skip = uncaptured(&c.probe["tree"]);
            if !skip.is_empty() {
                tq["uncaptured"] = json!(skip);
            }
            add("phase1.tree", tq, tree_metrics(&f["tree"], &c.probe["tree"], &build), Vec::new());
            add("phase1.equipment", variant_query.clone(), equipment_metrics(&f["equipment"], &c.probe["items"], &build), Vec::new());
            let mut m = Codes::default();
            let mut ws = Vec::new();
            let want_ws = c.probe.pointer("/items/envWeaponSet").or_else(|| c.probe.pointer("/build/weaponSet"));
            push(&mut ws, &mut m, compare_exact("equipment.weapon_set", f.get("weapon_set"), want_ws, &build));
            add("phase1.weapon_set", variant_query.clone(), (ws, m.0), Vec::new());
        }
        Err(err) => {
            let (m, cd) = compare_exact("phase1.evaluate", Some(&json!({ "error": err })), Some(&json!("ok")), &build);
            add("phase1.player", variant_query.clone(), (vec![m], cd.into_iter().map(str::to_owned).collect()), Vec::new());
        }
    }
    add("phase1.info", Value::Null, info_metrics(c.rust_info.as_ref(), &c.info, &build), Vec::new());

    // Coverage (CAP-12 §9, CAP-01): import, input hash, calculation errors, fork commit.
    let mut cov = Vec::new();
    let mut cc = Codes::default();
    let import_errors = match &c.doc {
        Ok(doc) => doc.diagnostics.iter().filter(|d| d.is_error() && d.code.starts_with("import.")).count(),
        Err(_) => 1,
    };
    push(&mut cov, &mut cc, compare_exact("coverage.import_errors", Some(&json!(import_errors)), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.calc_errors", Some(&json!(errors.len())), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.input_sha256", Some(&json!(c.file_hash)), c.want_hash.as_ref().map(|h| json!(h)).as_ref(), &build));
    let (m, code) = compare_exact("coverage.pack_fork_commit", Some(&json!(pack_fork)), Some(&json!(c.oracle_fork)), &build);
    if code.is_some() {
        cc.0.insert("parity.commit_mismatch".into());
    }
    cov.push(m);
    if cc.0.contains("parity.value_mismatch") {
        cc.0.insert("parity.coverage_regression".into());
    }
    let import_diags = c.doc.as_ref().map(|d| d.diagnostics.iter().filter(|d| d.is_error()).cloned().collect()).unwrap_or_else(|d| vec![d.clone()]);
    add("phase1.coverage", Value::Null, (cov, cc.0), [import_diags, errors].concat());
    CaseOutput { entries, codes, facts }
}

/// Canonical hash of the facts of every case, in case order (CAP-12 §7.2).
// @spec CAP-12#7.2
pub fn facts_hash(facts: &[Result<Value, ErrorObject>]) -> String {
    let mut text = String::new();
    for f in facts {
        let v = match f {
            Ok(v) => v.clone(),
            Err(e) => json!({ "error": e }),
        };
        text.push_str(&serde_json::to_string(&v).unwrap_or_default());
        text.push('\n');
    }
    sha256_hex(text.as_bytes())
}

/// Facts of every case from scratch (one determinism run).
// @spec CAP-12#7.2, CAP-11#7.3
pub fn all_facts(calc: &CalcData, pack: &Pack, cases: &[Case]) -> Vec<Result<Value, ErrorObject>> {
    cases
        .iter()
        .map(|c| match &c.doc {
            Ok(doc) => facts(calc, pack, doc, &c.variant_def),
            Err(d) => Err(ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone())),
        })
        .collect()
}

/// Cases of a `pob2-oracle-phase1/1` adversarial file, in `build_order` × `variant_order`.
/// Input paths resolve through `resolve`; a missing input is a harness setup error.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_cases(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Case>, String> {
    if file.get("schema").and_then(Value::as_str) != Some(PHASE1_SCHEMA) {
        return Err(format!("adversarial oracle is not {PHASE1_SCHEMA}"));
    }
    let fork = file.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut out = Vec::new();
    let mut texts: BTreeMap<String, (String, String, Result<BuildDoc, Diagnostic>)> = BTreeMap::new();
    for b in file.get("build_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let bd = &file["builds"][b];
        let rel = bd.pointer("/input/path").and_then(Value::as_str).ok_or_else(|| format!("adversarial {b}: no input.path"))?;
        if !texts.contains_key(b) {
            let p = resolve(rel).ok_or_else(|| format!("adversarial {b}: input {rel} not found"))?;
            let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let hash = sha256_hex(&bytes);
            let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", p.display()))?;
            let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| Diagnostic::error(e.code.clone(), "CAP-02", b, e.to_string()));
            texts.insert(b.to_owned(), (text, hash, doc));
        }
        let (_, hash, doc) = &texts[b];
        for v in bd.get("variant_order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            let vd = &bd["variants"][v];
            if !vd.is_object() {
                return Err(format!("adversarial {b}: variant {v} listed but missing"));
            }
            out.push(Case {
                corpus_id: b.to_owned(),
                variant: v.to_owned(),
                file_hash: hash.clone(),
                want_hash: bd.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned),
                doc: doc.clone(),
                variant_def: vd.get("variant").cloned().unwrap_or(Value::Null),
                probe: vd.get("probe").cloned().unwrap_or(Value::Null),
                info: vd.get("info").cloned().unwrap_or(Value::Null),
                rust_info: None,
                oracle_fork: fork.clone(),
            });
        }
    }
    Ok(out)
}

/// Input text of an adversarial build (for the engine `info` call).
// @spec CAP-12#6.1
pub fn adversarial_text(file: &Value, build: &str, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Option<String> {
    let rel = file["builds"][build].pointer("/input/path")?.as_str()?;
    std::fs::read_to_string(resolve(rel)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-12#7.1, README#5.5, CAP-12#16.2
    #[test]
    fn float_class_passes_within_1e9_and_fails_beyond() {
        let (m, c) = compare_float("player.EffectiveMovementSpeedMod", Some(&json!(1.484 + 1e-12)), Some(&json!(1.484)), "b/saved");
        assert_eq!((m.verdict, c, m.class), (MetricVerdict::Pass, None, Some(ToleranceClass::Float)));
        assert!(m.explain.is_none());
        // Fault injection: 2e-9 relative fails a float metric (CAP-12 §16 item 2).
        let (m, c) = compare_float("player.EffectiveMovementSpeedMod", Some(&json!(1.484 * (1.0 + 2e-9))), Some(&json!(1.484)), "b/saved");
        assert_eq!((m.verdict, c), (MetricVerdict::Fail, Some("parity.value_mismatch")));
        assert_eq!(m.explain.unwrap().build, "b/saved");
        let (m, c) = compare_float("player.MovementSpeedMod", None, Some(&json!(1.0)), "b");
        assert_eq!((m.verdict, c), (MetricVerdict::Fail, Some("parity.missing_key")));
    }

    // @spec CAP-05#10.1, CAP-12#7.1
    #[test]
    fn or_zero_treats_absent_as_zero_only_against_zero() {
        assert!(compare_or_zero("x", None, None, "b").is_none());
        let (m, c) = compare_or_zero("x", None, Some(&json!(0)), "b").unwrap();
        assert_eq!((m.verdict, c), (MetricVerdict::Pass, None));
        let (_, c) = compare_or_zero("x", Some(&json!(0)), None, "b").unwrap();
        assert_eq!(c, None);
        let (_, c) = compare_or_zero("x", None, Some(&json!(5)), "b").unwrap();
        assert_eq!(c, Some("parity.missing_key"));
        let (_, c) = compare_or_zero("x", Some(&json!(4)), Some(&json!(5)), "b").unwrap();
        assert_eq!(c, Some("parity.value_mismatch"));
    }

    // @spec CAP-12#7.1, CAP-12#12
    #[test]
    fn numbers_are_oracle_shaped() {
        assert_eq!(num(1747.0), json!(1747));
        assert_eq!(num(1.484), json!(1.484));
        assert_eq!(num(f64::NAN), Value::Null);
        assert_eq!(num(-3.0), json!(-3));
    }

    // @spec CAP-10#6.7, CAP-05#6.1, CAP-12#6.2
    #[test]
    fn variant_options_carry_weapon_set_config_and_custom_mods() {
        let o = variant_options(&json!({ "id": "x", "weapon_set": 2, "config": { "resistancePenalty": -30 }, "custom_mods": "+12% to Cold Resistance" }));
        assert_eq!(o.weapon_set, Some(2));
        assert_eq!(o.overrides.values.get("resistancePenalty"), Some(&Some(ConfigValue::Number(-30.0))));
        assert_eq!(o.overrides.custom_mods.as_deref(), Some("+12% to Cold Resistance"));
        let d = variant_options(&Value::Null);
        assert_eq!((d.weapon_set, d.overrides.custom_mods), (None, None));
    }

    // @spec CAP-04#10.4, CAP-12#7.1
    #[test]
    fn uncaptured_tree_keys_are_listed_not_compared() {
        let rust = json!({ "pathDist": { "1": 2 }, "depends": { "5": [5] }, "points": {} });
        let probe = json!({ "points": {}, "reachable_unallocated": 1 });
        assert_eq!(uncaptured(&probe), vec!["pathDist", "depends"]);
        let (m, _) = tree_metrics(&rust, &probe, "b");
        assert!(m.iter().all(|x| !x.path.starts_with("tree.pathDist") && !x.path.starts_with("tree.depends")), "{m:#?}");
        assert!(m.iter().any(|x| x.path == "tree.reachable_unallocated"), "counts are still compared");
        let probe = json!({ "points": {}, "pathDist": { "1": 2 }, "depends": { "5": [5] } });
        assert!(uncaptured(&probe).is_empty());
        let (m, c) = tree_metrics(&rust, &probe, "b");
        assert!(m.iter().any(|x| x.path == "tree.depends[5]") && m.iter().any(|x| x.path == "tree.pathDist.sha256"));
        assert!(!c.contains("parity.value_mismatch") || m.iter().any(|x| x.verdict == MetricVerdict::Fail && !x.path.starts_with("tree.p") && !x.path.starts_with("tree.d")));
    }

    // @spec CAP-04#10.3, CAP-12#7.1
    #[test]
    fn path_dist_mismatches_are_counted_and_listed() {
        let rust = json!({ "pathDist": { "1": 2, "3": 4 }, "depends": {}, "points": {} });
        let oracle = json!({ "pathDist": { "1": 2, "3": 5 }, "depends": {}, "points": {} });
        let (m, c) = tree_metrics(&rust, &oracle, "b");
        assert!(c.contains("parity.value_mismatch"));
        let get = |p: &str| m.iter().find(|x| x.path == p).unwrap_or_else(|| panic!("{p}"));
        assert_eq!(get("tree.pathDist.mismatches").rust, Some(json!(1)));
        assert_eq!(get("tree.pathDist[3]").verdict, MetricVerdict::Fail);
        assert_eq!(get("tree.pathDist.count").verdict, MetricVerdict::Pass);
        assert_eq!(get("tree.pathDist.sha256").verdict, MetricVerdict::Fail);
    }
}
