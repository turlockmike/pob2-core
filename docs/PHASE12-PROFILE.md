# Phase 12 Step 0 — Empirical Hot-Path Profiling & Bottleneck Report

**Commit baseline:** `83df464` (`rust-rewrite`)  
**Hardware:** Windows Tower — AMD Ryzen 7 9800X3D (8 cores / 16 logical threads)  
**Toolchain:** `rustc 1.97.0 (2d8144b78 2026-07-07)`, `--release` profile  
**Pack:** `packs/poe2-0_5.pack` (`0_5` tree, 3,270 full-tree node candidates on `moonlaif`)  
**Engine behavior changes in Step 0:** **None** (all counters live behind opt-in `--features profile-counters` and compile out completely on default builds).

### Reproducing These Numbers

```powershell
# 1. Uninstrumented wall-clock timings (200 warm iterations per stage, 10 warmup)
cargo run --release -p pob2-calc --example phase12_profile

# 2. Exact ModDB query / bucket-hit / allocation / clone counters
cargo run --release -p pob2-calc --example phase12_profile --features profile-counters
```

Harness: [`crates/pob2-calc/examples/phase12_profile.rs`](../crates/pob2-calc/examples/phase12_profile.rs)  
Opt-in counters: [`crates/pob2-mods/src/db/profile.rs`](../crates/pob2-mods/src/db/profile.rs)

---

## 1. Executive Summary & Headline Findings

Profiling `moonlaif` (`FullDpsSelection::All`, `FullDPS = 350,997.7`, 12 FullDPS passes, 6 minion groups, 10 socket groups) alongside `adv05_dual_ws`, `adv08_runes`, and `arch02_spell_crit` surfaced **five dominant bottlenecks**, two of which were completely hidden prior to empirical measurement:

| Metric (`moonlaif`, `--release`) | 1-Thread | 16-Thread | Dominant Bottleneck |
|---|---:|---:|---|
| `evaluate_build_phase2` (full / skip_ehp) | **5.61 ms** / **5.49 ms** | — | Pass 1 (`minion_skill_buffs` + `resolve_skills`) + Pass 2 + heap alloc/drop |
| `evaluate_full_dps` (`All`, 12 passes) | **58.36 ms** | **12.19 ms** | `run_pass1` + `Config/Tree/Equip` repeated **12×** for identical `ws=1` |
| `BaseSnapshot::build` (`FullDPS::All`) | **62.23 ms** | — | 12 sequential passes (each runs `run_pass1` + `run_pass2`) |
| Single-node `whatif` (`FullDPS`, inert / active) | **136 µs** / **43.39 ms** | — | Active node re-runs Pass 1 + Pass 2 across all affected passes (12×) |
| Depth-5 `node_power` (`FullDPS`, 833 cands / 397 keys) | **8,460 ms** | **868 ms** | 12-pass redundant `run_pass1` + `ModDB` BTreeMap misses |
| **Full 3,270-node `node_power` (`FullDPS`, 1,453 keys)** | **30,104 ms** | **2,979 ms** | **10,377 pass evals**, **6,768 redundant `run_pass1`**, **107.35M BTreeMap lookups (87.8% miss)** |
| Full 3,270-node `node_power` (`offence/defence`) | **3,075 ms** | **322 ms** | Single-pass main eval + `ehp` + `ModDB` lookups |
| **50-ring `upgrade_sweep` (`FullDPS`)** | **2,199 ms** | **249 ms** | **ZERO `ReadTrace` pass reuse** + **12× redundant `run_pass1`** per ring |
| 50-ring `upgrade_sweep` (`FullDPS + scorecard`) | **2,430 ms** | **282 ms** | Same as above + main eval w/ EHP (`4.65 ms/ring`) |
| 50-ring `upgrade_sweep` (`TotalEHP`) | **232 ms** | **29.6 ms** | `evaluate_build_phase2` (no `ReadTrace` reuse on item swaps) |

### Five Headline Empirical Discoveries

1. **`run_pass1` is 99% group-independent, yet executes ONCE PER FULLDPS PASS (12× on `moonlaif`):**  
   In [`crates/pob2-calc/src/phase2.rs`](../crates/pob2-calc/src/phase2.rs) (`run_pass1`), `evaluate_env`, `resolve_skills(All)`, `minion_setups`, `minion_skill_buffs` (which builds skills for all 6 minion groups!), `collect_effects`, `exposure_facts`, `reservation_entries`, `skill_exposure_sources`, and `skill_type_counts` depend **only on `(weapon_set, tree_input, equipment, config)`** — *not* on `(main_socket_group, main_active_skill)`. Only two tiny derived fields (`popts.main_skill: Option<MainSkillFacts>` and `main_minion: Option<usize>`) vary per pass.  
   - In a full 3,270-node `FullDPS` sweep on `moonlaif`, `run_pass1` ran **6,768 times** across 999 active keys (~15 s of the 30.1 s total) when at most **≤999 executions** (1 per weapon set per active key) are mathematically needed.
   - In a 50-ring `upgrade_sweep`, `OverlayEval::fulldps` ran `evaluate_env + resolve_skills(All)` **650 times** (`50 × (1 skill-list + 12 passes)`) instead of **50**.
2. **`ModDB` suffers 107.35 MILLION `BTreeMap<String, _>` bucket lookups per full-tree sweep — with an 87.8% MISS RATE:**  
   - `player` ModDB has only **162–211** populated buckets; `enemy` has **97–107**; `main_skill` has **6–19**.
   - Across a full-tree `FullDPS` sweep: **107,350,429** bucket lookups → **94,264,651 misses (87.8%)**, **19,842,996 `add_mod`** calls, **565,051 `ModDB::new()`** allocations, and **57,150 `ModDB::clone()`** calls.
   - In `offence()`, the bucket miss rate is **96.3% – 98.1%** (`1,891 / 1,964` misses on `moonlaif`, `1,876 / 1,912` on `adv05`/`adv08`).
   - Every miss walks a pointer-chasing `BTreeMap<String, Arc<Vec<Mod>>>` with string comparisons (often after a `format!()` heap allocation on the caller side).
3. **Item / Overlay sweeps (`OverlayEval`) have ZERO `ReadTrace` pass reuse:**  
   Tree sweeps (`BaseSnapshot::evaluate_tree_delta_req`) already skip **40.5%** of passes (and **31.2%** of keys completely) via `ReadTrace`. Item sweeps (`OverlayEval::fulldps`) have no equivalent diffing against `BaseSnapshot`'s per-pass `ReadTrace`, forcing all 12 passes to re-run for every ring even when a ring only modifies defensive/unrelated stats.
4. **Shared Pass-2 player `perform()` + `perform()` minion cost:**  
   On `moonlaif`, `perform()` takes **205 µs** without minions vs **480 µs** with minions (**+275 µs**, +134%), and runs **12 times** per FullDPS eval (including 5 zero-DPS utility/curse/healer passes: `Elemental Weakness`, `Dark Consequences`, `Skeletal Cleric`, `Pain Offering`, `Blasphemy`, `Temporal Chains` — 6 of 12 passes produce zero DPS actors because Gargantuan Wasp produces 2 rows: hit + Infernal Legion). Passes sharing `(weapon_set, MainSkillFacts)` execute identical player `perform()` up to `main_minion` setup.
5. **Allocator / `Drop` overhead is ~25–30% of end-to-end single-eval wall time:**  
   Comparing isolated stage timings (where `drop()` falls outside the timed window) against `evaluate_build_phase2` reveals a ~600 µs (`arch02`, 42 `ModDB`s) to ~1,750 µs (`moonlaif`, 253 `ModDB`s + `minion_skill_buffs`) gap. Freeing hundreds of `BTreeMap<String, Arc<Vec<Mod>>>` + `Mod`/`Tag` heap allocations per evaluation is a first-order cost on the Windows heap allocator (and WASM linear memory).

---

## 2. Single-Evaluation Stage Breakdown (`--release`, Uninstrumented)

All stage measurements are **200 warm iterations** after **10 warmup iterations** (50 iterations for `evaluate_full_dps`, 30 for per-pass breakdowns). Percentages are relative to `evaluate_build_phase2 (full)`.

### 2.1 `moonlaif` (`fixtures/moonlaif.char.json` | `ws=1`, 10 groups, 6 minion setups, `has_paired_env=false`)

Outputs: `MinionCombinedDPS = 58,965.5`, `FullDPS = 350,997.7` (7 skill rows from 12 passes), `TotalEHP = 30,655.8`.  
ModDB sizes: `player = (211 buckets, 521 mods)`, `enemy = (107 buckets, 124 mods)`, `main_skill = (17 buckets, 34 mods)`.

| Stage | Mean (µs) | Median (µs) | p95 (µs) | % of Phase2(full) |
|---|---:|---:|---:|---:|
| `ConfigContext::resolve` | 111.2 | 102.3 | 181.6 | 2.0% |
| `TreeItems::from_doc` | 22.7 | 21.8 | 25.8 | 0.4% |
| `EffectiveTree + tree_input` | 290.1 | 277.8 | 351.2 | 5.2% |
| `equipment_state` (fresh item parse) | 97.8 | 95.9 | 104.8 | 1.7% |
| `equipment_state_parsed` (cached items) | 47.3 | 46.1 | 50.8 | 0.8% |
| `init_env` | 128.8 | 125.8 | 141.8 | 2.3% |
| `perform()` total (with minions) | 480.2 | 464.2 | 564.4 | 8.6% |
| `  perform()` without minions | 205.3 | 195.5 | 252.5 | 3.7% |
| `  perform/attribs+reqs` | 16.1 | 15.2 | 19.7 | 0.3% |
| `  perform/charges+misc_buffs` | 15.6 | 14.9 | 18.1 | 0.3% |
| `  perform/defence+pools` | 136.5 | 127.8 | 176.2 | 2.4% |
| `init_env + perform()` (Pass 2 env) | 680.0 | 639.0 | 985.6 | 12.1% |
| `resolve_skills` (`All`, 10 groups) | 579.7 | 563.3 | 683.9 | 10.3% |
| `resolve_skills_scoped` (`Needed`) | 236.5 | 212.9 | 401.4 | 4.2% |
| `collect_effects + exposure + res` | 33.6 | 32.2 | 46.3 | 0.6% |
| `non_damaging_ailments` | 14.4 | 14.1 | 15.2 | 0.3% |
| `offence` (main skill) | 182.9 | 174.8 | 222.5 | 3.3% |
| `ehp` (`build_defence_estimations`) | 171.5 | 163.8 | 197.0 | 3.1% |
| `minions: minion_setups` | 40.6 | 40.1 | 41.1 | 0.7% |
| `minions: skills + minion_offence` | 714.8 | 687.4 | 877.8 | 12.7% |
| **`evaluate_build_phase2` (`skip_ehp`)** | **5,493.4** | **5,295.9** | **7,009.4** | **97.8%** |
| **`evaluate_build_phase2` (`full`)** | **5,614.4** | **5,389.9** | **6,974.5** | **100.0%** |
| **`evaluate_full_dps` (1 thread, 12 passes)** | **58,357.2** | **57,896.8** | **62,235.4** | **1039.4%** |
| **`evaluate_full_dps` (16 threads, 12 passes)** | **12,193.1** | **11,828.3** | **15,639.0** | **217.2%** |

> **Accounting for the full 5,614 µs in `evaluate_build_phase2(full)` on `moonlaif`:**
> - Setup (`Config` + `TreeItems` + `EffectiveTree` + `equipment_state`): **522 µs (9.3%)**
> - Pass 1 (`evaluate_env` 334 + `resolve_skills(All)` 580 + `minion_setups` 41 + `collect_effects` 34 + **`minion_skill_buffs` across 6 minion groups ~1,100–1,300**): **~2,200 µs (~39%)**
> - Pass 2 (`init_env+perform` 680 + `ehp` 172 + `resolve_skills(All)` 580 + `nda` 14 + `offence` 183 + `minion_skills+offence` 715): **~2,344 µs (~42%)**
> - Heap drops of 253 intermediate `ModDB`s + `SkillSet`/`EffectiveTree`/`EquipmentState` + diagnostics: **~550 µs (~10%)**

#### Per-Group FullDPS Pass Breakdown (`moonlaif`, `FullDpsSelection::All`)

`skills_read = 590 stats`, `main_read = 1,355 stats`, `main_no_ehp_read = 1,058 stats`, `pass1_read = 612 stats` (identical across all 12 passes!).

| Pass | Group | Skill | WS | Mean (µs) | Median (µs) | `read_stats` | `pass1_read` | Contributes DPS? |
|---:|---:|---|---:|---:|---:|---:|---:|---|
| 0 | 1 | Skeletal Warrior Minion | 1 | 5,002.1 | 4,925.3 | 1,052 | 612 | Yes (minion) |
| 1 | 2 | Elemental Weakness | 1 | 4,472.7 | 4,370.2 | 1,051 | 612 | No (curse) |
| 2 | 2 | Dark Consequences | 1 | 4,444.2 | 4,303.9 | 1,077 | 612 | No (0 DPS) |
| 3 | 3 | Skeletal Cleric Minion | 1 | 4,987.5 | 4,960.2 | 1,052 | 612 | No (healer) |
| 4 | 4 | Spectre: Gargantuan Wasp | 1 | 5,545.6 | 5,498.7 | 1,058 | 612 | Yes (hit + IL) |
| 5 | 5 | Frost Bomb | 1 | 4,692.6 | 4,564.1 | 1,113 | 612 | Yes (spell) |
| 6 | 6 | Pain Offering | 1 | 4,531.1 | 4,289.9 | 1,053 | 612 | No (buff) |
| 7 | 7 | Skeletal Storm Mage Minion | 1 | 5,188.7 | 5,094.2 | 1,056 | 612 | Yes (minion) |
| 8 | 8 | Spectre: Bogfelled Commoner | 1 | 6,806.2 | 6,973.8 | 1,061 | 612 | Yes (minion) |
| 9 | 9 | Blasphemy | 1 | 5,380.1 | 5,642.3 | 1,045 | 612 | No (aura) |
| 10 | 9 | Temporal Chains | 1 | 5,311.2 | 5,497.4 | 1,049 | 612 | No (curse) |
| 11 | 10 | Skeletal Reaver Minion | 1 | 5,521.4 | 5,235.9 | 1,053 | 612 | Yes (minion) |

> **Key observation:** **6 of 12 passes** (29.1 ms out of 58.4 ms = **~50%** of single-threaded `evaluate_full_dps`) produce **zero DPS rows**, yet every one of them runs full `run_pass1` + `perform()` + `offence()`.

---

### 2.2 Cross-Build Stage Comparison (`adv05_dual_ws`, `adv08_runes`, `arch02_spell_crit`)

| Stage (Mean µs / % of Phase2) | `moonlaif` (10g, 6m) | `adv05_dual_ws` (2g, 1m) | `adv08_runes` (2g, 1m, paired) | `arch02_spell_crit` (2g, 0m) |
|---|---:|---:|---:|---:|
| `ConfigContext::resolve` | 111.2 (2.0%) | 91.2 (3.6%) | 87.9 (3.6%) | 93.1 (4.7%) |
| `TreeItems::from_doc` | 22.7 (0.4%) | 2.2 (0.1%) | 3.8 (0.2%) | 5.7 (0.3%) |
| `EffectiveTree + tree_input` | 290.1 (5.2%) | 178.6 (7.0%) | 90.6 (3.7%) | 127.1 (6.4%) |
| `equipment_state` (fresh) | 97.8 (1.7%) | 12.6 (0.5%) | 25.0 (1.0%) | 36.8 (1.9%) |
| `equipment_state_parsed` (cached) | 47.3 (0.8%) | 6.8 (0.3%) | 10.4 (0.4%) | 15.4 (0.8%) |
| `init_env` | 128.8 (2.3%) | 78.1 (3.1%) | 65.4 (2.6%) | 79.6 (4.0%) |
| `perform()` total | 480.2 (8.6%) | 372.5 (14.6%) | 363.4 (14.7%) | 163.5 (8.3%) |
| `  perform()` w/o minions | 205.3 (3.7%) | 171.2 (6.7%) | 169.3 (6.9%) | 158.3 (8.0%) |
| `  perform/attribs+reqs` | 16.1 (0.3%) | 13.2 (0.5%) | 13.8 (0.6%) | 14.5 (0.7%) |
| `  perform/charges+misc_buffs` | 15.6 (0.3%) | 13.4 (0.5%) | 12.9 (0.5%) | 13.0 (0.7%) |
| `  perform/defence+pools` | 136.5 (2.4%) | 120.5 (4.7%) | 116.8 (4.7%) | 116.1 (5.9%) |
| `resolve_skills` (`All`) | 579.7 (10.3%) | 37.8 (1.5%) | 25.6 (1.0%) | 98.7 (5.0%) |
| `resolve_skills_scoped` (`Needed`) | 236.5 (4.2%) | 21.2 (0.8%) | 20.2 (0.8%) | 52.7 (2.7%) |
| `collect_effects + exposure + res` | 33.6 (0.6%) | 3.6 (0.1%) | 2.7 (0.1%) | 4.8 (0.2%) |
| `non_damaging_ailments` | 14.4 (0.3%) | 13.3 (0.5%) | 12.4 (0.5%) | 12.8 (0.6%) |
| `offence` (main skill) | 182.9 (3.3%) | 242.3 (9.5%) | 175.2 (7.1%) | 228.6 (11.6%) |
| `ehp` (`build_defence_estimations`) | 171.5 (3.1%) | 172.2 (6.8%) | 159.4 (6.5%) | 154.2 (7.8%) |
| `minions: minion_setups` | 40.6 (0.7%) | 3.1 (0.1%) | 1.6 (0.1%) | 0.0 (0.0%) |
| `minions: skills + minion_offence` | 714.8 (12.7%) | 376.9 (14.8%) | 288.6 (11.7%) | — |
| **`evaluate_build_phase2` (`skip_ehp`)** | **5,493.4 (97.8%)** | **2,199.3 (86.4%)** | **2,259.1 (91.5%)** | **1,819.1 (92.2%)** |
| **`evaluate_build_phase2` (`full`)** | **5,614.4 (100%)** | **2,544.1 (100%)** | **2,470.0 (100%)** | **1,972.7 (100%)** |
| **`evaluate_full_dps` (1t)** | **58,357.2** (12p) | **6,026.9** (2p) | **5,182.6** (2p) | **4,470.1** (2p) |
| **`evaluate_full_dps` (16t)** | **12,193.1** (12p) | **4,736.6** (2p) | **4,404.7** (2p) | **3,638.5** (2p) |
| ModDB `player` (buckets / mods) | 211 / 521 | 170 / 236 | 162 / 203 | 179 / 255 |
| ModDB `enemy` (buckets / mods) | 107 / 124 | 97 / 106 | 97 / 106 | 98 / 107 |
| ModDB `main_skill` (buckets / mods) | 17 / 34 | 6 / 6 | 6 / 6 | 19 / 28 |

> **Notable cross-build finding:** Even on a pure caster build with zero minions (`arch02_spell_crit`), `ehp` is **7.8%** (154 µs), `offence` is **11.6%** (229 µs), `perform()` is **8.3%** (164 µs), and `resolve_skills(All)` is **5.0%** (99 µs) — and `evaluate_full_dps` (2 passes, both `ws=1`) takes **4.47 ms** (2.27× `evaluate_build_phase2`), proving that sharing Pass 1 and speeding up `ModDB` benefits *all* archetypes, not just minion builds.

---

## 3. Hot `ModDB` Call, Lookup & Allocation Profile (`--features profile-counters`)

### 3.1 Single-Evaluation `ModDB` Counters (`moonlaif` vs `arch02_spell_crit`)

| Build & Scope | Total Queries | `sum` | `more` | `flag` | `ovr` | `list` | `tab` | `has` | Bucket Lookups | Hit Rate | Bucket Misses | Mods Scanned | `add_mod` | `ModDB::new` | `ModDB::clone` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`moonlaif` `init_env`** | 2 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 2 | 50.0% | 1 | 3 | 582 | 2 | 0 |
| **`moonlaif` `perform()`** | 1,675 | 870 | 195 | 437 | 143 | 1 | 21 | 8 | 2,975 | 18.5% | 2,425 | 2,562 | 180 | 8 | 6 |
| **`moonlaif` `ehp()`** | 484 | 286 | 54 | 121 | 8 | 0 | 15 | 0 | 624 | 7.1% | 580 | 131 | 0 | 0 | 0 |
| **`moonlaif` `offence()`** | 606 | 297 | 93 | 168 | 47 | 1 | 0 | 0 | 1,964 | **3.7%** | 1,891 | 123 | 2 | 0 | 0 |
| **`moonlaif` `phase2(full)`** | **8,650** | 4,627 | 889 | 1,646 | 1,088 | 150 | 93 | 157 | **20,808** | **10.5%** | **18,613** | 8,314 | **3,152** | **253** | 12 |
| **`moonlaif` `fulldps(1t)`** | **82,575** | 44,659 | 7,771 | 13,728 | 11,863 | 1,768 | 915 | 1,871 | **180,324** | **12.4%** | **158,014** | 86,504 | **37,173** | **3,118** | 68 |
| `adv05` `phase2(full)` | 4,992 | 2,565 | 580 | 1,301 | 426 | 26 | 57 | 37 | 11,087 | 8.8% | 10,112 | 2,143 | 775 | 55 | 11 |
| `adv08` `phase2(full)` | 4,906 | 2,547 | 577 | 1,230 | 426 | 30 | 59 | 37 | 10,964 | 8.4% | 10,040 | 1,602 | 1,006 | 44 | 11 |
| `arch02` `perform()` | 898 | 461 | 100 | 236 | 82 | 0 | 14 | 5 | 1,095 | 22.9% | 844 | 577 | 14 | 0 | 0 |
| `arch02` `ehp()` | 483 | 286 | 54 | 120 | 8 | 0 | 15 | 0 | 623 | 4.5% | 595 | 93 | 0 | 0 | 0 |
| `arch02` `offence()` | 711 | 320 | 106 | 239 | 45 | 1 | 0 | 0 | 2,229 | **3.7%** | 2,146 | 191 | 3 | 0 | 0 |
| `arch02` `phase2(full)` | 3,549 | 1,858 | 382 | 860 | 336 | 25 | 54 | 34 | 6,305 | 11.9% | 5,555 | 1,742 | 959 | 42 | 0 |
| `arch02` `fulldps(1t)` | 7,392 | 3,796 | 780 | 1,783 | 803 | 62 | 95 | 73 | 13,219 | 13.1% | 11,489 | 4,054 | 2,342 | 112 | 0 |

### 3.2 Sweep-Scale `ModDB` Counters (`moonlaif`, `FullDPS::All`)

| Sweep Workload | Total Queries | Bucket Lookups | Hit Rate | Bucket Misses | Mods Scanned | `add_mod` | `ModDB::new` | `ModDB::clone` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **Full 3,270-node `node_power` (`FullDPS`)** | **48,563,280** | **107,350,429** | **12.2%** | **94,264,651** | **55,057,823** | **19,842,996** | **565,051** | **57,150** |
| **50-ring `upgrade_sweep` (`FullDPS`)** | **3,472,112** | **7,439,039** | **12.7%** | **6,492,853** | **3,760,227** | **1,482,555** | **45,626** | **3,400** |

### 3.3 Key `ModDB` Structural Takeaways

1. **87–96% of all bucket lookups miss**, and **average mods per bucket hit is only ~4.2** (`55.06M mods_scanned / 13.09M hits`), meaning **bucket lookup (not mod evaluation!) dominates query time**.
2. **`ModDB` stores 5 separate `BTreeMap<String, _>` maps** (`mods`, `conditions`, `multipliers`, `stats`, plus `HighPrecisionMods::by_stat`), which means:
   - Every `bucket(name)` does an `O(log N)` B-tree traversal with `str::cmp` + cache-unfriendly node pointer chases.
   - Every `More` hit also queries `high_precision.by_stat` (`BTreeMap<String, _>`) even when `high_precision` is empty on >95% of `ModDB`s.
   - Every `add_mod` (`19.84M` times in a full-tree sweep!) allocates/clones `String` keys and `Arc<Vec<Mod>>` + B-tree internal nodes.
   - Every `ModDB::clone` (`57,150` times in a full-tree sweep — almost all from `perform()` cloning for minions!) deep-copies the `BTreeMap<String, _>` node trees and `String` keys.
3. **Caller-side `format!()` allocations on hot paths:** `offence()`, `defence()`, `ehp()`, and `non_damaging_ailments()` routinely construct temporary `String` keys like `format!("{dt}DamageTaken")`, `format!("{dt}Resist")`, `format!("{dt}ResistMax")`, `format!("{ailment}Base")`, `format!("Condition:Already{cond}")`, etc., just to look them up and miss ~90% of the time.

---

## 4. Current Tower Baseline Sweep Timings (`moonlaif`, `--release`)

Hardware: AMD Ryzen 7 9800X3D (8C/16T), Windows, `FullDpsSelection::All` (`FullDPS = 350,997.7`, 12 passes).

| Workload | 1-Thread | 16-Thread (`threads=0`) | Parallel Scaling | Notes |
|---|---:|---:|---:|---|
| `BaseSnapshot::build(FullDPS::All)` | **62.23 ms** | — | — | Builds 2 sets + main(EHP/noEHP) + 12 FullDPS passes |
| Warm summary (empty `whatif`, FullDPS+scorecard) | **7.1 µs** (med 7.0) | — | — | Pure snapshot read |
| Single-node `whatif` (INERT node 270, `FullDPS`) | **136.3 µs** (med 131.7) | — | — | Tree diff + `ReadTrace` inert skip |
| Single-node `whatif` (ACTIVE node 52, `FullDPS`) | **43.39 ms** (med 42.80) | — | — | Re-runs all affected passes sequentially |
| Single-node `whatif` (ACTIVE node 52, `FullDPS+EHP`) | **47.50 ms** (med 46.86) | — | — | Above + main eval with EHP |
| Single-item `whatif` (Ring 1, `FullDPS`) | **42.81 ms** (med 42.75) | — | — | Re-runs skill-list + all 12 passes (no reuse) |
| Single-item `whatif` (Ring 1, `TotalEHP`) | **4.65 ms** (med 4.64) | — | — | Main eval + EHP only |
| Single-item `whatif` (Ring 1, `FullDPS+scorecard`) | **47.42 ms** (med 47.25) | — | — | Main eval + EHP + all 12 FullDPS passes |
| Depth-5 `node_power` (`FullDPS`, 833 cands / 397 keys) | **8,460.3 ms** | **868.1 ms** | 9.75× | 397 deduped keys |
| **Full-tree `node_power` (`FullDPS`, 3,270 cands / 1,453 keys)** | **30,103.5 ms** | **2,978.5 ms** | **10.11×** | **454 inert (70 ms) + 999 active (29,962 ms)** |
| Full-tree `node_power` (`offence/defence`, 3,270 cands / 1,453 keys) | **3,074.8 ms** | **322.0 ms** | 9.55× | Main eval only (no FullDPS passes) |
| **50-ring `upgrade_sweep` (`FullDPS`, no scorecard)** | **2,198.8 ms** | **248.6 ms** | **8.84×** | 39 pack unique rings + 11 rare rings |
| 50-ring `upgrade_sweep` (`FullDPS + scorecard`) | **2,430.2 ms** | **282.4 ms** | 8.61× | Includes main EHP + scorecard |
| 50-ring `upgrade_sweep` (`TotalEHP`) | **232.2 ms** | **29.6 ms** | 7.85× | Main eval w/ EHP only |

### Full-Tree `node_power(FullDPS)` Reuse Breakdown (1,453 Deduped Keys)

- **Raw candidates:** `3,270` → **Deduped cache keys:** `1,453` (`2.25×` dedupe already working via Patch-0002).
- **Inert keys:** `454 / 1,453` (**31.2%**), taking only **`69.9 ms` (0.23% of sweep time)** — `ReadTrace` fast path is already near-zero cost (`~154 µs/key`).
- **Active keys:** `999 / 1,453` (**68.8%**), taking **`29,961.9 ms` (99.77% of sweep time)**!
- **Pass-level reuse:** `7,059 / 17,436` passes reused (**40.5%**), leaving **`10,377` passes re-evaluated** (avg **10.39 passes per active key**).
- **Pass-1 reuse within re-evaluated passes:** `3,609 / 10,377` (**34.8%**) reused Pass 1; **`6,768` passes re-ran full `run_pass1` from scratch**, even though all 12 passes share the exact same `ws=1` Pass-1 base!

---

## 5. Ranked Phase 12 Optimization Plan (with C2 Bit-Identity Proofs)

Every optimization below is strictly **C2 bit-identical (`f64::to_bits`)** across all player, offence, minion, EHP, and FullDPS outputs, ranked by **measured ROI** (real sweep wall-clock reduction vs implementation complexity & risk).

| Rank | Optimization | Target Hotspots | Projected Speedup (Isolated) | Target Files | Risk / Complexity |
|---:|---|---|---:|---|---|
| **P1** | **Share Pass-1 (`SharedPass1`) per weapon set across all FullDPS passes** | `full_tree_sweep`: 6,768→≤999 `run_pass1` (**-85%**); `50_item_sweep`: 650→50 (**-92%**); `evaluate_full_dps`: 12→1 (**-92%**) | **2.0× – 2.5×** on all FullDPS workloads | `phase2.rs`, `snapshot.rs`, `fulldps.rs`, `overlay/eval.rs` | **Low** (pure refactor) |
| **P2** | **Interned `StatId(u32)` + 256-bit presence bitset + flat/FxHash `ModDB` + zero-`format!()` static stat keys** | 107.35M `BTreeMap<String>` lookups (87.8% miss!), 19.84M `add_mod`, 565k `ModDB::new`, 57k `ModDB::clone` | **2.2× – 3.5×** across **EVERY** eval & sweep (incl. `offence/defence`, `EHP`, WASM) | `pob2-mods/src/db/*`, `pob2-calc/{offence,defence,ehp,perform}/*` | **Medium** (core `ModDB` internals) |
| **P3** | **Item / Overlay `ReadTrace` diffing & per-pass reuse in `OverlayEval`** | 50-ring `upgrade_sweep` currently has **0%** pass reuse (vs 40.5% on tree) + redundant `full_dps_skill_list_inputs` | **1.6× – 3.0×** on `item_sweep` / `rune_sweep` / `anoint_sweep` | `overlay/eval.rs`, `snapshot.rs`, `equipment/` | **Low–Medium** |
| **P4** | **Share Pass-2 player `perform()` & `Env` across FullDPS passes with identical `(weapon_set, MainSkillFacts)`** | 10,377 full Pass-2 `init_env + perform()` runs (including 6× minion `perform` + 5× zero-DPS passes) | **1.35× – 1.7×** on multi-pass FullDPS | `phase2.rs`, `perform.rs`, `snapshot.rs`, `fulldps.rs` | **Medium** |
| **P5** | **Lazy / on-demand `minion_defence` in `perform()` + `minion_skill_buffs` pre-filter** | `perform()` jumps `205 µs → 480 µs` (+134%) with minions; `minion_skill_buffs` builds all 6 minion skill sets in Pass 1 just for `minionCurses` | **1.25× – 1.45×** on minion builds (`moonlaif`) | `phase2.rs`, `perform.rs`, `minions/` | **Low–Medium** |
| **P6** | **Skip zero-DPS pass re-eval via static no-damage proof / `ReadTrace` narrowing on `skills_read`** | 6 of 12 passes on `moonlaif` emit 0 DPS rows (`~45%` of Pass-2 work in FullDPS) | **1.3× – 1.6×** on utility-heavy builds (`moonlaif`) | `fulldps.rs`, `snapshot.rs` | **Medium** (requires strict soundness proof) |
| **P7** | **EHP fast-path & `ehp()` query de-allocation + `BaseSnapshot` parallel build** | `BaseSnapshot::build` (62 ms → ~15 ms); `offence/defence` & `TotalEHP` sweeps (`ehp` = 3.1%–8.6% of single eval) | **3–4×** on `BaseSnapshot::build`; **1.15×** on EHP sweeps | `snapshot.rs`, `ehp/` | **Low** |

---

### Detailed Design & C2 Bit-Identity Proof per Optimization

#### P1 — Share Pass-1 (`SharedPass1`) per Weapon Set Across All FullDPS Passes
- **Measured waste:** `run_pass1` runs **12×** in `evaluate_full_dps` (28 ms / 58 ms = 48%), **6,768×** in full-tree `node_power` (~15 s / 30 s = 50%), and **650×** in 50-ring `upgrade_sweep` (~1.1 s / 2.2 s = 50%). Also `evaluate_full_dps` currently re-runs `ConfigContext::resolve`, `EffectiveTree::build`, and `equipment_state` 12×!
- **Design:**
  - Factor `run_pass1` into `run_pass1_shared(pack, game, cat, doc, build_opts, config, ws, tinput, equipment, other) -> SharedPass1` (which computes `env0`, `set0`, `paired_env`, `buffs`, `skill_exposure`, `skill_type_counts`, `minion_setups`, `minion_skill_buffs`, `effects`, `reservations`, `gem_requirements` **once per weapon set**).
  - Derive per-pass `Pass1Output` via an `O(1)` projection `shared.for_skill(cat, group, active_skill) -> Pass1Output` that simply locates `set0.skills[i]` for `(group, active_skill)` to compute `popts.main_skill = Some(main_skill_facts(cat, s))` and `main_minion = minion_setups.iter().position(...)`.
  - Reuse `SharedPass1` across: (a) all passes in `evaluate_full_dps` (also share `ConfigContext`, `EffectiveTree`, and `EquipmentState` per weapon set!), (b) all passes in `BaseSnapshot::build`, (c) all affected passes of a single key in `BaseSnapshot::evaluate_tree_delta_req` (lazily built once per weapon set via `OnceCell`), and (d) `OverlayEval::fulldps` (where `SharedPass1`'s `set0` ALSO directly produces the `FullDpsSkill` list — eliminating the redundant `full_dps_skill_list_inputs` call completely!).
  - Wrap heavy read-only `Pass1Output` fields (`effects`, `reservations`, `gem_requirements`, `minion_setups`) in `Arc<...>` so projecting `Pass1Output` per pass clones 4 `Arc` pointers instead of deep-cloning vectors of `Mod`s and `MinionSetup`s!
- **Projected impact:**
  - `moonlaif` `evaluate_full_dps` (1t): **58.4 ms → ~26 ms (2.2×)**
  - `moonlaif` full-tree `node_power(FullDPS)`: **30.1 s (1t) / 2.98 s (16t) → ~14.5 s (1t) / ~1.45 s (16t) (~2.1×)**
  - `moonlaif` 50-ring `upgrade_sweep(FullDPS)`: **2.20 s (1t) / 249 ms (16t) → ~1.05 s (1t) / ~120 ms (16t) (~2.1×)**
  - `moonlaif` single-node/item active `whatif(FullDPS)`: **43 ms → ~19 ms (2.3×)**
- **C2 Bit-Identity Proof:**
  - Inspect [`phase2.rs:373-404`](../crates/pob2-calc/src/phase2.rs#L373-L404): verify `sopts.main_socket_group` / `sopts.main_active_skill` ONLY affect `set0.main_skill` (which ONLY feeds `popts.main_skill` and `main_minion`). Double-check `resolve_skills` for any dependence on `main_socket_group` (e.g., socket group selection of `main_skill` index only; verify no per-skill mod depends on whether it is the main skill during pass 1).
  - **Verification gate:** Run `debug_verify` / full `f64::to_bits` diff across the entire fixture corpus (`moonlaif`, all `archetypes/*`, all `adversarial/*`, and all 1,453 keys of `moonlaif` `node_power`) comparing `SharedPass1` vs fresh per-pass `run_pass1`: assert **0 differing bit patterns**.

#### P2 — `StatId(u32)` Interned `ModDB` + 256-Bit Presence Bitset + Zero-`format!()` Query Keys
- **Measured waste:** **107.35M** `BTreeMap<String>` lookups (87.8% miss, 96.3% miss in `offence()`), **19.84M `add_mod`**, **565k `ModDB::new`**, **57k `ModDB::clone`**, plus millions of temporary `format!()` query strings and `BTreeMap` node malloc/free churn.
- **Design:**
  - Introduce a compact `#[derive(Copy, Clone, Eq, PartialEq, Hash, Ord, PartialOrd)] pub struct StatId(u32)` backed by:
    1. A compile-time table of well-known stat IDs (e.g., `0..N_KNOWN` covering all static query strings in `pob2-calc`, including pre-indexed `(DamageType, Suffix)` and `(Ailment, Suffix)` tables to eliminate `format!("{dt}DamageTaken")`, `format!("{dt}Resist")`, etc. completely!), and
    2. A lock-free/sharded global interner (or `RwLock<FxHashMap<Box<str>, StatId>>` + `Vec<&'static str>` / leaked arena) for dynamic/parser-generated stat names, resolved **once at `ModParser` parse time** (`Mod` stores `stat_id: StatId` alongside or replacing `name: String`!).
  - Inside `ModDB`:
    - Add an inline **256-bit presence bitset (`[u64; 4]`)** updated on `add_mod` (bit = `stat_id.0 & 255`, or 2-bit bloom filter for even lower false-positive rate on 211-bucket `player` DBs; on 19-bucket `main_skill` DBs a 256-bit bitset rejects **>92% of misses in 2 CPU cycles** with zero hash/memory traffic!).
    - Replace `BTreeMap<String, Arc<Vec<Mod>>>` with `FxHashMap<StatId, Arc<Vec<Mod>>>` (or `SmallVec`/flat table for small DBs like `main_skill`). Keep `Mod` insertion order within each bucket identical (`Vec<Mod>` append order is unchanged!).
    - Replace `conditions: BTreeMap<String, bool>`, `multipliers: BTreeMap<String, f64>`, `stats: BTreeMap<String, f64>`, and `HighPrecisionMods::by_stat` with `StatId`-keyed `FxHashMap`s + fast `high_precision.is_empty()` guard before checking precision on `More` mods!
    - Also convert `ReadTrace` (`BTreeSet<String>`!) to `FxHashSet<StatId>` or a `BitVec` indexed by `StatId`, making `ReadTrace::record` and `any_can_affect` O(1) integer bit operations instead of `String` clones & B-tree inserts!
- **Projected impact:**
  - **2.2× – 3.5×** speedup across **ALL** workloads (`phase2`, `fulldps`, `node_power(FullDPS)`, `node_power(offence/defence)`, `upgrade_sweep`, `whatif`, and WASM!), because every single stage is bottlenecked by `ModDB` lookup + alloc/drop churn.
- **C2 Bit-Identity Proof:**
  - **Floating-point summation order invariant:** Within every `(StatId, ModKind)` bucket, mods are stored in the exact same `Vec<Mod>` insertion order, and `sum` / `more` / `flag` / `override_val` / `list` / `tabulate` iterate `names: &[StatId]` in the exact caller slice order and each bucket's `Vec<Mod>` in exact insertion order.
  - Because `FxHashMap` is **only** probed by exact `StatId` key (never iterated in hash order for floating-point accumulation — any diagnostic/export method that iterates all buckets sorts by `StatId` / name deterministically), every floating-point add/mul executes in the **exact same order** on the **exact same operands** → bit-for-bit identical (`f64::to_bits`) by construction!
  - **Verification gate:** Full parity suite + `moonlaif` 1,453-key bit-identity regression check against baseline `83df464`.

#### P3 — Item / Overlay `ReadTrace` Diffing & Per-Pass Reuse in `OverlayEval`
- **Measured waste:** `50_item_sweep(FullDPS)` runs 100% of all 12 passes for all 50 rings (`600` pass evaluations = `2.20 s` 1t / `249 ms` 16t), even though most ring swaps only modify a small subset of stats (Life, ES, Resistances, Rarity, Attributes, Spirit, or Attack Damage) and leave many FullDPS passes' read sets untouched!
- **Design:**
  - In `OverlayEval` (for item-only / rune-only edits where `reuse_tree == true`): diff the old `EquipmentState` mods vs new `EquipmentState` mods (plus changed slot weapon/armour local stats and any `GrantedPassive` / `GrantedSkill` / `Socketed` structural flags — marking structural if any item-granted skill, keystone, spirit reservation efficiency, or weapon base changed).
  - For non-structural item diffs (like almost all Ring / Amulet / Belt / Boots / Gloves / Helmet swaps that don't alter granted skills or keystones), check `BaseSnapshot::fulldps.passes[i].read.any_can_affect(&equip_diff.mods)` (and `skills_read` / `main_read`) exactly like `evaluate_tree_delta_req` does for tree edits!
  - Reuse cached `Pass` + `Pass1Snapshot` whenever the equipment diff is provably disjoint from the pass's `ReadTrace`!
- **Projected impact:**
  - On `moonlaif` 50-ring `upgrade_sweep(FullDPS)`: rings without Spirit/Minion/Presence/Attribute mods reuse **most or all** minion DPS passes → **1.6× – 3.0×** additional speedup on top of P1+P2!
- **C2 Bit-Identity Proof:**
  - Identical soundness theorem to `BaseSnapshot::evaluate_tree_delta_req` (already proven & verified via `debug_verify`): `ReadTrace` records every stat/condition/multiplier read during a pass; any non-ModDB equipment fact (item-granted skills, weapon base damage/APS/crit, shield block, jewellery/armour base stats read directly from `item_list`, `GrantedPassive`, `Kalandra's Touch` reflection, etc.) sets `structural = true` and falls back to full evaluation.
  - **Verification gate:** Run `whatif(..., debug_verify: true)` on all 50 rings + anoint/rune/support upgrade sweeps across `moonlaif`, `adv05`, `adv08`, `arch02` — assert **0 bit mismatches**.

#### P4 — Share Pass-2 Player `perform()` Across FullDPS Passes with Identical `(weapon_set, MainSkillFacts)`
- **Measured waste:** In `moonlaif`, all 12 passes are on `ws=1`, and 6 of them are minion skills with identical `MainSkillFacts` (while the other 6 are spells/curses sharing at most 2–3 distinct `MainSkillFacts`). Currently `run_pass2_with_pass1` re-runs `init_env` + `perform()` (680 µs each, `10,377×` in a full-tree sweep = ~7 s) for every single pass.
- **Design:**
  - Split `perform(&mut env)` cleanly into:
    1. `perform_player_base(&mut env)`: everything before `main_minion`-specific work (note: verify whether `perform_after_buffs` / `perform_after_misc` / `perform_pools` / `perform_defence` only operate on `env.main_minion` or affect `env.player`!).
    2. `perform_main_minion(&mut env)`: only the `main_minion` ModDB + defence calculation (only needed when `main_minion.is_some()`!).
  - Memoize the post-`perform_player_base` `Env` keyed by `(weapon_set, MainSkillFacts)` across all FullDPS passes within one evaluation (with P2's flat `ModDB`, cloning the cached player `Env` is a cheap memcpy of ~211 buckets instead of re-running 1,675 queries!).
- **Projected impact:** **1.35× – 1.7×** on multi-pass FullDPS (`moonlaif` 12 passes → 2–3 player `perform()` calls instead of 12).
- **C2 Bit-Identity Proof:**
  - `perform_player_base` takes `(game, doc, tinput, config, equipment, &popts, &effects, &reservations, &gem_requirements)` and mutates ONLY `env.player`, `env.enemy`, `env.output`, `env.diagnostics`. Two passes with equal `(weapon_set, popts.main_skill)` receive byte-identical inputs, so cloning the resulting `Env` before `main_minion` / `resolve_skills_scoped` / `offence` is mathematically identical.
  - **Verification gate:** `f64::to_bits` full output diff across all fixtures and 1,453 `moonlaif` nodes.

#### P5 — Lazy `minion_defence` + Fast Pre-Filter in `minion_skill_buffs`
- **Measured waste:**
  - `perform()` on `moonlaif` jumps from **205 µs → 480 µs (+275 µs)** solely because of minion steps in `perform()`, and `perform()` clones 6 `ModDB`s even when running a non-minion pass (or when only 1 minion is `main_minion`).
  - `minion_skill_buffs` in Pass 1 calls `create_minion_skills_for` + `split_global_effects` for **all 6 minion groups** (~1.2 ms in Pass 1!) purely to check whether any minion skill emits a `minionCurses` / `GlobalEffect` buff — even for minions whose monster skill templates contain **zero** curse or global-effect mods!
- **Design:**
  - Pre-index per monster template (or check static skill flags/mods in `SkillCatalog`) whether a minion's granted skills can ever emit a `GlobalEffect` or `Curse` tag; skip `create_minion_skills_for` in `minion_skill_buffs` for minions that provably cannot emit global buffs/curses!
  - Inside `perform()`, skip minion pool/defence work for non-main minions (verify none of their outputs feed back into player ModDB, e.g., `MinionLife` for `Minion Instability` only reads `main_minion`).
- **Projected impact:** Cuts Pass 1 on `moonlaif` from ~2.2 ms → ~1.0 ms (**~2×** faster Pass 1!), and cuts `perform()` on non-minion passes by **~55%**.
- **C2 Bit-Identity Proof:**
  - Static capability check on monster skill definitions + support gems: if neither the monster's `SkillDefinition` nor any linked support gem contains any `GlobalEffect` / `Curse` / `Aura` mod, `split_global_effects` is provably empty (`Vec::new()`).
  - **Verification gate:** Assert `minion_skill_buffs` returns identical `Vec<MinionSkillBuffs>` across every fixture + full corpus bit-identity check.

#### P6 — Sound Zero-DPS Pass Skipping (for `FullDPS`-Only Sweeps)
- **Measured waste:** On `moonlaif`, 6 of 12 passes (`Elemental Weakness`, `Dark Consequences`, `Skeletal Cleric`, `Pain Offering`, `Blasphemy`, `Temporal Chains`) emit **0 DPS actors**, yet still re-run Pass 2 whenever any of their ~1,050 read stats (e.g., `Intelligence`, `CastSpeed`, `SkillEffectDuration`) is touched by a tree node!
- **Design:**
  - A pass with `base_pass.actors` having **zero** damage-capable outputs (e.g., all `TotalDPS == 0`, no hit/DoT/ailment/cull outputs) only needs re-evaluation if the diff can **introduce** a damage component (e.g., `AddedDamage`, `MinionDamage`, `DoT`, `Cull`, `InfernalLegion`, or a `SkillType`/support change) — or more simply, narrow `ReadTrace` for zero-DPS passes by only tracking the damage-enabling gates that evaluated to 0/false!
  - **Caution:** Highest proof burden of the list (must handle edge cases like `AddedDamage` enabling a hit on a normally-zero-DPS skill, or `CullMultiplier` granted globally by a keystone/node!). Therefore ranked **P6** (implement *only* after P1–P5 land, and *only* if needed after measuring P1–P5 compounded speedups).
- **C2 Bit-Identity Proof:** Strict gate: if a pass produces 0 actors AND its active skill lacks `Damage` / `Hits` / `Dot` / `Minion` skill types (e.g., pure `Aura` / `Curse` / `Buff` skills like `Blasphemy`, `Elemental Weakness`, `Temporal Chains`), `offence()` short-circuits before damage math unless a mod grants hit/DoT/cull to that skill. Verified with `debug_verify` over all 3,270 nodes.

#### P7 — Parallel `BaseSnapshot::build` & Lean `ehp()`
- **Measured waste:** `BaseSnapshot::build` currently runs all 12 FullDPS passes sequentially (taking **62.2 ms**) because `ReadTrace` uses thread-local state — wait: thread-local `ReadTrace` is **per-thread**, so independent passes CAN record their own `ReadTrace` in parallel on worker threads via `std::thread::scope`!
- **Projected impact:** `BaseSnapshot::build` on `moonlaif`: **62.2 ms → ~12–15 ms** (and **< 5 ms** combined with P1+P2!).
- **C2 Bit-Identity Proof:** Each pass records into its own thread's `ReadTrace` and writes into its pre-indexed slot; results merge strictly in pass order (identical to `evaluate_full_dps`).

---

## 6. Projected Compounded Impact (Phase 12 Target Envelope)

Combining **P1 + P2 + P3 + P4 + P5** (all low/medium risk, 100% deterministic C2 bit-identical):

| `moonlaif` Workload (`FullDPS::All`, 12 passes) | Current Baseline (1t / 16t) | After P1 + P2 (1t / 16t) | After P1–P5 (1t / 16t) | Total Speedup |
|---|---:|---:|---:|---:|
| `evaluate_build_phase2` (full) | 5.61 ms / — | ~2.0 ms / — | **~1.3 ms** / — | **~4.3×** |
| `evaluate_full_dps` (12 passes) | 58.4 ms / 12.2 ms | ~9.5 ms / ~2.5 ms | **~4.5 ms / ~1.5 ms** | **~8–13×** |
| `BaseSnapshot::build` (w/ P7) | 62.2 ms | ~12 ms | **~3–5 ms** | **~12–20×** |
| Single-node active `whatif` (`FullDPS`) | 43.4 ms | ~7.5 ms | **~3.5 ms** | **~12×** |
| Depth-5 `node_power` (`FullDPS`, 833 cands) | 8,460 ms / 868 ms | ~1,400 ms / ~150 ms | **~650 ms / ~75 ms** | **~12×** |
| **Full 3,270-node `node_power` (`FullDPS`)** | **30,104 ms / 2,979 ms** | **~5,000 ms / ~520 ms** | **~2,200 ms / ~240 ms** | **~12–14×** |
| Full 3,270-node `node_power` (`offence/defence`) | 3,075 ms / 322 ms | ~1,100 ms / ~115 ms | **~850 ms / ~90 ms** | **~3.5×** |
| **50-ring `upgrade_sweep` (`FullDPS`)** | **2,199 ms / 249 ms** | **~380 ms / ~45 ms** | **~130 ms / ~18 ms** | **~14–17×** |

> **Recommended execution order for Phase 12:**
> 1. **Step 1 (P1 — `SharedPass1`):** Cleanest, lowest-risk 2.1× win across every FullDPS path; immediately halves `full_tree_sweep` (2.98 s → ~1.45 s) and `50_item_sweep` (249 ms → ~120 ms).
> 2. **Step 2 (P2 — `StatId(u32)` + 256-bit bitset `ModDB` + zero-`format!()`):** Universal 2.5–3× engine-wide multiplier across ALL builds, sweeps, EHP, and WASM (slashes 107.35M BTreeMap misses + 565k ModDB allocs).
> 3. **Step 3 (P3 — `OverlayEval` `ReadTrace` diffing):** Brings `item_sweep` / `rune_sweep` / `anoint_sweep` to parity with tree sweeps (~18 ms for 50 rings on 16 cores!).
> 4. **Step 4 (P4 + P5 + P7 — Shared Pass-2 player `perform()`, lazy minion buff/defence, parallel `BaseSnapshot::build`):** Drives full 3,270-node `FullDPS` sweep well under **300 ms** on Tower (and ~2 s single-threaded / WASM-friendly) and `BaseSnapshot::build` under **5 ms**!

---

## 7. Implemented Phase 12 Final Measured Results (`b4502f5`)

All core Phase 12 optimizations landed on `main` (through commit `b4502f5`, verified **0-ULP bit-exact** across 9/9 golden snapshots and 1t-vs-4t determinism gates in `crates/pob2-calc/tests/phase6_sweeps.rs` and `crates/pob2-mods/tests/moddb.rs`):

### Key Landed Optimizations
- **`pob2-mods` (`db/`):** CoW `CowFlatMap`, interned `StatId(u32)` + `PresenceBloom` bitset rejection, isolated `ReadTrace` scopes, and zero-alloc hot query paths (`stat_keys.rs`).
- **`pob2-calc` (offence/defence & node-power sweeps):** Factored `OffenceOnly`/`DefenceOnly` sweep channels, trace-verified active-only overlay deduplication, `InitEnvCache`/`PlainJewelInitCache`, `Pass1AttrGuard` + `AttrLevelCache`, Stage-A effects-only Pass 1, `SweepPass2Cache` (`skip_perform` / `skip_pre_def` / `OffDefPlan`), and `CachedMinionBase` / `CachedActiveSkill` / `CachedAilments`.
- **`pob2-calc` (FullDPS sweeps):** Shared per-`(weapon_set, main_skill)` `FullDpsPerformGroup` Envs, minimal per-pass offence/minion traces, lazy Pass-1 overlay & Pass-2 override caching, per-minion `MinionModifier` template/inner-trace filtering, Infernal Legion `pools_read`-guarded pool skip, and generalized non-damaging skill short-circuit.

### Measured Wall-Clock Speedups (Unlimited-Depth `power-report --allocated`, 16 Threads, Tower Ryzen 7 9800X3D)

| Workload | Pre-Phase-12 Baseline | After `b4502f5` | Speedup | Bit-Exactness |
|---|---:|---:|---:|---|
| `moonlaif` `offence/defence` `power-report --allocated` (16t) | 1,954.2 ms | **85.3 ms** | **22.9×** (1t: **45.8×**) | 0-ULP (exact) |
| `moonlaif` `FullDPS (all)` `power-report --allocated` (16t) | 9,935.1 ms | **717.8 ms** | **13.8×** (1t: **~20.9×**) | 0-ULP (exact) |
| Archetypes `offence/defence` `power-report --allocated` (16t) | — | **22.8 – 32.4 ms** | **13.0× – 36.2×** | 0-ULP (exact) |
| Archetypes `FullDPS` `power-report --allocated` (16t) | — | **28.3 – 161.9 ms** | — | 0-ULP (exact) |
| Live `pob2 ui` streaming heatmap / FullDPS power-report (1,510 evals) | — | **~20 ms** / **~105 ms** | — | 0-ULP (exact) |
