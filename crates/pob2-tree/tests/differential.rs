//! CAP-04 §10.6 fast rebuild vs the line-for-line PoB port (`PathIndex::build_reference`):
//! connectivity, pruning, every dependency set (node itself included) and `pathDist` must be
//! bit-identical on moonlaif, every adversarial build and thousands of perturbed allocations
//! (dropped nodes ⇒ orphans and pruning, weapon-set modes, alternate starts).

mod common;

use common::*;
use pob2_tree::{EffectiveTree, PathIndex, PathState, TreeGraph};

/// xorshift64* (deterministic, no extra dependency).
// @spec CAP-04#10.6
struct Rng(u64);

impl Rng {
    // @spec CAP-04#10.6
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    // @spec CAP-04#10.6
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Assert both rebuilds agree on every observable.
// @spec CAP-04#6.1, CAP-04#6.7, CAP-04#10.6
fn assert_same(g: &TreeGraph, st: &PathState, what: &str) {
    let fast = PathIndex::build(g, st);
    let slow = PathIndex::build_reference(g, st);
    assert_eq!(fast.alloc, slow.alloc, "{what}: alloc");
    assert_eq!(fast.mode, slow.mode, "{what}: mode");
    assert_eq!(fast.connected, slow.connected, "{what}: connected");
    assert_eq!(fast.leap, slow.leap, "{what}: leap");
    assert_eq!(fast.pruned, slow.pruned, "{what}: pruned");
    assert_eq!(fast.dist, slow.dist, "{what}: pathDist");
    for i in 0..g.len() as u32 {
        assert_eq!(fast.depends(i), slow.depends(i), "{what}: depends of {}", g.hash(i));
    }
}

/// Fixture builds: moonlaif and every adversarial XML.
// @spec CAP-04#10.1, CAP-04#10.4
fn bases() -> Vec<(String, EffectiveTree)> {
    let mut out = vec![("moonlaif".to_string(), EffectiveTree::from_doc(ctx(), pack(), parser(), &doc("fixtures/moonlaif.char.json")))];
    let mut names: Vec<String> = std::fs::read_dir(repo().join("fixtures/adversarial"))
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".xml"))
        .collect();
    names.sort();
    for n in names {
        let t = EffectiveTree::from_doc(ctx(), pack(), parser(), &doc(&format!("fixtures/adversarial/{n}")));
        out.push((n, t));
    }
    out
}

// @spec CAP-04#6.1, CAP-04#6.7, CAP-04#10.6
#[test]
fn fast_rebuild_matches_reference_on_fixture_builds() {
    let g = &ctx().graph;
    let bases = bases();
    assert!(bases.len() >= 13, "moonlaif + 12 adversarial builds");
    for (name, t) in &bases {
        assert_same(g, &t.state, name);
    }
}

// @spec CAP-04#6.1, CAP-04#6.2, CAP-04#6.4, CAP-04#6.7, CAP-04#10.6
#[test]
fn fast_rebuild_matches_reference_on_perturbed_allocations() {
    let g = &ctx().graph;
    let starts: Vec<u32> = g.classes.iter().filter_map(|c| c.start).collect();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut cases = 0;
    for (name, t) in bases() {
        let allocated: Vec<u32> = (0..g.len() as u32).filter(|&i| t.state.alloc[i as usize]).collect();
        for case in 0..150 {
            let mut st = t.state.clone();
            // Drop 0–6 random allocated nodes (orphans, pruning, articulation changes).
            for _ in 0..rng.below(7) {
                let i = allocated[rng.below(allocated.len() as u64) as usize] as usize;
                st.alloc[i] = false;
                st.mode[i] = 0;
            }
            // Move a random share of the allocation onto weapon set I or II.
            if case % 3 != 0 {
                let share = rng.below(40) + 1;
                for &i in &allocated {
                    if st.alloc[i as usize] && rng.below(100) < share {
                        st.mode[i as usize] = 1 + rng.below(2) as u8;
                    }
                }
            }
            // Occasionally grant an alternate class start.
            if case % 7 == 0 {
                st.alt_start.push(starts[rng.below(starts.len() as u64) as usize]);
            }
            assert_same(g, &st, &format!("{name} case {case}"));
            cases += 1;
        }
    }
    assert!(cases >= 13 * 150);
}
