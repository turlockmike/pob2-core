# pob2-core (Rust Rewrite) — High-Level Design

## 1. Vision & Motivation

Path of Building 2 (PoB2) carries over a decade of Path of Exile 1 desktop GUI architecture: a single-threaded Lua runtime, global mutable state, dynamic string-keyed hash tables, and full-environment reconstruction on every hypothetical change. Even when stripped of its GUI and wrapped headlessly, that legacy engine takes several seconds to boot, 10–30 ms to evaluate a single passive point, and 17–40 seconds to run a full passive tree Node Power sweep on a 4-core machine.

This branch starts a **ground-up Rust rewrite** of `pob2-core`: a standalone, deterministic, multi-threaded Path of Exile 2 calculation engine, **UI/client SDK**, and agent-first CLI—paired with a lightweight **Reference & Testing UI** built on top of that SDK.

`pob2-core` is designed for two primary consumers from day one: **AI agents** querying and optimizing builds programmatically, and **UI builders** crafting bespoke web, desktop, overlay, or agent-generated interfaces without fighting legacy desktop coupling.

---

## 2. High-Level Goals

1. **Orders-of-Magnitude Speed:** Make build analysis and whole-tree optimization effectively instantaneous—sub-second full-tree sweeps and sub-millisecond what-if queries—so both interactive UIs and AI agents can explore multi-step passive, gear, and gem changes in real time.
2. **Verified Parity Against PoB2:** Treat the existing Lua PoB2 engine (specifically the upstream-plus-Infernal-Legion fork) as an external **differential verification oracle**, never a runtime dependency. Every calculation domain is checked continuously against PoB2 across real builds with explicit numeric tolerances.
3. **Path of Exile 2 Native Architecture:** Model Path of Exile 2's actual systems cleanly from first principles (Spirit, Weapon Set passive splits, Charms, Runes and Soul Cores, Uncut and Support gem rules, Instilled anoints, Spectres, Minions, Infernal Legion, PoE2 ailment and defence formulas) rather than inheriting PoE1 compatibility layers.
4. **First-Class UI SDK & Agent Ergonomics:** Ship a clean, well-typed SDK and structured JSON/RPC surface—including tree geometry, live tooltips, incremental edit sessions, and stat provenance breakdowns ("explain why this stat has this value")—so anyone can easily build their own UI or agent workflow on top.
5. **Effortless Cross-Platform Installation:** Run natively as a self-contained Rust installation on every platform where players play Path of Exile 2 (Windows, Linux, macOS on x86_64 and ARM64) with zero external runtimes or complex setup.
6. **Patch Sustainability & Incremental Delivery:** Separate compiled game data from engine logic via a reproducible ingestion pipeline, and deliver capabilities in independently verified vertical slices backed by both automated oracle checks and a lightweight testing UI.

---

## 3. Capabilities

Each capability below maps to a dedicated feature specification under `docs/specs/`.

| ID | Capability | Summary |
|---|---|---|
| **CAP-01** | Game Data Ingestion & Compiled Data Pack | Offline pipeline extracting and normalizing PoE2 static game data into a fast, versioned local data pack. |
| **CAP-02** | Build Model, Import & Export | Canonical internal build representation with bidirectional PoB2 XML, share-code, and GGG Character API JSON support. |
| **CAP-03** | Modifier System & Mod Text Parser | Typed, indexed modifier algebra and deterministic natural-language parser translating game text into attributed modifiers. |
| **CAP-04** | Passive Tree Graph, Pathfinding & Jewels | Passive tree topology, dual Weapon Set allocations, shortest-path and dependency validation, anoints, radius, cluster, and timeless jewels. |
| **CAP-05** | Items, Equipment, Runes, Flasks & Charms | Slot resolution, local vs. global item math, quality/corruption, socketed Runes/Soul Cores, flasks, charms, requirements, and swap overrides. |
| **CAP-06** | Skills, Supports, Triggers & Resources | Active/support gem scaling, support eligibility, Spirit reservation, Mana/Life costs, weapon-set bindings, buffs/auras/curses, and triggered/meta skills. |
| **CAP-07** | Minions, Spectres & Multi-Actor Simulation | First-class minion/spectre/totem/mirage actors with stat inheritance and multi-actor effects, including Infernal Legion ignite-aura semantics. |
| **CAP-08** | Core Calculation Engine & Provenance Breakdowns | Multi-stage offence, ailment, defence, EHP, and Full DPS calculations with structured stat provenance breakdowns. |
| **CAP-09** | Incremental What-If & Parallel Optimization Sweeps | Layered copy-on-write state for sub-millisecond deltas and multi-core full-tree Node Power, path-efficiency, and upgrade sweeps. |
| **CAP-10** | Build Configuration & Combat Context | Enemy/boss presets, situational combat toggles, charges, ailments, debuffs, active counts, and per-query context overrides. |
| **CAP-11** | Interfaces, UI SDK & Cross-Platform Distribution | Embeddable Rust library, typed UI/client SDK (native/WASM/local RPC), standalone CLI, portable warm server, and easy Windows/Linux/macOS install. |
| **CAP-12** | Differential Oracle Parity & Performance Harness | Automated cross-validation against the legacy Lua PoB2 engine across real builds, tolerance reporting, and regression benchmarks. |
| **CAP-13** | Reference & Testing UI | Lightweight cross-platform UI built strictly on top of the CAP-11 SDK for interactive testing, tree/Node Power visualization, and parity inspection. |

### CAP-01 — Game Data Ingestion & Compiled Data Pack
- Ingest static PoE2 game data from upstream PoB2 data sources (and/or extracted game tables): passive tree versions, classes and ascendancies, base item types, uniques, modifier pools (item, jewel, flask, charm, rune, corrupted, veiled, essence), gems and active/support skill definitions, minion and spectre templates, bosses and world areas, and stat descriptions.
- Validate, normalize, and compile raw data into a compact, versioned local data pack optimized for near-instant startup and low memory footprint.
- Support multiple passive tree versions cleanly so older builds remain loadable alongside the current league patch.
- Provide a repeatable update workflow that highlights schema changes, newly introduced mod phrasings, or unparsed entries whenever upstream game data updates.

### CAP-02 — Build Model, Import & Export
- Define a clean, immutable-friendly canonical build document covering character class, ascendancy, level, passive allocations (including Weapon Set splits), equipped items and item sets, flasks/charms, socket groups/gems/spectres, and configuration state.
- Import builds from PoB2 XML exports, compressed PoB2 share codes, and GGG Character API JSON snapshots.
- Export modified builds back to PoB2-compatible XML and share codes so changes made by an agent or custom UI can be opened directly in PoB2 or shared with other players.
- Surface explicit, structured diagnostics for any unrecognized item, gem, passive, or format quirk encountered during import rather than silently dropping data.

### CAP-03 — Modifier System & Mod Text Parser
- Represent all character and actor modifiers as strongly typed, interned/indexed entries rather than dynamic string maps, supporting PoE2 stacking semantics: flat/base, increased/reduced, more/less, overrides, boolean flags, damage conversions, gained-as-extra, conditional predicates, per-stat multipliers, and damage/skill/actor tag filtering.
- Deterministically parse natural-language PoE2 modifier lines (from passives, items, jewels, gems, flasks, charms, and runes) into typed modifiers, pre-compiling static data at pack-build time and caching dynamic item parses.
- Preserve source attribution on every modifier (which node, item slot, gem, rune, or config flag produced it) with negligible overhead when breakdowns are disabled.
- Explicitly track and report any unparsed modifier lines so missing coverage is always visible to users, agents, and tests.

### CAP-04 — Passive Tree Graph, Pathfinding & Jewels
- Model the full PoE2 passive tree topology including class starts, ascendancy sub-trees, normal/notable/keystone/jewel-socket nodes, mastery/attribute travel selections, and Weapon Set I / II split allocations.
- Compute reachability, shortest paths from the current allocation frontier, path point costs, and dependency trees (which nodes become orphaned if a node is refunded) rapidly and deterministically.
- Support Instilled/anointed notables and passive-granting items/ascendancies.
- Model jewel sockets and jewel mechanics that alter the tree itself: radius-based node modifiers and transformations, cluster/sub-tree extensions, and Timeless jewel node replacements/additions.

### CAP-05 — Items, Equipment, Runes, Flasks & Charms
- Resolve all PoE2 equipment slots including dual Weapon Sets (main-hand/off-hand pairs), armour pieces, jewellery, flasks, and charms.
- Accurately separate local item modifiers (affecting base weapon damage, critical strike chance, attack speed, armour, evasion, energy shield, block, quality) from global character modifiers.
- Support PoE2-specific item systems: socketed Runes and Soul Cores (including slot-dependent effects), corruption implicits, enchants, and quality scaling.
- Evaluate attribute and level requirements across items and gems, and support non-destructive hypothetical item swaps, crafting edits, and rune replacements.

### CAP-06 — Skills, Supports, Triggers & Resources
- Resolve socket groups, active skills, support gems, item-granted skills, and weapon-set skill assignments, including gem level and quality progression tables.
- Enforce support gem eligibility rules and skill-part/stage selection.
- Compute Spirit reservations, Mana/Life costs, cooldowns, cast/attack times, and reservation budgets accurately.
- Model skill-provided buffs, auras, heralds, curses, marks, debuffs, banners, and triggered/meta skills (such as cast-on-trigger setups) with clear coupling rules between skills.

### CAP-07 — Minions, Spectres & Multi-Actor Simulation
- Treat minions, spectres, totems, companions, and mirages as first-class actors rather than ad-hoc special cases bolted onto player stats.
- Model monster/spectre base templates, level scaling, player-to-minion stat inheritance rules, minion-specific supports, and minion defensive/offensive stats.
- Support multi-actor interactions and derived aura/burn actors cleanly—specifically including Infernal Legion's minion self-damage and enemy ignite-aura actor behavior—so minion and burn-aura builds match PoB2 accurately.
- Support multiple active minion/spectre groups simultaneously within Full DPS calculations.

### CAP-08 — Core Calculation Engine & Provenance Breakdowns
- Execute a clean, staged, deterministic calculation pipeline covering:
  - Attributes, Spirit, Life, Mana, Energy Shield, and resource pools/reservations.
  - Offence: hit damage across damage types, conversion and gained-as-extra chains, critical strikes, accuracy and hit chance, attack/cast speed, penetration, exposure, culling, ailments (ignite, bleed, poison, shock, chill, freeze, electrocute, etc.), and damage-over-time skills.
  - Defence & Survivability: armour, evasion, energy shield, block, elemental/chaos resistances and caps, physical damage reduction, maximum hit taken per damage type, recovery/regen/leech/recharge, and Effective HP (EHP) under configurable incoming hit profiles.
  - Full DPS: multi-skill and multi-actor combined DPS roll-ups (respecting non-stacking ailment maximums, stacking DoTs, actor counts, and Infernal Legion actors).
- Support an optional provenance/breakdown mode that returns the exact inputs, multiplier buckets, and contributing sources behind any requested stat.

### CAP-09 — Incremental What-If & Parallel Optimization Sweeps
- Architect calculation state around immutable base snapshots and lightweight overlay deltas so evaluating a single passive node, item swap, rune swap, gem change, or config toggle reuses all unchanged base work instead of rebuilding the entire build environment.
- Deduplicate equivalent candidates (for example, passive travel nodes with identical effective modifiers) before evaluation.
- Execute full-tree Node Power sweeps (single-node value, full-path value, value-per-point, offence/defence pairs, or any custom target stat including minion and Infernal Legion metrics) in parallel across all available CPU cores.
- Support bounded/filtered sweeps (by path depth, node type, stat keyword, or already-allocated refund candidates) and lay a clean foundation for higher-level agent and UI searches (multi-point tree optimization, anoint ranking, support gem ranking, and gear upgrade comparison).

### CAP-10 — Build Configuration & Combat Context
- Support PoE2 combat context configuration: enemy level, boss/pinnacle presets, enemy resistances/armour/ailment thresholds, player/minion charges, active flasks and charms, enemy debuffs/curses/exposure/ailments, active minion/spectre counts, situational states (moving, low life, recently hit/killed, etc.), and party buffs.
- Allow temporary per-query context overrides (e.g., comparing mapping vs. pinnacle boss numbers) without mutating the loaded build state.

### CAP-11 — Interfaces, UI SDK & Cross-Platform Distribution
- Expose a clean, idiomatic Rust library crate usable directly by native applications, web backends, or WebAssembly builds.
- Ship an ergonomic **UI & Client SDK** (typed client surface, schema-versioned contracts, and UI-ready primitives such as passive tree geometry/coordinates/edges, live hover what-if diffs, incremental edit/undo sessions, search, and breakdown trees) so developers and agents can easily build web, desktop, or overlay UIs on top without re-implementing protocol plumbing.
- Ship a single standalone CLI binary providing structured, stable JSON output for one-shot commands and a warm persistent local server supporting cross-platform transports (standard I/O, local loopback HTTP/JSON-RPC, and OS-native IPC such as Unix domain sockets and Windows named pipes).
- Provide easy, self-contained installation across every platform where PoE2 is played (**Windows, Linux, and macOS** on x86_64 and ARM64) with zero external runtimes, bundled or auto-discoverable data packs, and built-in self-test diagnostics.

### CAP-12 — Differential Oracle Parity & Performance Harness
- Maintain an automated test and benchmarking harness that runs identical builds and queries through both the Rust engine and the legacy Lua PoB2 (`il-full`) oracle.
- Anchor parity verification on real, non-trivial PoE2 builds—starting with the lvl 97 `moonlaif` Lich/Spectre/Infernal Legion build and expanding across attack, spell, ailment, ES/evasion/armour, dual-weapon-set, and minion archetypes.
- Enforce explicit per-metric numeric tolerances (exact integer matches where discrete, tight relative tolerances for floating-point outputs), report any unparsed mods or divergences transparently, verify cross-platform determinism across Windows/Linux/macOS CI targets, and track latency/throughput budgets over time.

### CAP-13 — Reference & Testing UI
- Provide a lightweight, cross-platform visual UI built **strictly on top of the CAP-11 SDK** (with zero GUI dependencies inside the core engine crates).
- Enable hands-on visual testing and verification: importing builds (XML, share code, GGG JSON), inspecting the interactive passive tree with live hover what-if tooltips and Node Power heatmaps, browsing equipped items/skills/minions/config, drilling into stat provenance breakdowns, and inspecting side-by-side PoB2 oracle diffs and diagnostics.
- Serve simultaneously as the project's human verification tool and as a clean, working reference implementation demonstrating how third-party UI builders consume the SDK.

---

## 4. Performance Targets

Measured on reference low-power hardware (4-core Intel N150 under Linux/WSL2) on a full endgame character (~130 allocated passives, full gear, multiple skill groups, minions/Full DPS enabled):

| Operation | Legacy Lua PoB2 (`pob2-core` v0) | Rust Target |
|---|---|---|
| Cold process startup + data pack load | 3.8–5.7 s | < 100 ms |
| Load build (XML / share code / GGG JSON) | 1.6–2.1 s | < 50 ms |
| Warm full build summary (player + minion + Full DPS) | 0.6–2 ms (cached) / 65 ms (recalc) | < 5 ms (fresh recalc) |
| Single-node / single-item what-if delta | 9–30 ms | < 0.5 ms |
| Full passive tree Node Power sweep (4 cores, Full DPS) | 17–20 s | < 500 ms (stretch: < 200 ms) |
| Bounded Node Power sweep (depth ≤ 5, 4 cores) | 1–4 s | < 50 ms |

---

## 5. Hard Constraints & Non-Goals

### Architectural Constraints
1. **C1 — Pure Cross-Platform Rust, Zero External Runtime:** Built on stable Rust with zero runtime dependency on Lua, LuaJIT, Python, or legacy PoB2 binaries (the legacy fork is strictly an offline data source and verification oracle). Core calculation, import, and sweeps operate strictly offline (external fetching belongs to explicit sync tools), keep extracted game data cleanly separated from original engine source, and install effortlessly across Windows, Linux, and macOS (x86_64 and ARM64).
2. **C2 — Deterministic, Lock-Free Immutable State:** Identical build input, configuration, and data pack version must always produce bit-identical outputs regardless of OS, thread count, parallel sharding order, or prior queries in a session. Hypothetical evaluations never mutate base state; concurrent queries and parallel sweeps share read-only snapshots safely without hot-path locking.
3. **C3 — Transparent, Verifiable Semantics:** Provenance/explainability is a first-class invariant built into modifiers and calculation stages (near-zero cost when off, full source attribution when requested). Unrecognized mods, unsupported mechanics, or known divergences from PoB2 are always surfaced explicitly in structured diagnostics—never silently dropped or fudged.

### Explicit Non-Goals
- **No Monolithic Desktop GUI in the Core Engine:** The core calculation crate and CLI remain strictly headless with zero GUI/windowing dependencies. Visual UIs—including the lightweight CAP-13 Reference & Testing UI—are thin clients built exclusively on top of the CAP-11 SDK.
- **No PoE1 Backwards Compatibility:** Do not carry Path of Exile 1 mechanics, trees, or workarounds into the engine.
- **No Built-In Trade Scraping or Live Market Integration:** Trade site queries and pricing belong to external tools or custom UIs built on top of `pob2-core`.
- **No Premature Unsafe Micro-Optimization:** Clean data-oriented design and parallelism should naturally achieve the performance targets; avoid unsafe code unless profiling demonstrates an unambiguous need.

---

## 6. Workflow & Review Gate

1. **High-Level Design (`docs/DESIGN.md`):** Defines vision, goals, capabilities (`CAP-01` through `CAP-13`), performance targets, and consolidated constraints—without code.
2. **Feature Specifications (`docs/specs/`):** One detailed specification per capability (`CAP-01` through `CAP-13`), authored directly against this design, defining domain models, invariants, edge cases, interfaces, oracle verification criteria, and phased dependencies.
3. **Human Review Gate:** Both `docs/DESIGN.md` and the full set of feature specifications are committed to this branch and pushed for review before any Rust implementation begins.
