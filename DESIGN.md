# pob2-core (Rust Rewrite) — High-Level Design

## 1. Vision & Motivation

Path of Building 2 (PoB2) carries over a decade of Path of Exile 1 desktop GUI architecture: a single-threaded Lua runtime, global mutable state, dynamic string-keyed hash tables, and full-environment reconstruction on every hypothetical change. Even when stripped of its GUI and wrapped headlessly, that legacy engine takes several seconds to boot, 10–30 ms to evaluate a single passive point, and 17–40 seconds to run a full passive tree Node Power sweep on a 4-core machine.

This branch starts a **ground-up Rust rewrite** of `pob2-core`: a standalone, deterministic, multi-threaded Path of Exile 2 calculation engine, library, and agent-first CLI.

Instead of shipping a monolithic desktop interface, `pob2-core` is designed from day one for **AI agents and programmatic tooling** to query, reason about, optimize, and explain builds in real time—leaving any visual UI to be generated dynamically by the caller.

---

## 2. High-Level Goals

1. **Orders-of-Magnitude Speed:** Make build analysis and whole-tree optimization effectively instantaneous—sub-second full-tree sweeps and sub-millisecond what-if queries—so agents can explore multi-step passive, gear, and gem optimizations interactively rather than waiting tens of seconds per question.
2. **Verified Parity Against PoB2:** Treat the existing Lua PoB2 engine (specifically the upstream-plus-Infernal-Legion fork) as an external **differential verification oracle**, never a runtime dependency. Every calculation domain is checked continuously against PoB2 across real builds with explicit numeric tolerances.
3. **Path of Exile 2 Native Architecture:** Model Path of Exile 2's actual systems cleanly from first principles (Spirit, Weapon Set passive splits, Charms, Runes and Soul Cores, Uncut and Support gem rules, Instilled anoints, Spectres, Minions, Infernal Legion, PoE2 ailment and defence formulas) rather than inheriting PoE1 compatibility layers.
4. **Agent-First Ergonomics & Explainability:** Provide structured, self-describing outputs and on-demand calculation breakdowns showing *why* any stat has its value (every contributing modifier and source), enabling agents to diagnose bottlenecks and explain trade-offs accurately.
5. **Zero-Friction Patch Sustainability:** Separate compiled game data from engine logic via a reproducible ingestion pipeline so new PoE2 leagues, tree revisions, skills, uniques, and balance patches can be refreshed without rewriting core calculation logic.
6. **Clean Modularity & Incremental Delivery:** Structure the system around orthogonal capabilities that can be specified, implemented, and verified against the PoB2 oracle in clear vertical slices.

---

## 3. Capabilities

Each capability below maps to a dedicated feature specification to be authored against this design.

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
| **CAP-11** | Agent-First Interfaces (Library, CLI & Server) | Embeddable Rust library, standalone JSON CLI, persistent warm daemon/RPC interface, and structured search/inspection commands. |
| **CAP-12** | Differential Oracle Parity & Performance Harness | Automated cross-validation against the legacy Lua PoB2 engine across real builds, tolerance reporting, and regression benchmarks. |

### CAP-01 — Game Data Ingestion & Compiled Data Pack
- Ingest static PoE2 game data from upstream PoB2 data sources (and/or extracted game tables): passive tree versions, classes and ascendancies, base item types, uniques, modifier pools (item, jewel, flask, charm, rune, corrupted, veiled, essence), gems and active/support skill definitions, minion and spectre templates, bosses and world areas, and stat descriptions.
- Validate, normalize, and compile raw data into a compact, versioned local data pack optimized for near-instant startup and low memory footprint.
- Support multiple passive tree versions cleanly so older builds remain loadable alongside the current league patch.
- Provide a repeatable update workflow that highlights schema changes, newly introduced mod phrasings, or unparsed entries whenever upstream game data updates.

### CAP-02 — Build Model, Import & Export
- Define a clean, immutable-friendly canonical build document covering character class, ascendancy, level, passive allocations (including Weapon Set splits), equipped items and item sets, flasks/charms, socket groups/gems/spectres, and configuration state.
- Import builds from PoB2 XML exports, compressed PoB2 share codes, and GGG Character API JSON snapshots.
- Export modified builds back to PoB2-compatible XML and share codes so changes made by an agent can be opened directly in PoB2 or shared with other players.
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
- Support bounded/filtered sweeps (by path depth, node type, stat keyword, or already-allocated refund candidates) and lay a clean foundation for higher-level agent searches (multi-point tree optimization, anoint ranking, support gem ranking, and gear upgrade comparison).

### CAP-10 — Build Configuration & Combat Context
- Support PoE2 combat context configuration: enemy level, boss/pinnacle presets, enemy resistances/armour/ailment thresholds, player/minion charges, active flasks and charms, enemy debuffs/curses/exposure/ailments, active minion/spectre counts, situational states (moving, low life, recently hit/killed, etc.), and party buffs.
- Allow temporary per-query context overrides (e.g., comparing mapping vs. pinnacle boss numbers) without mutating the loaded build state.

### CAP-11 — Agent-First Interfaces (Library, CLI & Server)
- Expose a clean, idiomatic Rust library crate usable directly by downstream tools, web backends, or future GUIs.
- Ship a single standalone CLI binary providing structured, stable JSON output for build inspection, summaries, breakdowns, skill group management, search (nodes, gems, items, mods), what-if deltas, Node Power sweeps, real tree/build mutations, and build export.
- Provide a lightweight persistent server/RPC mode (over standard I/O and local Unix socket) that holds warm loaded builds in memory for rapid iterative agent sessions, with clean error taxonomy and self-test diagnostics.
- Keep outputs concise, schema-versioned, and predictable so agents never have to scrape human-formatted text.

### CAP-12 — Differential Oracle Parity & Performance Harness
- Maintain an automated test and benchmarking harness that runs identical builds and queries through both the Rust engine and the legacy Lua PoB2 (`il-full`) oracle.
- Anchor parity verification on real, non-trivial PoE2 builds—starting with the lvl 97 `moonlaif` Lich/Spectre/Infernal Legion build and expanding across attack, spell, ailment, ES/evasion/armour, dual-weapon-set, and minion archetypes.
- Enforce explicit per-metric numeric tolerances (exact integer matches where discrete, tight relative tolerances for floating-point outputs), report any unparsed mods or divergences transparently, and track latency/throughput budgets over time on reference hardware.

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
1. **Pure Rust Runtime:** Stable Rust toolchain with zero runtime dependency on Lua, LuaJIT, Python, or legacy PoB2 binaries. The legacy PoB2 fork exists strictly as an offline data source and verification oracle.
2. **Strict Determinism:** Identical build input, configuration, and data pack version must always produce identical results regardless of thread count, parallel sharding order, or prior queries in a session.
3. **Immutable / Layered State:** No hidden global singletons or in-place mutation during hypothetical evaluations; concurrent queries and parallel sweeps must share read-only base state safely without locks on the hot path.
4. **Offline Core:** All parsing, loading (from local input), calculation, and optimization must operate strictly offline with zero network calls. Any external fetching (upstream data sync, GGG profile download) is isolated to explicit opt-in tools.
5. **Truthful Diagnostics (No Silent Fudging):** Unrecognized mods, unsupported mechanics, or known divergences from PoB2 must be surfaced explicitly in structured diagnostics—never silently ignored or approximated to hide test failures.
6. **Explainability by Design:** Provenance tracking must be built into the modifier and calculation architecture from the start (zero-cost or near-zero-cost when disabled, complete attribution when requested).
7. **Clean Licensing & Attribution:** Respect upstream Path of Building (PoE2) and Grinding Gear Games data boundaries; keep extracted game data cleanly separated from original Rust engine source.

### Explicit Non-Goals
- **No Desktop GUI:** No windowing, tree canvas rendering, or interactive form UI.
- **No PoE1 Backwards Compatibility:** Do not carry Path of Exile 1 mechanics, trees, or workarounds into the engine.
- **No Built-In Trade Scraping or Live Market Integration:** Trade site queries and pricing belong to external tools/agents built on top of `pob2-core`.
- **No Speculative Premature Micro-Optimization Before Correctness:** Clean data-oriented design and parallelism should naturally achieve the performance targets; avoid unsafe code unless profiling demonstrates an unambiguous need.

---

## 6. Workflow & Review Gate

1. **High-Level Design (this document):** Defines vision, goals, capabilities (`CAP-01` through `CAP-12`), performance targets, and hard constraints—without code.
2. **Feature Specifications:** One detailed specification per capability (`CAP-01` through `CAP-12`), authored directly against this design, defining domain models, invariants, edge cases, interfaces, oracle verification criteria, and phased dependencies.
3. **Human Review Gate:** Both `DESIGN.md` and the full set of feature specifications are committed to this branch and pushed for review before any Rust implementation begins.
