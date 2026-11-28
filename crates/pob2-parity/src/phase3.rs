//! The Phase 3 gate (README §3 Phase 3; CAP-06 §6.6, §6.8, §10.3; CAP-08 §6.2, §6.5): buffs,
//! curses, marks, charges, flasks / charms and Spirit / Mana / Life reservation of every Phase 3
//! oracle build — moonlaif (`<id>.phase3.oracle.json`, groups 5 / 9 / 2) and every build of the
//! Phase 3 adversarial file (`pob2-oracle-phase3/1`, `p3_01`..`p3_08`) — for every variant
//! (saved / presets / config / custom modifiers) and every evaluated socket group, evaluated end
//! to end through [`pob2_calc::evaluate_build_phase2`] (the full perform: reservation, buffs and
//! curses, charges, flasks, recovery, then the main skill's offence):
//!
//! - `phase3.outputs`: per group, all `float` (rel 1e-9; equal values are exact) —
//!   - `player.*`: every oracle player output of the Phase 1 pools / defence set
//!     ([`crate::phase1::PLAYER_KEYS`]) and every Phase 3 player output ([`is_phase3_key`]:
//!     reservation, regeneration recovery, ES recharge, recoverable pools, flask recovery);
//!   - `offence.*`, `offence.absent_keys_present` and `main_skill.*` as the Phase 2 gate
//!     ([`crate::phase2::offence_metrics`]) — curses, marks, exposure and charges feed them;
//!   - `named.*`: every named Phase 3 output (charges and their limits / durations, curse and
//!     mark limits, flask / charm effect and limits, regeneration, degeneration, recovery,
//!     movement / action speed);
//!   - `output.*`: every oracle output of the Phase 3 families ([`is_phase3_key`]: reservation,
//!     charges, regeneration recovery, curse / mark limits, Darkness, flask charges) plus
//!     [`OUTPUT_KEYS`]; an [`OUTPUT_KEYS`] key absent in the oracle must stay absent;
//!   - `phase3.absent_keys_present`: the oracle's Phase 3 `absent` keys must stay absent;
//!   - `enemy.*`: the enemy outputs the oracle reports (`EnemyCurseLimit`, crit, stun, …);
//!   - `pool.*`: every reservation pool output (`<Pool>`, `<Pool>Reserved`, `…Unreserved`,
//!     `…ReservedPercent`, `…UnreservedPercent`, `…CancellableReservation`,
//!     `…UncancellableReservation`);
//!   - `reservation.g<N>.<Pool>` / `…<Pool>Percent`: every reserving group's flat + percent
//!     reservation of Spirit, Mana and Life, as the oracle reports it (flat + `ceil(pool ×
//!     percent / 100)`), and `reservation.<Pool>.groups_not_in_oracle` (`exact` `[]`).
//! - `phase3.coverage`: import errors, calculation errors, input hash and the oracle's fork commit.
//!
//! The Rust side is one canonical JSON document per `(build, variant, group)` ([`facts`]): the
//! Phase 2 facts plus the per-group reservation, which the determinism check hashes (CAP-12 §7.1,
//! §7.2).

use std::collections::BTreeSet;

use pob2_calc::reservation::{group_breakdown, POOLS};
use pob2_calc::Phase2Evaluation;
use pob2_cli::calc::CalcData;
use pob2_data::Pack;
use pob2_sdk::*;
use serde_json::{json, Map, Value};

use crate::phase1::{compare_float, num, PLAYER_KEYS};
use crate::phase2::{evaluation_facts, offence_metrics, options, run_case_with, Case, CaseOutput};
use crate::{compare_exact, push, Codes};

/// Schema of the Phase 3 oracle files (corpus snapshots and the adversarial file).
pub const PHASE3_SCHEMA: &str = "pob2-oracle-phase3/1";
/// Phase 3 adversarial oracle looked up beside the corpus (`<corpus dir>/adversarial/…`).
pub const ADVERSARIAL3_FILE: &str = "adversarial/phase3_adversarial.oracle.json";
/// Name fragments of the Phase 3 output families: reservation, charges, regeneration recovery,
/// curse / mark limits and Darkness (CAP-06 §6.6, §6.8; CAP-08 §6.2, §6.5).
pub const PHASE3_OUTPUT_FRAGMENTS: [&str; 7] = ["Reserv", "reserved", "Charges", "RegenRecovery", "CurseLimit", "MarkLimit", "Darkness"];
/// Name fragments of the Phase 3 player outputs beyond [`PLAYER_KEYS`]: reservation pools,
/// regeneration recovery, ES recharge, recoverable pools and flask recovery.
pub const PHASE3_PLAYER_FRAGMENTS: [&str; 6] = ["Reserved", "Unreserved", "RegenRecovery", "Recharge", "Recoverable", "FlaskRecovery"];
/// Further `output` keys compared on every evaluation: flask max charges, the Spirit reservation
/// modifier, curse effect and the ES recharge delay. A key the oracle leaves unset must stay unset.
pub const OUTPUT_KEYS: [&str; 7] = ["LifeFlask1MaxCharges", "LifeFlask2MaxCharges", "ManaFlask1MaxCharges", "ManaFlask2MaxCharges", "SpiritReservedMod", "CurseEffectMod", "EnergyShieldRechargeDelay"];

/// Enemy crit against the player: computed by the incoming enemy-hit / EHP stage
/// (CalcDefence.lua:2283-2289, CAP-08 §6.5), gated with EHP at Phase 5, not compared here.
pub const ENEMY_DEFERRED_KEYS: [&str; 2] = ["EnemyCritChance", "EnemyCritEffect"];

/// `true` for an output of the Phase 3 families ([`PHASE3_OUTPUT_FRAGMENTS`]).
// @spec CAP-06#6.6, CAP-06#6.8, CAP-08#6.2
pub fn is_phase3_key(k: &str) -> bool {
    PHASE3_OUTPUT_FRAGMENTS.iter().any(|f| k.contains(f))
}

/// `true` for a player output the Phase 3 gate compares: a Phase 1 pool / defence key or a
/// Phase 3 player output ([`PHASE3_PLAYER_FRAGMENTS`]).
// @spec CAP-08#6.2, CAP-08#6.5, CAP-06#6.6
pub fn is_phase3_player_key(k: &str) -> bool {
    PLAYER_KEYS.contains(&k) || PHASE3_PLAYER_FRAGMENTS.iter().any(|f| k.contains(f))
}

/// Canonical Rust facts of one evaluation: the Phase 2 facts ([`evaluation_facts`]: the whole
/// `env.player.output` under `offence`, the main skill, error diagnostics) plus `reservation`:
/// `{pool: {group: {flat, percent}}}` of every group reserving in that pool, in skill-list order.
// @spec CAP-06#6.6, CAP-08#6.2, CAP-12#7.2
pub fn evaluation_facts3(e: &Phase2Evaluation) -> Value {
    let mut f = evaluation_facts(e);
    let mut res = Map::new();
    for pool in POOLS {
        let groups: Map<String, Value> = group_breakdown(&e.reservations, pool).iter().map(|g| (g.group.to_string(), json!({ "flat": num(g.flat), "percent": num(g.percent) }))).collect();
        res.insert(pool.to_owned(), Value::Object(groups));
    }
    f["reservation"] = Value::Object(res);
    f
}

/// Facts of every evaluated group of a case: `{group: facts}`. `Err` = import failure or a bad
/// preset name.
// @spec CAP-06#6.6, CAP-08#6.2, CAP-12#7.2
pub fn facts(calc: &CalcData, pack: &Pack, c: &Case) -> Result<Value, ErrorObject> {
    let doc = c.doc.as_ref().map_err(|d| ErrorObject::engine(format!("import failed: {}", d.message), d.code.clone()))?;
    let mut out = Map::new();
    for &g in &c.groups {
        let opts = options(&c.variant_def, g).map_err(ErrorObject::bad_args)?;
        let e = calc.evaluate_phase2(pack, doc, &opts)?;
        out.insert(g.to_string(), evaluation_facts3(&e));
    }
    Ok(Value::Object(out))
}

/// Per-group reservation metrics of one pool: each oracle group's `<Pool>` (Rust flat +
/// `ceil(pool × percent / 100)`) and `<Pool>Percent`, then the Rust groups the oracle does not
/// count.
// @spec CAP-06#6.6, CAP-06#10.3, CAP-08#6.9, CAP-12#7.1
fn reservation_metrics(rust: &Value, want: &Value, pool: &str, build: &str, metrics: &mut Vec<ParityMetric>, codes: &mut Codes) {
    let got = &rust["reservation"][pool];
    let max = rust["offence"].get(pool).and_then(Value::as_f64).unwrap_or(0.0);
    let groups = want["phase3"]["reservation"]["groups"].as_object();
    for (g, gw) in groups.into_iter().flatten() {
        let x = got.get(g);
        let flat = x.and_then(|x| x["flat"].as_f64()).unwrap_or(0.0);
        let percent = x.and_then(|x| x["percent"].as_f64()).unwrap_or(0.0);
        let total = flat + if percent != 0.0 { (max * percent / 100.0).ceil() } else { 0.0 };
        let w = gw.get(pool).cloned().unwrap_or(json!(0));
        let wp = gw.get(format!("{pool}Percent")).cloned().unwrap_or(json!(0));
        push(metrics, codes, compare_float(&format!("reservation.g{g}.{pool}"), Some(&num(total)), Some(&w), build));
        push(metrics, codes, compare_float(&format!("reservation.g{g}.{pool}Percent"), Some(&num(percent)), Some(&wp), build));
    }
    let extra: Vec<Value> = got.as_object().into_iter().flatten().map(|(g, _)| g).filter(|g| groups.is_none_or(|o| !o.contains_key(*g))).map(|g| json!(g)).collect();
    push(metrics, codes, compare_exact(&format!("reservation.{pool}.groups_not_in_oracle"), Some(&json!(extra)), Some(&json!([])), build));
}

/// Phase 3 metrics of one group (see the module docs): the Phase 2 offence / main-skill metrics,
/// then player, named, output, absent, enemy, pool and per-group reservation metrics.
// @spec CAP-06#6.6, CAP-06#6.8, CAP-06#10.3, CAP-08#6.2, CAP-08#6.5, CAP-05#6.5, CAP-12#7.1
pub fn phase3_metrics(rust: &Value, want: &Value, build: &str) -> (Vec<ParityMetric>, BTreeSet<String>) {
    let (mut metrics, offence_codes) = offence_metrics(rust, want, build);
    let mut codes = Codes(offence_codes);
    let out = &rust["offence"];
    let p3 = &want["phase3"];
    for (k, w) in want["player"].as_object().into_iter().flatten().filter(|(k, w)| is_phase3_player_key(k) && w.is_number()) {
        push(&mut metrics, &mut codes, compare_float(&format!("player.{k}"), out.get(k), Some(w), build));
    }
    for (k, w) in p3["named"].as_object().into_iter().flatten().filter(|(_, w)| w.is_number()) {
        push(&mut metrics, &mut codes, compare_float(&format!("named.{k}"), out.get(k), Some(w), build));
    }
    let wo = &want["output"];
    for (k, w) in wo.as_object().into_iter().flatten().filter(|(k, w)| is_phase3_key(k) && !OUTPUT_KEYS.contains(&k.as_str()) && w.is_number()) {
        push(&mut metrics, &mut codes, compare_float(&format!("output.{k}"), out.get(k), Some(w), build));
    }
    for k in OUTPUT_KEYS {
        match wo.get(k).filter(|w| w.is_number()) {
            Some(w) => push(&mut metrics, &mut codes, compare_float(&format!("output.{k}"), out.get(k), Some(w), build)),
            None => push(&mut metrics, &mut codes, compare_exact(&format!("output.{k}"), out.get(k), None, build)),
        }
    }
    let present: Vec<Value> = p3["absent"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|k| out.get(*k).is_some()).map(|k| json!(k)).collect();
    push(&mut metrics, &mut codes, compare_exact("phase3.absent_keys_present", Some(&json!(present)), Some(&json!([])), build));
    for (k, w) in p3["enemy"]["output_enemy_keys"].as_object().into_iter().flatten().filter(|(k, w)| w.is_number() && !ENEMY_DEFERRED_KEYS.contains(&k.as_str())) {
        push(&mut metrics, &mut codes, compare_float(&format!("enemy.{k}"), out.get(k), Some(w), build));
    }
    for (pool, p) in p3["reservation"]["pools"].as_object().into_iter().flatten() {
        for (suf, w) in p.as_object().into_iter().flatten().filter(|(s, w)| !s.starts_with("actor") && w.is_number()) {
            let k = if suf == "max" { pool.clone() } else { format!("{pool}{suf}") };
            push(&mut metrics, &mut codes, compare_float(&format!("pool.{k}"), out.get(&k), Some(w), build));
        }
    }
    for pool in POOLS {
        reservation_metrics(rust, want, pool, build, &mut metrics, &mut codes);
    }
    (metrics, codes.0)
}

/// Evaluate and compare one case: one `phase3.outputs` entry per evaluated group, then the
/// `phase3.coverage` entry (CAP-12 §6.3, §9).
// @spec CAP-12#6.3, CAP-12#7.1, CAP-12#9, CAP-06#10.3
pub fn run_case(calc: &CalcData, pack: &Pack, pack_fork: &str, c: &Case) -> CaseOutput {
    run_case_with(c, pack_fork, "phase3", "phase3.outputs", facts(calc, pack, c), phase3_metrics)
}

/// Canonical hash of the facts of every case, in case order (CAP-12 §7.2).
// @spec CAP-12#7.2
pub fn facts_hash(facts: &[Result<Value, ErrorObject>]) -> String {
    crate::phase1::facts_hash(facts)
}

/// Facts of every case from scratch (one determinism run).
// @spec CAP-12#7.2, CAP-11#7.3
pub fn all_facts(calc: &CalcData, pack: &Pack, cases: &[Case]) -> Vec<Result<Value, ErrorObject>> {
    cases.iter().map(|c| facts(calc, pack, c)).collect()
}

/// Cases of a `pob2-oracle-phase3/1` adversarial file, in `build_order` × `variant_order`.
// @spec CAP-12#6.1, CAP-12#6.2, CAP-12#4
pub fn adversarial_cases(file: &Value, pack: &Pack, resolve: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Vec<Case>, String> {
    crate::phase2::adversarial_cases_of(file, PHASE3_SCHEMA, 3, pack, resolve)
}

/// Number of oracle values a case set is compared against (the `phase3.outputs` metrics minus
/// the absent-key lists): for the run summary.
// @spec CAP-12#9, CAP-12#12
pub fn oracle_values(cases: &[Case]) -> usize {
    let n = |v: &Value| v.as_object().map_or(0, |o| o.values().filter(|x| x.is_number()).count());
    cases
        .iter()
        .flat_map(|c| c.evaluations.values())
        .map(|e| {
            let p3 = &e["phase3"];
            let pools: usize = p3["reservation"]["pools"].as_object().into_iter().flatten().map(|(_, p)| p.as_object().map_or(0, |o| o.keys().filter(|k| !k.starts_with("actor")).count())).sum();
            let groups = p3["reservation"]["groups"].as_object().map_or(0, Map::len) * 2 * POOLS.len();
            n(&e["offence"]) + n(&p3["named"]) + p3["enemy"]["output_enemy_keys"].as_object().map_or(0, |o| o.iter().filter(|(k, x)| x.is_number() && !ENEMY_DEFERRED_KEYS.contains(&k.as_str())).count()) + pools + groups
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal oracle evaluation and the matching Rust facts: Spirit 451 reserved 219 by two
    /// groups (one flat, one flat + 10 % of a 1000 Mana pool) and one named charge output.
    // @spec CAP-12#16.2
    fn fixture() -> (Value, Value) {
        let want = json!({
            "offence": { "TotalDPS": 575.6031666666668 }, "offence_absent": [], "main_skill": {},
            "player": { "Spirit": 451, "SpiritReserved": 219, "TotalEHP": 99 },
            "output": { "SpiritReserved": 219, "PowerChargesMax": 3 },
            "phase3": {
                "named": { "PowerChargesMax": 3 }, "absent": ["ManaFlaskRecovery"],
                "enemy": { "output_enemy_keys": { "EnemyCurseLimit": 1 } },
                "reservation": {
                    "pools": { "Spirit": { "max": 451, "Reserved": 219, "actorReservedBase": 219 } },
                    "groups": { "4": { "Spirit": 145, "SpiritPercent": 0 }, "9": { "Spirit": 74, "SpiritPercent": 0, "Mana": 105, "ManaPercent": 10 } }
                }
            }
        });
        let rust = json!({
            "offence": { "TotalDPS": 575.6031666666668, "Spirit": 451, "SpiritReserved": 219, "PowerChargesMax": 3, "EnemyCurseLimit": 1, "Mana": 1000 },
            "main_skill": null,
            "reservation": { "Spirit": { "4": { "flat": 145, "percent": 0 }, "9": { "flat": 74, "percent": 0 } }, "Mana": { "9": { "flat": 5, "percent": 10 } }, "Life": {} }
        });
        (want, rust)
    }

    // @spec CAP-06#6.6, CAP-06#10.3, CAP-08#6.2, CAP-12#7.1
    #[test]
    fn phase3_metrics_pass_on_matching_facts() {
        let (want, rust) = fixture();
        let (m, c) = phase3_metrics(&rust, &want, "moonlaif/saved");
        assert!(c.is_empty(), "{m:#?}");
        let paths: Vec<&str> = m.iter().map(|x| x.path.as_str()).collect();
        for p in ["offence.TotalDPS", "player.Spirit", "player.SpiritReserved", "named.PowerChargesMax", "output.SpiritReserved", "output.PowerChargesMax", "output.SpiritReservedMod",
            "phase3.absent_keys_present", "enemy.EnemyCurseLimit", "pool.Spirit", "pool.SpiritReserved", "reservation.g4.Spirit", "reservation.g9.ManaPercent", "reservation.g9.Mana",
            "reservation.Spirit.groups_not_in_oracle"] {
            assert!(paths.contains(&p), "{p} missing from {paths:?}");
        }
        assert!(!paths.contains(&"player.TotalEHP"), "Phase 5 EHP is not a Phase 3 player key");
        assert!(!paths.iter().any(|p| p.contains("actor")), "actor* bookkeeping is not compared");
        assert!(m.iter().filter(|x| x.path.starts_with("reservation.g")).all(|x| x.class == Some(ToleranceClass::Float)));
    }

    // @spec CAP-06#6.6, CAP-06#10.3, CAP-12#7.1, CAP-12#16.2
    #[test]
    fn phase3_metrics_fault_injection_flips_each_family() {
        let (want, rust) = fixture();
        let fail = |r: &Value, w: &Value| -> Vec<String> {
            let (m, c) = phase3_metrics(r, w, "b");
            assert!(c.contains("parity.value_mismatch") || c.contains("parity.missing_key"), "{c:?}");
            m.iter().filter(|x| x.verdict == MetricVerdict::Fail).map(|x| x.path.clone()).collect()
        };
        // A 1e-6 relative nudge of a pool output fails every metric reading it.
        let mut r = rust.clone();
        r["offence"]["SpiritReserved"] = json!(219.0 * (1.0 + 1e-6));
        assert_eq!(fail(&r, &want), vec!["player.SpiritReserved", "output.SpiritReserved", "pool.SpiritReserved"]);
        // A group reserving 1 Spirit less, a percent reservation off by one point, an uncounted group.
        let mut r = rust.clone();
        r["reservation"]["Spirit"]["4"]["flat"] = json!(144);
        r["reservation"]["Mana"]["9"]["percent"] = json!(11);
        r["reservation"]["Life"]["3"] = json!({ "flat": 12, "percent": 0 });
        assert_eq!(fail(&r, &want), vec!["reservation.Life.groups_not_in_oracle", "reservation.g9.Mana", "reservation.g9.ManaPercent", "reservation.g4.Spirit"]);
        // An oracle-absent key produced, an unset OUTPUT_KEYS key produced, a named key missing.
        let mut r = rust.clone();
        r["offence"]["ManaFlaskRecovery"] = json!(1);
        r["offence"]["CurseEffectMod"] = json!(1.2);
        r["offence"].as_object_mut().unwrap().remove("EnemyCurseLimit");
        assert_eq!(fail(&r, &want), vec!["output.CurseEffectMod", "phase3.absent_keys_present", "enemy.EnemyCurseLimit"]);
        // Within rel 1e-9 passes.
        let mut r = rust.clone();
        r["offence"]["SpiritReserved"] = json!(219.0 * (1.0 + 1e-12));
        assert!(phase3_metrics(&r, &want, "b").1.is_empty());
    }

    // @spec CAP-06#6.6, CAP-06#6.8, CAP-08#6.2, CAP-08#6.5
    #[test]
    fn phase3_key_families() {
        for k in ["SpiritReserved", "ManaUnreserved", "LifeReservedPercent", "PowerChargesMax", "LifeFlask1MaxCharges", "LifeRegenRecovery", "EnemyCurseLimit", "EnemyMarkLimit", "SpiritReservedMod"] {
            assert!(is_phase3_key(k), "{k}");
        }
        assert!(!is_phase3_key("TotalDPS") && !is_phase3_key("Life"));
        for k in ["Life", "Spirit", "SpiritUnreserved", "EnergyShieldRecharge", "LifeRecoverable", "LifeFlaskRecovery", "ManaRegenRecovery"] {
            assert!(is_phase3_player_key(k), "{k}");
        }
        assert!(!is_phase3_player_key("TotalEHP") && !is_phase3_player_key("PhysicalMaximumHitTaken"));
    }
}
