//! Phase 3 wire contract: every Phase 3 summary key (reservation, regeneration recovery,
//! charges, curse / mark limits) is a typed member of `PlayerSummary` in `sdk/ts/src/index.d.ts`.

mod common;

use common::*;
use pob2_sdk::*;

#[test]
fn phase3_keys_match_the_ts_player_summary() {
    let dts = read("sdk/ts/src/index.d.ts");
    let from = dts.find("export interface PlayerSummary {").unwrap();
    let body = &dts[from..from + dts[from..].find("\n}").unwrap()];
    for k in SUMMARY_PHASE3_KEYS {
        assert!(body.contains(&format!(" {k}?: number | null")), "PlayerSummary lacks {k}");
    }
}
