# pob2-core (Rust Rewrite) — High-Level Design

## 1. Vision

Legacy Path of Building 2 (PoB2) is a decade-old, single-threaded Lua desktop app that rebuilds the world on every query (~4–5 s boot, 10–30 ms per passive, 17–20 s full Node Power sweep on 4 cores). This branch starts a **ground-up Rust rewrite**: a fast, deterministic, multi-threaded PoE2 calculation engine, **UI/client SDK**, and agent-first CLI—paired with a lightweight **Reference & Testing UI** built on that SDK.

## 2. Goals

1. **Speed:** Sub-millisecond what-if queries and sub-second full-tree sweeps for real-time agent and UI workflows.
2. **Verified Parity:** Use the legacy Lua PoB2 (`il-full`) fork strictly as an offline **differential oracle**, never a runtime dependency.
3. **PoE2-Native Model:** Model PoE2 mechanics cleanly (Spirit, Weapon Sets, Charms, Runes/Soul Cores, Uncut/Support gems, Instilled anoints, Spectres, Infernal Legion, and multi-skill **Auto-Combos + custom APLs**) with zero PoE1 baggage.
4. **UI SDK & Agent Ergonomics:** Ship a typed SDK, structured JSON/RPC, tree geometry, live hover diffs, and stat provenance breakdowns so anyone can build custom UIs or agent tools on top.
5. **Effortless Cross-Platform Install:** Self-contained native installs on Windows, Linux, and macOS (`x86_64` & `ARM64`) with zero external runtimes.
6. **Patch Sustainability & Phased Delivery:** Reproducible offline game-data compilation and vertical-slice parity gates backed by a lightweight testing UI.

## 3. Capabilities

Each capability maps 1-to-1 to a specification in `docs/specs/`.

| ID | Capability | Scope |
|---|---|---|
| **CAP-01** | Game Data Ingestion & Compiled Data Pack | Offline pipeline extracting and normalizing PoB2/PoE2 static data into a fast, versioned multi-tree data pack with coverage diffing. |
| **CAP-02** | Build Model, Import & Export | Canonical immutable build document with lossless PoB2 XML, share-code, GGG Character API JSON, and GGG Build Planner `.build` JSON import/export. |
| **CAP-03** | Modifier System & Mod Text Parser | Typed, interned modifier algebra (PoE2 stacking, conversions, conditions) and pre-compiled/cached mod text parser with source attribution. |
| **CAP-04** | Passive Tree Graph, Pathfinding & Jewels | Tree topology, Weapon Set I/II splits, shortest paths, orphan dependencies, Instilled anoints, radius/Time-Lost, Sinister-socket/Split-Personality, and timeless jewels. |
| **CAP-05** | Items, Equipment, Runes, Flasks & Charms | Dual Weapon Sets, local vs. global item math (incl. Runic Ward), quality/corruption, socketed Runes/Soul Cores/Idols/Legacy Runes, Transcendent Limbs, flasks, charms, requirements, and swaps. |
| **CAP-06** | Skills, Supports, Triggers & Resources | Active/support scaling, eligibility, Spirit reservations, Mana/Life costs, weapon-set bindings, buffs/auras/curses, and triggered skills. |
| **CAP-07** | Minions, Spectres & Multi-Actor Simulation | First-class minion/spectre/companion/totem/mirage actors, stat inheritance, and Infernal Legion self-burn + ignite-aura actors. |
| **CAP-08** | Core Calculation Engine & Breakdowns | Multi-stage offence, ailments, defence/EHP, and multi-actor Full DPS pipeline with on-demand stat provenance breakdowns. |
| **CAP-09** | Incremental What-If & Parallel Sweeps | Immutable snapshots + lightweight overlays for sub-ms deltas and parallel sharded Node Power, path-efficiency, and upgrade sweeps. |
| **CAP-10** | Build Configuration & Combat Context | Enemy/boss/pinnacle presets, combat toggles, charges, flasks/charms, ailments, debuffs, minion counts, and per-query overrides. |
| **CAP-11** | Interfaces, UI SDK & Cross-Platform Distribution | Rust crate, WASM/TypeScript UI SDK, CLI, portable warm server (stdio/socket/named pipe/loopback HTTP), and Win/Linux/macOS installs. |
| **CAP-12** | Differential Oracle Parity & Benchmarks | Automated Lua PoB2 oracle diffs (anchored on `moonlaif` + archetypes), cross-platform determinism checks, and perf budgets. |
| **CAP-13** | Reference & Testing UI | Lightweight cross-platform UI built strictly on the CAP-11 SDK for visual testing, tree/Node Power heatmaps, breakdowns, and parity diffs. |

### 3.1 PoE2 Combo Engine: Auto-Combos & Custom APLs (Phase 10)

Unlike PoE1's single-skill scaling, PoE2 (especially heading into 1.0) is fundamentally **combo-centric**: builds pair setup/generator skills with payoff/spender skills or independent actors (e.g. casting *Frost Bomb* for Cold Exposure + *Pain Offering* + Weapon Set II curses while minions attack at 100% uptime; *Armour Break → Consume Broken Armour*; *Gas Cloud → Detonator*; *Flame Wall* + projectiles; *Tempest Bell*; *Infusions*, *Charges*, *Seals*, and *Combo* counters). Evaluating a skill "in a vacuum" with static checkboxes misses uptime, action-time opportunity cost, state consumption, and the real DPS value of setup supports.

Alongside **Static PoB2 Mode** (the default for Phases 0–8 oracle parity), `pob2-core` adds a deterministic **Combo & Action Priority List (APL)** layer (CAP-08 §6.10, Phase 10):

- **Auto-Combos:** Automatically infers the build's Producer → Consumer skill graph from its equipped gems, supports, and Weapon Sets (exposure, curses, offerings, broken armour, grounds/clouds, bells, charges, infusions, weapon swaps) and synthesizes a default priority rotation with zero manual checkbox hunting.
- **Custom APLs:** Lets players and AI agents author, share, and prove their own deterministic **Action Priority Lists** (priority-ordered `skill if <condition>` rules over cooldowns, debuff/buff timers, charges/infusions/seals/broken-armour/combo states, and weapon sets) evaluated analytically over a bounded combat window using our fast CAP-09 `BaseSnapshot` + `Overlay` engine.
- **True Combo Attribution & What-Ifs:** Reports **Sustained Rotation DPS**, **Burst Window DPS**, action-time budget & uptime, and **per-skill combo attribution** (*direct DPS* vs. *enabled DPS contributed to other skills/minions*), so upgrading a support gem on *Frost Bomb* or *Pain Offering* reflects its true net combo gain across the whole build.

### 3.2 Beyond-PoB1 PoE2-Native Realism Layer (Phase 10)

Guided by our verified `0.5.5` game-data audit ([POE2-BEYOND-POB-AUDIT.md](POE2-BEYOND-POB-AUDIT.md)), Phase 10 layers four deterministic PoE2-native models on top of Static PoB2 parity (zero Monte Carlo RNG, zero PoB1 baggage):

- **Hit Geometry & True Ailment Buildup:** Data-driven `TargetScenario` (`SingleBoss`, `BossPlusAdds`, `PackClear(N)`) + `HitGeometry` (*Split*, *Chain*, *Fork*, *Multishot*, *Payload*, *Spell Cascade*, *Tempest Bell* echoes), plus cumulative **Flammability** (`TimeToIgnite`), **Light Stun** (`min 15%`, `ratioScale 58`, `+50%` melee/phys), poise escalation cycles, and Bleed ES-blocking (`TimeToStripES`).
- **True Cadence & Resource Economy:** Unified `SkillCadenceSpec` (Crossbow reload + `300 ms` ammo-switch, cooldown charges, optimal channel release stage, Combo counters) paired with analytical **Time-to-OOM**, **Sustainable DPS**, `resource_deficit` Red Flag, and `0.5.5` Remnants (**Mana Remnants**, **Life Remnants**, **Remnants of Kalguur**, *Meditate* ES overflow).
- **4-Profile PoE2 Survival Matrix (Replacing Single-Scalar PoB1 `TotalEHP`):** Deterministic `< 0.5 ms` evaluation across **(1) `RedFlashSlam`** (`Evasion = Block = 0%`, dual-bound Deflect, Armour collapse), **(2) `PackSwarm`** (entropy hit rate, **ES recharge interruption** whenever `Δt_hit < 4.0 s` vs uninterruptible `5%/s` Runic Ward, 99th-percentile 1-second burst), **(3) `SustainedDoT`** (Ele `1×` ES, Chaos `2×` ES, Poison `100%` ES bypass, Bleed), and **(4) `PinnacleBossCycle`** (chip + degen + periodic red-flash slams → 2-slam recovery stability).

## 4. Performance Targets (4-Core Intel N150, Full Endgame Build)

| Operation | Legacy Lua PoB2 (v0) | Rust Target |
|---|---|---|
| Cold startup + data pack load | 3.8–5.7 s | < 100 ms |
| Build load (XML / share code / GGG JSON) | 1.6–2.1 s | < 50 ms |
| Warm full summary (player + minion + Full DPS) | 0.6–2 ms (cached) / 65 ms (recalc) | < 5 ms (fresh recalc) |
| Single-node / single-item what-if delta | 9–30 ms | < 0.5 ms |
| Full passive tree Node Power sweep (4 cores, Full DPS) | 17–20 s | < 500 ms (stretch < 200 ms) |
| Bounded Node Power sweep (depth ≤ 5, 4 cores) | 1–4 s | < 50 ms |

## 5. Constraints & Non-Goals

- **C1 — Pure Cross-Platform Rust, Zero External Runtime:** Stable Rust with no Lua, LuaJIT, or Python at runtime (legacy PoB2 is offline oracle/data-source only). Core execution is strictly offline, separates extracted game data from engine source, and installs cleanly on Windows, Linux, and macOS (`x86_64` & `ARM64`).
- **C2 — Deterministic, Lock-Free Immutable State:** Identical inputs and data pack produce bit-identical results across OS, thread count, shard order, and session history. Hypotheticals never mutate base state; parallel sweeps share read-only snapshots lock-free.
- **C3 — Transparent, Verifiable Semantics:** Provenance tracking is built in (near-zero cost when off, full attribution when requested). Unparsed mods, unsupported mechanics, and oracle divergences always surface as explicit diagnostics—never silently ignored or fudged.
- **Non-Goals:** No desktop GUI dependencies inside core crates (UIs are thin SDK clients); no PoE1 compatibility; no built-in trade scraping/pricing; no premature `unsafe` micro-optimization.

## 6. Review Gate

`docs/DESIGN.md` and `docs/specs/CAP-01..13` are reviewed and approved on this branch before any Rust implementation begins.
