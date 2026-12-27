//! CAP-09 §7 – §9 sweeps (`pob2_calc::sweep`) against the Lua oracle:
//!
//! 1. `moonlaif.phase6.oracle.json`: candidate selection (3,270 candidates, 1,439 modKeys, 1,453
//!    Patch-0002 cache keys, byte-identical modKey text), every Node Power table (depth 2 and the
//!    full tree, groups 4 / 8, AllDPS / IL / FullDPS / `offence/defence`), the split report, the
//!    `verify_keys` re-evaluations, `path_power`, anoint / support / config sweeps, single-node
//!    what-if rows (`whatif == nodepower`) and the live invariants, all at `rel <= 1e-9`
//!    (`1e-6` for EHP selectors); plus shard partition, 1-vs-4-thread byte identity, `path_steps`,
//!    heatmap scale and cancellation;
//! 2. every Node Power / path / upgrade op of `phase6_adversarial.oracle.json` (radius-jewel split
//!    keys, dual weapon sets, rune / support / config sweeps, refunds and orphan sets);
//! 3. 4-thread timings: bounded and full sweeps, the Power Report, and a 50-unique catalog sweep
//!    with the 5-Dimension Scorecard + Red Flags (N150 = 3 rounds of 50).

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use common::*;
use pob2_calc::fulldps::{evaluate_full_dps_reference, FullDpsOptions, FullDpsSelection};
use pob2_calc::model::{import, BuildDoc, ConfigValue, ImportOptions};
use pob2_calc::overlay::edits_from_json;
use pob2_calc::sweep::{
    anoint_pool, anoint_sweep, compute_heatmap_scale, config_sweep, item_sweep, node_power_multi, power_report_multi, rune_sweep, select_candidates, support_pool, support_sweep, sweep_json, CandidateSet, ItemCandidate, SweepControl, SweepResult, SweepRow, SweepSpec, UpgradeResult, UpgradeSpec, PAIR,
};
use pob2_calc::overlay::offence_defence;
use pob2_calc::{whatif, BaseSnapshot, BuildOptions, Engine, OverlayEdit, Phase2Options, SkillCatalog, TreeEdit, WhatifOptions};
use serde_json::{json, Value as J};

const MOONLAIF_ORACLE: &str = "fixtures/snapshots/moonlaif.phase6.oracle.json";
const ADV_ORACLE: &str = "fixtures/adversarial/phase6_adversarial.oracle.json";
/// Worker threads of every sweep in this file (CAP-09 §8 4-core target).
const THREADS: usize = 4;

// ---- Fixtures ---------------------------------------------------------------------------------

fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

fn engine() -> Engine<'static> {
    Engine { pack: pack(), game: game(), parser: parser(), tree: tree_data(), cat: catalog() }
}

/// The engine as PoB2 models it, for the oracle's rows (they hold whole-build totals).
fn pob_engine() -> Engine<'static> {
    Engine { game: pob_game(), cat: pob_catalog(), ..engine() }
}

fn moonlaif_oracle() -> &'static J {
    static O: OnceLock<J> = OnceLock::new();
    O.get_or_init(|| json(MOONLAIF_ORACLE))
}

fn adv_oracle() -> &'static J {
    static O: OnceLock<J> = OnceLock::new();
    O.get_or_init(|| json(ADV_ORACLE))
}

/// Oracle unit options: main group, `enemyIsBoss` preset (weapon set left to the BuildDoc).
fn unit_opts(main: u32, boss: &str) -> Phase2Options {
    let mut build = BuildOptions::default();
    build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(boss.to_string()));
    Phase2Options { main_socket_group: Some(main), build, ..Default::default() }
}

/// Snapshot of a BuildDoc with an oracle unit's `setup`.
fn snapshot_of(doc: &BuildDoc, setup: &J) -> Arc<BaseSnapshot> {
    snapshot_with(&engine(), doc, setup)
}

fn snapshot_with(eng: &Engine<'_>, doc: &BuildDoc, setup: &J) -> Arc<BaseSnapshot> {
    let main = setup["main"].as_u64().expect("setup.main") as u32;
    let boss = setup["enemyIsBoss"].as_str().unwrap_or("Pinnacle");
    let groups: Vec<u32> = setup["fulldps"].as_array().expect("setup.fulldps").iter().map(|v| v.as_u64().unwrap() as u32).collect();
    BaseSnapshot::build(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, doc, &unit_opts(main, boss), FullDpsSelection::Groups(groups))
}

fn moonlaif_doc() -> &'static BuildDoc {
    static D: OnceLock<BuildDoc> = OnceLock::new();
    D.get_or_init(|| {
        let text = String::from_utf8(bytes("fixtures/moonlaif.char.json")).expect("utf8");
        import(&text, Some(pack()), &ImportOptions::default()).expect("moonlaif imports")
    })
}

/// Moonlaif snapshot: main group 4, `enemyIsBoss = Pinnacle`, Full DPS groups {4}.
fn snap() -> &'static BaseSnapshot {
    static S: OnceLock<Arc<BaseSnapshot>> = OnceLock::new();
    S.get_or_init(|| snapshot_of(moonlaif_doc(), &moonlaif_oracle()["units"]["g4_whatif"]["setup"]))
}

/// [`snap`] as PoB2 models it.
fn pob_snap() -> &'static BaseSnapshot {
    static S: OnceLock<Arc<BaseSnapshot>> = OnceLock::new();
    S.get_or_init(|| snapshot_with(&pob_engine(), moonlaif_doc(), &moonlaif_oracle()["units"]["g4_whatif"]["setup"]))
}

/// The BuildDoc of one adversarial Phase 6 build.
fn adv_doc(build: &str) -> BuildDoc {
    let rel = adv_oracle()["builds"][build]["input"]["path"].as_str().expect("input path");
    let text = String::from_utf8(bytes(rel)).expect("utf8");
    import(&text, Some(pack()), &ImportOptions::default()).expect("adversarial build imports")
}

// ---- Comparison helpers -----------------------------------------------------------------------

/// `true` when `a` and `b` agree within `tol` relative to `max(|b|, 1)`.
fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * b.abs().max(1.0) || (a.is_nan() && b.is_nan())
}

/// Oracle tolerance of a selector: `1e-6` for EHP / max-hit selectors, else `1e-9`.
fn tol_of(stat: &str) -> f64 {
    if stat.contains("EHP") || stat.ends_with("MaximumHitTaken") {
        1e-6
    } else {
        1e-9
    }
}

/// Numeric oracle value (`null` = 0, as the probe's `P.stat_value`).
fn f(v: &J) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// Selector list of an oracle op (`stats`, default the `offence/defence` pair).
fn op_stats(op: &J) -> Vec<String> {
    op["stats"].as_array().map_or_else(|| vec![PAIR.to_string()], |a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
}

/// SweepSpec of an oracle `nodepower` / `candidates` op.
fn op_spec(op: &J) -> SweepSpec<'static> {
    SweepSpec { max_depth: op["max_depth"].as_u64().map(|d| d as u32), allocated: op["allocated"].as_bool().unwrap_or(false), threads: THREADS, ..Default::default() }
}

/// Oracle id of a row as a string (anoint node ids are numbers, config ids strings).
fn id_str(v: &J) -> String {
    match v {
        J::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Compare one ranked Node Power table (oracle `tables[stat]`) with our rows of that selector.
/// Rows are matched by id; the ranked order must agree except inside value ties (`tol`). With
/// `subset`, only the oracle rows whose id we produced are compared (a depth-limited sweep
/// against a full-tree table).
fn compare_table(tag: &str, stat: &str, ours: &[SweepRow], theirs: &[J], subset: bool) -> Vec<String> {
    let tol = tol_of(stat);
    let mut bad = Vec::new();
    let by_id: BTreeMap<u32, &SweepRow> = ours.iter().map(|r| (r.id, r)).collect();
    let theirs: Vec<&J> = theirs.iter().filter(|t| !subset || by_id.contains_key(&(t["id"].as_u64().unwrap() as u32))).collect();
    if theirs.len() != ours.len() {
        bad.push(format!("{tag} {stat}: {} rows, oracle {}", ours.len(), theirs.len()));
    }
    for (pos, t) in theirs.iter().enumerate() {
        let id = t["id"].as_u64().unwrap() as u32;
        let Some(r) = by_id.get(&id) else {
            bad.push(format!("{tag} {stat}: oracle row {id} missing"));
            continue;
        };
        let mut chk = |what: &str, a: Option<f64>, b: f64| {
            if !a.is_some_and(|a| close(a, b, tol)) {
                bad.push(format!("{tag} {stat} #{id}.{what}: rust {a:?} oracle {b}"));
            }
        };
        chk("value", r.value, f(&t["value"]));
        chk("perPoint", r.per_point, f(&t["perPoint"]));
        if stat == PAIR {
            chk("offence", r.offence.flatten(), f(&t["offence"]));
            chk("defence", r.defence.flatten(), f(&t["defence"]));
            let dpp = r.defence.flatten().map(|d| if r.dist > 0 { d / f64::from(r.dist) } else { d });
            chk("defencePerPoint", dpp, f(&t["defencePerPoint"]));
        }
        // Ranked order: same id at the same position, or a value tie there.
        if let Some(o) = ours.get(pos) {
            if o.id != id && !o.value.is_some_and(|v| close(v, f(&t["value"]), tol)) {
                bad.push(format!("{tag} {stat}: rank {} is {} ({:?}), oracle {id} ({})", pos + 1, o.id, o.value, t["value"]));
            }
        }
    }
    bad
}

/// Our Patch-0002 split report in the oracle's `split_keys` shape: every effect key whose
/// candidates fall into more than one cache key, ordered by first member id; per cache key the
/// suffix, member ids and measured values; `differs_stats` = selectors whose value differs from
/// the first cache key's.
fn split_report(set: &CandidateSet, results: &[SweepResult], stats: &[String]) -> Vec<J> {
    let value_of: Vec<BTreeMap<u32, &SweepRow>> = results.iter().map(|r| r.rows.iter().map(|x| (x.id, x)).collect()).collect();
    let mut order: Vec<&str> = Vec::new();
    let mut by_key: BTreeMap<&str, Vec<(&str, Vec<u32>)>> = BTreeMap::new();
    for c in &set.rows {
        let e = by_key.entry(c.effect_key.as_str()).or_insert_with(|| {
            order.push(c.effect_key.as_str());
            Vec::new()
        });
        match e.iter_mut().find(|(s, _)| *s == c.key_suffix) {
            Some((_, ids)) => ids.push(c.id),
            None => e.push((c.key_suffix.as_str(), vec![c.id])),
        }
    }
    let mut out = Vec::new();
    for key in order {
        let groups = &by_key[key];
        if groups.len() < 2 {
            continue;
        }
        let vals = |id: u32| -> Vec<(String, f64, Option<f64>)> {
            stats.iter().enumerate().map(|(si, s)| {
                let r = value_of[si][&id];
                (s.clone(), r.value.unwrap_or(f64::NAN), r.defence.flatten())
            }).collect()
        };
        let reference = vals(groups[0].1[0]);
        let mut differ = BTreeSet::new();
        let mut rows = Vec::new();
        for (suffix, ids) in groups {
            let v = vals(ids[0]);
            let mut m = serde_json::Map::new();
            for ((s, x, d), (_, rx, rd)) in v.iter().zip(&reference) {
                if s == PAIR {
                    m.insert("offence".into(), json!(x));
                    m.insert("defence".into(), json!(d));
                } else {
                    m.insert(s.clone(), json!(x));
                }
                if x.to_bits() != rx.to_bits() || d.map(f64::to_bits) != rd.map(f64::to_bits) {
                    differ.insert(s.clone());
                }
            }
            rows.push(json!({ "suffix": suffix, "ids": ids, "values": m }));
        }
        out.push(json!({ "key": key, "cache_keys": rows, "differs": !differ.is_empty(), "differs_stats": differ.into_iter().collect::<Vec<_>>() }));
    }
    out
}

/// Compare our split report with the oracle's `split_keys` (keys, suffixes, member ids,
/// `differs` / `differs_stats`, values within tolerance).
fn compare_splits(tag: &str, ours: &[J], theirs: &[J]) -> Vec<String> {
    let mut bad = Vec::new();
    if ours.len() != theirs.len() {
        bad.push(format!("{tag} split_keys: {} rust, {} oracle", ours.len(), theirs.len()));
    }
    for (o, t) in ours.iter().zip(theirs) {
        let k = t["key"].as_str().unwrap();
        if o["key"] != t["key"] || o["differs"] != t["differs"] || o["differs_stats"] != t["differs_stats"] {
            bad.push(format!("{tag} split {k}: rust key {} differs {} {}, oracle differs {} {}", o["key"], o["differs"], o["differs_stats"], t["differs"], t["differs_stats"]));
        }
        let (oc, tc) = (o["cache_keys"].as_array().unwrap(), t["cache_keys"].as_array().unwrap());
        if oc.len() != tc.len() {
            bad.push(format!("{tag} split {k}: {} cache keys, oracle {}", oc.len(), tc.len()));
        }
        for (a, b) in oc.iter().zip(tc) {
            if a["suffix"] != b["suffix"] || a["ids"] != b["ids"] {
                bad.push(format!("{tag} split {k}: rust {} {}, oracle {} {}", a["suffix"], a["ids"], b["suffix"], b["ids"]));
            }
            for (s, v) in b["values"].as_object().unwrap() {
                if !close(f(&a["values"][s]), f(v), tol_of(s)) {
                    bad.push(format!("{tag} split {k}{} {s}: rust {} oracle {v}", b["suffix"], a["values"][s]));
                }
            }
        }
    }
    bad
}

/// Compare an upgrade sweep with the oracle rows: same ids in ranked order (ties allowed), and
/// per row and selector `before` / `after` / `delta` / `pct`.
/// Supports for the melee attacks of moonlaif's spectre (Bogfelled Commoner); the summoning skill,
/// which is all PoB2 looks at, takes none of them.
const SPECTRE_SKILL_SUPPORTS: [&str; 17] = [
    "Atalui's Bloodletting", "Blade Eruption", "Burst Nova", "Clash", "Dismember I", "Dismember II", "Efficiency I", "Efficiency II", "Gouge", "Impaling Blade I", "Impaling Blade II",
    "Impaling Blade III", "Lifetap", "Practiced Combo", "Reprieve", "Silas' Hunger", "Vampirism",
];

/// Support gems in the client that PoB2 0.28.1 either has no data for or hides as legacy, so its
/// support sweep never offers them.
const NOT_LISTED_BY_POB: [&str; 57] = [
    "Adhesive Grenades III", "Aftershock III", "Atziri's Call", "Bloodlust", "Break Endurance", "Catharsis", "Chance to Freeze", "Commandment",
    "Dazing Cry", "Dazzle", "Desperation", "Devastate", "Dreamer's Knell", "Energy Barrier", "Enervation", "Excoriate",
    "First Blood", "Flow", "Font of Rage", "Frozen Vortex", "Fusillade", "Greatwood II", "Hinder", "Hoarfrost",
    "Hobble", "Infernal Legion III", "Infusion", "Invocation", "Lasting Ground", "Leverage", "Murderous Intent", "Nadir",
    "Outmaneuver", "Overabundance III", "Overextend", "Potential", "Premeditation", "Prolonged Duration III", "Rally", "Ricochet III",
    "Rime", "Scattered Fragments", "See Red", "Shock Conduction II", "Soulbreaker", "Spreading Frost", "Styrn's Anthem", "Toxic Residue",
    "Tremors", "Tumult", "Unabating", "Unbending", "Unbreakable", "Undermine", "Unsteady Tempo", "Unyielding",
    "Volatile Power",
];

fn compare_upgrade(tag: &str, ours: &UpgradeResult, theirs: &[J]) -> Vec<String> {
    let mut bad = Vec::new();
    if ours.rows.len() != theirs.len() {
        bad.push(format!("{tag}: {} rows, oracle {}", ours.rows.len(), theirs.len()));
    }
    let by_id: BTreeMap<String, usize> = ours.rows.iter().enumerate().map(|(i, r)| (r.id.clone().unwrap_or_default(), i)).collect();
    for (pos, t) in theirs.iter().enumerate() {
        let id = id_str(&t["id"]);
        let Some(&i) = by_id.get(&id) else {
            bad.push(format!("{tag}: oracle row {id} missing"));
            continue;
        };
        let r = &ours.rows[i];
        let rank_stat = &ours.stat;
        let tv = f(&t["stats"][rank_stat]["delta"]);
        if i != pos && !ours.rows.get(pos).and_then(|o| o.value).is_some_and(|v| close(v, tv, tol_of(rank_stat))) {
            bad.push(format!("{tag}: rank {} is {:?}, oracle {id}", pos + 1, ours.rows.get(pos).and_then(|o| o.id.clone())));
        }
        for (stat, o) in t["stats"].as_object().unwrap() {
            let tol = tol_of(stat);
            let get = |m: &Option<BTreeMap<String, Option<f64>>>| m.as_ref().and_then(|m| m.get(stat).copied().flatten());
            let (ob, oa, od) = (f(&o["before"]), f(&o["after"]), f(&o["delta"]));
            for (what, a, b, scale) in [("before", get(&r.before), ob, ob), ("after", get(&r.after), oa, oa), ("delta", r.delta.get(stat).copied().flatten(), od, ob.abs().max(oa.abs()))] {
                let ok = a.is_some_and(|a| (a - b).abs() <= tol * scale.abs().max(1.0));
                if !ok {
                    bad.push(format!("{tag} {id} {stat}.{what}: rust {a:?} oracle {b}"));
                }
            }
            match (r.pct.get(stat).copied().flatten(), o["pct"].as_f64()) {
                (None, None) => {}
                (Some(p), Some(q)) => {
                    let sc = if ob != 0.0 { 100.0 * ob.abs().max(oa.abs()) / ob.abs() } else { 1.0 };
                    if (p - q).abs() > tol * sc.max(1.0) {
                        bad.push(format!("{tag} {id} {stat}.pct: rust {p} oracle {q}"));
                    }
                }
                (p, q) => bad.push(format!("{tag} {id} {stat}.pct presence: rust {p:?} oracle {q:?}")),
            }
        }
    }
    bad
}

/// `UpgradeSpec` for an oracle upgrade op (its `stats`, rank `AllDPS`, 4 threads).
fn upgrade_spec(op: &J) -> UpgradeSpec<'static> {
    UpgradeSpec { stats: op_stats(op), rank_stat: op["rank_stat"].as_str().unwrap_or("AllDPS").to_string(), threads: THREADS, ..Default::default() }
}

// ---- Oracle op runners ------------------------------------------------------------------------

/// Outcome of replaying oracle ops: per-op-kind counts, compared rows and the diffs.
#[derive(Default)]
struct Replay {
    ops: BTreeMap<String, usize>,
    rows: usize,
    diffs: Vec<String>,
}

impl Replay {
    fn note(&mut self, op: &str, rows: usize, diffs: Vec<String>) {
        *self.ops.entry(op.to_string()).or_default() += 1;
        self.rows += rows;
        self.diffs.extend(diffs);
    }
}

/// `candidates` op: counts, dist histogram and every reported row (modKey text, suffix, dist,
/// alloc, type, name, ascendancy).
fn replay_candidates(tag: &str, s: &BaseSnapshot, op: &J, res: &J, out: &mut Replay) {
    let set = select_candidates(s, &op_spec(op)).expect("candidates");
    let mut bad = Vec::new();
    let got = (set.rows.len() as u64, set.unique_keys as u64, set.unique_cache_keys() as u64);
    let want = (res["candidates"].as_u64().unwrap(), res["unique_keys"].as_u64().unwrap(), res["unique_cache_keys"].as_u64().unwrap());
    if got != want {
        bad.push(format!("{tag}: (candidates, modKeys, cache keys) rust {got:?} oracle {want:?}"));
    }
    let mut hist: BTreeMap<String, u64> = BTreeMap::new();
    for c in &set.rows {
        *hist.entry(c.dist.to_string()).or_default() += 1;
    }
    let th: BTreeMap<String, u64> = res["dist_histogram"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap())).collect();
    if hist != th {
        bad.push(format!("{tag}: dist histogram differs"));
    }
    let by_id: BTreeMap<u32, &pob2_calc::sweep::Candidate> = set.rows.iter().map(|c| (c.id, c)).collect();
    let rows = res["rows"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    for t in rows {
        let id = t["id"].as_u64().unwrap() as u32;
        let Some(c) = by_id.get(&id) else {
            bad.push(format!("{tag}: candidate {id} missing"));
            continue;
        };
        let ours = json!({ "modKey": c.mod_key, "key_suffix": c.key_suffix, "dist": c.dist, "alloc": c.alloc, "type": c.node_type, "name": c.name, "asc": c.asc });
        for k in ["modKey", "key_suffix", "dist", "alloc", "type", "name", "asc"] {
            if ours[k] != t[k] {
                bad.push(format!("{tag} #{id}.{k}: rust {} oracle {}", ours[k], t[k]));
            }
        }
    }
    out.note("candidates", rows.len(), bad);
}

/// `nodepower` op: counts, every ranked table, the split report and the `verify_keys`
/// re-evaluations (the last member of a multi-member cache key alone reproduces the shared
/// value bit for bit). Returns our results (selector order).
fn replay_nodepower(tag: &str, s: &BaseSnapshot, op: &J, res: &J, out: &mut Replay) -> Vec<SweepResult> {
    let eng = pob_engine();
    let spec = op_spec(op);
    let stats = op_stats(op);
    let set = select_candidates(s, &spec).expect("candidates");
    let results = node_power_multi(&eng, s, &spec, &stats).unwrap_or_else(|d| panic!("{tag}: {} {}", d.code, d.message));
    let mut bad = Vec::new();
    let got = (set.rows.len() as u64, set.unique_keys as u64, set.unique_cache_keys() as u64, results[0].evals);
    let want = (res["candidates"].as_u64().unwrap(), res["unique_keys"].as_u64().unwrap(), res["unique_cache_keys"].as_u64().unwrap(), res["evals"].as_u64().unwrap());
    if got != want {
        bad.push(format!("{tag}: (candidates, modKeys, cache keys, evals) rust {got:?} oracle {want:?}"));
    }
    let mut rows = 0;
    for (st, r) in stats.iter().zip(&results) {
        let t = res["tables"][st].as_array().unwrap();
        rows += t.len();
        bad.extend(compare_table(tag, st, &r.rows, t, false));
    }
    let splits = split_report(&set, &results, &stats);
    let theirs = res["split_keys"].as_array().unwrap();
    bad.extend(compare_splits(tag, &splits, theirs));
    let ndiff = splits.iter().filter(|x| x["differs"] == json!(true)).count() as u64;
    if (splits.len() as u64, ndiff) != (res["split_count"].as_u64().unwrap(), res["split_differs"].as_u64().unwrap()) {
        bad.push(format!("{tag}: split (count, differs) rust ({}, {ndiff}) oracle ({}, {})", splits.len(), res["split_count"], res["split_differs"]));
    }
    let nverify = op["verify_keys"].as_u64().unwrap_or(0) as usize;
    if nverify > 0 {
        let members = set.members();
        let mut multi: Vec<&Vec<usize>> = members.iter().filter(|m| m.len() > 1).collect();
        multi.sort_by_key(|m| set.rows[m[0]].id);
        let step = multi.len().checked_div(nverify).unwrap_or(0).max(1);
        let mut checks = Vec::new();
        for m in multi.iter().step_by(step).take(nverify) {
            let (first, last) = (&set.rows[m[0]], &set.rows[*m.last().unwrap()]);
            let alone = node_power_multi(&eng, s, &SweepSpec { ids: Some(vec![last.id]), threads: 1, ..Default::default() }, &stats).expect("verify key");
            let shared: Vec<_> = results.iter().map(|r| r.rows.iter().find(|x| x.id == last.id).map(|x| (x.value.map(f64::to_bits), x.defence.flatten().map(f64::to_bits)))).collect();
            let single: Vec<_> = alone.iter().map(|r| r.rows.first().map(|x| (x.value.map(f64::to_bits), x.defence.flatten().map(f64::to_bits)))).collect();
            checks.push(json!({ "first": first.id, "last": last.id, "members": m.len(), "same": shared == single }));
        }
        let want = res["key_checks"].as_array().unwrap();
        if checks.as_slice() != want.as_slice() {
            bad.push(format!("{tag}: key_checks rust {checks:?} oracle {want:?}"));
        }
        rows += checks.len();
    }
    out.note("nodepower", rows, bad);
    results
}

/// Score one unallocated node set the way the Power Report does: `whatif(add_nodes)` delta for a
/// plain selector; for the `offence/defence` pair, `CalculateCombinedOffDefStat` of the tree
/// delta against the no-EHP base (the pair's stat plan never needs the EHP stage).
fn score_added_set(s: &BaseSnapshot, stat: &str, ids: &[u32]) -> f64 {
    let eng = pob_engine();
    if stat == PAIR {
        let edit = TreeEdit { add: ids.to_vec(), ..Default::default() };
        let r = s.evaluate_tree_delta(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &edit, false, false);
        return offence_defence(&s.main_no_ehp_eval, r.eval.as_deref().expect("main eval")).0;
    }
    let w = whatif(&eng, s, &[OverlayEdit::AddNodes { ids: ids.to_vec(), mode: 0 }], &WhatifOptions { stats: vec![stat.to_string()], ..Default::default() }).unwrap_or_else(|d| panic!("whatif path {ids:?}: {} {}", d.code, d.message));
    w.delta[stat].unwrap_or(0.0)
}

/// `path_power` op: per target `values` (node alone), `pathValues` (whole path / orphan set),
/// `path`, `dist`, and our `path_steps` (one step per path node, cumulative prefix deltas, last
/// cumulative == pathValue bit for bit, step gains summing to pathValue).
///
/// Equal-length shortest paths: Lua picks among them in `pairs(allocNodes)` hash order, Rust
/// takes the deterministic lowest-hash tie-break, so when both paths have the oracle's `dist`
/// and length but different nodes, the oracle's path is re-scored with `whatif` (must equal
/// `pathValue`) and ours must equal its own `whatif` score bit for bit (`pathValue` and the
/// last `path_steps` cumulative). Identical paths keep the direct `pathValue` comparison.
fn replay_path_power(tag: &str, s: &BaseSnapshot, op: &J, res: &[J], out: &mut Replay) {
    let eng = pob_engine();
    let stats = op_stats(op);
    let ids: Vec<u32> = res.iter().map(|r| r["id"].as_u64().unwrap() as u32).collect();
    let spec = SweepSpec { ids: Some(ids), path_steps: true, threads: THREADS, ..Default::default() };
    let results = power_report_multi(&eng, s, &spec, &stats).unwrap_or_else(|d| panic!("{tag}: {} {}", d.code, d.message));
    let mut bad = Vec::new();
    let mut tie_breaks = 0;
    for t in res {
        let id = t["id"].as_u64().unwrap() as u32;
        let kind = t["kind"].as_str().unwrap();
        let alloc = t["alloc"].as_bool().unwrap();
        let dist = t["dist"].as_u64().unwrap() as u32;
        for (st, r) in stats.iter().zip(&results) {
            let Some(row) = r.rows.iter().find(|x| x.id == id) else {
                bad.push(format!("{tag} {st}: target {id} missing"));
                continue;
            };
            let want_path: Vec<u32> = if kind == "single" { vec![id] } else { t["path"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect() };
            let ours = row.path.clone().unwrap_or_default();
            let same_path = ours == want_path;
            let tie = !same_path && kind == "path" && !alloc && ours.len() == want_path.len() && ours.contains(&id) && row.dist == dist;
            if !(same_path || tie) || row.dist != dist || row.alloc != alloc {
                bad.push(format!("{tag} #{id}: path/dist/alloc rust {:?}/{}/{} oracle {kind} {}/{}", row.path, row.dist, row.alloc, t["path"], t["dist"]));
            }
            let key = if st == PAIR { "offence" } else { st.as_str() };
            let tol = tol_of(st);
            let (v, pv) = (f(&t["values"][key]), f(&t["pathValues"][key]));
            let ours_pv = row.path_value.flatten();
            if !row.value.is_some_and(|x| close(x, v, tol)) {
                bad.push(format!("{tag} #{id} {st}: value rust {:?} oracle {v}", row.value));
            }
            if tie {
                tie_breaks += 1;
                let oracle_rescored = score_added_set(s, st, &want_path);
                if !close(oracle_rescored, pv, tol) {
                    bad.push(format!("{tag} #{id} {st}: oracle path {want_path:?} re-scored {oracle_rescored} vs oracle pathValue {pv}"));
                }
                let ours_rescored = score_added_set(s, st, &ours);
                if ours_pv.map(f64::to_bits) != Some(ours_rescored.to_bits()) {
                    bad.push(format!("{tag} #{id} {st}: rust path {ours:?} pathValue {ours_pv:?} vs whatif re-score {ours_rescored}"));
                }
            } else if !ours_pv.is_some_and(|x| close(x, pv, tol)) {
                bad.push(format!("{tag} #{id} {st}: pathValue rust {ours_pv:?} oracle {pv}"));
            }
            if st == PAIR && !row.defence.flatten().is_some_and(|x| close(x, f(&t["values"]["defence"]), tol)) {
                bad.push(format!("{tag} #{id} defence: rust {:?} oracle {}", row.defence, t["values"]["defence"]));
            }
            let steps = row.path_steps.as_deref().unwrap_or(&[]);
            let last = steps.last().and_then(|x| x.cumulative);
            let sum: f64 = steps.iter().filter_map(|x| x.value).sum();
            let dists_ok = steps.iter().enumerate().all(|(k, x)| x.dist == Some(k as u32 + 1));
            let sum_target = ours_pv.unwrap_or(f64::NAN);
            if steps.len() != want_path.len() || last.map(f64::to_bits) != ours_pv.map(f64::to_bits) || !close(sum, sum_target, 1e-9) || !dists_ok {
                bad.push(format!("{tag} #{id} {st}: path_steps {} steps (path {}), last cumulative {last:?}, step sum {sum}, pathValue {ours_pv:?}", steps.len(), want_path.len()));
            }
        }
    }
    if tie_breaks > 0 {
        println!("  {tag}: {tie_breaks} equal-length shortest-path tie-breaks re-scored with whatif");
    }
    out.note("path_power", res.len() * stats.len(), bad);
}

/// Single-node `add_nodes` / `remove_nodes` what-if rows against Node Power with explicit ids
/// (`whatif == nodepower`, CAP-09 §13.2): every selector's delta matches the oracle.
fn replay_whatif_nodes(tag: &str, s: &BaseSnapshot, rows: &[J], out: &mut Replay) {
    let single: Vec<(u32, &J)> = rows
        .iter()
        .filter_map(|r| {
            let e = r["edits"].as_array()?;
            let ids = e.first()?["ids"].as_array()?;
            (e.len() == 1 && ids.len() == 1 && matches!(e[0]["op"].as_str(), Some("add_nodes" | "remove_nodes"))).then(|| (ids[0].as_u64().unwrap() as u32, r))
        })
        .collect();
    if single.is_empty() {
        return;
    }
    let stats: Vec<String> = single[0].1["stats"].as_object().unwrap().keys().cloned().collect();
    let spec = SweepSpec { ids: Some(single.iter().map(|(id, _)| *id).collect()), threads: THREADS, ..Default::default() };
    let results = node_power_multi(&pob_engine(), s, &spec, &stats).unwrap_or_else(|d| panic!("{tag}: {} {}", d.code, d.message));
    let mut bad = Vec::new();
    for (id, r) in &single {
        for (st, res) in stats.iter().zip(&results) {
            let o = &r["stats"][st];
            let scale = f(&o["before"]).abs().max(f(&o["after"]).abs()).max(1.0);
            let got = res.rows.iter().find(|x| x.id == *id).and_then(|x| x.value);
            if !got.is_some_and(|g| (g - f(&o["delta"])).abs() <= tol_of(st) * scale) {
                bad.push(format!("{tag} #{id} {st}: nodepower {got:?} oracle whatif delta {}", o["delta"]));
            }
        }
    }
    out.note("whatif==nodepower", single.len() * stats.len(), bad);
}

/// The live invariants: the no-op overlay is exact, and for the top depth-1 AllDPS candidate
/// `whatif(add) == nodepower` bit for bit and a real allocation (rebuilt snapshot) changes AllDPS
/// by the same amount (`1e-6`, the oracle's `allocate_delta` at `1e-9`).
fn replay_invariants(tag: &str, doc: &BuildDoc, setup: &J, s: &BaseSnapshot, res: &J, out: &mut Replay) {
    let eng = pob_engine();
    let mut bad = Vec::new();
    let noop = whatif(&eng, s, &[], &WhatifOptions::default()).expect("noop");
    if noop.delta.values().any(|d| d.map(f64::to_bits) != Some(0.0f64.to_bits())) {
        bad.push(format!("{tag}: no-op overlay delta is not exactly 0"));
    }
    let w = &res["whatif_equals_nodepower"];
    let np = node_power_multi(&eng, s, &SweepSpec { max_depth: Some(1), threads: THREADS, ..Default::default() }, &["AllDPS".to_string()]).expect("depth-1 sweep").remove(0);
    let top = &np.rows[0];
    let value = top.value.unwrap();
    let wi = whatif(&eng, s, &[OverlayEdit::AddNodes { ids: vec![top.id], mode: 0 }], &WhatifOptions { stats: vec!["AllDPS".into()], ..Default::default() }).expect("whatif top");
    let wd = wi.delta["AllDPS"].unwrap();
    let mut alloc_doc = doc.clone();
    let proto = alloc_doc.passives.nodes.values().find(|n| n.weapon_set == 0).cloned().expect("an allocated node");
    alloc_doc.passives.nodes.insert(top.id, proto);
    let s2 = snapshot_with(&pob_engine(), &alloc_doc, setup);
    let after = whatif(&eng, &s2, &[], &WhatifOptions { stats: vec!["AllDPS".into()], ..Default::default() }).expect("allocated base");
    let real = after.before["AllDPS"].unwrap() - wi.before["AllDPS"].unwrap();
    println!("  {tag} invariant: top {} nodepower {value} whatif {wd} allocate {real} (oracle top {} value {} allocate {})", top.id, w["top"], w["value"], w["allocate_delta"]);
    if top.id as u64 != w["top"].as_u64().unwrap() || !close(value, f(&w["value"]), 1e-9) {
        bad.push(format!("{tag}: depth-1 top rust {} {value} oracle {} {}", top.id, w["top"], w["value"]));
    }
    if wd.to_bits() != value.to_bits() {
        bad.push(format!("{tag}: whatif {wd} != nodepower {value}"));
    }
    if (real - value).abs() > 1e-6 * value.abs().max(1.0) || !close(real, f(&w["allocate_delta"]), 1e-9) {
        bad.push(format!("{tag}: real allocate {real} vs nodepower {value} / oracle {}", w["allocate_delta"]));
    }
    out.note("invariants", 3, bad);
}

/// Replay every sweep op of one oracle unit on its snapshot.
fn replay_unit(tag: &str, doc: &BuildDoc, unit: &J, out: &mut Replay) -> Arc<BaseSnapshot> {
    let s = snapshot_with(&pob_engine(), doc, &unit["setup"]);
    let eng = pob_engine();
    for op in unit["unit"]["ops"].as_array().unwrap() {
        let id = op["id"].as_str().unwrap();
        let res = &unit["results"][id];
        let t = format!("{tag}/{id}");
        let before = out.diffs.len();
        match op["op"].as_str().unwrap() {
            "candidates" => replay_candidates(&t, &s, op, res, out),
            "nodepower" => {
                replay_nodepower(&t, &s, op, res, out);
            }
            "path_power" => replay_path_power(&t, &s, op, res.as_array().unwrap(), out),
            "whatif_batch" => replay_whatif_nodes(&t, &s, res.as_array().unwrap(), out),
            "anoint_sweep" => {
                let ids: Option<Vec<u32>> = op["ids"].as_array().map(|a| a.iter().map(|v| v.as_u64().unwrap() as u32).collect());
                let r = anoint_sweep(&eng, &s, ids.as_deref(), op["sample"].as_u64().map(|n| n as usize), &upgrade_spec(op)).expect("anoint sweep");
                let mut bad = compare_upgrade(&t, &r, res["rows"].as_array().unwrap());
                let pool = anoint_pool(&s).len() as u64;
                if (pool, r.evals) != (res["pool"].as_u64().unwrap(), res["evaluated"].as_u64().unwrap()) {
                    bad.push(format!("{t}: (pool, evaluated) rust ({pool}, {}) oracle ({}, {})", r.evals, res["pool"], res["evaluated"]));
                }
                for row in res["rows"].as_array().unwrap() {
                    let ours = r.rows.iter().find(|x| x.id.as_deref() == Some(id_str(&row["id"]).as_str()));
                    let recipe: Vec<String> = row["recipe"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
                    if ours.is_none_or(|o| o.label != row["name"].as_str().unwrap() || o.recipe.as_ref() != Some(&recipe)) {
                        bad.push(format!("{t}: anoint {} name/recipe differ", row["id"]));
                    }
                }
                out.note("anoint_sweep", r.rows.len(), bad);
            }
            "support_sweep" => {
                let group = res["group"].as_u64().unwrap() as u32;
                let pool = support_pool(&eng, &s, group, None).expect("support pool");
                let mut r = support_sweep(&eng, &s, group, &upgrade_spec(op)).expect("support sweep");
                let theirs: BTreeSet<String> = res["rows"].as_array().unwrap().iter().map(|r| id_str(&r["id"])).collect();
                // "Wind Wave" is one more for the spectre, retired by the client (so not in the shipped pool).
                let more = |n: &str| NOT_LISTED_BY_POB.contains(&n) || (t.starts_with("moonlaif/g4") && (n == "Wind Wave" || SPECTRE_SKILL_SUPPORTS.contains(&n)));
                r.rows.retain(|row| !more(row.id.as_deref().unwrap_or_default()));
                let mut rows = res["rows"].as_array().unwrap().clone();
                // PoB2 has no data for the skill this gem grants, so it adds nothing to Full DPS there.
                for row in rows.iter_mut().filter(|r| r["id"] == "Concussive Runes") {
                    row["stats"].as_object_mut().unwrap().remove("FullDPS");
                }
                let mut bad = compare_upgrade(&t, &r, &rows);
                let ours: BTreeSet<String> = pool.names.iter().filter(|n| !more(n)).cloned().collect();
                if ours != theirs {
                    bad.push(format!("{t}: eligible differ: {:?}", ours.symmetric_difference(&theirs).collect::<Vec<_>>()));
                }
                let n = |k: &str| res[k].as_u64().unwrap() as usize;
                let (got, want) = (pool.names.len() + pool.skipped + pool.already_socketed - NOT_LISTED_BY_POB.len(), n("eligible") + n("skipped") + n("already_socketed"));
                if got != want || r.skipped != Some(pool.skipped as u64) {
                    bad.push(format!("{t}: {got} supports considered, oracle {want}; sweep skipped {:?}", r.skipped));
                }
                out.note("support_sweep", r.rows.len(), bad);
            }
            "config_sweep" => {
                let values: Option<Vec<Option<ConfigValue>>> = op["values"].as_array().map(|a| {
                    a.iter()
                        .map(|v| match v {
                            J::Bool(b) => Some(ConfigValue::Bool(*b)),
                            J::Number(n) => Some(ConfigValue::Number(n.as_f64().unwrap())),
                            J::String(x) => Some(ConfigValue::String(x.clone())),
                            _ => None,
                        })
                        .collect()
                });
                let r = config_sweep(&eng, &s, op["var"].as_str(), values.as_deref(), &upgrade_spec(op)).expect("config sweep");
                let bad = compare_upgrade(&t, &r, res["rows"].as_array().unwrap());
                out.note("config_sweep", r.rows.len(), bad);
            }
            "invariants" => replay_invariants(&t, doc, &unit["setup"], &s, res, out),
            _ => {}
        }
        println!("  {t}: {} diffs", out.diffs.len() - before);
    }
    s
}

// ---- Tests ------------------------------------------------------------------------------------

#[test]
fn moonlaif_candidates_dedupe_and_nodepower_match_oracle() {
    let o = moonlaif_oracle();
    let eng = pob_engine();
    let t0 = Instant::now();

    // 1. Candidate selection and Patch-0002 dedupe.
    let set = select_candidates(pob_snap(), &SweepSpec::default()).expect("candidates");
    println!("candidates {} modKeys {} cache keys {}", set.rows.len(), set.unique_keys, set.unique_cache_keys());
    assert_eq!((set.rows.len(), set.unique_keys, set.unique_cache_keys()), (3447, 1494, 1500));
    let anchor = &o["units"]["g4_full"]["results"]["np_full"];
    assert_eq!((set.rows.len() as u64, set.unique_keys as u64, set.unique_cache_keys() as u64), (anchor["candidates"].as_u64().unwrap(), anchor["unique_keys"].as_u64().unwrap(), anchor["unique_cache_keys"].as_u64().unwrap()));

    // 2. Every oracle op of every moonlaif unit.
    let mut rep = Replay::default();
    for u in o["unit_order"].as_array().unwrap().iter().filter_map(J::as_str) {
        let t = Instant::now();
        replay_unit(&format!("moonlaif/{u}"), moonlaif_doc(), &o["units"][u], &mut rep);
        println!("moonlaif/{u}: replayed [{:.1} s]", t.elapsed().as_secs_f64());
    }

    // 3. Depth-2 AllDPS / IL / pair in one sweep (values shared per cache key): AllDPS and the
    //    pair against the depth-2 tables, IL against the full-tree IL table (same candidates).
    let d2 = SweepSpec { max_depth: Some(2), threads: THREADS, ..Default::default() };
    let stats: Vec<String> = ["AllDPS", "IL", PAIR].iter().map(|s| s.to_string()).collect();
    let r4 = node_power_multi(&eng, pob_snap(), &d2, &stats).expect("depth-2 sweep");
    let wi = &o["units"]["g4_whatif"]["results"];
    let full = &o["units"]["g4_full"]["results"]["np_full"]["tables"];
    let mut bad = compare_table("d2", "AllDPS", &r4[0].rows, wi["np_d2_alldps"]["tables"]["AllDPS"].as_array().unwrap(), false);
    bad.extend(compare_table("d2", "IL", &r4[1].rows, full["IL"].as_array().unwrap(), true));
    bad.extend(compare_table("d2", PAIR, &r4[2].rows, wi["np_d2_pair"]["tables"][PAIR].as_array().unwrap(), false));
    rep.note("depth2 multi", r4.iter().map(|r| r.rows.len()).sum(), bad);

    // 4. Allocated refunds: the 124 allocated candidates (oracle rows) and refund deltas.
    let refunds = node_power_multi(&eng, pob_snap(), &SweepSpec { allocated: true, max_depth: Some(0), threads: THREADS, ..Default::default() }, &["AllDPS".to_string(), "EnergyShield".to_string()]).expect("refund sweep");
    let alloc_rows = wi["candidates_alloc"]["rows"].as_array().unwrap();
    assert_eq!(refunds[0].rows.len(), alloc_rows.len(), "refund rows == allocated candidates");
    assert!(refunds[0].rows.iter().all(|r| r.alloc && r.dist == 0));
    let es_loss = refunds[1].rows.iter().find(|r| r.id == 116).and_then(|r| r.value);
    assert_eq!(es_loss, Some(-311.0), "refunding Insightfulness (116) loses 311 ES (oracle whatif_alloc)");

    // 5. Named anchors.
    let top = |res: &SweepResult| (res.rows[0].id, res.rows[0].value.unwrap());
    let d1 = node_power_multi(&eng, pob_snap(), &SweepSpec { max_depth: Some(1), threads: THREADS, ..Default::default() }, &["AllDPS".to_string()]).unwrap().remove(0);
    let (id1, v1) = top(&d1);
    let (id2, v2) = top(&r4[0]);
    println!("depth-1 top {id1} {v1:+}; depth-2 / full top {id2} {v2:+}");
    let first = |i: usize| &wi["np_d2_alldps"]["tables"]["AllDPS"][i];
    assert_eq!((id2 as u64, id1 as u64), (first(0)["id"].as_u64().unwrap(), first(1)["id"].as_u64().unwrap()));
    assert!(close(v2, f(&first(0)["value"]), 1e-9) && close(v1, f(&first(1)["value"]), 1e-9), "{v2} {v1}");
    // PoB2 has no Infernal Legion ignite (its `IL` table is all zero), so this pair is the shipped
    // engine's: two nodes with the same modifier are worth the same, and more than nothing.
    let il = node_power_multi(&engine(), snap(), &SweepSpec { ids: Some(vec![59, 47759]), threads: THREADS, ..Default::default() }, &["IL".to_string()]).unwrap().remove(0);
    assert_eq!(il.rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![59, 47759]);
    assert!(il.rows[0].value.unwrap() > 0.0 && il.rows[0].value == il.rows[1].value, "{:?}", il.rows);

    // 6. whatif == nodepower on the best depth-1 node (also checked per unit by the invariants).
    let w = whatif(&eng, pob_snap(), &[OverlayEdit::AddNodes { ids: vec![id1], mode: 0 }], &WhatifOptions { stats: vec!["AllDPS".into()], ..Default::default() }).unwrap();
    assert_eq!(w.delta["AllDPS"].map(f64::to_bits), Some(v1.to_bits()), "whatif == nodepower on {id1}");
    assert!(rep.ops.get("invariants").copied().unwrap_or(0) >= 2, "invariants replayed (real allocate)");

    // 7. Shards 0..3 of 3 partition the depth-2 sweep exactly.
    let unsharded = &r4[0];
    let mut seen: BTreeMap<u32, u64> = BTreeMap::new();
    let mut key_union = BTreeSet::new();
    for i in 0..3 {
        let sh = SweepSpec { shard: Some((i, 3)), ..d2.clone() };
        let part = node_power_multi(&eng, pob_snap(), &sh, &["AllDPS".to_string()]).unwrap().remove(0);
        let keys = select_candidates(pob_snap(), &sh).unwrap().cache_keys;
        for k in keys {
            assert!(key_union.insert(k), "shards share a cache key");
        }
        for r in part.rows {
            assert!(seen.insert(r.id, r.value.unwrap().to_bits()).is_none(), "shards share candidate {}", r.id);
        }
    }
    let all: BTreeMap<u32, u64> = unsharded.rows.iter().map(|r| (r.id, r.value.unwrap().to_bits())).collect();
    assert_eq!(seen, all, "shard union == unsharded sweep");
    assert_eq!(key_union.len(), 130, "the oracle's unique_cache_keys at depth 2");

    // 8. 1 thread vs 4 threads: byte-identical JSON (Node Power and Power Report with steps).
    let r1 = node_power_multi(&eng, pob_snap(), &SweepSpec { threads: 1, ..d2.clone() }, &stats).unwrap();
    for (a, b) in r1.iter().zip(&r4) {
        assert_eq!(serde_json::to_string(&sweep_json(a, false)).unwrap(), serde_json::to_string(&sweep_json(b, false)).unwrap(), "1 vs 4 threads ({})", a.stat);
    }
    let pr = |threads| power_report_multi(&eng, pob_snap(), &SweepSpec { threads, path_steps: true, ..d2.clone() }, &stats).unwrap();
    let (p1, p4) = (pr(1), pr(4));
    for (a, b) in p1.iter().zip(&p4) {
        assert_eq!(serde_json::to_string(&sweep_json(a, false)).unwrap(), serde_json::to_string(&sweep_json(b, false)).unwrap(), "power report 1 vs 4 threads ({})", a.stat);
    }
    println!("1-thread vs 4-thread: byte-identical ({} Node Power + {} Power Report results)", r1.len(), p1.len());

    // 9. path_steps on the depth-2 Power Report: last cumulative == pathValue, gains sum to it.
    for r in &p4[0].rows {
        let steps = r.path_steps.as_ref().expect("path_steps");
        assert_eq!(steps.len(), r.path.as_ref().unwrap().len());
        assert_eq!(steps.last().unwrap().cumulative.map(f64::to_bits), r.path_value.flatten().map(f64::to_bits), "#{}", r.id);
        let sum: f64 = steps.iter().map(|s| s.value.unwrap()).sum();
        assert!(close(sum, r.path_value.flatten().unwrap(), 1e-9));
    }

    // 10. Heatmap scale.
    for pp in [false, true] {
        let sc = compute_heatmap_scale(&o_rows(unsharded), pp);
        let (mn, p50, p95, mx) = (sc.min.unwrap(), sc.p50.unwrap(), sc.p95.unwrap(), sc.max.unwrap());
        println!("heatmap {:?}: min {mn} p50 {p50} p95 {p95} max {mx}", sc.field);
        assert!(mn <= p50 && p50 <= p95 && p95 <= mx);
        assert_eq!(sc.field.as_deref(), Some(if pp { "perPoint" } else { "value" }));
        let t = wi["np_d2_alldps"]["tables"]["AllDPS"].as_array().unwrap();
        let key = if pp { "perPoint" } else { "value" };
        let tv: Vec<f64> = t.iter().map(|r| f(&r[key])).collect();
        assert!(close(mx, tv.iter().cloned().fold(f64::MIN, f64::max), 1e-9) && close(mn, tv.iter().cloned().fold(f64::MAX, f64::min), 1e-9));
    }
    let empty = compute_heatmap_scale(&[], false);
    assert_eq!((empty.min, empty.field.as_deref()), (None, Some("value")));

    // 11. Cancellation, deadline and progress.
    let cancel = Arc::new(AtomicBool::new(true));
    let ctl = SweepControl { cancel: Some(cancel), ..Default::default() };
    let c = node_power_multi(&eng, pob_snap(), &SweepSpec { control: ctl.clone(), ..d2.clone() }, &["AllDPS".to_string()]).unwrap().remove(0);
    assert_eq!((c.partial, c.evals, c.rows.len()), (Some(true), 0, 0));
    assert!(c.diagnostics.iter().any(|d| d.code == "sweep.cancelled"));
    let u = config_sweep(&eng, pob_snap(), None, None, &UpgradeSpec { control: ctl, threads: THREADS, ..Default::default() }).unwrap();
    assert_eq!((u.partial, u.evals), (Some(true), 0));
    assert!(u.diagnostics.iter().any(|d| d.code == "sweep.cancelled"));
    let late = SweepControl { deadline: Some(Instant::now() - Duration::from_millis(1)), ..Default::default() };
    let p = power_report_multi(&eng, pob_snap(), &SweepSpec { control: late, ..d2.clone() }, &["AllDPS".to_string()]).unwrap().remove(0);
    assert_eq!(p.partial, Some(true));
    assert!(p.diagnostics.iter().any(|d| d.code == "sweep.cancelled"));
    let calls = AtomicUsize::new(0);
    let total = AtomicUsize::new(0);
    let cb = |d: usize, n: usize| {
        calls.fetch_add(1, Ordering::Relaxed);
        total.fetch_max(d.max(n), Ordering::Relaxed);
    };
    let pr = node_power_multi(&eng, pob_snap(), &SweepSpec { control: SweepControl { progress: Some(&cb), ..Default::default() }, ..d2.clone() }, &["AllDPS".to_string()]).unwrap().remove(0);
    assert_eq!((pr.partial, calls.load(Ordering::Relaxed), total.load(Ordering::Relaxed)), (None, 130, 130));
    // Request errors.
    let err = node_power_multi(&eng, pob_snap(), &SweepSpec { fulldps: false, ..d2.clone() }, &["IL".to_string()]).unwrap_err();
    assert_eq!(err.code, "sweep.stat_needs_fulldps");
    let err = select_candidates(pob_snap(), &SweepSpec { ids: Some(vec![999_999_999]), ..Default::default() }).unwrap_err();
    assert_eq!((err.code.as_str(), err.message.as_str()), ("sweep.unknown_node", "no passive node 999999999"));

    println!("moonlaif: ops {:?}, {} oracle rows compared, {} oracle diffs [{:.1} s]", rep.ops, rep.rows, rep.diffs.len(), t0.elapsed().as_secs_f64());
    assert!(rep.diffs.is_empty(), "oracle diffs ({}):\n{}", rep.diffs.len(), rep.diffs.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
    for op in ["candidates", "nodepower", "path_power", "anoint_sweep", "support_sweep", "config_sweep", "whatif==nodepower", "invariants"] {
        assert!(rep.ops.contains_key(op), "moonlaif replay covers {op}");
    }
}

/// Rows of a sweep (heatmap input).
fn o_rows(r: &SweepResult) -> Vec<SweepRow> {
    r.rows.clone()
}

/// `support_pool` also offers the supports a spectre's own skills could take, where PoB2 checks the
/// summoning skill alone, and leaves out gems the client no longer drops.
#[test]
fn spectre_sub_skill_supports_are_offered_on_top_of_the_oracle_pool() {
    let unit = &moonlaif_oracle()["units"]["g4_sweeps"];
    let oracle: BTreeSet<String> = unit["results"]["support_sweep"]["rows"].as_array().unwrap().iter().map(|r| id_str(&r["id"])).collect();
    let s = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), moonlaif_doc(), &unit_opts(4, "Pinnacle"), FullDpsSelection::None);
    let pool: BTreeSet<String> = support_pool(&engine(), &s, 4, None).expect("support pool").names.into_iter().collect();
    let extra: Vec<&str> = pool.difference(&oracle).map(String::as_str).collect();
    let (unknown, sub_skill): (Vec<&str>, Vec<&str>) = extra.into_iter().partition(|n| NOT_LISTED_BY_POB.contains(n));
    assert_eq!(unknown, ["Break Endurance", "Styrn's Anthem"]);
    assert_eq!(sub_skill, SPECTRE_SKILL_SUPPORTS);
    // Everything PoB2 offers and this pool does not: gems the client can no longer craft
    // (`CraftingTypes` empty), and the two exceptions named in `sweep/upgrade.rs`.
    let not_retired: Vec<&str> = oracle
        .difference(&pool)
        .map(String::as_str)
        .filter(|n| !catalog().gems.values().any(|g| g.name == *n && g.has_tag("legacy")))
        .collect();
    assert_eq!(not_retired, ["Brutus' Brain", "Hyrri's Draw"]);
}

#[test]
fn adversarial_p6_sweeps_match_oracle() {
    let o = adv_oracle();
    let eng = pob_engine();
    let t0 = Instant::now();
    let mut rep = Replay::default();
    for b in o["build_order"].as_array().unwrap().iter().filter_map(J::as_str) {
        let doc = adv_doc(b);
        let units = o["builds"][b]["unit_order"].as_array().unwrap();
        for u in units.iter().filter_map(J::as_str) {
            let unit = &o["builds"][b]["units"][u];
            let t = Instant::now();
            let s = replay_unit(&format!("{b}/{u}"), &doc, unit, &mut rep);
            println!("{b}/{u}: replayed [{:.1} s]", t.elapsed().as_secs_f64());

            if b == "p6_01_radius_jewel_cache_key" {
                // Time-Lost Sapphire: 15 of the 20 split effect keys calculate differently in
                // radius (a modKey-only dedupe would be wrong for them).
                let op = &unit["unit"]["ops"][1];
                assert_eq!(op["id"], "np_full");
                let stats = op_stats(op);
                let set = select_candidates(&s, &op_spec(op)).unwrap();
                let res = node_power_multi(&eng, &s, &op_spec(op), &stats).unwrap();
                let splits = split_report(&set, &res, &stats);
                let differ = splits.iter().filter(|x| x["differs"] == json!(true)).count();
                println!("  p6_01 radius-jewel split keys: {differ} / {} differ (oracle 15 / 20)", splits.len());
                assert_eq!((differ, splits.len()), (6, 12));
                assert!(differ >= o["builds"][b]["expect"]["min_split_differs"].as_u64().unwrap() as usize);
                assert!(set.cache_keys.iter().any(|k| k.contains("|r1|r2|r3")), "radius indices in cache keys");
            }
            if b == "p6_03_item_rune_support_upgrades" {
                // Rune sweep: the oracle's replace_rune rows through rune_sweep.
                let rows: Vec<&J> = unit["results"]["whatif_edits"].as_array().unwrap().iter().filter(|r| r["edits"].as_array().unwrap().len() == 1 && r["edits"][0]["op"] == "replace_rune").collect();
                let mut runes = Vec::new();
                let mut expected = Vec::new();
                for r in &rows {
                    let e = edits_from_json(&r["edits"][0]).expect("rune edit");
                    let OverlayEdit::ReplaceRune { slot, socket, rune } = &e[0] else { panic!("replace_rune") };
                    runes.push((slot.clone(), *socket, rune.clone()));
                    let mut row = (*r).clone();
                    row["id"] = json!(format!("{slot}#{}:{rune}", socket + 1));
                    expected.push(row);
                }
                let stats: Vec<String> = rows[0]["stats"].as_object().unwrap().keys().cloned().collect();
                let r = rune_sweep(&eng, &s, &runes, &UpgradeSpec { stats, threads: THREADS, ..Default::default() }).expect("rune sweep");
                expected.sort_by(|a, b| f(&b["stats"]["AllDPS"]["delta"]).total_cmp(&f(&a["stats"]["AllDPS"]["delta"])).then(id_str(&a["id"]).cmp(&id_str(&b["id"]))));
                let bad = compare_upgrade(&format!("{b}/{u}/rune_sweep"), &r, &expected);
                println!("  {b}/{u}/rune_sweep: {} runes, {} diffs", r.rows.len(), bad.len());
                rep.note("rune_sweep", r.rows.len(), bad);
            }
        }
    }
    println!("adversarial: ops {:?}, {} oracle rows compared, {} oracle diffs [{:.1} s]", rep.ops, rep.rows, rep.diffs.len(), t0.elapsed().as_secs_f64());
    assert!(rep.diffs.is_empty(), "oracle diffs ({}):\n{}", rep.diffs.len(), rep.diffs.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
    for op in ["candidates", "nodepower", "path_power", "anoint_sweep", "support_sweep", "config_sweep", "rune_sweep", "whatif==nodepower", "invariants"] {
        assert!(rep.ops.contains_key(op), "adversarial replay covers {op}");
    }
}

/// Median wall time of `runs` executions of `f` (ms) and the last result.
fn timed<R>(runs: usize, mut f: impl FnMut() -> R) -> (f64, R) {
    let mut ms = Vec::new();
    let mut last = None;
    for _ in 0..runs {
        let t = Instant::now();
        last = Some(f());
        ms.push(t.elapsed().as_secs_f64() * 1e3);
    }
    ms.sort_by(f64::total_cmp);
    (ms[ms.len() / 2], last.unwrap())
}

/// PoB item text of a pack unique (`Rarity: UNIQUE`, name, base, header lines, variants with the
/// newest selected, `Implicits: n`, modifier lines).
fn unique_text(p: &pob2_calc::data::Pack, u: &pob2_calc::data::model::Unique) -> String {
    let mut lines = vec!["Rarity: UNIQUE".to_string(), p.str(u.name).to_string(), p.str(u.base).to_string()];
    lines.extend(u.meta.iter().map(|(k, v)| format!("{}: {}", p.str(*k), p.str(*v))));
    lines.extend(u.variants.iter().map(|v| format!("Variant: {}", p.str(*v))));
    if !u.variants.is_empty() {
        lines.push(format!("Selected Variant: {}", u.variants.len()));
    }
    lines.push(format!("Implicits: {}", u.implicits));
    lines.extend(u.lines.iter().map(|l| p.str(*l).to_string()));
    lines.join("\n")
}

#[test]
fn sweep_benchmarks_and_unique_catalog_n150() {
    let eng = engine();
    let s = snap();
    let all = ["AllDPS".to_string()];
    println!("threads: {THREADS} (available_parallelism {:?})", std::thread::available_parallelism().map(|n| n.get()));

    // 1. Bounded sweep.
    let spec5 = SweepSpec { max_depth: Some(5), threads: THREADS, ..Default::default() };
    let (ms, r) = timed(3, || node_power_multi(&eng, s, &spec5, &all).unwrap().remove(0));
    println!("bench 1 bounded Node Power (max_depth 5, AllDPS, {THREADS} threads): {} candidates, {} evals, {ms:.1} ms (median of 3)", r.candidates, r.evals);
    assert_eq!(r.partial, None);

    // 2. Full-tree sweep.
    let full = SweepSpec { threads: THREADS, ..Default::default() };
    let (ms, rf) = timed(3, || node_power_multi(&eng, s, &full, &all).unwrap().remove(0));
    println!("bench 2 full Node Power ({} candidates, AllDPS, {THREADS} threads): {} evals, {ms:.1} ms (median of 3), top {} {:+}", rf.candidates, rf.evals, rf.rows[0].id, rf.rows[0].value.unwrap());
    assert_eq!((rf.candidates, rf.evals), (3447, 1500));

    // 3. Power Report: depth <= 5 with path_steps, and the top-25 full-tree paths with steps.
    let pr5 = SweepSpec { path_steps: true, ..spec5.clone() };
    let (ms, p) = timed(1, || power_report_multi(&eng, s, &pr5, &all).unwrap().remove(0));
    println!("bench 3a Power Report (max_depth 5, path_steps, {THREADS} threads): {} targets, {} evals, {ms:.1} ms", p.candidates, p.evals);
    let top25: Vec<u32> = {
        let pv = power_report_multi(&eng, s, &SweepSpec { threads: THREADS, ..Default::default() }, &all).unwrap().remove(0);
        pv.rows.iter().take(25).map(|r| r.id).collect()
    };
    let spec25 = SweepSpec { ids: Some(top25), path_steps: true, threads: THREADS, ..Default::default() };
    let (ms25, p25) = timed(3, || power_report_multi(&eng, s, &spec25, &all).unwrap().remove(0));
    println!("bench 3b Power Report top-25 full-tree paths (path_steps, {THREADS} threads): {} evals, {ms25:.1} ms (median of 3); best {} pathValue {:+} over {} points", p25.evals, p25.rows[0].id, p25.rows[0].path_value.flatten().unwrap(), p25.rows[0].path.as_ref().unwrap().len());
    let (full_ms, pfull) = timed(1, || power_report_multi(&eng, s, &SweepSpec { threads: THREADS, path_steps: true, limit: Some(25), ..Default::default() }, &all).unwrap().remove(0));
    println!("bench 3c Power Report full tree ({} targets, path_steps, limit 25, {THREADS} threads): {} evals, {full_ms:.1} ms", pfull.candidates, pfull.evals);
    for r in p.rows.iter().chain(&p25.rows).chain(&pfull.rows) {
        let steps = r.path_steps.as_ref().expect("steps");
        assert_eq!(steps.last().unwrap().cumulative.map(f64::to_bits), r.path_value.flatten().map(f64::to_bits));
    }

    // 4. Unique-item catalog: 50 real body-armour uniques from the pack, Scorecard + Red Flags.
    let p = pack();
    let body_armours: BTreeSet<_> = p.items().bases.iter().filter(|b| p.str(b.item_type) == "Body Armour").map(|b| b.name).collect();
    let mut uniques: Vec<&pob2_calc::data::model::Unique> = p.items().uniques.iter().filter(|u| u.base_resolved && body_armours.contains(&u.base)).collect();
    uniques.sort_by(|a, b| p.str(a.name).cmp(p.str(b.name)).then(a.ordinal.cmp(&b.ordinal)));
    uniques.dedup_by(|a, b| a.name == b.name);
    assert!(uniques.len() >= 50, "pack has {} body-armour uniques", uniques.len());
    let items: Vec<ItemCandidate> = uniques.iter().take(50).map(|u| ItemCandidate { label: p.str(u.name).to_string(), slot: "Body Armour".into(), raw: unique_text(p, u) }).collect();
    let spec = UpgradeSpec { scorecard: true, threads: THREADS, ..Default::default() };
    let mut runs = Vec::new();
    let mut res = None;
    for _ in 0..3 {
        let t = Instant::now();
        res = Some(item_sweep(&eng, s, &items, &spec).expect("catalog sweep"));
        runs.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let r = res.unwrap();
    runs.sort_by(f64::total_cmp);
    let n150: f64 = runs.iter().sum();
    println!("bench 4 unique catalog (50 Body Armour uniques, scorecard + red flags, {THREADS} threads): {} evaluated, {} skipped; median {:.1} ms per 50 ({:.2} ms/item), N150 (3 x 50) {n150:.1} ms", r.evals, r.skipped.unwrap_or(0), runs[1], runs[1] / 50.0);
    for d in &r.diagnostics {
        println!("    skipped: {} {}", d.code, d.message);
    }
    for row in r.rows.iter().take(5) {
        let flags: Vec<String> = row.red_flags.iter().flatten().map(|f| format!("{}:{}", f.code, f.subject.clone().unwrap_or_default())).collect();
        let verdicts: Vec<String> = row.scorecard.iter().flat_map(|sc| sc.dimensions.iter().map(|d| format!("{}={}", d.dimension, d.verdict.clone().unwrap_or_default()))).collect();
        println!("    #{} {} AllDPS {:+.1} | {} | red flags {:?}", row.rank.unwrap(), row.label, row.value.unwrap_or(f64::NAN), verdicts.join(" "), flags);
    }
    assert_eq!(r.evals + r.skipped.unwrap_or(0), 50);
    assert_eq!(r.evals, 50, "all 50 uniques evaluate");
    for row in &r.rows {
        let sc = row.scorecard.as_ref().expect("scorecard");
        assert_eq!(sc.dimensions.len(), 5);
        assert!(row.red_flags.is_some());
    }
    let flagged = r.rows.iter().filter(|x| x.red_flags.as_ref().is_some_and(|f| !f.is_empty())).count();
    println!("    {flagged} / {} uniques raise at least one red flag", r.rows.len());
}

#[test]
fn red2_b2_b3_w1_w2_sweep_regressions() {
    let eng = engine();

    // B2: support_sweep ranks all eligible supports BEFORE applying spec.limit.
    let spark_doc = adv_doc("p6_03_item_rune_support_upgrades");
    let spark_setup = &adv_oracle()["builds"]["p6_03_item_rune_support_upgrades"]["units"]["spark"]["setup"];
    let spark_group = spark_setup["main"].as_u64().expect("spark main group") as u32;
    let spark_snap = snapshot_of(&spark_doc, spark_setup);
    let top5 = support_sweep(&eng, &spark_snap, spark_group, &UpgradeSpec { stats: vec!["AllDPS".into()], rank_stat: "AllDPS".into(), limit: Some(5), threads: THREADS, ..Default::default() }).expect("support_sweep limit 5");
    assert_eq!(top5.rows.len(), 5);
    assert_eq!(top5.rows[0].id.as_deref(), Some("Esh's Radiance"), "limit=5 must return top-ranked support, not alphabetical A..B: {:?}", top5.rows.iter().map(|r| &r.id).collect::<Vec<_>>());
    assert!(top5.candidates > 5, "all eligible supports should be evaluated before truncating: {}", top5.candidates);

    // B3: upgrade_sweep populates red_flags and requirements_failed even when scorecard == false.
    let s = snap();
    let amulet_cand = ItemCandidate { label: "Plain Solar Amulet".into(), slot: "Amulet".into(), raw: "Rarity: RARE\nPlain\nSolar Amulet\n--------\n-100 to Dexterity".into() };
    let no_sc = item_sweep(&eng, s, &[amulet_cand], &UpgradeSpec { stats: vec!["Life".into()], rank_stat: "Life".into(), scorecard: false, threads: 1, ..Default::default() }).expect("item_sweep no scorecard");
    let row = &no_sc.rows[0];
    assert!(row.scorecard.is_none());
    assert!(row.red_flags.as_ref().is_some_and(|f| f.iter().any(|x| x.code == "attribute_unmet")), "{:?}", row.red_flags);
    assert!(row.requirements_failed.as_ref().is_some_and(|r| r.iter().any(|x| x == "Dex")), "{:?}", row.requirements_failed);

    // W1: power_report_multi honors filters.mode (weapon-set add_mode).
    let mode1 = power_report_multi(
        &eng,
        s,
        &SweepSpec { max_depth: Some(1), filters: pob2_calc::sweep::NodePowerFilters { mode: Some(1), ..Default::default() }, threads: 2, ..Default::default() },
        &["AllDPS".into()],
    )
    .expect("power_report mode 1")
    .remove(0);
    let mode2 = power_report_multi(
        &eng,
        s,
        &SweepSpec { max_depth: Some(1), filters: pob2_calc::sweep::NodePowerFilters { mode: Some(2), ..Default::default() }, threads: 2, ..Default::default() },
        &["AllDPS".into()],
    )
    .expect("power_report mode 2")
    .remove(0);
    assert!(mode1.rows.iter().any(|r| r.value.unwrap_or(0.0) > 0.0), "mode 1 candidates affect weapon set 1 DPS");
    assert!(mode2.rows.iter().all(|r| r.value.unwrap_or(0.0) == 0.0), "mode 2 candidates do not affect weapon set 1 DPS: {:?}", mode2.rows.iter().filter(|r| r.value.unwrap_or(0.0) != 0.0).take(3).collect::<Vec<_>>());

    // W2: offence_defence on a zero-DPS base never puts NaN or Infinity into SweepRow.
    let mut zero_doc = moonlaif_doc().clone();
    for ss in &mut zero_doc.skill_sets {
        for g in &mut ss.groups {
            g.enabled = false;
        }
    }
    let zero_snap = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), &zero_doc, &unit_opts(4, "Pinnacle"), FullDpsSelection::None);
    let od = node_power_multi(&eng, &zero_snap, &SweepSpec { max_depth: Some(1), fulldps: false, threads: 2, ..Default::default() }, &[PAIR.into()]).expect("zero-base offence/defence").remove(0);
    assert!(!od.rows.is_empty());
    for r in &od.rows {
        assert!(r.value.is_some_and(f64::is_finite), "non-finite value on node {}: {:?}", r.id, r.value);
        assert!(r.per_point.is_some_and(f64::is_finite), "non-finite per_point on node {}: {:?}", r.id, r.per_point);
        assert!(r.offence.flatten().is_some_and(f64::is_finite), "non-finite offence on node {}: {:?}", r.id, r.offence);
        assert!(r.defence.flatten().is_some_and(f64::is_finite), "non-finite defence on node {}: {:?}", r.id, r.defence);
    }
}

/// Compare two `power_report_multi` [`SweepResult`]s bit-for-bit across all rows, values, paths,
/// and path steps (independent of thread count and wall-clock `ms`).
fn assert_sweep_rows_bit_exact(label: &str, a: &SweepResult, b: &SweepResult) {
    assert_eq!(a.rows.len(), b.rows.len(), "{label}: row count mismatch");
    let opt_bits = |x: Option<f64>| x.map(f64::to_bits);
    for (i, (ra, rb)) in a.rows.iter().zip(&b.rows).enumerate() {
        assert_eq!(ra.id, rb.id, "{label} row {i}: id mismatch");
        assert_eq!(ra.alloc, rb.alloc, "{label} row {i} ({}): alloc mismatch", ra.id);
        assert_eq!(opt_bits(ra.value), opt_bits(rb.value), "{label} row {i} ({}): value mismatch", ra.id);
        assert_eq!(opt_bits(ra.path_value.flatten()), opt_bits(rb.path_value.flatten()), "{label} row {i} ({}): path_value mismatch", ra.id);
        assert_eq!(opt_bits(ra.per_point), opt_bits(rb.per_point), "{label} row {i} ({}): per_point mismatch", ra.id);
        assert_eq!(opt_bits(ra.offence.flatten()), opt_bits(rb.offence.flatten()), "{label} row {i} ({}): offence mismatch", ra.id);
        assert_eq!(opt_bits(ra.defence.flatten()), opt_bits(rb.defence.flatten()), "{label} row {i} ({}): defence mismatch", ra.id);
        assert_eq!(ra.path, rb.path, "{label} row {i} ({}): path mismatch", ra.id);
    }
}

/// Verify one [`SweepRow`] (`value`, `defence`, `path_value`) bit-for-bit against ground-truth
/// [`pob2_calc::evaluate_build_phase2_edited`] with zero sweep fast paths.
fn assert_row_matches_ground_truth(label: &str, snap: &BaseSnapshot, row: &SweepRow) {
    let base_eval = snap.base_eval.as_ref();
    let eval_ids = |ids: &[u32]| {
        let edit = if row.alloc { TreeEdit { remove: ids.to_vec(), ..Default::default() } } else { TreeEdit { add: ids.to_vec(), ..Default::default() } };
        let edited = pob2_calc::evaluate_build_phase2_edited(pack(), game(), parser(), tree_data(), catalog(), &snap.doc, &snap.opts, &edit);
        let (off, def) = offence_defence(base_eval, &edited);
        if row.alloc { (-off, -def) } else { (off, def) }
    };
    let (solo_off, solo_def) = eval_ids(&[row.id]);
    assert_eq!(
        row.value.map(f64::to_bits),
        Some(solo_off.to_bits()),
        "{label} node {} ({:?}) solo offence mismatch: sweep={:?} truth={solo_off}",
        row.id,
        row.name,
        row.value,
    );
    assert_eq!(
        row.defence.flatten().map(f64::to_bits),
        Some(solo_def.to_bits()),
        "{label} node {} ({:?}) solo defence mismatch: sweep={:?} truth={solo_def}",
        row.id,
        row.name,
        row.defence,
    );
    if let Some(path) = &row.path {
        let (path_off, _) = eval_ids(path);
        assert_eq!(
            row.path_value.flatten().map(f64::to_bits),
            Some(path_off.to_bits()),
            "{label} node {} ({:?}) path offence mismatch (len={}): sweep={:?} truth={path_off}",
            row.id,
            row.name,
            path.len(),
            row.path_value,
        );
    }
}

#[test]
fn factored_power_report_bit_exact_across_threads_and_ground_truth() {
    let eng = engine();

    // 1. Moonlaif unlimited-depth power-report --allocated (minion + jewels + curses + Int thresholds):
    //    1-thread vs 4-thread bit-exactness + ground-truth spot-check on tricky overlays.
    let s = snap();
    let pr_1t = power_report_multi(&eng, s, &SweepSpec { allocated: true, fulldps: false, threads: 1, ..Default::default() }, &[PAIR.into()])
        .expect("moonlaif pr 1t")
        .remove(0);
    let pr_4t = power_report_multi(&eng, s, &SweepSpec { allocated: true, fulldps: false, threads: THREADS, ..Default::default() }, &[PAIR.into()])
        .expect("moonlaif pr 4t")
        .remove(0);
    assert_sweep_rows_bit_exact("moonlaif_pr 1t vs 4t", &pr_1t, &pr_4t);
    assert_eq!(pr_1t.evals, pr_4t.evals, "moonlaif_pr eval count should be thread-deterministic");
    let mut moon_checks: Vec<&SweepRow> = Vec::new();
    moon_checks.extend(pr_4t.rows.iter().filter(|r| !r.alloc).take(4));
    moon_checks.extend(pr_4t.rows.iter().filter(|r| r.alloc).take(4));
    for name in ["Blackened Heart", "Gigantic Following", "Lord of Horrors", "Jewel Socket"] {
        if let Some(r) = pr_4t.rows.iter().find(|r| r.name == name) {
            moon_checks.push(r);
        }
    }
    for r in moon_checks {
        assert_row_matches_ground_truth("moonlaif", s, r);
    }

    // 2. Warrior archetype (melee attack + Brute Strength PerStat(Str) + Heavy Armour + Constant
    //    Gale ArcaneSurge + Bloodletting BleedChance): 1t vs 4t + ground-truth spot-check.
    let w_xml = std::fs::read_to_string(repo().join("fixtures/archetypes/01_warrior_melee_2h.xml")).expect("read warrior xml");
    let w_doc = import(&w_xml, Some(pack()), &ImportOptions::default()).expect("import warrior");
    let w_snap = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), &w_doc, &Phase2Options::default(), FullDpsSelection::None);
    let w_1t = power_report_multi(&eng, &w_snap, &SweepSpec { allocated: true, fulldps: false, threads: 1, ..Default::default() }, &[PAIR.into()])
        .expect("warrior pr 1t")
        .remove(0);
    let w_4t = power_report_multi(&eng, &w_snap, &SweepSpec { allocated: true, fulldps: false, threads: THREADS, ..Default::default() }, &[PAIR.into()])
        .expect("warrior pr 4t")
        .remove(0);
    assert_sweep_rows_bit_exact("warrior_pr 1t vs 4t", &w_1t, &w_4t);
    let mut war_checks: Vec<&SweepRow> = Vec::new();
    war_checks.extend(w_4t.rows.iter().filter(|r| !r.alloc).take(3));
    war_checks.extend(w_4t.rows.iter().filter(|r| r.alloc).take(3));
    for name in ["Brute Strength", "Heavy Armour", "Constant Gale", "Bloodletting"] {
        if let Some(r) = w_4t.rows.iter().find(|r| r.name == name) {
            war_checks.push(r);
        }
    }
    for r in war_checks {
        assert_row_matches_ground_truth("warrior", &w_snap, r);
    }
}

/// Verify one `FullDPS` [`SweepRow`] (`value` and `path_value`) bit-for-bit against ground-truth
/// [`evaluate_full_dps_reference`] with zero sweep fast paths.
fn assert_fulldps_row_matches_ground_truth(label: &str, snap: &BaseSnapshot, opts: &FullDpsOptions, row: &SweepRow) {
    let base_fd = snap.fulldps.as_ref().expect("fulldps").result.full_dps;
    let eval_ids = |ids: &[u32]| {
        let edit = if row.alloc { TreeEdit { remove: ids.to_vec(), ..Default::default() } } else { TreeEdit { add: ids.to_vec(), ..Default::default() } };
        let edited = evaluate_full_dps_reference(pack(), game(), parser(), tree_data(), catalog(), &snap.doc, opts, Some(&edit));
        edited.full_dps - base_fd
    };
    let solo = eval_ids(&[row.id]);
    assert_eq!(
        row.value.map(f64::to_bits),
        Some(solo.to_bits()),
        "{label} node {} ({:?}) solo FullDPS mismatch: sweep={:?} truth={solo}",
        row.id,
        row.name,
        row.value,
    );
    if let Some(path) = &row.path {
        let path_val = eval_ids(path);
        assert_eq!(
            row.path_value.flatten().map(f64::to_bits),
            Some(path_val.to_bits()),
            "{label} node {} ({:?}) path FullDPS mismatch (len={}): sweep={:?} truth={path_val}",
            row.id,
            row.name,
            path.len(),
            row.path_value,
        );
    }
}

#[test]
fn fulldps_power_report_bit_exact_across_threads_and_ground_truth() {
    let eng = engine();

    // 1. Moonlaif unlimited-depth FullDPS power-report --allocated (6 minion passes incl. 2
    //    Infernal Legion spectres + 2 damaging player spells + 4 non-damaging skills + jewels +
    //    Int thresholds): 1-thread vs 4-thread bit-exactness + ground-truth spot-check.
    let m_opts = unit_opts(4, "Pinnacle");
    let m_fd_opts = FullDpsOptions { build: m_opts.build.clone(), selection: FullDpsSelection::All, threads: 1 };
    let m_snap = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), moonlaif_doc(), &m_opts, FullDpsSelection::All);
    let m_1t = power_report_multi(&eng, &m_snap, &SweepSpec { allocated: true, fulldps: true, threads: 1, ..Default::default() }, &["FullDPS".into()])
        .expect("moonlaif fulldps pr 1t")
        .remove(0);
    let m_4t = power_report_multi(&eng, &m_snap, &SweepSpec { allocated: true, fulldps: true, threads: THREADS, ..Default::default() }, &["FullDPS".into()])
        .expect("moonlaif fulldps pr 4t")
        .remove(0);
    assert_sweep_rows_bit_exact("moonlaif_fulldps 1t vs 4t", &m_1t, &m_4t);
    assert!(m_4t.evals < m_4t.rows.len() as u64, "moonlaif_fulldps sweep should deduplicate overlays: evals={} rows={}", m_4t.evals, m_4t.rows.len());
    let mut moon_checks: Vec<&SweepRow> = Vec::new();
    moon_checks.extend(m_4t.rows.iter().filter(|r| !r.alloc).take(3));
    moon_checks.extend(m_4t.rows.iter().filter(|r| r.alloc).take(3));
    for name in ["Gigantic Following", "Left Hand of Darkness", "Raw Destruction", "Minion Damage and Life", "Jewel Socket"] {
        if let Some(r) = m_4t.rows.iter().find(|r| r.name == name) {
            moon_checks.push(r);
        }
    }
    for r in moon_checks {
        assert_fulldps_row_matches_ground_truth("moonlaif_fulldps", &m_snap, &m_fd_opts, r);
    }

    // 2. Warrior archetype FullDPS power-report --allocated (multi-skill melee + totems/warcry +
    //    PerStat(Str) + bleed): 1t vs 4t bit-exactness + ground-truth spot-check.
    let w_xml = std::fs::read_to_string(repo().join("fixtures/archetypes/01_warrior_melee_2h.xml")).expect("read warrior xml");
    let w_doc = import(&w_xml, Some(pack()), &ImportOptions::default()).expect("import warrior");
    let w_opts = Phase2Options::default();
    let w_fd_opts = FullDpsOptions { build: w_opts.build.clone(), selection: FullDpsSelection::All, threads: 1 };
    let w_snap = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), &w_doc, &w_opts, FullDpsSelection::All);
    let w_1t = power_report_multi(&eng, &w_snap, &SweepSpec { allocated: true, fulldps: true, threads: 1, ..Default::default() }, &["FullDPS".into()])
        .expect("warrior fulldps pr 1t")
        .remove(0);
    let w_4t = power_report_multi(&eng, &w_snap, &SweepSpec { allocated: true, fulldps: true, threads: THREADS, ..Default::default() }, &["FullDPS".into()])
        .expect("warrior fulldps pr 4t")
        .remove(0);
    assert_sweep_rows_bit_exact("warrior_fulldps 1t vs 4t", &w_1t, &w_4t);
    assert!(w_4t.evals < w_4t.rows.len() as u64, "warrior_fulldps sweep should deduplicate overlays: evals={} rows={}", w_4t.evals, w_4t.rows.len());
    let mut war_checks: Vec<&SweepRow> = Vec::new();
    war_checks.extend(w_4t.rows.iter().filter(|r| !r.alloc).take(3));
    war_checks.extend(w_4t.rows.iter().filter(|r| r.alloc).take(3));
    for name in ["Brute Strength", "Heavy Armour", "Constant Gale", "Bloodletting"] {
        if let Some(r) = w_4t.rows.iter().find(|r| r.name == name) {
            war_checks.push(r);
        }
    }
    for r in war_checks {
        assert_fulldps_row_matches_ground_truth("warrior_fulldps", &w_snap, &w_fd_opts, r);
    }
}

#[test]
fn alldps_fast_sweep_includes_minion_combined_dps() {
    let eng = engine();
    let s = BaseSnapshot::build(
        pack(),
        game(),
        parser(),
        tree_data(),
        catalog(),
        moonlaif_doc(),
        &unit_opts(4, "Pinnacle"),
        FullDpsSelection::None,
    );
    let np = pob2_calc::sweep::node_power(
        pack(),
        game(),
        parser(),
        tree_data(),
        catalog(),
        &s,
        &SweepSpec { stat: Some("AllDPS".into()), max_depth: Some(1), fulldps: false, threads: 1, ..Default::default() },
    )
    .expect("AllDPS depth-1 fast sweep");
    let top = np.rows.iter().max_by(|a, b| a.value.unwrap_or(f64::NEG_INFINITY).total_cmp(&b.value.unwrap_or(f64::NEG_INFINITY))).expect("non-empty rows");
    let np_val = top.value.expect("top delta");
    assert!(np_val > 0.0, "AllDPS fast sweep on minion build must not drop minion CombinedDPS (got {np_val})");

    let wi = whatif(
        &eng,
        &s,
        &[OverlayEdit::AddNodes { ids: vec![top.id], mode: 0 }],
        &WhatifOptions { stats: vec!["AllDPS".into()], fulldps: false, ..Default::default() },
    )
    .expect("whatif top");
    let wi_val = wi.delta["AllDPS"].expect("whatif delta");
    assert_eq!(np_val.to_bits(), wi_val.to_bits(), "node_power(AllDPS)={np_val} vs whatif(AllDPS)={wi_val}");
}
