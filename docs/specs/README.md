# pob2-core (Rust) — Feature Specifications

Status: **Active implementation** (Phases 0–6 landed; Phases 7–10 roadmap active; see [docs/DESIGN.md](../DESIGN.md) §6).

Each spec maps 1-to-1 to a capability in [docs/DESIGN.md](../DESIGN.md) §3 and cites the consolidated architectural constraints by name: **C1** (Pure Cross-Platform Rust, Zero External Runtime), **C2** (Deterministic, Lock-Free Immutable State), **C3** (Transparent, Verifiable Semantics), DESIGN §5. Domain facts in these specs were checked against the vendored oracle fork (`pob2-core/vendor/PathOfBuilding-PoE2/src`, branch `il-full` = upstream `dev` + Infernal Legion, head `0a0f8e4`) and the `moonlaif` fixtures (`pob2-core/tests/fixtures/`). Where a spec quotes a file, it means that fork checkout.

## 1. Index

| ID | Spec | One-line contract |
|---|---|---|
| CAP-01 | [CAP-01-game-data-ingestion.md](CAP-01-game-data-ingestion.md) | Offline pipeline: PoB2 data + tree versions → versioned, validated, mmap-friendly **Data Pack** with a coverage report. |
| CAP-02 | [CAP-02-build-model-import-export.md](CAP-02-build-model-import-export.md) | Canonical **BuildDoc**; import GGG JSON / PoB2 XML / share code / GGG `.build`; export XML / share code / GGG `.build`; structured diagnostics. |
| CAP-03 | [CAP-03-modifier-system-and-parser.md](CAP-03-modifier-system-and-parser.md) | Typed **Mod** algebra + ModDB queries with PoB rounding semantics; deterministic mod-text parser; unparsed tracking. |
| CAP-04 | [CAP-04-passive-tree-and-jewels.md](CAP-04-passive-tree-and-jewels.md) | Tree graph, Weapon Set I/II allocation, attribute choices, pathing/orphans, Instilled anoints, radius/timeless jewels. |
| CAP-05 | [CAP-05-items-runes-flasks-charms.md](CAP-05-items-runes-flasks-charms.md) | Slots and weapon sets, local vs global item math, Runes/Soul Cores/Idols, flasks, charms, requirements, swaps. |
| CAP-06 | [CAP-06-skills-supports-triggers-resources.md](CAP-06-skills-supports-triggers-resources.md) | Socket groups, gem levels, support eligibility/families, stat sets, Spirit reservation, costs, buffs/curses, triggers. |
| CAP-07 | [CAP-07-minions-spectres-multi-actor.md](CAP-07-minions-spectres-multi-actor.md) | Minion/spectre/companion/totem/mirage actors, level tables, inheritance, Infernal Legion self-burn + ignite actor. |
| CAP-08 | [CAP-08-core-calculation-engine.md](CAP-08-core-calculation-engine.md) | Staged deterministic pipeline: pools, offence, ailments, defence, EHP, Full DPS; provenance breakdowns. |
| CAP-09 | [CAP-09-incremental-whatif-and-sweeps.md](CAP-09-incremental-whatif-and-sweeps.md) | Immutable snapshots + overlays; sub-ms deltas; candidate dedupe; parallel Node Power and upgrade sweeps. |
| CAP-10 | [CAP-10-build-config-and-combat-context.md](CAP-10-build-config-and-combat-context.md) | Config schema (enemy, boss presets, conditions, charges, counts), quest rewards, per-query overrides. |
| CAP-11 | [CAP-11-agent-interfaces-lib-cli-server.md](CAP-11-agent-interfaces-lib-cli-server.md) | Library API, typed UI & Client SDK (Rust / WASM / TypeScript) with tree layout, hover deltas, edit sessions, breakdown trees; `pob2` JSON CLI; warm server (stdio / Unix socket or named pipe / loopback HTTP+WebSocket); Windows/Linux/macOS packaging and pack discovery. |
| CAP-12 | [CAP-12-oracle-parity-and-benchmarks.md](CAP-12-oracle-parity-and-benchmarks.md) | Differential harness against Lua `il-full`, build corpus, tolerance classes, divergence registry, cross-platform determinism lanes, `ParityReport`, perf budgets. |
| CAP-13 | [CAP-13-reference-testing-ui.md](CAP-13-reference-testing-ui.md) | Browser-based testing UI built only on the CAP-11 SDK: build picker, tree canvas with hover deltas and Node Power heatmap, summary, inspectors, breakdowns, parity diff viewer. |

## 2. Capability dependency graph

Arrows read "depends on" (dotted = soft, data-only). The graph is acyclic; CAP-07 and CAP-08 are co-designed (CAP-07 defines actors, CAP-08 runs them) but CAP-07 only consumes CAP-08's per-actor pipeline interface. CAP-13 is a leaf: it depends on CAP-11 alone and nothing depends on it.

```
CAP-01 Data Pack ─────────────────────────────────────────────┐
   ▲            ▲             ▲             ▲                 │
CAP-03 Mods   CAP-02 Build   CAP-10 Config  │                 │
   ▲  ▲  ▲      ▲  ▲  ▲         ▲           │                 │
   │  │  └── CAP-04 Tree ◄──────┤           │                 │
   │  └───── CAP-05 Items ◄─────┤           │                 │
   └──────── CAP-06 Skills ◄── (04, 05, 10) │                 │
                 ▲                          │                 │
             CAP-07 Actors                  │                 │
                 ▲                          │                 │
             CAP-08 Engine ◄── (03..07, 10) │                 │
                 ▲                          │                 │
             CAP-09 Incremental/Sweeps      │                 │
                 ▲                          │                 │
             CAP-11 Interfaces & SDK ◄── (02, 04, 08, 09, 10; 01 search + layout)
                 ▲                 ▲
                 │                 └───────────────┐
             CAP-12 Oracle/Bench                CAP-13 Testing UI (SDK only)
               ◄── (02 corpus, 11 CLI,            ◄┄┄ CAP-12 parity report
                    Lua oracle offline)                (soft, data only)
```

| Spec | Hard dependencies | Soft (test-time) dependencies |
|---|---|---|
| CAP-01 | — | CAP-03 (parse coverage report), CAP-12 (data-pack drift checks) |
| CAP-02 | CAP-01 | CAP-12 (round-trip corpus) |
| CAP-03 | CAP-01 | CAP-12 |
| CAP-04 | CAP-01, CAP-02, CAP-03 | CAP-08 |
| CAP-05 | CAP-01, CAP-02, CAP-03 | CAP-08 |
| CAP-06 | CAP-01, CAP-02, CAP-03, CAP-04, CAP-05, CAP-10 | CAP-08 |
| CAP-07 | CAP-06 (+ CAP-08 per-actor pipeline interface) | CAP-12 |
| CAP-08 | CAP-03, CAP-04, CAP-05, CAP-06, CAP-07, CAP-10 | CAP-12 |
| CAP-09 | CAP-08 | CAP-12 |
| CAP-10 | CAP-01, CAP-02, CAP-03 | — |
| CAP-11 | CAP-01, CAP-02, CAP-04, CAP-08, CAP-09, CAP-10 | CAP-12 (cross-platform lanes), CAP-13 (SDK dogfooding) |
| CAP-12 | CAP-02, CAP-11 | CAP-13 (renders `ParityReport`) |
| CAP-13 | CAP-11 (SDK, loopback transport, `pob2 ui`, embedded bundle) | CAP-12 (`ParityReport` schema, corpus manifest) |

## 3. Implementation phases (vertical slices)

Each phase ends with a **parity gate**: a CAP-12 run on the named builds and metrics with zero unregistered divergences, green on the reference lane **and** on every cross-platform determinism lane (CAP-12 §7.2, README §5.7). Phase N+1 starts only when the gate for phase N is green. Every phase ships through the CAP-11 CLI and SDK so an agent can use it the day it lands, and becomes visible in the CAP-13 Testing UI at the milestone named in the table (CAP-13 §6.7).

| Phase | Slice | Capabilities touched | Parity gate (oracle = Lua `il-full`) |
|---|---|---|---|
| **0 — Skeleton & oracle** | Pack builder for tree `0_5`, bases, uniques, gems, mods (raw IR + compiled pack); BuildDoc + GGG JSON import; `pob2 info/inspect`; oracle snapshot capture for moonlaif; CAP-11 minimal SDK (`capabilities`, loopback WebSocket, schema) and release binaries for all tier-1 targets; **CAP-13 M0 shell** (`pob2 ui`, fixture picker, info/diagnostics, parity report viewer). | 01, 02, 11 (minimal), 12, 13 (M0) | `info` fields match oracle (`Witch`/`Lich`/97, 128 allocated nodes, 10 socket groups); pack coverage report published; zero silent import drops on moonlaif; `info` output byte-identical on all tier-1 lanes; CAP-13 M0 shows moonlaif `info` and the Phase 0 `ParityReport` via the SDK only. |
| **1 — Player pools & defence** | Mod algebra + parser (pack-time cache), tree mods incl. attribute choices and weapon-set conditions, items local/global, runes, quest rewards, base defences; SDK `tree_layout`/`tree_state`/`node_detail`; **CAP-13 M1** (tree canvas, Weapon Set I/II highlight, pools/defence summary, items inspector). | 03, 04, 05, 10, 08 (pools/defence stages), 11, 13 (M1) | moonlaif player: Str/Dex/Int, Life, Mana, ES, Spirit, Armour, Evasion, all resists (exact). |
| **2 — Player offence (single skill)** | Gem levels/quality, support eligibility, stat sets, hit/crit/speed/conversion/pen, ailments (ignite/bleed/poison, chill/shock/freeze buildup); CAP-13 M2 begins (skills/config inspector, main group selector). | 06, 08 (offence), 13 (M2) | moonlaif group 5 (Frost Bomb) `TotalDPS`/`CombinedDPS` = 575.60316666667 (rel 1e-9); one attack and one DoT archetype added to corpus. |
| **3 — Buffs, curses, reservation** | Spirit reservation, costs, auras/heralds/curses/marks/Blasphemy, charges, flasks/charms, exposure. | 05, 06, 10, 08 | moonlaif reservation and curse effects; reserved Spirit/Mana exact. |
| **4 — Minions, spectres, Infernal Legion** | Minion actors, level tables, inheritance, Presence/ally mods, spectre templates, IL self-burn and ignite actor. | 07, 08 | All six moonlaif minion baselines (Life, resists, Armour, Evasion, ES, CombinedDPS, Speed, CritChance) and both `IL_IgniteDPS` values. |
| **5 — Full DPS & EHP** | Multi-group Full DPS roll-up (best-of ailments, counts, cross weapon-set envs), EHP/max-hit, provenance breakdowns; SDK `breakdown_tree` and edit sessions; CAP-13 M2 complete (Full DPS summary, breakdown drill-down, history & export). | 08, 06, 07, 11, 13 (M2) | moonlaif `FullDPS` across groups {4, 8}; `TotalEHP` and per-type max hit within `iterative` tolerance class. |
| **6 — Incremental, Power Report & multi-dimension sweeps** | Snapshots/overlays, delta evaluation, candidate dedupe (Patch 0002 cache key), parallel Node Power & **Full Power Report** (best path + cumulative power along the way), **5-Dimension Scorecard + Red-Flag Constraint Gate** (Damage, Total EHP + Weakest Max Hit, Net Sustain, Unreserved Spirit + Mana Sustain, Speed/Feel + resist-cap / attribute-req / over-reservation red flags on every what-if & item/unique upgrade comparison), bounded sweeps, mutations, server transports (IPC, loopback HTTP/WebSocket), SDK `hover_delta`/`heatmap`/`upgrade`, `pob2-wasm`; **CAP-13 M3** (live hover delta, Node Power heatmap + Power Report, multi-dimension item/unique swap tester, WASM mode). | 09, 11, 13 (M3) | Node Power & Power Report values equal full recalcs per node/path; multi-dimension item/unique swap & batch upgrade benchmarks measured on N150; perf budgets of DESIGN §4 met on the N150; CAP-11 SDK conformance (all transports and WASM byte-identical); CAP-13 hover-to-delta p95 < 50 ms. |
| **7 — Breadth parity, build sharing, CI & third-party UI proof** | Archetype corpus (attack, spell, ailment, ES/evasion/armour, dual weapon set, minion, 0.5 PoE2 mechanics — Runic Ward, PoE2 Mageblood, Deflect/50% Block, Voices/Split Personality, Impale — plus real PoE2 builds sampled from `pob-redux`'s golden corpus and `poe.ninja`), radius/timeless jewels, full native GGG & community build-sharing format support (XML/share-code round-trip + **GGG in-game Build Planner `.build` JSON import & export** via `CAP-02` and `pob2 export --format build` + **PoE2 in-game `Ctrl+C` clipboard item parser** for instant 5-Dimension Scorecard + Red-Flag swap testing + **opt-in thin URL/profile fetcher** for `poe.ninja` / `pobb.in` URLs outside the offline core crate); CAP-13 M4 (corpus browsing, export round-trip view, clipboard item paste); **GitHub Actions cross-OS CI + tier-1 release packaging** (`x86_64` Windows/Linux, `ARM64` macOS/Linux, cross-OS determinism checks, install channels per CAP-11 §10.2); **third-party UI backend swap test** driving `pob-redux`'s Svelte UI on `pob2-core` / `pob2-sdk` (replacing LuaJIT `pob-engine`). | all | Corpus green on every lane; export → PoB2 import → identical oracle outputs; `.build` import/export round-trips cleanly against real GGG / `poe.ninja` `.build` fixtures; raw PoE2 `Ctrl+C` clipboard items parse & evaluate with Scorecard + Red Flags; GitHub CI & CAP-11 clean-image install checks pass on every tier-1 target; `pob-redux` UI loads a build, renders tree/stats/skills/items, and runs Node Power via `pob2-sdk` with zero LuaJIT runtime. |
| **8 — Zero-PoB standalone ingestion, single-file pack & PoB1 baggage purge** | Direct pure-Rust `.ggpk` / `Bundles2` / `.datc64` / `.psg` → `.pack` extractor (day-zero PoE2 patch ingestion with **zero dependency on PoB2** — PoB2 becomes strictly an offline test/comparison oracle, retiring Lua from pack production; pure-Rust **`.csd` stat-description reader** for the ~589 client `.csd` files + standalone versioned **non-PoB unique roll catalog JSON** + standalone semantic tables for `SkillStatMap` / `ModParser` / `ConfigOptions`); fold `parser-rules` & `config-rules` into the zstd-compressed `.pack` (single data file, ~11–12 MB total user install, < 100 ms cold calc startup); **PoB1/PoE1 baggage purge** (guided by `docs/POE2-MECHANICS-ENCYCLOPEDIA.md` & `docs/POE2-BEYOND-POB-AUDIT.md`: strip only verified PoE1-only calc branches — incl. `SpellBlockChance`, dead `pow(0.4)` Shock, PoE1 breaking-Ward `ehp.rs:497`, and Unleash unit-mismatch `offence.rs:1558` — while preserving live/redesigned/1.0 PoE2 mechanics such as Runic Ward, PoE2 Mageblood, and Traps, and promote **weapon/item innate skills** to first-class PoE2 slots in `BuildDoc` & UI so supports survive weapon swaps cleanly while keeping PoB2 XML translation quarantined inside `pob2-model`); documented JSON overlay/authoring format for custom or unreleased skills, supports, uniques, and passives without rebuilding Rust. | 01, 02, 03, 06, 08, 10, 11, 12 | Direct GGG-ingested `.pack` (`.datc64` + `.psg` + `.csd` + standalone unique catalog) builds with zero PoB2 files present and passes the Phase 7 parity gate against PoB2 as comparison oracle; single-file `.pack` opens cold + loads rules in < 100 ms; zero verified PoE1-only calc branches remain; weapon-innate skill swaps preserve supports cleanly; custom JSON skill/unique overlay loads and evaluates cleanly with full provenance. |
| **9 — Agent-accessible PoE2 Encyclopedia tool** | Structured, patch-versioned **PoE2 Mechanics Encyclopedia** exposed as a first-class CLI (`pob2 encyclopedia <query\|topic>`), JSON-RPC/SDK method, and pack-bundled searchable knowledge tool so AI agents and users can query verified PoE2 rules, exact formulas, PoE1-vs-PoE2 differences (preventing PoE1 hallucination), unique/mechanic status (`live`/`redesigned`/`1.0`/`poe1-only`), and direct links to engine stat keys & breakdowns — offline and zero external runtime. | 01, 11, 13 | Deterministic offline JSON/text lookup (< 5 ms), schema-validated SDK & CLI responses, patch-stamped citations, cross-referenced to live pack entities & engine stat keys, and tested via agent-eval refusal/accuracy checks (eliminating PoE1-rule hallucinations). |
| **10 — Complete PoE2 Coverage (Beyond PoB2), Combo/APL Engine, Realism Layer, Optimizer Primitives & Full Build Editor** | Systematic burn-down of every skill, support, unique item, keystone, ascendancy, jewel, and modifier line that legacy PoB2 left red/unparsed or unimplemented: port all remaining skill behavior hooks (e.g. *Flameblast* stage scaling, *Tornado*, triggers, combos, shapeshifting, weapon-innate mechanics, 1.0 Traps/Daggers/Swords), all redesigned & unmodelled PoE2 uniques (e.g. PoE2 *Mageblood* Legacies, *Voices*, *Split Personality*, charm/ward uniques), all unmapped `.datc64` stat IDs, and every remaining mod-parser line — verified against in-game PoE2 ground truth & the Phase 9 Encyclopedia (not limited by PoB2's missing support). **PoE2 Combo & Action Priority List (APL) Engine** (CAP-08 §6.10) + **PoE2-Native Realism Layer** (CAP-08 §6.11, `docs/POE2-BEYOND-POB-AUDIT.md`): auto-inferred Producer → Consumer skill combo graphs + user/agent-authored deterministic APLs, `TargetScenario` + `HitGeometry` (*Split*/*Chain*/*Fork*/*Multishot*/*Payload*/*Tempest Bell*), cumulative **Flammability** & PoE2 **Light Stun**, `SkillCadenceSpec` (Crossbow reloads + `300 ms` ammo-switch, cooldowns, channels), **Resource Economy** (`TimeToOOM`, `SustainableDPS`, `0.5.5` **Mana/Life/Kalguur Remnants**, `resource_deficit` Red Flag), and the **4-Profile PoE2 Survival Matrix** (`RedFlashSlam`, `PackSwarm` w/ ES recharge interruption vs Runic Ward, `SustainedDoT`, `PinnacleBossCycle`). Plus **multi-slot optimizer primitives** (**Optimal Support-Gem 5-Link solver** respecting Lineage 1-per-char & Spirit/Mana; **N-point tree respec swap** refunding worst K → allocating best K) and **full interactive build-editor UI** (from-scratch item/gem/rune/config authoring drawers, APL editor, 4-Profile Survival panel, + one-click `.build`/share-code export). | 01, 03, 04, 05, 06, 07, 08, 09, 10, 12, 13 | Automated pack-wide coverage audit drives unparsed item/unique/tree lines and `unsupported_hooks` across the entire PoE2 catalog to 0 (barring explicitly cosmetic/non-combat lines); every newly supported unique, skill, and support has deterministic unit + in-game-verified parity tests and registered beyond-PoB2 diffs where PoB2 still shows red/0; Auto-Combo/APL, `HitGeometry`, `TimeToOOM`/Remnants, and 4-Profile Survival Matrix are 100% deterministic with verified provenance & tests; 5-link & K-point respec solvers are deterministic and verified; full interactive build creation & `.build`/share-code export works end-to-end in UI. |
| **11 — Maintainability Refactor, Shared Runtime & Mechanical Skill Verification** | Post-green architectural refactoring for long-term developer maintainability (strictly parity-locked with zero regressions): **extract shared `pob2-runtime` crate** unifying duplicated `engine`/`calc`/`sessions`/`search`/`phase6` logic across `pob2-cli`, `pob2-wasm`, and `pob-redux` (single source of truth, zero transport drift); **decompose monolith files** (`offence.rs`, `perform.rs`, `sweep.rs`, `overlay.rs`, `ui/src/app.js`) into focused single-responsibility modules; **modular per-skill / per-mechanic registry** (`crates/pob2-calc/src/mechanics/` & `hooks/` where each complex skill/support/unique owns a small self-contained module carrying its exact PoE2 `0.5.5` in-game description comment, formula, and co-located tests); wire remaining **parsed-but-unconsumed stats** and **unmapped skill/support `.datc64` mechanics** surfaced by the Skill-Description & Stat-Consumption Audit; publish `ARCHITECTURE.md` & `CONTRIBUTING.md` contributor guides; promote **`pob-redux` (Tauri 2 + Svelte 5 on pure-Rust `pob2-core`, zero LuaJIT)** as the daily-driver desktop testing UI with native Realism, Combo/APL + Optimizer, and Encyclopedia panels. | all | Zero parity regressions (100% bit-exact across Phases 0–10 + `pob2-wasm` byte-identity); zero duplicated engine/session/search code between `pob2-cli` and `pob2-wasm`; every large calc/UI monolith split cleanly with `pob2-trace` = 0 violations; every high-impact unconsumed stat and unmapped skill/support mechanic verified against its in-game `0.5.5` description with co-located tests; `pob-redux` desktop UI launches cleanly on `pob2-core` with all native + Phase 10 panels working. |
| **12 — Flamegraph-Driven Performance Optimization** | Profile-guided optimization pass on top of the refactored architecture targeting `DESIGN.md` §4 budgets on the 4-core Intel N150 (strictly bit-identical per C2, verified by `debug_verify` + full parity gate): **interned integer `StatId`** in `pob2-mods` (eliminating hot `String` allocations & map lookups in `ModDB`); provably bit-exact **Opt 3 (`defence` skip)** and **Opt 4 (`minion_offence` reuse)** via `Output` + `ModDB::stats` read tracing; worker-local scratch/arena reuse across parallel sweep threads; `FullDPS` per-group dirty tracking; and zero-copy pack/tree hot paths. | 03, 04, 08, 09, 12 | Idle-CPU N150 benchmarks meet `DESIGN.md` §4 budgets (warm summary `< 5 ms`, single-node `whatif` `< 1 ms`, bounded depth-5 sweep `< 50 ms`, full 3,270-node `FullDPS` sweep `< 300 ms` [stretch `< 200 ms`], cold pack + calc startup `< 75 ms`) with **0 bit-level diffs** vs Phase 11 across Linux, Windows, and `wasm32`. |
| **Final — Parity sign-off** | Patch-refresh drill: rebuild pack from a newer fork commit (or GGG client patch), review coverage diff, re-run corpus. | 01, 12 | Full corpus green on the new pack, on every lane, with only registered divergences. |

## 4. Shared glossary

| Term | Meaning |
|---|---|
| **Data Pack** | Compiled, versioned, read-only binary bundle of all static game data for one game/tree version set (CAP-01). |
| **Raw IR** | Canonical JSON produced by the offline exporter from PoB2's Lua data modules; input to the pack compiler. |
| **Behavior hook** | A named piece of game logic that PoB2 stores as Lua code inside data (e.g. `preDamageFunc` of the `InfernalLegion` skill, skill `statMap` special cases). The pack records the hook id; the Rust engine implements it natively. |
| **BuildDoc** | Canonical, immutable build document (CAP-02). Everything an evaluation needs besides the Data Pack and the query. |
| **Actor** | A stat-bearing entity evaluated by the pipeline: player, minion, spectre, companion, totem, mirage, enemy, or a derived actor (Infernal Legion ignite). |
| **Mod** | One typed modifier: stat id, kind (BASE/INC/MORE/OVERRIDE/FLAG/LIST), value, damage-mode flags, keyword flags, tag predicates, source (CAP-03). |
| **ModDB** | Indexed collection of mods for one actor/skill with a parent chain (skill → actor) and PoB-compatible query semantics. |
| **Source** | Provenance of a mod: tree node, item slot + line, rune, gem, config option, base/intrinsic, buff, derived. |
| **Env** | One fully-resolved evaluation context (actors, active skills, enemy, config) for a given weapon set and main skill. |
| **Output key** | Named calculation result. Rust output keys reuse PoB2's names (`Life`, `TotalDPS`, `CombinedDPS`, `FullDPS`, `TotalEHP`, `IgniteDPS`, …) so CAP-12 diffs are 1-to-1. |
| **Snapshot / Overlay** | Immutable evaluated base state / a small set of edits evaluated against it (CAP-09). |
| **Full DPS** | Roll-up across all socket groups flagged *include in Full DPS*, including minions and derived actors (CAP-08). |
| **Weapon Set I/II** | PoE2's two weapon loadouts. Items, socket groups and passive nodes (allocMode 1/2) can be bound to one set; allocMode 0 nodes apply to both. |
| **Spirit** | PoE2 resource reserved by persistent skills (minions, auras, heralds). Flat reservation; sources include equipment base Spirit and quest rewards. |
| **Oracle** | The legacy Lua engine (`pob2-core` v0 driving the `il-full` fork). Used only offline for verification and data export. |
| **Diagnostic** | Structured record of anything not fully understood or not modelled (see §5.3). |
| **SDK** | The CAP-11 UI & Client SDK: `pob2-sdk` (Rust), `pob2-wasm`, `@pob2/sdk` (TypeScript), all generated from `pob2 schema`. The only interface CAP-13 and third-party UIs use. |
| **Tree layout** | Read-only passive tree geometry (node coordinates, line/arc edges, groups, ascendancy offsets) served by the SDK from the pack; content-addressed by `layout_hash`. |
| **Edit session** | A linear, undoable history of CAP-09 Edits over a build; each revision is an immutable Snapshot; nothing commits to the build until `session_commit`. |
| **Tier-1 target** | A platform every release supports and every determinism gate runs on (§5.7). |
| **Lane** | One CAP-12 cross-platform determinism run on one tier-1 target (or `wasm32`). |
| **ParityReport** | The schema-versioned JSON artifact of a CAP-12 run (`pob2-parity/1`), rendered by CAP-13. |

## 5. Conventions (binding for all specs)

### 5.1 Identifiers
- Passive nodes: tree `skill` hash (integer) scoped by tree version, e.g. `0_5:59`.
- Gems: PoB2 gem metadata id (`Metadata/Items/Gems/SkillGemInfernalLegionSupportThree`); granted effects by effect id (`SupportInfernalLegionPlayerThree`).
- Item bases, uniques, runes: exact display name as in PoB2 data (`Rattling Sceptre`, `Greater Iron Rune`); mods by mod id where known (`LocalIncreasedSpiritAndMana7`).
- Minions/spectres: monster metadata id (`Metadata/Monsters/BogBodies/BogCorpseOneHandAxe`) or PoB2 minion key (`RaisedSkeletonWarriors`).
- Config options: PoB2 config `var` name (`enemyIsBoss`, `conditionLowLife`).

### 5.2 Numbers and rounding
- All math in IEEE-754 binary64. Integers that PoB2 floors/rounds (attributes, Life, resists, reservations) are produced by the same rule at the same pipeline point; each such point is named in CAP-03/CAP-08 ("rounding points"). Reproducing PoB2's rounding is a correctness requirement, not an optimisation.
- Summation order inside a ModDB query is deterministic (insertion order by source rank, then line index), never hash order.

### 5.3 Diagnostics
Every capability reports problems through one shape: `{ code, severity: error|warning|info, cap, subject, message, location?, data? }`.
- `code` is dotted and stable (`import.unknown_base`, `parse.unparsed_line`, `tree.unknown_node`, `skill.unsupported_hook`).
- `error` means the result for the affected subject is not trustworthy; `warning` means modelled with a known gap; `info` is advisory.
- Diagnostics are collected per BuildDoc/evaluation and returned with every result, and UIs display them verbatim. Nothing is dropped silently (C3).

### 5.4 Determinism
Same Data Pack hash + BuildDoc + query ⇒ bit-identical outputs, independent of operating system, CPU architecture, native vs WASM build, transport, thread count, shard order and session history (C2). Any parallel reduction uses a fixed, index-ordered merge. Transcendental math (`pow`, `exp`, `log`, …) uses one portable implementation on every target rather than the platform `libm`, no fused multiply-add is introduced implicitly, and float-to-text output uses one shortest-round-trip algorithm everywhere. CAP-12 §7.2 verifies this on every tier-1 lane.

### 5.5 Parity tolerance classes (used by every spec's acceptance criteria)

| Class | Rule | Typical metrics |
|---|---|---|
| `exact` | Equal after PoB2's own rounding. | Attributes, Life, Mana, ES, Spirit, resists, reservation, counts, levels. |
| `float` | `\|a−b\| ≤ 1e-9 · max(1, \|b\|)` (the bound the v0 harness already enforces). | DPS, average hit, speed, crit chance/multiplier, ailment DPS. |
| `iterative` | `\|a−b\| ≤ 1e-6 · max(1, \|b\|)`. | Outputs of PoB2's iterative solvers (EHP, max hit taken, hits-to-die). |

Loosening any metric requires a divergence-registry entry (CAP-12), never a silent tolerance change.

### 5.6 Spec format
Each spec has: Mapping to DESIGN, Goals, Non-goals, Domain model, Contracts, Behavioural rules, Edge cases, Diagnostics, Dependencies, Verification and parity acceptance. Specs describe behaviour and data contracts in prose and tables; none contains implementation code. Constraints are cited as C1/C2/C3 (DESIGN §5).

### 5.7 Platforms (tier-1 targets)

| OS | Architectures | Binary form | Notes |
|---|---|---|---|
| Windows 10/11 | x86_64, ARM64 | static-CRT `.exe` | named-pipe IPC; no redistributable |
| Linux | x86_64, ARM64 | statically linked executable | Unix-socket IPC; no glibc version floor; WSL2 is the reference host |
| macOS 12+ | x86_64 (Intel), ARM64 (Apple silicon) | signed, notarized executable (also universal) | Unix-socket IPC |

Every release ships all six; every phase gate runs the CAP-12 determinism lanes on all six plus `wasm32`. Performance budgets gate only on the reference host (4-core Intel N150, Linux under WSL2); other targets report.

### 5.8 Traceability
Every function and test in the repository cites the spec requirement it implements or verifies, so the chain Code → Test → Spec → DESIGN is machine-checked. `pob2-trace` (`cargo run -p pob2-trace -- --root .`) enforces it and exits non-zero on any violation; `--report PATH` writes the JSON traceability matrix (DESIGN capability → spec → anchor → code functions and tests).
- **Tag:** a comment immediately above the function (Rust `//` or `///`, JavaScript `//` or `/** */`, Python `#`, Lua `--`) containing `@spec <anchor>[, <anchor>…]`.
- **Anchors:** `CAP-NN#N` and `CAP-NN#N.M` name spec section headings; `CAP-NN#N.K` and `CAP-NN#N.M.K` name item K of a numbered list inside that section; `README#N.M` names these conventions. A bare `CAP-NN` is not an anchor.
- **Kinds:** a *test* is a Rust `#[test]` fn, a JavaScript `test(…)` case, a Python `test_*`/`check_*` function in `selftest.py`, or a Lua `test_*` function; a *test helper* is any other function in test-only scope (`#[cfg(test)]`, Rust `tests/`, JavaScript `test/`, `selftest.py`); everything else is *code*.
- **Scope:** Rust in `crates/`, JavaScript in `sdk/` and `ui/`, Python and Lua in `tools/`; `vendor/`, `target/`, `packs/`, `artifacts/`, `node_modules/` and the `ui/dist/` build copy are skipped.

1. **Design ↔ Spec:** every capability in DESIGN §3 has exactly one `docs/specs/CAP-NN-*.md`, and every spec names its ID in its title and links `../DESIGN.md`.
2. **Valid anchors:** every `@spec` anchor resolves to a heading or numbered item in `docs/specs/`.
3. **Code → Spec:** every code function and test helper carries at least one valid tag.
4. **Test → Spec:** every test carries at least one valid tag.
5. **Coverage:** every anchor cited by code is also cited by at least one test.
