# pob2-core Architecture

`pob2-core` is a pure-Rust Path of Building 2 calculation engine, UI/client SDK, CLI, and WASM module built natively for Path of Exile 2 (`0.5.5`+). For high-level vision, performance targets, and per-capability contracts, see [DESIGN.md](DESIGN.md) and [specs/README.md](specs/README.md).

## 1. Workspace Crate Map

The Cargo workspace is strictly layered so core simulation crates stay **zero-IO, single-source-of-truth, and WASM-safe**, while runtime adapters and offline pipelines sit above them:

```mermaid
flowchart TD
    subgraph Core["Core Zero-IO Crates (native + wasm32)"]
        data["pob2-data<br/>Binary Data Pack reader & schema"]
        encyc["pob2-encyclopedia<br/>Offline PoE2 0.5.5 rules catalog"]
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
        trace["pob2-trace<br/>AST linter enforcing Code -> Test -> Spec -> Design"]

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
| **Offline Tools** | `pob2-pack`, `pob2-ggpk`, `pob2-parity`, `pob2-trace` | Build single-file `.pack` bundles directly from PoE2 client files or IR, verify bit-exact parity against the offline Lua oracle, and enforce `@spec` traceability. |

## 2. Two Evaluation Modes: Static PoB2 Parity vs. PoE2-Native Realism & Combo

`pob2-core` separates **oracle-compatible parity calculation** from **PoE2-native combat simulation** so improvements beyond PoB2 never silently corrupt parity metrics:

1. **Static PoB2 Parity Mode (Default — `CAP-08 §6.1–6.9`)**
   - Reproduces PoB2's staged pipeline (`phase1` pools/defence → `phase2` offence/ailments → `buffs`/`reservation` → `minions`/`infernal_legion` → `fulldps` & `ehp`) with PoB2 output keys (`Life`, `TotalDPS`, `CombinedDPS`, `FullDPS`, `TotalEHP`, …) and exact PoB2 rounding points.
   - Serves as the ground layer for `pob2-parity` differential tests (Phases 0–6) and fast `BaseSnapshot` + `Overlay` what-if deltas / Node Power sweeps (`CAP-09`).
   - Where PoE2 `0.5.5` facts deliberately go beyond PoB2 (e.g., Runic Ward not breaking on hit, unmapped `0.5.5` support gems, Shield Charge distance `MORE`, Incinerate Fuel max-stage cap), every change is isolated in `crates/pob2-calc/src/mechanics/` or `hooks/` and registered in [divergences.json](divergences.json).

2. **PoE2-Native Realism & Combo/APL Mode (Layered On Top — `CAP-08 §6.10–6.11`)**
   - Never mutates Static PoB2 outputs; instead consumes an immutable `Phase2Evaluation` / `FullDps` snapshot in `< 0.5 ms` with zero RNG:
   - **Auto-Combo & Custom APL (`combo/`):** Infers Producer → Consumer skill graphs (exposure, curses, offerings, broken armour, clouds/detonators, Tempest Bell, Weapon Set swaps) and evaluates deterministic priority rotations with per-skill attribution (*direct DPS* vs. *enabled DPS*).
   - **Hit Geometry & Ailments (`geometry.rs`):** Explicit `TargetScenario` (`SingleBoss`, `BossPlusAdds`, `PackClear(N)`), `HitGeometry` (*Split*, *Chain*, *Fork*, *Multishot*, *Payload*, *Spell Cascade*, *Tempest Bell*), cumulative 8 s **Flammability**, **Light Stun** (`min 15%`, `ratioScale 58`, `+50%` melee/phys), poise escalation cycles, and Bleed `TimeToStripES`.
   - **Cadence & Resource Economy (`resources.rs`):** Crossbow reload + `300 ms` ammo-switch, cooldown charges, channel release stages, `TimeToOOM`, `SustainableDPS`, and `0.5.5` Remnants (Mana/Life/Kalguur).
   - **4-Profile Survival Matrix (`survival/`):** Replaces single-scalar PoB1 `TotalEHP` with `RedFlashSlam`, `PackSwarm` (ES recharge interruption vs. uninterruptible `5%/s` Runic Ward), `SustainedDoT`, and `PinnacleBossCycle`.
   - **Optimizers (`optimize.rs`, `realism.rs`):** Deterministic 5-link support solver (respecting Lineage 1-per-character & Spirit/Mana) and K-point tree respec swapper, paired with the 5-Dimension Scorecard and Red-Flag constraint gates.

## 3. Architectural Invariants (`C1` / `C2` / `C3`)

All code in this repository is bound by three non-negotiable constraints from [DESIGN.md](DESIGN.md) §5:

- **C1 — Pure Cross-Platform Rust, Zero External Runtime:** Stable Rust (`MSRV 1.85`), zero Lua/LuaJIT/Python at runtime, strictly offline core crates, and identical native binaries on Windows/Linux/macOS (`x86_64` & `ARM64`) plus `wasm32-unknown-unknown`. Game data lives exclusively in versioned single-file `.pack` bundles (never hardcoded from legacy PoB2 runtime).
- **C2 — Deterministic, Lock-Free Immutable State:** Same Data Pack hash + `BuildDoc` + query ⇒ **bit-identical IEEE-754 binary64 outputs** across OS, CPU architecture, native vs. WASM, thread count, and session history.
  - All transcendental math (`pow`, `exp`, `log`, `ceil`, `floor`, …) uses `libm` (never platform `libm`), avoiding implicit FMA drift.
  - `ModDB` summation runs in deterministic insertion order, never hash-map iteration order.
  - Parallel sweeps share read-only `BaseSnapshot`s lock-free and merge outputs in fixed index order.
  - Hypotheticals and `session_apply` edits never mutate committed base state (`SocketGroup.innate_slot` preserves weapon-innate supports losslessly across swaps and undo).
- **C3 — Transparent, Verifiable Semantics:**
  - Every unparsed modifier, unmapped stat, unsupported hook, or innate skill rebind/unbind surfaces as a structured `Diagnostic` (`{ code, severity, cap, subject, message, location?, data? }`) — nothing is dropped silently.
  - Provenance breakdowns are built into `ModDB` queries (zero-overhead when disabled, full source tree when requested).
  - Every code function and test carries `@spec <CAP-NN#section>` annotations machine-checked by `pob2-trace` (`0` violations).
  - Every deliberate difference from the Lua oracle is registered in [divergences.json](divergences.json).

## 4. Repository File Map

```text
pob2-core/
├── Cargo.toml                         # Workspace root (14 crates)
├── CONTRIBUTING.md                    # Build/test guide & 0.5.5 mechanic authoring workflow
├── docs/
│   ├── ARCHITECTURE.md                # This document
│   ├── DESIGN.md                      # Vision, CAP-01..13 scope, perf budgets, C1-C3
│   ├── divergences.json               # Registered oracle_bug & beyond_pob divergences
│   ├── OVERLAY-FORMAT.md              # Custom JSON overlay schema for skills/uniques/nodes
│   ├── PHASE12-PROFILE.md             # Empirical hot-path profiling & bottleneck report
│   ├── POE2-MECHANICS-ENCYCLOPEDIA.md # Verified PoE2 0.5.5 mechanics reference
│   ├── POE2-BEYOND-POB-AUDIT.md       # Empirical gaps in legacy PoB2 vs PoE2 0.5.5
│   ├── SKILL-AND-STAT-CONSUMPTION-AUDIT.md # Audit of unconsumed stats & unmapped gems
│   └── specs/                         # CAP-01..CAP-13 specifications + README.md
├── crates/
│   ├── pob2-data/                     # Compiled .pack binary format & embedded rules
│   ├── pob2-model/                    # BuildDoc (incl. SocketGroup.innate_slot), GGG/XML/.build/clipboard IO
│   ├── pob2-mods/                     # Mod algebra, mod-text parser, poe2_ext*.rs & ModDB
│   │   └── src/db/                    # Deterministic CoW ModDB query engine (CAP-03 §5)
│   │       ├── mod.rs                 # ModDB struct, PresenceBloom, BucketMap, QueryConfig, ActorCtx
│   │       ├── stat_id.rs             # StatId(u32) global/L1 interner & pure-ALU fx_hash_str
│   │       ├── flat_map.rs            # CoW CowFlatMap<V> for conditions/multipliers/stats
│   │       ├── insert.rs              # add_mod, replace_mod, replace_bucket, ScaleAddMod
│   │       ├── query.rs               # sum, more, flag, override_val, list, tabulate, has_mod
│   │       ├── eval.rs                # EvalMod tag dispatch, Multiplier/PerStat/Condition scalers
│   │       ├── tags.rs                # DistanceRamp, SocketedIn, SkillName, ItemCondition
│   │       ├── trace.rs               # CAP-09 §6.2 zero-overhead ReadTrace scope recorder
│   │       ├── profile.rs             # Optional `profile-counters` ModDB query counters & histograms
│   │       └── tests.rs               # CoW isolation, bucket splice, StatId & ReadTrace soundness tests
│   ├── pob2-tree/                     # Passive tree graph, Weapon Set I/II, pathing, jewels
│   ├── pob2-calc/
│   │   ├── src/
│   │   │   ├── phase1.rs, phase2.rs   # Pools/defence & single-skill offence orchestration
│   │   │   ├── offence/               # CAP-08 §6.3/§6.9 single-skill offence & DPS pipeline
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
│   │   │   ├── ehp/                   # CAP-08 §6.5 defence estimations & EHP
│   │   │   │   ├── mod.rs             # buildDefenceEstimations orchestration & EhpResult
│   │   │   │   ├── pools.rs           # Life/ES/Mana/Ward/Guard/Aegis layers & pool reduction
│   │   │   │   ├── mitigation.rs      # Armour DR, enemy damage/pen/crit & hit mitigation
│   │   │   │   ├── recovery.rs        # Hits-to-die simulation, recoup, PvP scaling & degens
│   │   │   │   ├── max_hit.rs         # Max hit per damage type & DoT EHP
│   │   │   │   └── tests.rs           # Armour DR, pool drain & Runic Ward multi-hit unit tests
│   │   │   ├── perform/               # CAP-08 §6.1–6.2 Phase 1 environment & player stages
│   │   │   │   ├── mod.rs             # Phase 1 pipeline orchestration & re-exports
│   │   │   │   ├── init.rs            # init_mod_db, init_env, Lua coercion & tag/source helpers
│   │   │   │   ├── pools.rs           # Attributes, weapon/combat conditions & stat requirements
│   │   │   │   ├── buffs.rs           # Keystones, flasks, charms, charges, curses, auras & rage
│   │   │   │   └── enemy.rs           # EnemyModifier payloads & per-slot bonus effect scaling
│   │   │   ├── skills/                # CAP-06 socket groups, active skills & support resolution
│   │   │   │   ├── mod.rs             # SkillContext, SkillOptions, ResolvedSkills & re-exports
│   │   │   │   ├── resolve.rs         # resolve_skills, resolve_skills_scoped & SkillScope pruning
│   │   │   │   ├── groups.rs          # Socket group planning, gem lookup & item-granted/innate skills
│   │   │   │   ├── active.rs          # Active skill & minion skill ModDB construction
│   │   │   │   ├── supports.rs        # Support eligibility, precedence & gem property mods
│   │   │   │   ├── stat_map.rs        # Stat-map merging, crossbow ammo, costs & reservations
│   │   │   │   └── weapon_sets.rs     # Weapon-set bindings (set1/set2) & weapon mod flags
│   │   │   ├── item/                  # CAP-05 item mod parsing, local math & runes/soul cores
│   │   │   │   ├── mod.rs             # Item pipeline, public types & re-exports
│   │   │   │   ├── parse.rs           # parse_item, ParsedItem::resolve & ItemEdit mutations
│   │   │   │   ├── weapon.rs          # calcLocal consumption, weapon/armour/flask/charm resolution
│   │   │   │   ├── runes.rs           # Rune/Soul Core stacking, augments & reverse-lookup inference
│   │   │   │   └── tests.rs           # Local mods, scaling, rune inference & item edit tests
│   │   │   ├── gem.rs, buffs.rs, reservation.rs, equipment.rs, tree.rs, stat_keys.rs
│   │   │   ├── minions.rs, infernal_legion.rs, fulldps.rs
│   │   │   ├── hooks/                 # Modular 0.5.5 skill preDamageFunc hooks
│   │   │   │   ├── mod.rs             # NATIVE_HOOKS registry (16/16 hooks)
│   │   │   │   ├── channeling.rs      # Bonestorm, Detonating Arrow, Flameblast, Incinerate, Snipe, ...
│   │   │   │   ├── explode.rs         # EnemyExplode, MinionInstability, DarkConsequences
│   │   │   │   └── combat.rs          # Flicker Strike, Shield Charge, Temper Weapon
│   │   │   ├── mechanics/             # Zero-trust 0.5.5 mechanics PoB2 leaves unmodelled
│   │   │   │   ├── mod.rs             # Native PoE2 0.5.5 mechanics registry
│   │   │   │   ├── chains_and_area.rs # ChainCountMax/ChainRemaining, AreaOfEffectRadius
│   │   │   │   ├── conditions.rs      # PoE2 Condition:/Multiplier: aliases & config-derived scalers
│   │   │   │   ├── poe2_stats.rs      # Layer-C math (recoup speed, bleed aggravation, slams, lucky crits)
│   │   │   │   ├── infusions.rs       # Elemental Infusions (Fire/Cold/Lightning consumption bonuses)
│   │   │   │   ├── banners_glory.rs   # Banner Aura gaps & 12 Glory skill requirements
│   │   │   │   ├── parry_offerings.rs # Parry debuff & Bone/Pain/Soul Offering wiring
│   │   │   │   ├── meta_energy.rs     # Meta gem maximum Energy & cast-time scaling
│   │   │   │   ├── active_skills.rs   # Flagship 0.5.5 active-skill native stat mappings
│   │   │   │   ├── supports.rs        # Native stat map for unmapped 0.5.5 supports & skills
│   │   │   │   └── supports_stateful.rs # State-gated & enemy-condition 0.5.5 support gems
│   │   │   ├── snapshot.rs, breakdown.rs
│   │   │   ├── overlay/               # CAP-09 what-if overlays, 5-Dimension Scorecard & Red Flags
│   │   │   │   ├── mod.rs
│   │   │   │   ├── edits.rs           # OverlayEdit wire parsing, validation, Plan & BuildDoc cloning
│   │   │   │   ├── scorecard.rs       # StatSelector, offence_defence, Scorecard & RedFlags
│   │   │   │   └── eval.rs            # OverlayEval cached fast paths, whatif & debug_verify
│   │   │   ├── sweep/                 # CAP-09 parallel deterministic tree & upgrade sweeps
│   │   │   │   ├── mod.rs             # SweepControl, par_run, wire types & JSON formatters
│   │   │   │   ├── candidates.rs      # PoB modKey, Patch-0002 cache keys, sharding & selection
│   │   │   │   ├── node_power.rs      # StatPlan, node_power, node_power_multi & heatmap scale
│   │   │   │   ├── power_report.rs    # path_target, power_report, path_power & path_steps
│   │   │   │   └── upgrade.rs         # anoint / support / item / rune / config upgrade sweeps
│   │   │   ├── combo/                 # CAP-08 §6.10 PoE2 Auto-Combo & APL rotation engine
│   │   │   │   ├── mod.rs             # Public combo API, types & re-exports
│   │   │   │   ├── inventory.rs       # Active gem role inventory & per-consumer state helpers
│   │   │   │   ├── graph.rs           # Parallel state-mask overlay eval & producer->consumer graph
│   │   │   │   ├── apl.rs             # APL text DSL parser, formatter & rule compiler
│   │   │   │   ├── timeline.rs        # Event-driven APL timeline walk & burst-window scanner
│   │   │   │   └── tests.rs           # Combo cadence, APL round-trip & timeline unit tests
│   │   │   ├── survival/              # CAP-08 §6.11 PoE2-Native 4-Profile Survival Matrix
│   │   │   │   ├── mod.rs             # Public survival API, SurvivalInputs & report types
│   │   │   │   ├── math.rs            # Pool depletion, raw hit mitigation, max-hit & binomial quantile
│   │   │   │   ├── profiles.rs        # RedFlashSlam, PackSwarm, SustainedDoT & PinnacleBossCycle
│   │   │   │   └── tests.rs           # 4-profile survival, ES interruption & Runic Ward unit tests
│   │   │   └── geometry.rs, resources.rs, realism.rs, optimize.rs
│   │   ├── examples/phase12_profile.rs # Reproducible `--release` stage & sweep micro-profiler
│   │   └── tests/                     # Phase 1..12 integration, coverage, & innate-slot tests
│   ├── pob2-encyclopedia/             # Offline PoE2 0.5.5 encyclopedia library & CLI
│   ├── pob2-sdk/                      # Typed SDK requests/responses & JSON Schema generator
│   ├── pob2-runtime/                  # Shared wasm32-safe RPC engine, calc, sessions, search, server & clock
│   ├── pob2-cli/                      # `pob2` binary: CLI, transports (stdio/IPC/HTTP+WS), `pob2 ui`
│   │   └── src/cli/                   # CAP-11 argument parsing & one-shot command dispatch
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
│   │       ├── stats.rs               # Skill stat-set JSON, cost types & skill globals
│   │       ├── items.rs               # Item bases, runes/soul cores & liquid emotions
│   │       ├── uniques.rs             # Unique item catalog / overlay stub assembly
│   │       ├── world.rs               # Monsters, constants, quest rewards, config, world & hooks
│   │       └── verify.rs              # Field-by-field parity verification against reference pack
│   ├── pob2-parity/                   # Differential oracle harness & Phase 0..6 parity tests
│   └── pob2-trace/                    # `@spec` traceability linter
├── sdk/ts/                            # TypeScript/JS client SDK & Node test suite
├── ui/                                # Reference & Testing UI (CAP-13), SDK-only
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
├── fixtures/                          # Character fixtures (`moonlaif`, archetypes) & oracle snapshots
├── packs/                             # Gitignored compiled `.pack` bundles (local build/dev)
└── tools/
    ├── ci/test-no-pack.sh             # Cross-OS pack-free CI test runner
    ├── oracle/                        # Quarantined offline Lua oracle runner
    └── pack-exporter/                 # Offline IR exporter
```
