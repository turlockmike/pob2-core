//! CAP-04 §10.6 performance on the reference host: a full path / dependency rebuild of the
//! moonlaif allocation (128 nodes + starts) under 200 µs and a single warm `path_to` under 10 µs.
//! Meaningful in `--release` (debug builds only report) with `POB2_PERF=1`.

mod common;

use std::time::Instant;

use common::*;
use pob2_tree::{EffectiveTree, PathIndex};

/// `true` when latency budgets are enforced: `POB2_PERF=1`. Wall-clock limits depend on what else the
/// machine is doing, so by default the timing tests only measure and print.
fn enforce_budgets() -> bool {
    std::env::var_os("POB2_PERF").is_some_and(|v| v == "1")
}

/// Median of nanosecond samples.
fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
fn moonlaif_full_rebuild_under_200us_and_path_to_under_10us() {
    let t = EffectiveTree::from_doc(ctx(), pack(), parser(), &doc("fixtures/moonlaif.char.json"));
    let g = &ctx().graph;
    let release = !cfg!(debug_assertions);
    // Warm up, then time individual rebuilds.
    for _ in 0..50 {
        std::hint::black_box(PathIndex::build(g, &t.state));
    }
    let mut samples = Vec::with_capacity(2000);
    for _ in 0..2000 {
        let s = Instant::now();
        let idx = PathIndex::build(g, std::hint::black_box(&t.state));
        samples.push(s.elapsed().as_nanos());
        std::hint::black_box(idx);
    }
    let min = *samples.iter().min().unwrap();
    let med = median(samples);
    let rebuilt = PathIndex::build(g, &t.state);
    assert_eq!(rebuilt.dist, t.paths.dist, "rebuild is deterministic");

    // path_to over every sweep candidate (per-mode BFS table filled by the first call).
    let cands = t.sweep_candidates();
    let cold = Instant::now();
    let first = t.paths.clone().allocation_path(g, cands[0], 1);
    let cold_ns = cold.elapsed().as_nanos();
    assert!(first.is_some());
    let _ = t.path_to(cands[0], 0);
    let s = Instant::now();
    let mut cost = 0u64;
    for &c in &cands {
        let p = t.path_to(c, 0).expect("candidate is reachable");
        // AllocNode: a node held by From Nothing is allocated alone; otherwise cost = pathDist.
        let want = if t.paths.leap.contains_key(&c) { 1 } else { t.path_dist(c).unwrap() };
        assert_eq!(p.cost as u16, want, "path cost of {}", g.hash(c));
        assert_eq!(p.nodes[0], c, "path starts at the target");
        cost += p.cost as u64;
    }
    let per_path = s.elapsed().as_nanos() / cands.len() as u128;
    println!(
        "CAP-04 perf ({}): full path/dependency rebuild median {:.1} us (min {:.1} us, 2000 runs); path_to warm {:.2} us avg over {} candidates (cold GetAllocationPath BFS {:.1} us); total cost {cost}",
        if release { "release" } else { "debug" },
        med as f64 / 1000.0,
        min as f64 / 1000.0,
        per_path as f64 / 1000.0,
        cands.len(),
        cold_ns as f64 / 1000.0,
    );
    if release && enforce_budgets() {
        assert!(med < 200_000, "rebuild median {med} ns >= 200 us");
        assert!(per_path < 10_000, "path_to {per_path} ns >= 10 us");
    }
}
