# pob2-core Architecture

`pob2-core` is a pure-Rust Path of Building 2 calculation engine, UI/client SDK, CLI, and WASM module built natively for Path of Exile 2 (`1.0`+). For benchmarks and parity/coverage verification, see [PERFORMANCE.md](PERFORMANCE.md) and [ACCURACY.md](ACCURACY.md).

## 1. Workspace Crate Map

The Cargo workspace is strictly layered so core simulation crates stay **zero-IO, single-source-of-truth, and WASM-safe**, while runtime adapters and offline pipelines sit above them:

```mermaid
flowchart TD
    subgraph Core["Core Zero-IO Crates (native + wasm32)"]
        data["pob2-data<br/>Binary Data Pack reader & schema"]
        encyc["pob2-encyclopedia<br/>Offline PoE2 1.0 rules catalog"]
        model["pob2-model<br/>BuildDoc, GGG JSON, .build, PoB2 XML, clipboard"]
        mods["pob2-mods<br/>Mod algebra, ModDB, deterministic text parser"]
        tree["pob2-tree<br/>Passive graph, Weapon Sets, pathing, jewels"]
        calc["pob2-calc<br/>Offence, Defence/EHP, Minions, FullDPS, WhatIf, Realism & Combo"]
        sdk["pob2-sdk<br/>Typed JSON-RPC/SDK contracts & JSON Schema"]
        runtime["pob2-runtime<br/>Shared wasm32-safe RPC engine, sessions, search & dispatch"]

        data --> model
        data --> mods
        data --> tree
        model --> tree
        mods --> tree
        data --> calc
        model --> calc
        mods --> calc
        tree --> calc
        data --> sdk
        model --> sdk
        mods --> sdk
        tree --> sdk
        encyc --> sdk
        calc --> runtime
        sdk --> runtime
    end

    subgraph Adapters["Runtime Adapters & UIs"]
        cli["pob2-cli (pob2)<br/>CLI, transports (stdio/IPC/HTTP+WS), pack discovery, embedded UI"]
        wasm["pob2-wasm<br/>Thin wasm32-unknown-unknown C-ABI wrapper over pob2-runtime"]
        redux["apps/pob-redux (opt-in Tauri 2 + Svelte 5)<br/>Desktop UI over pob-engine + pob2-cli"]

        runtime --> cli
        runtime --> wasm
        sdk -.-> redux
        cli -.-> redux
    end

    subgraph Offline["Offline Pipelines & Verification Tools"]
        pack["pob2-pack<br/>IR/overlays -> single-file .pack compiler"]
        ggpk["pob2-ggpk<br/>Direct .ggpk / Bundles2 / .datc64 / .psg / .csd extractor"]
        parity["pob2-parity<br/>Differential Lua oracle harness & determinism gates"]

        calc --> pack
        mods --> pack
        calc --> ggpk
        tree --> ggpk
        cli --> parity
        calc --> parity
        sdk --> parity
    end
```

### Layer Responsibilities

| Layer | Crates | Role |
|---|---|---|
| **Core (zero-IO)** | `pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-encyclopedia`, `pob2-sdk`, `pob2-runtime` | All domain types, math, modifier algebra, passive tree, simulation, snapshots/sweeps, typed wire contracts, and the shared `wasm32`-safe RPC engine (`calc`, `sessions`, `search`, `phase6`, `server`, `engine`). No network, C dependencies, or platform-specific `libm` calls (and zero filesystem/`Instant::now()` calls on `wasm32`). |
| **Runtime / Adapters** | `pob2-cli`, `pob2-wasm`, `@pob2/sdk` (`sdk/ts`), `ui/`, `pob-redux` | Thin transport shells over `pob2-runtime`: pack discovery and transports (CLI, stdio, Unix socket / Windows named pipe, loopback HTTP+WebSocket), linear-memory `wasm32` C-ABI, and browser/desktop UIs consuming only `pob2-sdk`. Native and WASM stay byte-identical by construction. |
| **Offline Tools** | `pob2-pack`, `pob2-ggpk`, `pob2-parity` | Build single-file `.pack` bundles directly from PoE2 client files or IR and verify bit-exact parity against the offline Lua oracle. |

### Core vs. UI Boundary Rule (`apps/pob-redux/` is UI-Only)

`pob2-core` (`crates/pob2-*` + `pob2-cli`) is the **single source of truth** for all build modeling, GGG character import/merge (`pob2_model::merge_character_sync` + `pob2 import-ggg`), calculation, optimization, and CLI automation. `apps/pob-redux/` is strictly an opt-in desktop UI adapted on top of `pob2-core`:

- **Put every domain rule in `crates/pob2-*` first**, then have `apps/pob-redux/crates/pob-engine` delegate to it. Never duplicate model/calc/merge logic inside `apps/pob-redux/`.
- **Never treat `pob-redux.exe` as a CLI engine or automation dependency.** Automation, scripts, and agents call `pob2.exe` directly.
- **Keep CLI iteration fast:** `cargo build --release -p pob2-cli` builds the full engine CLI in seconds without compiling WebView2/Tauri/Svelte.

## 2. Two Evaluation Modes: Static PoB2 Parity vs. PoE2-Native Realism & Combo

`pob2-core` separates **oracle-compatible parity calculation** from **PoE2-native combat simulation** so improvements beyond PoB2 never silently corrupt parity metrics:

1. **Static PoB2 Parity Mode (Default)**
   - Reproduces PoB2's staged pipeline (`phase1` pools/defence → `phase2` offence/ailments → `buffs`/`reservation` → `minions`/`infernal_legion` → `fulldps` & `ehp`) with PoB2 output keys (`Life`, `TotalDPS`, `CombinedDPS`, `FullDPS`, `TotalEHP`, …) and exact PoB2 rounding points.
   - Serves as the ground layer for `pob2-parity` differential tests (Phases 0–6) and fast `BaseSnapshot` + `Overlay` what-if deltas / Node Power sweeps.
   - Where PoE2 facts deliberately go beyond PoB2 (e.g., Runic Ward not breaking on hit, unmapped support gems, Shield Charge distance `MORE`, Incinerate Fuel max-stage cap), every change is isolated in `crates/pob2-calc/src/mechanics/` or `hooks/` and registered in [divergences.json](divergences.json).

2. **PoE2-Native Realism & Combo/APL Mode (Layered On Top)**
   - Never mutates Static PoB2 outputs; instead consumes an immutable `Phase2Evaluation` / `FullDps` snapshot in `< 0.5 ms` with zero RNG:
   - **Auto-Combo & Custom APL (`combo/`):** Infers Producer → Consumer skill graphs (exposure, curses, offerings, broken armour, clouds/detonators, Tempest Bell, Weapon Set swaps) and evaluates deterministic priority rotations with per-skill attribution (*direct DPS* vs. *enabled DPS*).
   - **Hit Geometry & Ailments (`geometry.rs`):** Explicit `TargetScenario` (`SingleBoss`, `BossPlusAdds`, `PackClear(N)`), `HitGeometry` (*Split*, *Chain*, *Fork*, *Multishot*, *Payload*, *Spell Cascade*, *Tempest Bell*), cumulative 8 s **Flammability**, **Light Stun** (`min 15%`, `ratioScale 58`, `+50%` melee/phys), poise escalation cycles, and Bleed `TimeToStripES`.
   - **Cadence & Resource Economy (`resources.rs`):** Crossbow reload + `300 ms` ammo-switch, cooldown charges, channel release stages, `TimeToOOM`, `SustainableDPS`, and Remnants (Mana/Life/Kalguur).
   - **4-Profile Survival Matrix (`survival/`):** Replaces single-scalar PoB1 `TotalEHP` with `RedFlashSlam`, `PackSwarm` (ES recharge interruption vs. uninterruptible `5%/s` Runic Ward), `SustainedDoT`, and `PinnacleBossCycle`.
   - **Optimizers (`optimize.rs`, `realism.rs`):** Deterministic 5-link support solver (respecting Lineage 1-per-character & Spirit/Mana) and K-point tree respec swapper, paired with the 5-Dimension Scorecard and Red-Flag constraint gates.

## 3. Architectural Invariants (`C1` / `C2` / `C3`)

All code in this repository is bound by three non-negotiable architectural invariants:

- **C1 — Pure Cross-Platform Rust, Zero External Runtime:** Stable Rust (`MSRV 1.85`), zero Lua/LuaJIT/Python at runtime, strictly offline core crates, and identical native binaries on Windows/Linux/macOS (`x86_64` & `ARM64`) plus `wasm32-unknown-unknown`. Game data lives exclusively in versioned single-file `.pack` bundles (never hardcoded from legacy PoB2 runtime).
- **C2 — Deterministic, Lock-Free Immutable State:** Same Data Pack hash + `BuildDoc` + query ⇒ **bit-identical IEEE-754 binary64 outputs** across OS, CPU architecture, native vs. WASM, thread count, and session history.
  - All transcendental math (`pow`, `exp`, `log`, `ceil`, `floor`, …) uses `libm` (never platform `libm`), avoiding implicit FMA drift.
  - `ModDB` summation runs in deterministic insertion order, never hash-map iteration order.
  - Parallel sweeps share read-only `BaseSnapshot`s lock-free and merge outputs in fixed index order.
  - Hypotheticals and `session_apply` edits never mutate committed base state (`SocketGroup.innate_slot` preserves weapon-innate supports losslessly across swaps and undo).
- **C3 — Transparent, Verifiable Semantics:**
  - Every unparsed modifier, unmapped stat, unsupported hook, or innate skill rebind/unbind surfaces as a structured `Diagnostic` (`{ code, severity, cap, subject, message, location?, data? }`) — nothing is dropped silently.
  - Provenance breakdowns are built into `ModDB` queries (zero-overhead when disabled, full source tree when requested).
  - Every deliberate difference from the Lua oracle is registered in [divergences.json](divergences.json).

## 4. Where to Find Each Concern

Paths are relative to `crates/`. Start here, then read the `//!` header of the file: it says what the file does and which PoB2 module it ports.

| Concern | Code | Tests that fail first |
|---|---|---|
| Reading a build (GGG JSON, PoB2 XML, `.build`, item text) | `pob2-model/src/` (`ggg.rs`, `pob_xml.rs`, `ggg_build.rs`, `itemtext.rs`, `clipboard.rs`) | `pob2-model/tests/` |
| Mod text to modifiers | `pob2-mods/src/parser.rs`, PoE2 additions in `pob2-mods/src/poe2_ext.rs`, `poe2_ext_items.rs`, `poe2_ext_tree.rs` | `pob2-mods/tests/golden_modcache.rs`, `pob2-calc/tests/phase10_coverage_audit.rs` |
| Modifier sums, conditions, read tracing | `pob2-mods/src/db/` | `pob2-mods/tests/moddb.rs` |
| Passive tree, jewels, paths | `pob2-tree/src/` | `pob2-tree/tests/` |
| One item's local math, runes, flasks | `pob2-calc/src/item/` | `pob2-calc/tests/equipment_parity.rs` |
| What is equipped, augment limits, disabled slots | `pob2-calc/src/equipment.rs` | `pob2-calc/tests/equipment_parity.rs` |
| Config options and conditions | `pob2-calc/src/config.rs`, `pob2-calc/src/mechanics/conditions.rs` | `pob2-calc/tests/phase11_mechanics.rs` |
| Gems, supports, skill construction | `pob2-calc/src/skills/`, `pob2-calc/src/gem.rs` | `pob2-calc/tests/skills.rs` |
| Skill rules PoB2 does not model | `pob2-calc/src/mechanics/`, `pob2-calc/src/hooks/` | `pob2-calc/tests/phase11_mechanics.rs` |
| Attributes, pools, charges, flasks, enemy | `pob2-calc/src/perform/`, `pob2-calc/src/defence.rs`, `pob2-calc/src/recovery.rs` | `pob2-calc/tests/phase1_parity.rs` |
| Buffs, curses, Spirit reservation | `pob2-calc/src/buffs.rs`, `pob2-calc/src/reservation.rs` | `pob2-calc/tests/phase3_parity.rs`, `phase3_mechanics.rs` |
| Hit damage, crit, speed, ailments | `pob2-calc/src/offence/`, `pob2-calc/src/ailments.rs` | `pob2-calc/tests/phase2_parity.rs`, `phase2_mechanics.rs` |
| EHP and maximum hits | `pob2-calc/src/ehp/` | `pob2-calc/tests/phase5_ehp.rs` |
| Minions, spectres, totems | `pob2-calc/src/minions.rs`, `pob2-calc/src/infernal_legion.rs` | `pob2-calc/tests/phase4_parity.rs` |
| Summon Squire (no PoB2 reference) | `pob2-calc/src/squire/`; hand-set numbers only in `values.rs` | `pob2-calc/tests/squire_baseline.rs`, `poe2_1_0_regression.rs` |
| Full DPS | `pob2-calc/src/fulldps.rs` | `pob2-calc/tests/phase5_fulldps.rs` |
| Order of the calculation passes | `pob2-calc/src/phase1.rs`, `pob2-calc/src/phase2/` | `pob2-calc/tests/end_to_end.rs`, `phase12_pipeline.rs` |
| Fast tree edits: what may be reused | `pob2-calc/src/snapshot/`; which reads each stage makes: `pob2-calc/src/phase2/offdef_analysis.rs`, `fulldps_analysis.rs` | `pob2-calc/tests/phase6_snapshot.rs`, `phase6_sweeps.rs` |
| What-if edits, scorecard | `pob2-calc/src/overlay/` | `pob2-calc/tests/phase6_overlay.rs` |
| Node Power, power report, upgrade search | `pob2-calc/src/sweep/`, `pob2-calc/src/optimize.rs` | `pob2-calc/tests/phase6_sweeps.rs`, `phase10_combo.rs` |
| Trade weights and `sum_to_beat` | `pob2-runtime/src/weights.rs`; hand-set worths only in its `estimate` module | `pob2-runtime/tests/weights_scoring.rs`, `weights_golden.rs` |
| Ranking pasted listings, auditing gear | `pob2-runtime/src/listings.rs`, `pob2-runtime/src/audit.rs` | unit tests in `pob2-runtime/src/engine.rs` |
| RPC methods and sessions | `pob2-runtime/src/engine.rs`, `pob2-runtime/src/sessions.rs`; wire types in `pob2-sdk/src/` | `pob2-cli/tests/`, `pob2-sdk/tests/` |
| Command line and transports | `pob2-cli/src/cli/`, `pob2-cli/src/serve.rs`, `pob2-cli/src/http.rs`, `pob2-cli/src/mcp.rs` | `pob2-cli/tests/cli.rs` |
| Building the Data Pack from the game | `pob2-ggpk/src/build_pack/`; one `cmd_*` function per command in `pob2-ggpk/src/main.rs` | `pob2-ggpk -- verify-pack`, `pob2-cli/tests/single_pack.rs` |
| Pack file format | `pob2-data/src/format.rs`, `pob2-data/src/model.rs` | unit tests in `pob2-data/src/` |
| PoB2 parity gate | `pob2-parity/src/gate.rs`, `phase1.rs` to `phase6.rs`; accepted differences in [divergences.json](divergences.json) | `pob2-parity/tests/` |

Three kinds of reference back these tests, and only the first shows that a number is right against another program:

- **Oracle snapshots** (`fixtures/snapshots/`): values captured from PoB2.
- **Rule tests** (`*_mechanics.rs`, `poe2_1_0_regression.rs`, `weights_scoring.rs`): the expected value is worked out from gem text or game data.
- **Baselines written by this engine** (`fixtures/baselines/`, `squire-1_0.json`, `weights_1_0.jsonl`): they only show that something changed. Explain a change before rewriting one.

### Functions That Are Long on Purpose

Some functions stay above 300 lines because a split would hide the thing a reader checks. They are flat rule tables (`parse_poe2_1_0_tree`, `exclusive_table`, `rules_unique`), one-arm-per-case dispatch (`dispatch`, `parse_args`), or ports that follow PoB2's statement order line for line, where order decides the last bit of the result (`parse_mod`, `offence/damage.rs`, `offence/conversions.rs`, `ehp/mitigation.rs`). Split others along the stage they compute, and prove the outputs unchanged with `python tools/ci/check.py pack`.

## 5. Repository File Map

```text
pob2-core/
├── Cargo.toml                         # Workspace root (13 crates)
├── CONTRIBUTING.md                    # Build/test guide & mechanic authoring workflow
├── docs/
│   ├── ARCHITECTURE.md                # This document
│   ├── PERFORMANCE.md                 # Fresh release benchmarks & scaling profile
│   ├── ACCURACY.md                    # What the checks prove, parity & coverage
│   └── divergences.json               # Registered differences from PoB2
├── crates/
│   ├── pob2-data/                     # Compiled .pack binary format & embedded rules
│   ├── pob2-model/                    # BuildDoc (incl. SocketGroup.innate_slot), GGG/XML/.build/clipboard IO
│   ├── pob2-mods/                     # Mod algebra, mod-text parser (parser.rs), poe2_ext*.rs & ModDB
│   │   └── src/db/                    # Deterministic CoW ModDB query engine
│   │       ├── mod.rs                 # ModDB struct, PresenceBloom, BucketMap, QueryConfig, ActorCtx
│   │       ├── stat_id.rs             # StatId(u32) global/L1 interner & pure-ALU fx_hash_str
│   │       ├── flat_map.rs            # CoW CowFlatMap<V> for conditions/multipliers/stats
│   │       ├── insert.rs              # add_mod, replace_mod, replace_bucket, ScaleAddMod
│   │       ├── query.rs               # sum, more, flag, override_val, list, tabulate, has_mod
│   │       ├── eval.rs                # EvalMod tag dispatch, Multiplier/PerStat/Condition scalers
│   │       ├── tags.rs                # DistanceRamp, SocketedIn, SkillName, ItemCondition
│   │       ├── trace.rs               # Zero-overhead ReadTrace scope recorder
│   │       ├── profile.rs             # Optional `profile-counters` ModDB query counters & histograms
│   │       └── tests.rs               # CoW isolation, bucket splice, StatId & ReadTrace soundness tests
│   ├── pob2-tree/                     # Passive tree graph, Weapon Set I/II, pathing, jewels
│   ├── pob2-calc/
│   │   ├── src/
│   │   │   ├── phase1.rs              # Pools/defence pipeline: BuildDoc -> config -> tree -> perform
│   │   │   ├── phase2/                # Full pipeline: pass 1, pass 2 and what each stage read
│   │   │   │   ├── mod.rs             # Entry points, Phase2Evaluation & options
│   │   │   │   ├── pass1.rs, pass2.rs # Attributes/buffs/pools, then offence & defence
│   │   │   │   ├── fulldps_pass.rs, minion_buffs.rs # Full DPS pass & the minions each skill brings
│   │   │   │   ├── traced.rs, replay.rs, env_delta.rs # Recording a run per stage & replaying it
│   │   │   │   └── offdef_analysis.rs, fulldps_analysis.rs # Which reads the sweep outputs depend on
│   │   │   ├── offence/               # Single-skill offence & DPS pipeline
│   │   │   │   ├── mod.rs             # Top-level offence orchestration & re-exports
│   │   │   │   ├── state.rs           # Pass, OffenceResult, Off state & query helpers
│   │   │   │   ├── conversions.rs     # Battlemage, Spiritual Aid, Crown of Eyes, Far Shot, ...
│   │   │   │   ├── damage.rs          # Damage conversion tables, base/added/gained & per-pass hits
│   │   │   │   ├── crit_hit.rs        # Accuracy, hit chance, attack/cast speed, crit & stun
│   │   │   │   ├── mitigation.rs      # Enemy armour/resist/pen, seals, totems, durations & cooldowns
│   │   │   │   ├── speed_dps.rs       # Cooldowns, costs/s, repeats, projectiles, ammo & hooks
│   │   │   │   ├── ailments.rs        # DoT, ailment DPS roll-up, culling & Combined DPS
│   │   │   │   └── tests.rs           # Hit chance, mitigation, conversion & stun unit tests
│   │   │   ├── ailments.rs, defence.rs, recovery.rs
│   │   │   ├── ehp/                   # Defence estimations & EHP
│   │   │   │   ├── mod.rs             # buildDefenceEstimations orchestration & EhpResult
│   │   │   │   ├── pools.rs           # Life/ES/Mana/Ward/Guard/Aegis layers & pool reduction
│   │   │   │   ├── mitigation.rs      # Armour DR, enemy damage/pen/crit & hit mitigation
│   │   │   │   ├── recovery.rs        # Hits-to-die simulation, recoup, PvP scaling & degens
│   │   │   │   ├── max_hit.rs         # Max hit per damage type & DoT EHP
│   │   │   │   └── tests.rs           # Armour DR, pool drain & Runic Ward multi-hit unit tests
│   │   │   ├── perform/               # Phase 1 environment & player stages
│   │   │   │   ├── mod.rs             # Phase 1 pipeline orchestration & re-exports
│   │   │   │   ├── init.rs            # init_mod_db, init_env, Lua coercion & tag/source helpers
│   │   │   │   ├── pools.rs           # Attributes, weapon/combat conditions & stat requirements
│   │   │   │   ├── buffs.rs           # Keystones, flasks, charms, charges, curses, auras & rage
│   │   │   │   └── enemy.rs           # EnemyModifier payloads & per-slot bonus effect scaling
│   │   │   ├── skills/                # Socket groups, active skills & support resolution
│   │   │   │   ├── mod.rs             # SkillContext, SkillOptions, ResolvedSkills & re-exports
│   │   │   │   ├── resolve.rs         # resolve_skills, resolve_skills_scoped & SkillScope pruning
│   │   │   │   ├── groups.rs          # Socket group planning, gem lookup & item-granted/innate skills
│   │   │   │   ├── active.rs          # Active skill & minion skill ModDB construction
│   │   │   │   ├── supports.rs        # Support eligibility, precedence & gem property mods
│   │   │   │   ├── stat_map.rs        # Stat-map merging, crossbow ammo, costs & reservations
│   │   │   │   └── weapon_sets.rs     # Weapon-set bindings (set1/set2) & weapon mod flags
│   │   │   ├── item/                  # Item mod parsing, local math & runes/soul cores
│   │   │   │   ├── mod.rs             # Item pipeline, public types & re-exports
│   │   │   │   ├── parse.rs           # parse_item, ParsedItem::resolve & ItemEdit mutations
│   │   │   │   ├── weapon.rs          # calcLocal consumption, weapon/armour/flask/charm resolution
│   │   │   │   ├── runes.rs           # Rune/Soul Core stacking, augments & reverse-lookup inference
│   │   │   │   └── tests.rs           # Local mods, scaling, rune inference & item edit tests
│   │   │   ├── config.rs, constants.rs # Build configuration & static game data from the pack
│   │   │   ├── gem.rs, buffs.rs, reservation.rs, equipment.rs, affinity.rs, tree.rs, stat_keys.rs
│   │   │   ├── inspect.rs, modjson.rs # Item facts for UIs & decoding of oracle mods
│   │   │   ├── minions.rs, infernal_legion.rs, fulldps.rs
│   │   │   ├── squire/                # Summon Squire, which PoB2 has no reference for
│   │   │   │   ├── mod.rs, gear.rs    # Public types & equipment (item text, squire-gear/1 JSON)
│   │   │   │   ├── setup.rs, eval.rs  # Pass 1 (gems, gear, actor) & pass 2 (Life, defences, damage)
│   │   │   │   └── values.rs          # The numbers set by hand, each with source & confidence
│   │   │   ├── hooks/                 # Modular skill preDamageFunc hooks
│   │   │   │   ├── mod.rs             # NATIVE_HOOKS registry (20/20 hooks)
│   │   │   │   ├── channeling.rs      # Bonestorm, Detonating Arrow, Flameblast, Incinerate, Snipe, ...
│   │   │   │   ├── explode.rs         # EnemyExplode, MinionInstability, DarkConsequences
│   │   │   │   └── combat.rs          # Flicker Strike, Shield Charge, Temper Weapon
│   │   │   ├── mechanics/             # Zero-trust mechanics PoB2 leaves unmodelled
│   │   │   │   ├── mod.rs             # Native PoE2 mechanics registry
│   │   │   │   ├── chains_and_area.rs # ChainCountMax/ChainRemaining, AreaOfEffectRadius
│   │   │   │   ├── conditions.rs      # PoE2 Condition:/Multiplier: aliases & config-derived scalers
│   │   │   │   ├── poe2_stats.rs      # Layer-C math (recoup speed, bleed aggravation, slams, lucky crits)
│   │   │   │   ├── infusions.rs       # Elemental Infusions (Fire/Cold/Lightning consumption bonuses)
│   │   │   │   ├── banners_glory.rs   # Banner Aura gaps & 12 Glory skill requirements
│   │   │   │   ├── parry_offerings.rs # Parry debuff & Bone/Pain/Soul Offering wiring
│   │   │   │   ├── meta_energy.rs     # Meta gem maximum Energy & cast-time scaling
│   │   │   │   ├── active_skills.rs   # Flagship active-skill native stat mappings
│   │   │   │   ├── supports.rs        # Native stat map for unmapped supports & skills
│   │   │   │   └── supports_stateful.rs # State-gated & enemy-condition support gems
│   │   │   ├── breakdown.rs           # Provenance trees behind each number
│   │   │   ├── snapshot/              # Immutable base snapshot & fast tree-edit evaluation
│   │   │   │   ├── mod.rs             # BaseSnapshot construction & public API
│   │   │   │   ├── tree_diff.rs, delta.rs # What an edit changed & whether a stage can notice
│   │   │   │   ├── evaluate.rs, main_sweep.rs, fulldps.rs # Full edit, main-skill sweep, Full DPS sweep
│   │   │   │   └── overlay.rs, pass1_cache.rs # Reuse questions both sweeps ask & repeated pass 1 results
│   │   │   ├── overlay/               # What-if overlays, 5-Dimension Scorecard & Red Flags
│   │   │   │   ├── mod.rs
│   │   │   │   ├── edits.rs           # OverlayEdit wire parsing, validation, Plan & BuildDoc cloning
│   │   │   │   ├── scorecard.rs       # StatSelector, offence_defence, Scorecard & RedFlags
│   │   │   │   └── eval.rs            # OverlayEval cached fast paths, whatif & debug_verify
│   │   │   ├── sweep/                 # Parallel deterministic tree & upgrade sweeps
│   │   │   │   ├── mod.rs             # SweepControl, par_run, wire types & JSON formatters
│   │   │   │   ├── candidates.rs      # PoB modKey, Patch-0002 cache keys, sharding & selection
│   │   │   │   ├── node_power.rs      # StatPlan, node_power, node_power_multi & heatmap scale
│   │   │   │   ├── power_report.rs    # path_target, power_report, path_power & path_steps
│   │   │   │   └── upgrade.rs         # anoint / support / item / rune / config upgrade sweeps
│   │   │   ├── combo/                 # PoE2 Auto-Combo & APL rotation engine
│   │   │   │   ├── mod.rs             # Public combo API, types & re-exports
│   │   │   │   ├── inventory.rs       # Active gem role inventory & per-consumer state helpers
│   │   │   │   ├── graph.rs           # Parallel state-mask overlay eval & producer->consumer graph
│   │   │   │   ├── apl.rs             # APL text DSL parser, formatter & rule compiler
│   │   │   │   ├── timeline.rs        # Event-driven APL timeline walk & burst-window scanner
│   │   │   │   └── tests.rs           # Combo cadence, APL round-trip & timeline unit tests
│   │   │   ├── survival/              # PoE2-Native 4-Profile Survival Matrix
│   │   │   │   ├── mod.rs             # Public survival API, SurvivalInputs & report types
│   │   │   │   ├── math.rs            # Pool depletion, raw hit mitigation, max-hit & binomial quantile
│   │   │   │   ├── profiles.rs        # RedFlashSlam, PackSwarm, SustainedDoT & PinnacleBossCycle
│   │   │   │   └── tests.rs           # 4-profile survival, ES interruption & Runic Ward unit tests
│   │   │   └── geometry.rs, resources.rs, realism.rs, optimize.rs
│   │   ├── examples/phase12_profile.rs # Reproducible `--release` stage & sweep micro-profiler
│   │   └── tests/                     # Phase 1..12 integration, coverage, & innate-slot tests
│   ├── pob2-encyclopedia/             # Offline PoE2 1.0 encyclopedia library & CLI
│   ├── pob2-sdk/                      # Typed SDK requests/responses & JSON Schema generator
│   ├── pob2-runtime/                  # Shared wasm32-safe RPC engine
│   │   ├── src/engine.rs, server.rs, sessions.rs # Dispatch, connections & edit sessions
│   │   ├── src/calc.rs, phase6.rs, search.rs # Evaluation, what-if/sweep & search methods
│   │   ├── src/weights.rs, gems.rs    # Trade stat weights & gem ranking
│   │   └── src/listings.rs, audit.rs  # Pasted listings & weakest equipped slot
│   ├── pob2-cli/                      # `pob2` binary: CLI, transports (stdio/IPC/HTTP+WS), `pob2 ui`
│   │   ├── src/serve.rs, http.rs, wire.rs, mcp.rs, client.rs # Servers, framing & MCP
│   │   ├── src/discovery.rs, selftest.rs, skill.rs # Pack search, --selftest & --skill text
│   │   └── src/cli/                   # Argument parsing & one-shot command dispatch
│   │       ├── mod.rs                 # CLI entry point, JSON output envelope & re-exports
│   │       ├── args.rs                # Usage string, DiagLevel, Args & parse_args
│   │       ├── inspect.rs             # inspect, summary, realism, breakdown, config, export & whatif
│   │       ├── sweeps.rs              # combo/optimize, search, nodepower, anoint/support/upgrade sweeps
│   │       ├── io_cmd.rs              # encyclopedia, tree-layout, pack, schema, selftest, serve & ui
│   │       └── tests.rs               # Argument parsing, diagnostics & params builder tests
│   ├── pob2-wasm/                     # Thin `wasm32` C-ABI wrapper over `pob2-runtime`
│   ├── pob2-pack/                     # Offline .pack compiler
│   ├── pob2-ggpk/                     # Direct GGG .ggpk/Bundles2/.datc64/.psg/.csd extractor
│   │   └── src/build_pack/            # Zero-PoB direct Pack compiler (Phase 8)
│   │       ├── mod.rs                 # BuildPackOutput, PackBuilder entry points & re-exports
│   │       ├── tree.rs                # Passive tree section from .psg, PassiveSkills & .csd
│   │       ├── skills.rs              # Skill gems, granted effects & per-level stats
│   │       ├── stat_sets.rs, stats.rs # Skill stat sets, cost types & skill globals
│   │       ├── items.rs, bases.rs, affixes.rs # Runes & emotions, item bases, modifier pools
│   │       ├── uniques.rs             # Unique item catalog / overlay stub assembly
│   │       ├── world.rs               # Monsters, constants, quest rewards, config, world & hooks
│   │       └── verify.rs              # Field-by-field parity verification against reference pack
│   └── pob2-parity/                   # Oracle harness: src/gate.rs runs src/phase1.rs..phase6.rs, divergences.rs applies the ledger
├── sdk/ts/                            # TypeScript/JS client SDK & Node test suite
├── ui/                                # Reference & Testing UI, SDK-only
│   ├── build.mjs                      # Zero-dep ES module bundler & static checker -> ui/dist/
│   └── src/                           # 11 acyclic ES modules (pure helpers + DOM renderers)
│       ├── app.js                     # Entry shell, boot, tabs & view wiring
│       ├── format.js, tree.js, calcs.js, sweeps.js, phase10.js          # Pure zero-DOM logic
│       └── render_core.js, render_tree.js, render_panels.js, render_sweeps.js, render_phase10.js
├── apps/pob-redux/                    # Opt-in Tauri 2 + Svelte 5 desktop UI (excluded from root workspace)
│   ├── crates/pob-engine/             # Zero-LuaJIT Rust JSON bridge over pob2-core (224 UI RPCs)
│   ├── src/                           # Svelte 5 views (Tree, Skills, Items, Calcs, Config, Optimise, Realism, Combo)
│   ├── src-tauri/                     # Tauri 2 desktop shell (`pob2 ui --redux`)
│   └── tests/                         # Frontend rendering contract tests (`bun test`)
├── fixtures/                          # Character fixtures (`moonlaif`, archetypes), oracle snapshots & engine baseline
├── packs/                             # Gitignored compiled `.pack` bundles (local build/dev)
└── tools/
    ├── ci/check.py                    # Every check CI runs, as one command
    ├── ci/test-no-pack.sh             # Cross-OS pack-free CI test runner
    ├── ci/check_pack_tests.py         # Fails when a pack-backed test is missing from test-no-pack.sh
    ├── oracle/                        # Quarantined offline Lua oracle runner
    └── pack-exporter/                 # Offline IR exporter
```
