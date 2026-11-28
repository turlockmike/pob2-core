//! Phase 0 latency probe (CAP-01 / CAP-02 §11.7): pack open and moonlaif GGG JSON import.
//! Run from the repo root: `cargo run --release -p pob2-model --example latency`.
//! Exits 1 when a budget is exceeded: pack open < 100 ms, moonlaif import < 50 ms.

use pob2_model::{import, ImportOptions};
use std::time::Instant;

const PACK_BUDGET_MS: f64 = 100.0;
const IMPORT_BUDGET_MS: f64 = 50.0;

// @spec CAP-01#12.6, CAP-02#11.7
fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

// @spec CAP-01#12.6, CAP-02#11.7
fn main() {
    let pack_path = std::env::args().nth(1).unwrap_or_else(|| "packs/poe2-0_5.pack".into());
    let json_path = std::env::args().nth(2).unwrap_or_else(|| "fixtures/moonlaif.char.json".into());

    let t = Instant::now();
    let pack = pob2_data::Pack::open(&pack_path).unwrap_or_else(|e| panic!("open {pack_path}: {e}"));
    let open_ms = ms(t);

    let text = std::fs::read_to_string(&json_path).unwrap_or_else(|e| panic!("read {json_path}: {e}"));
    let opts = ImportOptions::default();
    let t = Instant::now();
    let doc = import(&text, Some(&pack), &opts).expect("moonlaif imports");
    let first_ms = ms(t);
    assert_eq!(doc.passives.nodes.len(), 128);

    let mut runs: Vec<f64> = (0..25)
        .map(|_| {
            let t = Instant::now();
            let d = import(&text, Some(&pack), &opts).expect("moonlaif imports");
            std::hint::black_box(d);
            ms(t)
        })
        .collect();
    runs.sort_by(f64::total_cmp);
    let median = runs[runs.len() / 2];
    let max = runs[runs.len() - 1];

    println!("pack_open_ms {open_ms:.2} (budget {PACK_BUDGET_MS}) bytes {}", pack.byte_len());
    println!("moonlaif_import_first_ms {first_ms:.2} median_ms {median:.2} max_ms {max:.2} (budget {IMPORT_BUDGET_MS})");
    let ok = open_ms < PACK_BUDGET_MS && first_ms < IMPORT_BUDGET_MS && max < IMPORT_BUDGET_MS;
    println!("{}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        std::process::exit(1);
    }
}
