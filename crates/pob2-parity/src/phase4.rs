//! The Phase 4 gate (README §3 Phase 4; CAP-07 §10; CAP-08 §6.6, §10.2): minions, spectres,
//! companions, totems and the Infernal Legion derived actor of every Phase 4 oracle build —
//! moonlaif (`<id>.phase4.oracle.json`, groups 1 / 3 / 4 / 7 / 8 / 10 × 4 presets) and every
//! build of the Phase 4 adversarial file (`pob2-oracle-phase4/1`, `p4_01`..`p4_08`) for every
//! variant and evaluated socket group — plus the CAP-07 §10.4 template sweep
//! (`phase4_templates.oracle.json`: every minion / spectre / companion template at the swept
//! minion levels, and every minion template at the exhausted level table), all evaluated end to
//! end through [`pob2_calc::evaluate_build_phase2`]:
//!
//! - `phase4.minions` (per group; `float` = rel 1e-9 with equal values exact, ids / kinds /
//!   skill lists / counts of actors `exact`):
//!   - `minion.present`, `minion.type`, `minion.kind`, `minion.main_skill_id`, `minion.skills`,
//!     `minion.weaponData1.type` (`exact`); `minion.level`, `minion.count`,
//!     `minion.hiddenDamageFixup`, `minion.weaponData1.*` (`float`);
//!   - `minion.output.*`: every requested minion output (`named`, minus the Phase 5 keys) and
//!     `minion.absent_keys_present` (`exact` `[]`) for the outputs PoB did not produce;
//!   - `minion.LifeInc` / `minion.LifeMore` / `minion.LifeNetScaling` against `queries.Life` and
//!     `minion.query.<stat>.<BASE|INC|MORE>`: the minion ModDB queries (`cfg = nil`);
//!   - `derived.count` and `derived[i].{id, skill}` (`exact`), `derived[i].{count, owner_group,
//!     IL_IgniteDPS, named.*}` (`float`), `derived[i].absent_keys_present` (`exact` `[]`): the
//!     Infernal Legion derived actors;
//!   - `player.*` (minus the Phase 5 keys) and `player.absent_keys_present`: player outputs that
//!     depend on minion groups (reservation, `TotalSpectreLife`, ally mitigation, limits);
//!   - `reservation.spectreReservation` / `reservation.companionReservation` (`exact`) and the
//!     totem record (`totem.totemLevel`, `totem.<Totem*>`, `float`);
//!   - `minion.error_diagnostics` (`exact` `[]`).
//! - `phase4.coverage` (per case): import errors, calculation errors, input hash, fork commit.
//! - `phase4.templates` (per swept template): per level `@<level>.*` — level tables, the
//!   `initMinionModDB` base rows (`base_row_keys` `exact`), the derived base stats, the template
//!   weapon, the skill list and main skill, every swept minion output and the
//!   `level_table_exhausted` flag; `phase4.templates_coverage`: oracle section errors, template /
//!   evaluation counts and the fork commit.
//!
//! The Rust side is one canonical JSON document per `(build, variant, group)` ([`facts`]) and per
//! swept template ([`sweep_facts`]); the determinism check hashes both (CAP-12 §7.1, §7.2).
//! Only Phase 5 keys are out of scope: Full DPS (`FullDPS`, `FullDotDPS`) and EHP (`TotalEHP`).

use std::collections::{BTreeMap, BTreeSet};

use pob2_calc::constants::CombatData;
use pob2_calc::minions::{MinionEvaluation, MinionKind};
use pob2_calc::mods::ModKind;
use pob2_calc::{evaluate_build_phase2, GameData, Phase2Evaluation, Phase2Options, SkillCatalog};
use pob2_cli::calc::CalcData;
use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_sdk::*;
use serde_json::{json, Map, Value};

use crate::phase1::{compare_float, num};
use crate::phase2::{evaluation_facts, options, run_case_with, Case, CaseOutput};
use crate::{compare_exact, push, sha256_hex, Codes};

/// Schema of the Phase 4 oracle files (corpus snapshots, adversarial and template files).
pub const PHASE4_SCHEMA: &str = "pob2-oracle-phase4/1";
/// Phase 4 adversarial oracle looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const ADVERSARIAL4_FILE: &str = "adversarial/phase4_adversarial.oracle.json";
/// Phase 4 template-sweep oracle looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const TEMPLATES4_FILE: &str = "adversarial/phase4_templates.oracle.json";
/// Keys of the Phase 5 gate (Full DPS roll-up, EHP): never compared in Phase 4.
pub const PHASE5_KEYS: [&str; 3] = ["TotalEHP", "FullDPS", "FullDotDPS"];
/// Probe-derived minion keys (`Sum("INC", "Life")`, `More("Life")`, their product): PoB's output
/// never holds them; they are compared against `queries.Life`.
pub const PROBE_KEYS: [&str; 3] = ["LifeInc", "LifeMore", "LifeNetScaling"];
/// Minion ModDB stats whose `initMinionModDB` base rows the template sweep compares.
pub const BASE_ROW_STATS: [&str; 11] = ["Life", "LifeConvertToEnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "CritMultiplier", "ProjectileCount", "Damage"];

/// `float` comparison of an engine number against an oracle scalar (booleans as 0 / 1); `None`
/// when the oracle holds no number there (nothing to compare).
// @spec CAP-07#10.2, CAP-12#7.1
fn float(path: &str, rust: Option<&Value>, want: &Value, build: &str) -> Option<(ParityMetric, Option<&'static str>)> {
    let w = match want {
        Value::Number(_) => want.clone(),
        Value::Bool(b) => json!(u8::from(*b)),
        _ => return None,
    };
    let r = match rust {
        Some(Value::Bool(b)) => Some(json!(u8::from(*b))),
        r => r.cloned(),
    };
    Some(compare_float(path, r.as_ref(), Some(&w), build))
}

/// Push `float` when the oracle holds a number.
// @spec CAP-07#10.2, CAP-12#7.1
fn push_float(metrics: &mut Vec<ParityMetric>, codes: &mut Codes, path: &str, rust: Option<&Value>, want: &Value, build: &str) {
    if let Some(r) = float(path, rust, want, build) {
        push(metrics, codes, r);
    }
}

/// `actor.kind` as the oracle names it.
// @spec CAP-07#4.1
pub fn kind_name(k: MinionKind) -> &'static str {
    match k {
        MinionKind::Minion => "minion",
        MinionKind::Spectre => "spectre",
        MinionKind::Companion => "companion",
        MinionKind::Totem => "totem",
    }
}

/// `Sum` / `More` of one minion ModDB stat with `cfg = nil` (the probe's `minion_queries`).
// @spec CAP-07#6.3, CAP-03#5
fn query(m: &MinionEvaluation, kind: &str, stat: &str) -> f64 {
    match kind {
        "BASE" => m.query(ModKind::Base, stat),
        "INC" => m.query(ModKind::Inc, stat),
        _ => m.query(ModKind::More, stat),
    }
}

/// An engine output map as canonical JSON numbers.
// @spec CAP-12#7.2
fn output_json<'a>(it: impl Iterator<Item = (&'a str, f64)>) -> Value {
    Value::Object(it.map(|(k, v)| (k.to_owned(), num(v))).collect())
}

/// Canonical Rust facts of one evaluation (CAP-07 §4.3, §4.4; CAP-12 §7.2): the Phase 2 facts
/// ([`evaluation_facts`]: the whole `env.player.output`, the main skill, error diagnostics) plus
/// `minion` (actor, weapon, `output.Minion`, the ModDB queries `want` requests, the summoning
/// template's reservation inputs; `null` without a main-skill minion), `derived` (the Infernal
/// Legion actors with their outputs) and `minion_errors` (`minion.*` error codes).
// @spec CAP-07#4.3, CAP-07#4.4, CAP-07#6.3, CAP-07#10.1, CAP-12#7.2
pub fn evaluation_facts4(e: &Phase2Evaluation, want: &Value) -> Value {
    let mut f = evaluation_facts(e);
    f["minion"] = match &e.minion {
        None => Value::Null,
        Some(m) => {
            let mut queries = Map::new();
            for (stat, q) in want["minion"]["queries"].as_object().into_iter().flatten().filter(|(s, _)| *s != "flags") {
                let kinds: Map<String, Value> = ["BASE", "INC", "MORE"].iter().filter(|k| q.get(**k).is_some()).map(|k| (k.to_string(), num(query(m, k, stat)))).collect();
                queries.insert(stat.clone(), Value::Object(kinds));
            }
            let t = &m.actor.template;
            json!({
                "type": t.id, "kind": kind_name(m.actor.kind), "level": num(m.actor.level), "count": num(m.actor.count),
                "hiddenDamageFixup": num(m.actor.base.hidden_damage_fixup), "main_skill_id": m.main_skill_id, "skills": m.actor.skill_list,
                "weapon": output_json(m.actor.weapon.source().iter().map(|(k, v)| (k.as_str(), *v))), "weapon_range": m.actor.weapon.range.map(num),
                "weapon_type": m.actor.weapon.weapon_type, "output": output_json(m.output.iter()), "queries": queries,
                "spectreReservation": t.spectre_reservation.map(num), "companionReservation": t.companion_reservation.map(num),
            })
        }
    };
    let derived: Vec<Value> = e
        .minion
        .iter()
        .flat_map(|m| &m.derived)
        .map(|a| json!({ "id": a.id, "skill": a.skill_id, "count": num(a.count), "owner_group": a.owner_group, "outputs": output_json(a.outputs.iter()) }))
        .collect();
    f["derived"] = json!(derived);
    let errs: Vec<&str> = e.diagnostics.iter().filter(|d| d.code.starts_with("minion.") && d.is_error()).map(|d| d.code.as_str()).collect();
    f["minion_errors"] = json!(errs);
    f
}

/// Facts of every evaluated group of a case: `{group: facts}`. `Err` = import failure or a bad
/// preset name.
// @spec CAP-07#10.1, CAP-12#7.2
pub fn facts(calc: &CalcData, pack: &Pack, c: &Case) -> Result<Value, ErrorObject> {
    let doc = c.doc.as_ref().map_err(|d| ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone()))?;
    let mut out = Map::new();
    for &g in &c.groups {
        let opts = options(&c.variant_def, g).map_err(ErrorObject::bad_args)?;
        let e = calc.evaluate_phase2(pack, doc, &opts)?;
        let want = c.evaluations.get(&g).cloned().unwrap_or(Value::Null);
        out.insert(g.to_string(), evaluation_facts4(&e, &want));
    }
    Ok(Value::Object(out))
}

/// Minion actor metrics of one group (see the module docs).
// @spec CAP-07#4.3, CAP-07#6.1, CAP-07#6.2, CAP-07#6.3, CAP-07#10.1, CAP-07#10.2
fn minion_metrics(m: &Value, want: &Value, build: &str, metrics: &mut Vec<ParityMetric>, codes: &mut Codes) {
    let present = |v: &Value| json!(v.is_object());
    push(metrics, codes, compare_exact("minion.present", Some(&present(m)), Some(&present(want)), build));
    if !want.is_object() || !m.is_object() {
        return;
    }
    push(metrics, codes, compare_exact("minion.type", m.get("type"), want.get("type"), build));
    push(metrics, codes, compare_exact("minion.kind", m.get("kind"), want.get("kind"), build));
    for k in ["level", "count", "hiddenDamageFixup"] {
        push_float(metrics, codes, &format!("minion.{k}"), m.get(k), &want[k], build);
    }
    push(metrics, codes, compare_exact("minion.main_skill_id", m.get("main_skill_id"), Some(&want["main_skill_id"]), build));
    let skills: Vec<&str> = want["skills"].as_array().into_iter().flatten().filter_map(|s| s["id"].as_str()).collect();
    push(metrics, codes, compare_exact("minion.skills", m.get("skills"), Some(&json!(skills)), build));
    let w = &want["weaponData1"];
    for k in ["AttackRate", "CritChance", "PhysicalMin", "PhysicalMax"] {
        if let Some(v) = w.get(k) {
            push_float(metrics, codes, &format!("minion.weaponData1.{k}"), m["weapon"].get(k), v, build);
        }
    }
    if let Some(r) = w.get("range") {
        push_float(metrics, codes, "minion.weaponData1.range", m.get("weapon_range").filter(|v| !v.is_null()), r, build);
    }
    if let Some(t) = w.get("type").filter(|t| t.is_string()) {
        push(metrics, codes, compare_exact("minion.weaponData1.type", m.get("weapon_type"), Some(t), build));
    }
    let out = &m["output"];
    for (k, v) in want["named"].as_object().into_iter().flatten().filter(|(k, _)| !PHASE5_KEYS.contains(&k.as_str())) {
        push_float(metrics, codes, &format!("minion.output.{k}"), out.get(k), v, build);
    }
    let absent: Vec<Value> = want["absent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|k| !PROBE_KEYS.contains(k) && !PHASE5_KEYS.contains(k) && out.get(*k).is_some())
        .map(|k| json!(k))
        .collect();
    push(metrics, codes, compare_exact("minion.absent_keys_present", Some(&json!(absent)), Some(&json!([])), build));
    let ql = &want["queries"]["Life"];
    push_float(metrics, codes, "minion.LifeInc", out.get("LifeInc"), &ql["INC"], build);
    push_float(metrics, codes, "minion.LifeMore", out.get("LifeMore"), &ql["MORE"], build);
    if let (Some(i), Some(mo)) = (ql["INC"].as_f64(), ql["MORE"].as_f64()) {
        push(metrics, codes, compare_float("minion.LifeNetScaling", out.get("LifeNetScaling"), Some(&json!((1.0 + i / 100.0) * mo)), build));
    }
    for (stat, q) in want["queries"].as_object().into_iter().flatten().filter(|(s, _)| *s != "flags") {
        for kind in ["BASE", "INC", "MORE"] {
            if let Some(v) = q.get(kind) {
                push_float(metrics, codes, &format!("minion.query.{stat}.{kind}"), m["queries"][stat].get(kind), v, build);
            }
        }
    }
}

/// Infernal Legion derived actor metrics (CAP-07 §4.4, §6.5, §10.3).
// @spec CAP-07#4.4, CAP-07#6.5, CAP-07#10.3
fn derived_metrics(got: &Value, want: &Value, build: &str, metrics: &mut Vec<ParityMetric>, codes: &mut Codes) {
    let actors = want["actors"].as_array().cloned().unwrap_or_default();
    let got = got.as_array().cloned().unwrap_or_default();
    push(metrics, codes, compare_exact("derived.count", Some(&json!(got.len())), Some(&json!(actors.len())), build));
    for (i, (a, w)) in got.iter().zip(&actors).enumerate() {
        let p = format!("derived[{i}]");
        push(metrics, codes, compare_exact(&format!("{p}.id"), a.get("id"), w.get("id"), build));
        push(metrics, codes, compare_exact(&format!("{p}.skill"), a.get("skill"), w.get("skill"), build));
        push_float(metrics, codes, &format!("{p}.count"), a.get("count"), &w["count"], build);
        push_float(metrics, codes, &format!("{p}.owner_group"), a.get("owner_group"), &w["owner_group"], build);
        let out = &a["outputs"];
        push_float(metrics, codes, &format!("{p}.IL_IgniteDPS"), out.get("IgniteDPS"), &w["IL_IgniteDPS"], build);
        for (k, v) in w["named"].as_object().into_iter().flatten() {
            push_float(metrics, codes, &format!("{p}.named.{k}"), out.get(k), v, build);
        }
        let absent: Vec<Value> = w["absent"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|k| out.get(*k).is_some()).map(|k| json!(k)).collect();
        push(metrics, codes, compare_exact(&format!("{p}.absent_keys_present"), Some(&json!(absent)), Some(&json!([])), build));
    }
}

/// Phase 4 metrics of one group (see the module docs): minion actor, derived actors, player
/// outputs depending on minion groups, reservation inputs, the totem record and the `minion.*`
/// error diagnostics.
// @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-07#4.1, CAP-07#6.4, CAP-06#6.6, CAP-08#6.6, CAP-08#10.2, CAP-12#7.1
pub fn phase4_metrics(rust: &Value, want: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    minion_metrics(&rust["minion"], &want["minion"], build, &mut metrics, &mut codes);
    derived_metrics(&rust["derived"], &want["derived_actors"], build, &mut metrics, &mut codes);
    let out = &rust["offence"];
    for (k, v) in want["player"].as_object().into_iter().flatten().filter(|(k, _)| !PHASE5_KEYS.contains(&k.as_str())) {
        push_float(&mut metrics, &mut codes, &format!("player.{k}"), out.get(k), v, build);
    }
    let absent: Vec<Value> = want["player_absent"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|k| out.get(*k).is_some()).map(|k| json!(k)).collect();
    push(&mut metrics, &mut codes, compare_exact("player.absent_keys_present", Some(&json!(absent)), Some(&json!([])), build));
    if rust["minion"].is_object() {
        for k in ["spectreReservation", "companionReservation"] {
            let w = want["reservation"].get(k).filter(|v| v.is_number());
            let r = rust["minion"].get(k).filter(|v| !v.is_null());
            push(&mut metrics, &mut codes, compare_exact(&format!("reservation.{k}"), r, w, build));
        }
    }
    if let Some(t) = want.get("totem").filter(|t| t.is_object()) {
        push_float(&mut metrics, &mut codes, "totem.totemLevel", out.get("TotemLevel"), &t["totemLevel"], build);
        for (k, v) in t["output"].as_object().into_iter().flatten() {
            push_float(&mut metrics, &mut codes, &format!("totem.{k}"), out.get(k), v, build);
        }
    }
    push(&mut metrics, &mut codes, compare_exact("minion.error_diagnostics", rust.get("minion_errors"), Some(&json!([])), build));
    (metrics, codes.0)
}

/// Evaluate and compare one case: one `phase4.minions` entry per evaluated group, then the
/// `phase4.coverage` entry (CAP-12 §6.3, §9).
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-07#10.1
pub fn run_case(calc: &CalcData, pack: &Pack, pack_fork: &str, c: &Case) -> CaseOutput {
    run_case_with(c, pack_fork, "phase4", "phase4.minions", facts(calc, pack, c), phase4_metrics)
}

/// Facts of every case from scratch (one determinism run).
// @spec CAP-12#7.2, CAP-11#7.3
pub fn all_facts(calc: &CalcData, pack: &Pack, cases: &[Case]) -> Vec<Result<Value, ErrorObject>> {
    cases.iter().map(|c| facts(calc, pack, c)).collect()
}

/// Cases of a `pob2-oracle-phase4/1` adversarial file, in `build_order` × `variant_order`.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_cases(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Case>, String> {
    crate::phase2::adversarial_cases_of(file, PHASE4_SCHEMA, 4, pack, resolve)
}

/// Number of oracle values a case set is compared against (minion `named`, queries, derived
/// actor outputs, player outputs): for the run summary.
// @spec CAP-12#9, CAP-12#12
pub fn oracle_values(cases: &[Case]) -> usize {
    let n = |v: &Value| v.as_object().map_or(0, |o| o.values().filter(|x| x.is_number() || x.is_boolean()).count());
    cases
        .iter()
        .flat_map(|c| c.evaluations.values())
        .map(|e| {
            let m = &e["minion"];
            let q: usize = m["queries"].as_object().into_iter().flatten().filter(|(s, _)| *s != "flags").map(|(_, q)| n(q)).sum();
            let d: usize = e["derived_actors"]["actors"].as_array().into_iter().flatten().map(|a| n(&a["named"]) + 1).sum();
            n(&m["named"]) + q + d + n(&e["player"])
        })
        .sum()
}

// ---------------------------------------------------------------------------
// Template sweep (CAP-07 §10.4)
// ---------------------------------------------------------------------------

/// One swept template: its section, host group and the oracle record of every swept level.
#[derive(Debug, Clone)]
pub struct SweepTemplate {
    pub section: String,
    /// `minion`, `spectre` or `companion`.
    pub kind: String,
    pub host_skill: String,
    /// 1-based host socket group.
    pub group: usize,
    pub id: String,
    /// Oracle record per swept level (in `levels` order).
    pub levels: Vec<Value>,
}

/// One section of the sweep: the host gem level, the patched levels (`None` = exhausted table),
/// its templates and the oracle's own counts / errors.
#[derive(Debug, Clone)]
pub struct SweepSection {
    pub name: String,
    pub gem: usize,
    pub levels: Vec<Option<f64>>,
    pub templates: Vec<SweepTemplate>,
    pub want_templates: u64,
    pub want_evaluations: u64,
    pub errors: Value,
}

/// The decoded template-sweep oracle: the host build and its sections in `section_order`.
#[derive(Debug, Clone)]
pub struct Sweep {
    pub host_id: String,
    pub host_hash: String,
    pub want_hash: Option<String>,
    pub host_doc: Result<BuildDoc, Diagnostic>,
    pub sections: Vec<SweepSection>,
    pub oracle_fork: String,
}

impl Sweep {
    /// Swept evaluations (template × level).
    // @spec CAP-07#10.4
    pub fn evaluations(&self) -> usize {
        self.sections.iter().flat_map(|s| &s.templates).map(|t| t.levels.len()).sum()
    }

    /// Swept templates.
    // @spec CAP-07#10.4
    pub fn templates(&self) -> usize {
        self.sections.iter().map(|s| s.templates.len()).sum()
    }
}

/// Decode a `pob2-oracle-phase4/1` template-sweep file; the host input resolves through
/// `resolve` (a missing input is a harness setup error).
// @spec CAP-07#10.4, CAP-12#6.1, CAP-12#4
pub fn sweep_from(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Sweep, String> {
    if file.get("schema").and_then(Value::as_str) != Some(PHASE4_SCHEMA) {
        return Err(format!("phase 4 template oracle is not {PHASE4_SCHEMA}"));
    }
    let host = &file["host"];
    let rel = host.pointer("/input/path").and_then(Value::as_str).ok_or("phase 4 template oracle: no host.input.path")?;
    let p = resolve(rel).ok_or_else(|| format!("phase 4 template oracle: host input {rel} not found"))?;
    let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let host_hash = sha256_hex(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", p.display()))?;
    let host_id = host.get("id").and_then(Value::as_str).unwrap_or("phase4_sweep_host").to_owned();
    let host_doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| Diagnostic::error(e.code.clone(), "CAP-02", host_id.clone(), e.to_string()));
    let labels: Vec<String> = host_doc.as_ref().map(|d| d.groups().iter().map(|g| g.label.clone()).collect()).unwrap_or_default();
    let mut sections = Vec::new();
    for name in file["section_order"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let sec = &file["sections"][name];
        let kind = sec["kind"].as_str().ok_or_else(|| format!("template section {name}: no kind"))?.to_owned();
        let host_label = sec["host"].as_str().ok_or_else(|| format!("template section {name}: no host"))?;
        let host_skill = sec["host_skill"].as_str().ok_or_else(|| format!("template section {name}: no host_skill"))?.to_owned();
        let gem = sec["host_gem_level"].as_u64().ok_or_else(|| format!("template section {name}: no host_gem_level"))? as usize;
        let group = match &host_doc {
            Ok(_) => labels.iter().position(|l| l == host_label).ok_or_else(|| format!("template section {name}: host group {host_label} not in the host build"))? + 1,
            Err(_) => 1,
        };
        let levels: Vec<Option<f64>> = sec["levels"].as_array().into_iter().flatten().map(Value::as_f64).collect();
        let templates = sec["ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| SweepTemplate {
                section: name.to_owned(),
                kind: kind.clone(),
                host_skill: host_skill.clone(),
                group,
                id: id.to_owned(),
                levels: sec["templates"][id]["levels"].as_array().cloned().unwrap_or_default(),
            })
            .collect();
        let counts = &file["counts"][name];
        sections.push(SweepSection {
            name: name.to_owned(),
            gem,
            levels,
            templates,
            want_templates: counts["templates"].as_u64().unwrap_or(0),
            want_evaluations: counts["evaluations"].as_u64().unwrap_or(0),
            errors: sec["errors"].clone(),
        });
    }
    Ok(Sweep {
        host_id,
        host_hash,
        want_hash: host.pointer("/input/sha256").and_then(Value::as_str).map(str::to_owned),
        host_doc,
        sections,
        oracle_fork: file.get("fork_commit").and_then(Value::as_str).unwrap_or_default().to_owned(),
    })
}

/// The game data with `minionLevelTable[gem]` patched to `level` (`None` = the exhausted table:
/// the entry and every later one removed, as the oracle's `nil`).
// @spec CAP-07#6.1, CAP-07#10.4
pub fn patched_game(game: &GameData, gem: usize, level: Option<f64>) -> GameData {
    let mut g = game.clone();
    match level {
        Some(l) => {
            if let Some(x) = g.minion.level_table.get_mut(gem - 1) {
                *x = l;
            }
        }
        None => g.minion.level_table.truncate(gem - 1),
    }
    g
}

/// The base-stat ModDB rows `initMinionModDB` wrote (`<stat>:<TYPE>:<source>` for sources
/// `Base` / `Hidden Level Scaling`): raw rows in insertion order, base layer first; a repeated
/// key keeps the last.
// @spec CAP-07#6.2, CAP-07#10.4
fn base_rows(m: &MinionEvaluation) -> Map<String, Value> {
    let mut layers = vec![&m.mod_db];
    while let Some(p) = layers.last().and_then(|l| l.parent()) {
        layers.push(p);
    }
    let mut out = Map::new();
    for db in layers.into_iter().rev() {
        for stat in BASE_ROW_STATS {
            for x in db.mods(stat) {
                let src = x.source_label.as_deref().unwrap_or("");
                if src != "Base" && src != "Hidden Level Scaling" {
                    continue;
                }
                let kind = match x.kind {
                    ModKind::Base => "BASE",
                    ModKind::Inc => "INC",
                    ModKind::More => "MORE",
                    _ => continue,
                };
                if let Some(v) = x.value.as_f64() {
                    out.insert(format!("{}:{kind}:{src}", x.name), num(v));
                }
            }
        }
    }
    out
}

/// Canonical facts of one swept evaluation (template × level): the minion's level tables, base
/// rows, derived base stats, weapon, skills, the swept outputs `want` requests and the
/// `level_table_exhausted` flag; `{"minion": null}` without a minion actor.
// @spec CAP-07#6.1, CAP-07#6.2, CAP-07#4.3, CAP-07#10.4, CAP-12#7.2
pub fn sweep_eval_facts(g: &GameData, r: &Phase2Evaluation, want: &Value) -> Value {
    let Some(m) = r.minion.as_ref() else { return json!({ "minion": null }) };
    let lvl = m.actor.level;
    let t = &g.minion;
    let at = |v: &[f64]| num(CombatData::at(v, lvl));
    let life_table = if m.actor.template.hostile { at(&t.monster_life) } else { at(&t.ally_life) };
    let tables = json!({ "monsterAllyLifeTable": at(&t.ally_life), "monsterLifeTable": at(&t.monster_life), "monsterAllyDamageTable": at(&t.ally_damage),
        "monsterDamageTable": at(&t.monster_damage), "monsterArmourTable": at(&g.combat.monster_armour), "monsterEvasionTable": at(&g.combat.monster_evasion) });
    let b = &m.actor.base;
    let res = if want["summonBeast"].as_bool() == Some(true) { m.actor.template.companion_resists } else { m.actor.template.resists };
    let derived = json!({ "life": num(b.life), "armour": num(b.armour), "evasion": num(b.evasion), "baseDamage": num(b.base_damage), "hiddenDamageFixup": num(b.hidden_damage_fixup),
        "physicalMin": num(b.physical_min), "physicalMax": num(b.physical_max), "esConvert": b.life_to_energy_shield.map(num), "fireResist": num(res[0]), "chaosResist": num(res[3]) });
    let output: Map<String, Value> = want["output"].as_object().into_iter().flatten().filter_map(|(k, _)| m.get(k).map(|v| (k.clone(), num(v)))).collect();
    let exhausted = r.diagnostics.iter().any(|x| x.code == "minion.level_table_exhausted" && x.subject.contains(&format!("group {} ", m.group)));
    json!({
        "minion_level": num(lvl), "hiddenDamageFixup": num(b.hidden_damage_fixup), "lifeTableValue": life_table, "tables": tables, "base": base_rows(m), "derived": derived,
        "template_weapon": !m.actor.weapon.from_player, "weapon": output_json(m.actor.weapon.source().iter().map(|(k, v)| (k.as_str(), *v))),
        "skills": m.actor.skill_list, "main_skill": m.main_skill_id, "output": output, "level_table_exhausted": exhausted,
    })
}

/// Facts of one swept template at every swept level (`{level index: facts}`): the template goes
/// through the spectre / beast list or the host skill's `minionList` (restored afterwards) and
/// the host gem's `skillMinion`; each level through a patched `minionLevelTable[host gem level]`
/// (`games`, in level order).
// @spec CAP-07#10.4, CAP-07#6.1, CAP-07#6.4
fn template_facts(calc: &CalcData, pack: &Pack, tree: &pob2_calc::TreeData, cat: &mut SkillCatalog, host: &BuildDoc, t: &SweepTemplate, games: &[GameData]) -> Value {
    let saved = cat.effects.get(&t.host_skill).map(|e| e.minion_list.clone());
    let mut doc = host.clone();
    match t.kind.as_str() {
        "spectre" => doc.spectres = vec![t.id.clone()],
        "companion" => doc.beasts = vec![t.id.clone()],
        _ => {
            if let Some(e) = cat.effects.get_mut(&t.host_skill) {
                e.minion_list = vec![t.id.clone()];
            }
        }
    }
    let set = doc.selection.active_skill_set;
    let idx = doc.skill_sets.iter().position(|s| s.id == set).unwrap_or(0);
    if let Some(gem) = doc.skill_sets.get_mut(idx).and_then(|s| s.groups.get_mut(t.group - 1)).and_then(|g| g.gems.get_mut(0)) {
        gem.skill_minion = Some(t.id.clone());
    }
    let mut f = Map::new();
    for (i, want) in t.levels.iter().enumerate() {
        let Some(g) = games.get(i) else { break };
        let r = evaluate_build_phase2(pack, g, &calc.parser, tree, cat, &doc, &Phase2Options { main_socket_group: Some(t.group as u32), ..Default::default() });
        f.insert(i.to_string(), sweep_eval_facts(g, &r, want));
    }
    if let (Some(list), Some(e)) = (saved, cat.effects.get_mut(&t.host_skill)) {
        e.minion_list = list;
    }
    Value::Object(f)
}

/// Facts of every swept template, in section × template order: `[{level index: facts}]`
/// ([`template_facts`]). The templates are independent evaluations: `workers` threads (≥ 1)
/// take every `workers`-th template, each with its own skill catalog (the `minionList` swap
/// mutates it), and the results are reassembled in template order, so the output does not
/// depend on `workers`.
// @spec CAP-07#10.4, CAP-07#6.1, CAP-07#6.4, CAP-12#7.2, CAP-11#7.3
pub fn sweep_facts(calc: &CalcData, pack: &Pack, sweep: &Sweep, workers: usize) -> Vec<Result<Value, ErrorObject>> {
    let host = match &sweep.host_doc {
        Ok(d) => d,
        Err(d) => return vec![Err(ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone()))],
    };
    let prep = || -> Result<(std::sync::Arc<SkillCatalog>, std::sync::Arc<pob2_calc::TreeData>), ErrorObject> { Ok((calc.catalog(pack)?, calc.tree(pack, &host.tree_version)?)) };
    let (base, tree) = match prep() {
        Ok(x) => x,
        Err(e) => return vec![Err(e)],
    };
    let games: Vec<Vec<GameData>> = sweep.sections.iter().map(|sec| sec.levels.iter().map(|l| patched_game(&calc.game, sec.gem, *l)).collect()).collect();
    let jobs: Vec<(usize, &SweepTemplate)> = sweep.sections.iter().enumerate().flat_map(|(si, sec)| sec.templates.iter().map(move |t| (si, t))).collect();
    let workers = workers.clamp(1, jobs.len().max(1));
    let run = |w: usize| -> Vec<(usize, Result<Value, ErrorObject>)> {
        let mut cat = (*base).clone();
        jobs.iter().enumerate().skip(w).step_by(workers).map(|(i, (si, t))| (i, Ok(template_facts(calc, pack, &tree, &mut cat, host, t, &games[*si])))).collect()
    };
    let mut out: Vec<(usize, Result<Value, ErrorObject>)> = if workers == 1 {
        run(0)
    } else {
        std::thread::scope(|s| {
            let hs: Vec<_> = (0..workers).map(|w| (w, s.spawn(move || run(w)))).collect();
            hs.into_iter()
                .flat_map(|(w, h)| h.join().unwrap_or_else(|_| (w..jobs.len()).step_by(workers).map(|i| (i, Err(ErrorObject::engine("thread panicked", "parity.thread")))).collect()))
                .collect()
        })
    };
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, f)| f).collect()
}

/// The `@<level>` label of a swept level record (`@1`, `@exhausted`).
// @spec CAP-07#10.4
fn level_label(want: &Value) -> String {
    match &want["level"] {
        Value::Number(n) => format!("@{n}"),
        Value::String(s) => format!("@{s}"),
        v => format!("@{v}"),
    }
}

/// Metrics of one swept template against its oracle levels (see the module docs).
// @spec CAP-07#10.4, CAP-07#6.1, CAP-07#6.2, CAP-07#4.2, CAP-07#4.3, CAP-12#7.1
pub fn sweep_metrics(rust: &Value, levels: &[Value], build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let mut metrics = Vec::new();
    let mut codes = Codes::default();
    for (i, want) in levels.iter().enumerate() {
        let l = level_label(want);
        let r = &rust[i.to_string()];
        if let Some(e) = want.get("error") {
            push(&mut metrics, &mut codes, compare_exact(&format!("{l}.oracle_error"), Some(e), None, build));
            continue;
        }
        // `sweep_eval_facts` writes `{"minion": null}` without an actor and no `minion` key with
        // one (indexing a missing key would read as null too).
        let has = json!(r.is_object() && !r.get("minion").is_some_and(Value::is_null) && r.get("minion_level").is_some());
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.minion"), Some(&has), Some(&json!(true)), build));
        if has != json!(true) {
            continue;
        }
        for k in ["minion_level", "hiddenDamageFixup", "lifeTableValue"] {
            push_float(&mut metrics, &mut codes, &format!("{l}.{k}"), r.get(k), &want[k], build);
        }
        for (k, v) in want["tables"].as_object().into_iter().flatten() {
            push_float(&mut metrics, &mut codes, &format!("{l}.tables.{k}"), r["tables"].get(k), v, build);
        }
        let rk: Vec<&String> = r["base"].as_object().map(|o| o.keys().collect()).unwrap_or_default();
        let wk: Vec<&String> = want["base"].as_object().map(|o| o.keys().collect()).unwrap_or_default();
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.base_row_keys"), Some(&json!(rk)), Some(&json!(wk)), build));
        for (k, v) in want["base"].as_object().into_iter().flatten() {
            push_float(&mut metrics, &mut codes, &format!("{l}.base.{k}"), r["base"].get(k), v, build);
        }
        let dv = &want["derived"];
        for k in ["life", "armour", "evasion", "baseDamage", "hiddenDamageFixup", "physicalMin", "physicalMax", "fireResist", "chaosResist"] {
            push_float(&mut metrics, &mut codes, &format!("{l}.derived.{k}"), r["derived"].get(k), &dv[k], build);
        }
        let es = |v: Option<&Value>| v.filter(|x| x.is_number()).cloned().unwrap_or(Value::Null);
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.derived.esConvert"), Some(&es(r["derived"].get("esConvert"))), Some(&es(dv.get("esConvert"))), build));
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.template_weapon"), r.get("template_weapon"), Some(&json!(want["template_weapon"].as_bool() == Some(true))), build));
        for (k, v) in want["weapon"].as_object().into_iter().flatten() {
            push_float(&mut metrics, &mut codes, &format!("{l}.weapon.{k}"), r["weapon"].get(k), v, build);
        }
        let skills: Vec<&str> = want["skills"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.skills"), r.get("skills"), Some(&json!(skills)), build));
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.main_skill"), r.get("main_skill"), Some(&want["main_skill"]), build));
        for (k, v) in want["output"].as_object().into_iter().flatten() {
            push_float(&mut metrics, &mut codes, &format!("{l}.output.{k}"), r["output"].get(k), v, build);
        }
        push(&mut metrics, &mut codes, compare_exact(&format!("{l}.level_table_exhausted"), r.get("level_table_exhausted"), Some(&json!(want["level_table_exhausted"].as_bool() == Some(true))), build));
    }
    (metrics, codes.0)
}

/// Result of the sweep: its report entries, the failure codes raised and the Rust facts.
pub struct SweepOutput {
    pub entries: Vec<ParityEntry>,
    pub codes: BTreeSet<String>,
    pub facts: Vec<Result<Value, ErrorObject>>,
}

/// Evaluate (on `workers` threads, [`sweep_facts`]) and compare the sweep: one
/// `phase4.templates` entry per swept template, then the `phase4.templates_coverage` entry
/// (oracle section errors, counts, input hash, fork commit).
// @spec CAP-07#10.4, CAP-12#6.3, CAP-12#7.1, CAP-12#9
pub fn run_sweep(calc: &CalcData, pack: &Pack, pack_fork: &str, sweep: &Sweep, workers: usize) -> SweepOutput {
    let facts = sweep_facts(calc, pack, sweep, workers);
    let mut entries = Vec::new();
    let mut codes = BTreeSet::new();
    let input = |q: Value| ParityInput { corpus_id: Some(sweep.host_id.clone()), file_hash: Some(sweep.host_hash.clone()), variant: Some("templates".into()), query: Some(q) };
    let templates: Vec<&SweepTemplate> = sweep.sections.iter().flat_map(|s| &s.templates).collect();
    for (i, t) in templates.iter().enumerate() {
        let build = format!("{}/{}/{}", sweep.host_id, t.section, t.id);
        let (metrics, cs) = match facts.get(i).or_else(|| facts.first()) {
            Some(Ok(f)) => sweep_metrics(f, &t.levels, &build),
            Some(Err(err)) => {
                let (m, cd) = compare_exact("phase4.templates.evaluate", Some(&json!({ "error": err })), Some(&json!("ok")), &build);
                (vec![m], cd.into_iter().map(str::to_owned).collect())
            }
            None => (Vec::new(), BTreeSet::new()),
        };
        codes.extend(cs);
        entries.push(ParityEntry::new(input(json!({ "id": "phase4.templates", "command": "templates", "section": t.section, "template": t.id, "levels": t.levels.len() })), metrics));
    }
    let mut cov = Vec::new();
    let mut cc = Codes::default();
    let build = format!("{}/templates", sweep.host_id);
    let import_errors = match &sweep.host_doc {
        Ok(doc) => doc.diagnostics.iter().filter(|d| d.is_error() && d.code.starts_with("import.")).count(),
        Err(_) => 1,
    };
    push(&mut cov, &mut cc, compare_exact("coverage.import_errors", Some(&json!(import_errors)), Some(&json!(0)), &build));
    push(&mut cov, &mut cc, compare_exact("coverage.input_sha256", Some(&json!(sweep.host_hash)), sweep.want_hash.as_ref().map(|h| json!(h)).as_ref(), &build));
    for s in &sweep.sections {
        push(&mut cov, &mut cc, compare_exact(&format!("templates.{}.oracle_errors", s.name), Some(&s.errors), Some(&json!([])), &build));
        let evals: usize = s.templates.iter().map(|t| t.levels.len()).sum();
        push(&mut cov, &mut cc, compare_exact(&format!("templates.{}.templates", s.name), Some(&json!(s.templates.len())), Some(&json!(s.want_templates)), &build));
        push(&mut cov, &mut cc, compare_exact(&format!("templates.{}.evaluations", s.name), Some(&json!(evals)), Some(&json!(s.want_evaluations)), &build));
    }
    let (m, code) = compare_exact("coverage.pack_fork_commit", Some(&json!(pack_fork)), Some(&json!(sweep.oracle_fork)), &build);
    if code.is_some() {
        cc.0.insert("parity.commit_mismatch".into());
    }
    cov.push(m);
    if cc.0.contains("parity.value_mismatch") {
        cc.0.insert("parity.coverage_regression".into());
    }
    codes.extend(cc.0);
    entries.push(ParityEntry::new(input(json!({ "id": "phase4.templates_coverage", "command": "templates_coverage" })), cov));
    SweepOutput { entries, codes, facts }
}

/// Canonical hash of the Phase 4 facts: the per-case facts, then the per-template sweep facts
/// (CAP-12 §7.2).
// @spec CAP-12#7.2
pub fn facts_hash(cases: &[Result<Value, ErrorObject>], sweep: &[Result<Value, ErrorObject>]) -> String {
    let all: Vec<Result<Value, ErrorObject>> = cases.iter().chain(sweep).cloned().collect();
    crate::phase1::facts_hash(&all)
}

/// Facts of every case and swept template from scratch (one determinism run; the sweep on
/// `workers` threads).
// @spec CAP-12#7.2, CAP-11#7.3
pub fn all_facts_hash(calc: &CalcData, pack: &Pack, cases: &[Case], sweep: Option<&Sweep>, workers: usize) -> String {
    let s = sweep.map(|s| sweep_facts(calc, pack, s, workers)).unwrap_or_default();
    facts_hash(&all_facts(calc, pack, cases), &s)
}

/// Comparison count of a set of entries (for the run summary).
// @spec CAP-12#12
pub fn comparisons(entries: &[ParityEntry]) -> usize {
    entries.iter().map(|e| e.metrics.len()).sum()
}

/// Per-key count of the sweep levels compared (section → `(templates, evaluations)`).
// @spec CAP-07#10.4, CAP-12#12
pub fn sweep_counts(sweep: &Sweep) -> BTreeMap<String, (usize, usize)> {
    sweep.sections.iter().map(|s| (s.name.clone(), (s.templates.len(), s.templates.iter().map(|t| t.levels.len()).sum()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal oracle evaluation (spectre with one IL actor) and the matching Rust facts.
    // @spec CAP-12#16.2
    fn fixture() -> (Value, Value) {
        let want = json!({
            "minion": { "type": "Metadata/Monsters/X", "kind": "spectre", "level": 76, "count": 1, "hiddenDamageFixup": 0, "main_skill_id": "MeleeAtAnimationSpeed",
                "skills": [{ "id": "MeleeAtAnimationSpeed" }], "weaponData1": { "AttackRate": 1.2, "type": "None" },
                "named": { "Life": 81173, "CombinedDPS": 58965.52393253295, "FullDPS": 9 }, "absent": ["IgniteDPS", "LifeInc"],
                "queries": { "Life": { "INC": 279, "MORE": 1.2 }, "flags": {} } },
            "derived_actors": { "actors": [{ "id": "X (Infernal Legion)", "skill": "InfernalLegion", "count": 1, "owner_group": 4, "IL_IgniteDPS": 207688.31999999998,
                "named": { "TotalDPS": 0 }, "absent": ["BleedDPS"] }] },
            "player": { "SpiritReserved": 219, "TotalEHP": 1 }, "player_absent": ["TotalSpectreLife"],
            "reservation": { "spectreReservation": 84, "companionReservation": 42.3 },
        });
        let rust = json!({
            "offence": { "SpiritReserved": 219 },
            "minion": { "type": "Metadata/Monsters/X", "kind": "spectre", "level": 76, "count": 1, "hiddenDamageFixup": 0, "main_skill_id": "MeleeAtAnimationSpeed",
                "skills": ["MeleeAtAnimationSpeed"], "weapon": { "AttackRate": 1.2 }, "weapon_range": null, "weapon_type": "None",
                "output": { "Life": 81173, "CombinedDPS": 58965.52393253295, "LifeInc": 279, "LifeMore": 1.2, "LifeNetScaling": 4.548 },
                "queries": { "Life": { "INC": 279, "MORE": 1.2 } }, "spectreReservation": 84, "companionReservation": 42.3 },
            "derived": [{ "id": "X (Infernal Legion)", "skill": "InfernalLegion", "count": 1, "owner_group": 4, "outputs": { "IgniteDPS": 207688.31999999998, "TotalDPS": 0 } }],
            "minion_errors": [],
        });
        (want, rust)
    }

    // @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-12#7.1
    #[test]
    fn phase4_metrics_pass_on_matching_facts() {
        let (want, rust) = fixture();
        let (m, c) = phase4_metrics(&rust, &want, "moonlaif/saved");
        assert!(c.is_empty(), "{m:#?}");
        let paths: Vec<&str> = m.iter().map(|x| x.path.as_str()).collect();
        for p in ["minion.present", "minion.type", "minion.kind", "minion.level", "minion.skills", "minion.weaponData1.AttackRate", "minion.weaponData1.type", "minion.output.Life",
            "minion.output.CombinedDPS", "minion.absent_keys_present", "minion.LifeInc", "minion.LifeMore", "minion.LifeNetScaling", "minion.query.Life.INC", "derived.count",
            "derived[0].id", "derived[0].IL_IgniteDPS", "derived[0].named.TotalDPS", "derived[0].absent_keys_present", "player.SpiritReserved", "player.absent_keys_present",
            "reservation.spectreReservation", "reservation.companionReservation", "minion.error_diagnostics"] {
            assert!(paths.contains(&p), "{p} missing from {paths:?}");
        }
        assert!(!paths.contains(&"minion.output.FullDPS") && !paths.contains(&"player.TotalEHP"), "Phase 5 keys are not compared");
        assert_eq!(m.iter().find(|x| x.path == "minion.output.CombinedDPS").unwrap().class, Some(ToleranceClass::Float));
    }

    // @spec CAP-07#10.1, CAP-07#10.3, CAP-12#7.1, CAP-12#16.2
    #[test]
    fn phase4_metrics_fault_injection_flips_each_family() {
        let (want, rust) = fixture();
        let fail = |r: &Value| -> Vec<String> {
            let (m, c) = phase4_metrics(r, &want, "b");
            assert!(c.contains("parity.value_mismatch") || c.contains("parity.missing_key"), "{c:?}");
            m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.clone()).collect()
        };
        let mut r = rust.clone();
        r["minion"]["output"]["Life"] = json!(81173.0 * (1.0 + 1e-6));
        assert_eq!(fail(&r), vec!["minion.output.Life"]);
        let mut r = rust.clone();
        r["derived"][0]["outputs"]["IgniteDPS"] = json!(207688.31999999998 * (1.0 + 1e-6));
        r["derived"][0]["outputs"]["BleedDPS"] = json!(1);
        assert_eq!(fail(&r), vec!["derived[0].IL_IgniteDPS", "derived[0].absent_keys_present"]);
        let mut r = rust.clone();
        r["minion"]["type"] = json!("Metadata/Monsters/Y");
        r["minion"]["output"]["IgniteDPS"] = json!(5);
        r["offence"]["TotalSpectreLife"] = json!(5);
        r["minion_errors"] = json!(["minion.unknown_spectre"]);
        assert_eq!(fail(&r), vec!["minion.type", "minion.absent_keys_present", "player.absent_keys_present", "minion.error_diagnostics"]);
        let mut r = rust.clone();
        r["minion"] = Value::Null;
        r["derived"] = json!([]);
        assert_eq!(fail(&r), vec!["minion.present", "derived.count"]);
        // Within rel 1e-9 passes.
        let mut r = rust.clone();
        r["minion"]["output"]["CombinedDPS"] = json!(58965.52393253295 * (1.0 + 1e-12));
        assert!(phase4_metrics(&r, &want, "b").1.is_empty());
    }

    // @spec CAP-07#10.4, CAP-12#7.1, CAP-12#16.2
    #[test]
    fn sweep_metrics_compare_levels_and_flip_on_a_nudged_row() {
        let want = vec![json!({ "level": 40, "minion_level": 40, "hiddenDamageFixup": 0, "lifeTableValue": 51, "tables": { "monsterLifeTable": 15 }, "base": { "Life:BASE:Base": 27 },
            "derived": { "life": 27, "esConvert": 20 }, "template_weapon": true, "weapon": { "AttackRate": 1 }, "skills": ["A"], "main_skill": "A", "output": { "Life": 22 },
            "level_table_exhausted": false })];
        let rust = json!({ "0": { "minion_level": 40, "hiddenDamageFixup": 0, "lifeTableValue": 51, "tables": { "monsterLifeTable": 15 }, "base": { "Life:BASE:Base": 27 },
            "derived": { "life": 27, "esConvert": 20 }, "template_weapon": true, "weapon": { "AttackRate": 1 }, "skills": ["A"], "main_skill": "A", "output": { "Life": 22 },
            "level_table_exhausted": false } });
        let (m, c) = sweep_metrics(&rust, &want, "host/minion/A");
        assert!(c.is_empty(), "{m:#?}");
        assert!(m.iter().any(|x| x.path == "@40.output.Life") && m.iter().any(|x| x.path == "@40.base_row_keys"));
        let mut w = want.clone();
        w[0]["output"]["Life"] = json!(22.0 * (1.0 + 1e-6));
        w[0]["base"]["Life:BASE:Hidden Level Scaling"] = json!(1);
        let (m, c) = sweep_metrics(&rust, &w, "b");
        assert!(c.contains("parity.value_mismatch"));
        let failed: Vec<&str> = m.iter().filter(|x| x.verdict != MetricVerdict::Pass).map(|x| x.path.as_str()).collect();
        assert_eq!(failed, vec!["@40.base_row_keys", "@40.base.Life:BASE:Hidden Level Scaling", "@40.output.Life"]);
        let (m, _) = sweep_metrics(&json!({ "0": { "minion": null } }), &want, "b");
        assert_eq!(m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.as_str()).collect::<Vec<_>>(), vec!["@40.minion"]);
    }
}
