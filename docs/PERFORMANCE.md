# Performance Report

Release-mode benchmarks for `pob2-core` (`pob2-calc` & `pob2-cli`), verified bit-exact (0-ULP IEEE-754 `f64::to_bits`) across single-threaded, multi-threaded, and WASM execution.

- **Date:** `2026-12-09`
- **Commit:** `1b5f8ea` + `AllDps` fast-sweep fix (`crates/pob2-calc/src/sweep/node_power.rs`)
- **Hardware:** AMD Ryzen 7 9800X3D (8 cores / 16 logical threads), Windows 11 (`x86_64-pc-windows-msvc`)
- **Toolchain:** `rustc 1.97.0` (`--release`)
- **Data Pack:** 0.5 pack, no longer supported (old passive tree, `3,270` full-tree node candidates)

> **Measured before the move to 1.0**, on the old 0.5 data pack, and not repeated since. The 1.0 pack has a larger tree and more affixes, so current times differ. Run `cargo profile-calc` for current ones.

---

## 1. Headline Sweep & Interactive Latencies (`moonlaif`)

`moonlaif` is a level 97 Witch (Lich) endgame minion build with 10 socket groups (`12` FullDPS passes, 6 minion setups, 128 allocated passive nodes).

| Workload | 1 Thread | 16 Threads | Notes |
|---|---:|---:|---|
| `BaseSnapshot::build` (`FullDPS::All`, 12 passes) | 41.46 ms | — | Builds read-only snapshot + `ReadTrace` sets |
| Warm empty `whatif` (`FullDPS` + 5-dim Scorecard) | 4.5 µs median | — | Zero-change fast path (mean `5.0 µs`) |
| Single-node `whatif` (inert node `270`, `FullDPS`) | 126.4 µs median | — | Skipped via `ReadTrace` disjointness (mean `135.1 µs`) |
| Single-node `whatif` (active node `52`, `FullDPS` only) | 13.06 ms median | — | Mean `13.36 ms` |
| Single-node `whatif` (active node `52`, `FullDPS` + EHP) | 15.52 ms median | — | Mean `15.80 ms` |
| Depth-5 `node_power` (`FullDPS`, 833 candidates) | 263.38 ms | **31.18 ms** | `397` unique cache-key evals |
| **Full-tree `node_power` (`offence/defence`, 3,270 candidates)** | **116.68 ms** | **15.46 ms** | `1,453` unique cache-key evals |
| **Full-tree `node_power` (`FullDPS`, 3,270 candidates)** | **796.28 ms** | **98.96 ms** | `1,453` unique cache-key evals (`44.3%` pass reuse) |
| **50-ring `upgrade_sweep` (`TotalEHP`)** | **128.67 ms** | **15.02 ms** | `50` real ring candidates from pack |
| **50-ring `upgrade_sweep` (`FullDPS`, no scorecard)** | **920.59 ms** | **75.12 ms** | `50` real ring candidates from pack |
| **50-ring `upgrade_sweep` (`FullDPS` + 5-dim Scorecard)** | **964.06 ms** | **89.92 ms** | `50` real ring candidates from pack |
| CLI `--selftest` (`13/13` checks + stdio + HTTP/WS) | — | **558.3 ms** | Cold stdio server `boot_s`: **16.1 ms** |

---

## 2. Single-Build Evaluation Breakdown

Measured over 200 warm iterations (10 warmup) via `pob2-calc/examples/phase12_profile.rs`:

| Build Fixture | `Phase2` (skip EHP) Median | `Phase2` (full w/ EHP) Median | `evaluate_full_dps` (1t) Median | `evaluate_full_dps` (all cores) Median | Active Groups / Minion Setups |
|---|---:|---:|---:|---:|---|
| `moonlaif` (`fixtures/moonlaif.char.json`) | 3.28 ms | 3.31 ms | 17.02 ms | 6.01 ms | 10 groups (`12` FullDPS passes), 6 minion setups |
| `adv05_dual_ws` (`adv05_dual_weapon_sets.xml`) | 1.73 ms | 1.83 ms | 3.43 ms | 2.82 ms | 2 groups (`2` passes), 1 minion setup |
| `adv08_runes` (`adv08_runes_soulcores_idols.xml`) | 1.39 ms | 1.71 ms | 2.14 ms | 2.24 ms | 2 groups (`2` passes), 1 minion setup |
| `arch02_spell_crit` (`02_sorceress_spell_crit.xml`) | 1.01 ms | 1.12 ms | 1.43 ms | 1.49 ms | 2 groups (`2` passes), 0 minion setups |

### Per-Stage Breakdown on `moonlaif` (`evaluate_build_phase2` = 3.35 ms mean)

| Stage | Mean (µs) | Median (µs) | p95 (µs) | Share of `Phase2` |
|---|---:|---:|---:|---:|
| `ConfigContext::resolve` | 109.5 | 101.2 | 175.9 | 3.3% |
| `EffectiveTree + tree_input` | 278.1 | 268.9 | 318.6 | 8.3% |
| `equipment_state_parsed` (cached items) | 61.4 | 57.7 | 80.4 | 1.8% |
| `init_env + perform()` (incl. 6 minion setups) | 327.5 | 311.7 | 431.8 | 9.8% |
| `perform()` without minions | 72.6 | 62.2 | 120.6 | 2.2% |
| `resolve_skills_scoped` (needed only) | 194.3 | 179.6 | 297.4 | 5.8% |
| `offence` (main skill) | 34.6 | 33.7 | 40.4 | 1.0% |
| `ehp` (`build_defence_estimations`) | 37.5 | 35.1 | 53.3 | 1.1% |
| `minions: skills + minion_offence` | 290.6 | 268.7 | 401.7 | 8.7% |

---

## 3. Why It's Fast (While Remaining 0-ULP Bit-Exact)

Every optimization preserves exact IEEE-754 `f64` bit identity (`f64::to_bits`) across 1 thread, 16 threads, and `wasm32`:

- **Interned `StatId` + presence-bitset `ModDB` (`pob2-mods/src/db/`):** Static stat names resolve to `StatId(u32)` via compile-time lookup tables (`stat_keys.rs`), avoiding heap string allocations and `format!()` calls in hot loops. Each `ModDB` carries an inline `PresenceBloom` bitset to reject missing stats in a couple of cycles, while copy-on-write (`CowFlatMap`) avoids cloning unchanged buckets.
- **`ReadTrace` incremental skip & pass reuse (`pob2-calc/src/snapshot/`):** `BaseSnapshot::build` records which stats, conditions, and skills each FullDPS pass actually reads. Tree and overlay sweeps skip passes whose `ReadTrace` is disjoint from the candidate diff (for example, `476 / 1,453` cache keys on `moonlaif` are completely inert and resolve in ~150 µs/key, and `44.3%` of passes are reused across active keys).
- **Factored sweep pipelines (`pob2-calc/src/phase2/`, `sweep/node_power.rs`):** `node_power` deduplicates passive nodes by mod-key signature (`3,270` nodes → `1,453` unique evaluations), shares Pass-1 / Pass-2 environments across skills that share `(weapon_set, MainSkillFacts)`, splits `OffenceOnly` / `DefenceOnly` sweep channels, and runs independent workers lock-free over immutable `Arc<BaseSnapshot>`.

---

## 4. Reproducing These Benchmarks

```bash
# Uninstrumented release timings (single-build stages, FullDPS, full-tree & 50-ring sweeps)
cargo run --release --offline --locked -p pob2-calc --example phase12_profile

# Optional: include exact ModDB query, miss-rate, and allocation counters
cargo run --release --offline --locked -p pob2-calc --example phase12_profile --features profile-counters

# End-to-end CLI & transport self-test (13 checks)
cargo build --release --offline --locked -p pob2-cli --bin pob2
./target/release/pob2 --selftest
```
