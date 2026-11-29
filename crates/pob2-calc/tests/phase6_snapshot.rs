//! CAP-09 §6.2 base snapshot on moonlaif (main group 4, Full DPS groups {4} and {4, 8}) over the
//! 3,270 what-if candidates of `fixtures/snapshots/moonlaif.phase6.oracle.json`:
//!
//! 1. the single-node fast tree diff equals the full diff (same mods, same inertness verdict
//!    for every stage — zero false negatives);
//! 2. `BaseSnapshot::evaluate_tree_delta_req` is bit-exact (`f64::to_bits`) against fresh edited
//!    evaluations on every computed output, for the 45 oracle nodes and a 200-node sample;
//! 3. skip rates over all 3,270 candidates, single-node p50 / p95, and wall-clock for the 1,453
//!    unique Patch-0002 cache keys on 1 and 4 threads (bit-identical).

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use common::*;
use pob2_calc::fulldps::{FullDpsOptions, FullDpsResult, FullDpsSelection};
use pob2_calc::snapshot::{evaluate_build_phase2_edited, evaluate_full_dps_edited, BaseSnapshot, DeltaRequest, FastEvalResult, TreeEdit};
use pob2_calc::{BuildOptions, OffenceResult, Output, Phase2Evaluation, Phase2Options, SkillCatalog};

const MAIN: DeltaRequest = DeltaRequest { need_main: true, need_ehp: false, need_fulldps: false };
const FULLDPS: DeltaRequest = DeltaRequest { need_main: false, need_ehp: false, need_fulldps: true };

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

// @spec CAP-12#4
fn case() -> &'static Case {
    static C: OnceLock<Case> = OnceLock::new();
    C.get_or_init(moonlaif)
}

// @spec CAP-09#6.2
fn opts() -> Phase2Options {
    Phase2Options { main_socket_group: Some(4), ..Default::default() }
}

// @spec CAP-09#6.2
fn no_ehp() -> Phase2Options {
    Phase2Options { build: BuildOptions { skip_ehp: true, ..Default::default() }, ..opts() }
}

// @spec CAP-09#6.2
fn fopts(groups: &[u32]) -> FullDpsOptions {
    FullDpsOptions { build: BuildOptions::default(), selection: FullDpsSelection::Groups(groups.to_vec()), threads: 1 }
}

/// Snapshot with Full DPS groups {4} (`wide = false`) or {4, 8} (`wide = true`).
// @spec CAP-09#6.2
fn snap(wide: bool) -> &'static BaseSnapshot {
    static S: [OnceLock<Arc<BaseSnapshot>>; 2] = [OnceLock::new(), OnceLock::new()];
    S[usize::from(wide)].get_or_init(|| {
        let groups: &[u32] = if wide { &[4, 8] } else { &[4] };
        let t = Instant::now();
        let s = BaseSnapshot::build(pack(), game(), parser(), tree_data(), catalog(), &case().doc, &opts(), FullDpsSelection::Groups(groups.to_vec()));
        println!("snapshot build {groups:?}: {:.1} ms (uses_ws2 {})", t.elapsed().as_secs_f64() * 1e3, s.uses_ws2);
        s
    })
}

/// The oracle file's candidate rows: (node hash, Patch-0002 cache key).
// @spec CAP-09#6.2
fn candidates() -> &'static Vec<(u32, String)> {
    static C: OnceLock<Vec<(u32, String)>> = OnceLock::new();
    C.get_or_init(|| {
        let o = json("fixtures/snapshots/moonlaif.phase6.oracle.json");
        let rows = o["units"]["g4_whatif"]["results"]["candidates"]["rows"].as_array().unwrap().clone();
        let v: Vec<(u32, String)> = rows.iter().map(|r| (r["id"].as_u64().unwrap() as u32, format!("{}{}", r["modKey"].as_str().unwrap(), r["key_suffix"].as_str().unwrap()))).collect();
        assert_eq!(v.len(), 3270);
        v
    })
}

// @spec CAP-09#6.2
fn add(h: u32) -> TreeEdit {
    TreeEdit { add: vec![h], ..Default::default() }
}

/// The 40 unallocated (add) + 5 allocated (remove) oracle what-if nodes.
// @spec CAP-09#6.2
fn oracle_edits() -> Vec<TreeEdit> {
    let o = json("fixtures/snapshots/moonlaif.phase6.oracle.json");
    let wi = &o["units"]["g4_whatif"]["results"];
    let id = |r: &serde_json::Value| r["id"].as_str().unwrap().parse::<u32>().unwrap();
    let unalloc: Vec<u32> = wi["whatif_unalloc"].as_array().unwrap().iter().map(id).collect();
    let alloc: Vec<u32> = wi["whatif_alloc"].as_array().unwrap().iter().map(id).collect();
    assert_eq!((unalloc.len(), alloc.len()), (40, 5));
    unalloc.iter().map(|&h| add(h)).chain(alloc.iter().map(|&h| TreeEdit { remove: vec![h], ..Default::default() })).collect()
}

/// 200 candidates at an even deterministic stride over the 3,270.
// @spec CAP-09#6.2
fn sample_edits() -> Vec<TreeEdit> {
    let c = candidates();
    (0..200).map(|i| add(c[i * c.len() / 200].0)).collect()
}

// @spec CAP-09#6.2
fn pct(mut v: Vec<f64>, p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

// @spec CAP-09#6.2
fn out_bits(o: &Output) -> Vec<(String, u64)> {
    o.iter().map(|(k, v)| (k.to_string(), v.to_bits())).collect()
}

// @spec CAP-09#6.2
fn off_fp(o: &OffenceResult) -> String {
    format!("{:?}|{:?}|{:?}|{:?}", out_bits(&o.output), o.main_hand.as_ref().map(out_bits), o.off_hand.as_ref().map(out_bits), o.skill_flags)
}

/// Every computed output of a Phase 2 evaluation, floats as bit patterns.
// @spec CAP-09#6.2
fn eval_fp(e: &Phase2Evaluation) -> String {
    let minion = e.minion.as_ref().map(|m| {
        let derived: Vec<_> = m.derived.iter().map(|d| (d.id.clone(), d.count.to_bits(), out_bits(&d.outputs))).collect();
        format!("{}|{}|{:?}|{:?}|{:?}|{:?}", m.group, m.skill_id, m.main_skill_id, out_bits(&m.output), m.offence.as_ref().map(off_fp), derived)
    });
    format!("player {:?}\noffence {}\nmain {:?}\nreservations {:?}\nminion {:?}", out_bits(&e.player), off_fp(&e.offence), e.main_skill, e.reservations, minion)
}

/// Every computed output of a Full DPS result, floats as bit patterns.
// @spec CAP-09#6.2
fn fd_fp(f: &FullDpsResult) -> String {
    let nums = [f.full_dps, f.full_dot_dps, f.total_dot_dps, f.dot_dps, f.cull_multiplier, f.impale_dps, f.decay_dps].map(f64::to_bits);
    let rows: Vec<_> = f.skills.iter().map(|r| (r.group, r.name.clone(), r.dps.to_bits(), r.count.to_bits(), r.source.clone(), r.skill_part.clone(), r.is_minion, r.is_derived)).collect();
    let best: Vec<_> = f.best_ailments.iter().map(|(k, b)| (k.clone(), b.dps.to_bits(), b.source.clone())).collect();
    format!("{nums:?}|{rows:?}|{best:?}")
}

// @spec CAP-09#6.2
fn delta(s: &BaseSnapshot, e: &TreeEdit, req: DeltaRequest) -> FastEvalResult {
    s.evaluate_tree_delta_req(pack(), game(), parser(), tree_data(), catalog(), e, req)
}

/// Run `f` over `items` on `threads` workers (interleaved), results in item order.
// @spec CAP-09#6.2
fn par_map<T: Sync, R: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let mut slots: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|w| {
            let f = &f;
            scope.spawn(move || items.iter().enumerate().skip(w).step_by(threads).map(|(i, x)| (i, f(x))).collect::<Vec<_>>())
        }).collect();
        for w in workers {
            for (i, r) in w.join().expect("worker panicked") {
                slots[i] = Some(r);
            }
        }
    });
    slots.into_iter().map(|r| r.expect("every item ran")).collect()
}

// @spec CAP-09#6.2
fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
}

// @spec CAP-09#6.2, CAP-04#6.2
#[test]
fn fast_diff_matches_full_diff_all_3270() {
    let (s4, s48) = (snap(false), snap(true));
    let p = parser();
    let mut ws_list = vec![1u8];
    if s4.uses_ws2 || s48.uses_ws2 {
        ws_list.push(2);
    }
    let (mut checks, mut mods_identical, mut nonempty) = (0usize, 0usize, 0usize);
    let t = Instant::now();
    for &(h, _) in candidates() {
        let e = add(h);
        let fast: Vec<_> = ws_list.iter().map(|&ws| s4.tree_diff(p, ws, &e)).collect();
        let full: Vec<_> = ws_list.iter().map(|&ws| s4.tree_diff_full(p, ws, &e)).collect();
        for (f, g) in fast.iter().zip(&full) {
            assert_eq!(f.structural, g.structural, "structural of {h}");
            assert_eq!(f.nodes, g.nodes, "nodes of {h}");
            mods_identical += usize::from(format!("{:?}", f.mods) == format!("{:?}", g.mods));
            nonempty += usize::from(!g.mods.is_empty());
        }
        for s in [s4, s48] {
            let verdicts = |d: &[pob2_calc::snapshot::TreeDiff]| {
                let mut v = vec![BaseSnapshot::stage_inert(d, &s.main_read), BaseSnapshot::stage_inert(d, &s.main_no_ehp_read), BaseSnapshot::stage_inert(d, &s.main_pass1.read), s.fulldps_inert(d)];
                if let Some(f) = &s.fulldps {
                    v.push(BaseSnapshot::stage_inert(d, &f.skills_read));
                    v.extend(f.passes.iter().flat_map(|ps| [BaseSnapshot::stage_inert(d, &ps.read), BaseSnapshot::stage_inert(d, &ps.pass1.read)]));
                }
                v
            };
            assert_eq!(verdicts(&fast), verdicts(&full), "inertness verdicts of node {h}");
            checks += 1;
        }
    }
    let n = candidates().len() * ws_list.len();
    println!("fast diff == full diff: {checks}/{} inertness checks agree (0 false negatives); mods identical {mods_identical}/{n} diffs ({nonempty} non-empty) [{:.0} ms]", 2 * candidates().len(), t.elapsed().as_secs_f64() * 1e3);
    assert_eq!(checks, 2 * 3270);
    assert_eq!(mods_identical, n);
}

/// The single-node `TreeInput` patch equals a full rebuild (`tree_input(&edit.apply(…))`) exactly
/// — `==` and float bits via `Debug` — for every candidate add and every allocated-node remove.
// @spec CAP-09#6.2, CAP-08#6.1
#[test]
fn fast_tree_input_patch_matches_rebuild() {
    let s = snap(false);
    let p = parser();
    let mut ws_list = vec![1u8];
    if s.uses_ws2 {
        ws_list.push(2);
    }
    let removes: Vec<u32> = s.sets[0].tree_input.nodes.iter().map(|n| n.id).collect();
    let edits: Vec<TreeEdit> = candidates().iter().map(|&(h, _)| add(h)).chain(removes.iter().map(|&h| TreeEdit { remove: vec![h], ..Default::default() })).collect();
    let (mut patched, mut checked) = (0usize, 0usize);
    let t = Instant::now();
    for e in &edits {
        for &ws in &ws_list {
            let set = &s.sets[usize::from(ws - 1)];
            let Some(fast) = s.fast_tree_input(ws, e) else { continue };
            let full = pob2_calc::phase1::tree_input(&e.apply(p, &set.effective), Arc::clone(&set.tree_input.passive_catalog));
            let same = fast.nodes == full.nodes && fast.jewel_mods == full.jewel_mods && fast.socketed_jewel_effect == full.socketed_jewel_effect && fast.tree_version == full.tree_version && Arc::ptr_eq(&fast.passive_catalog, &full.passive_catalog);
            assert!(same, "patched tree input of {e:?} (ws {ws}) differs");
            assert_eq!(format!("{:?}", (&fast.nodes, &fast.jewel_mods, &fast.socketed_jewel_effect)), format!("{:?}", (&full.nodes, &full.jewel_mods, &full.socketed_jewel_effect)), "patched tree input bits of {e:?} (ws {ws})");
            patched += 1;
        }
        checked += 1;
    }
    println!("fast TreeInput patch == tree_input(edit.apply): {patched} patched / {} edits x {} weapon set(s) ({} adds + {} removes) [{:.0} ms]", checked, ws_list.len(), candidates().len(), removes.len(), t.elapsed().as_secs_f64() * 1e3);
    assert!(patched >= candidates().len() / 2, "fast patch rarely applies: {patched}");
}

// @spec CAP-09#6.2, CAP-08#5, CAP-08#6.6
#[test]
fn bit_exact_45_oracle_and_200_sample() {
    let (s4, s48) = (snap(false), snap(true));
    let doc = &case().doc;
    let edits: Vec<TreeEdit> = oracle_edits().into_iter().chain(sample_edits()).collect();
    assert_eq!(edits.len(), 245);
    let (o_ehp, o_no) = (opts(), no_ehp());
    let (f4, f48) = (fopts(&[4]), fopts(&[4, 8]));
    let t = Instant::now();
    let results = par_map(&edits, threads(), |e| {
        let mut checks = 0usize;
        for need_ehp in [false, true] {
            let fast = delta(s4, e, DeltaRequest { need_main: true, need_ehp, need_fulldps: true });
            let fresh = evaluate_build_phase2_edited(pack(), game(), parser(), tree_data(), catalog(), doc, if need_ehp { &o_ehp } else { &o_no }, e);
            assert_eq!(eval_fp(fast.eval.as_deref().unwrap()), eval_fp(&fresh), "main eval of {e:?} (ehp {need_ehp})");
            checks += 1;
            if need_ehp {
                let fresh = evaluate_full_dps_edited(pack(), game(), parser(), tree_data(), catalog(), doc, &f4, e);
                assert_eq!(fd_fp(fast.fulldps.as_deref().unwrap()), fd_fp(&fresh), "Full DPS {{4}} of {e:?}");
                checks += 1;
            }
        }
        let fast = delta(s48, e, FULLDPS);
        assert!(fast.eval.is_none() && fast.main_reused);
        let fresh = evaluate_full_dps_edited(pack(), game(), parser(), tree_data(), catalog(), doc, &f48, e);
        assert_eq!(fd_fp(fast.fulldps.as_deref().unwrap()), fd_fp(&fresh), "Full DPS {{4, 8}} of {e:?}");
        checks + 1
    });
    let total: usize = results.iter().sum();
    println!("bit-exact: {total}/{} comparisons over {} edits (45 oracle + 200 sample): main no-EHP + main EHP + Full DPS {{4}} + Full DPS {{4,8}} [{:.1} s]", 4 * edits.len(), edits.len(), t.elapsed().as_secs_f64());
    assert_eq!(total, 4 * 245);
}

// @spec CAP-09#6.2, CAP-08#6.8
#[test]
fn skip_rates_and_n150_timings() {
    let (s4, s48) = (snap(false), snap(true));
    let p = parser();
    let cands = candidates();
    let n = cands.len();
    let (mut ehp, mut no, mut fd4, mut fd48, mut live, mut live_p1, mut live_passes, mut live_passes_p1) = (0, 0, 0, 0, 0, 0, 0, 0);
    for &(h, _) in cands {
        let e = add(h);
        let d = s4.diffs(p, &e);
        ehp += usize::from(BaseSnapshot::stage_inert(&d, &s4.main_read));
        let main_inert = BaseSnapshot::stage_inert(&d, &s4.main_no_ehp_read);
        no += usize::from(main_inert);
        if !main_inert {
            live += 1;
            live_p1 += usize::from(BaseSnapshot::stage_inert(&d, &s4.main_pass1.read));
        }
        fd4 += usize::from(s4.fulldps_inert(&d));
        let d48 = s48.diffs(p, &e);
        fd48 += usize::from(s48.fulldps_inert(&d48));
        for ps in &s48.fulldps.as_ref().unwrap().passes {
            if !BaseSnapshot::stage_inert(&d48, &ps.read) {
                live_passes += 1;
                live_passes_p1 += usize::from(BaseSnapshot::stage_inert(&d48, &ps.pass1.read));
            }
        }
    }
    let r = |k: usize, of: usize| format!("{k}/{of} ({:.1}%)", 100.0 * k as f64 / of.max(1) as f64);
    println!("skip rates over {n} candidates: main_ehp {}, main_no_ehp {}, fulldps {{4}} {}, fulldps {{4,8}} {}", r(ehp, n), r(no, n), r(fd4, n), r(fd48, n));
    println!("pass1 skip among live nodes: main {} ; Full DPS {{4,8}} live passes {}", r(live_p1, live), r(live_passes_p1, live_passes));

    // Single-node latency over the 200-node sample (warm).
    let sample = sample_edits();
    for (label, req) in [("need_main=true need_ehp=false", MAIN), ("need_main=false need_fulldps=true", FULLDPS)] {
        for e in sample.iter().take(10) {
            std::hint::black_box(delta(s4, e, req));
        }
        let mut ms = Vec::with_capacity(sample.len());
        let mut reused = 0;
        for e in &sample {
            let t = Instant::now();
            let r = delta(s4, e, req);
            ms.push(t.elapsed().as_secs_f64() * 1e3);
            reused += r.pass1_reused;
            std::hint::black_box(r);
        }
        println!("evaluate_tree_delta_req {label}: p50 {:.3} ms, p95 {:.3} ms over {} nodes (pass1 reused {reused})", pct(ms.clone(), 0.5), pct(ms, 0.95), sample.len());
    }

    // One representative per unique Patch-0002 cache key, AllDPS (Full DPS group 4).
    let mut seen = BTreeSet::new();
    let keys: Vec<TreeEdit> = cands.iter().filter(|(_, k)| seen.insert(k.clone())).map(|&(h, _)| add(h)).collect();
    assert_eq!(keys.len(), 1453);
    let run = |th: usize| {
        let t = Instant::now();
        let fps = par_map(&keys, th, |e| fd_fp(delta(s4, e, FULLDPS).fulldps.as_deref().unwrap()));
        (fps, t.elapsed().as_secs_f64())
    };
    let (one, t1) = run(1);
    let (four, t4) = run(4);
    println!("1453 unique cache keys (AllDPS g4, need_main=false need_fulldps=true): 1 thread {:.3} s ({:.3} ms/key), 4 threads {:.3} s ({:.3} ms/key), speedup {:.2}x", t1, t1 * 1e3 / 1453.0, t4, t4 * 1e3 / 1453.0, t1 / t4);
    assert_eq!(one, four, "1-thread and 4-thread results differ");
}
