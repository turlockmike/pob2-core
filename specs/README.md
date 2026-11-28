# pob2-core (Rust) — Feature Specifications

Status: **Draft for the human review gate** (DESIGN.md §6, step 2). No implementation begins until these specs and DESIGN.md are reviewed.

Each spec maps 1-to-1 to a capability in `DESIGN.md` §3. Domain facts in these specs were checked against the vendored oracle fork (`pob2-core/vendor/PathOfBuilding-PoE2/src`, branch `il-full` = upstream `dev` + Infernal Legion, head `0a0f8e4`) and the `moonlaif` fixtures (`pob2-core/tests/fixtures/`). Where a spec quotes a file, it means that fork checkout.

## 1. Index

| ID | Spec | One-line contract |
|---|---|---|
| CAP-01 | [CAP-01-game-data-ingestion.md](CAP-01-game-data-ingestion.md) | Offline pipeline: PoB2 data + tree versions → versioned, validated, mmap-friendly **Data Pack** with a coverage report. |
| CAP-02 | [CAP-02-build-model-import-export.md](CAP-02-build-model-import-export.md) | Canonical **BuildDoc**; import GGG JSON / PoB2 XML / share code; export XML / share code; structured diagnostics. |
| CAP-03 | [CAP-03-modifier-system-and-parser.md](CAP-03-modifier-system-and-parser.md) | Typed **Mod** algebra + ModDB queries with PoB rounding semantics; deterministic mod-text parser; unparsed tracking. |
| CAP-04 | [CAP-04-passive-tree-and-jewels.md](CAP-04-passive-tree-and-jewels.md) | Tree graph, Weapon Set I/II allocation, attribute choices, pathing/orphans, Instilled anoints, radius/timeless jewels. |
| CAP-05 | [CAP-05-items-runes-flasks-charms.md](CAP-05-items-runes-flasks-charms.md) | Slots and weapon sets, local vs global item math, Runes/Soul Cores/Idols, flasks, charms, requirements, swaps. |
| CAP-06 | [CAP-06-skills-supports-triggers-resources.md](CAP-06-skills-supports-triggers-resources.md) | Socket groups, gem levels, support eligibility/families, stat sets, Spirit reservation, costs, buffs/curses, triggers. |
| CAP-07 | [CAP-07-minions-spectres-multi-actor.md](CAP-07-minions-spectres-multi-actor.md) | Minion/spectre/companion/totem/mirage actors, level tables, inheritance, Infernal Legion self-burn + ignite actor. |
| CAP-08 | [CAP-08-core-calculation-engine.md](CAP-08-core-calculation-engine.md) | Staged deterministic pipeline: pools, offence, ailments, defence, EHP, Full DPS; provenance breakdowns. |
| CAP-09 | [CAP-09-incremental-whatif-and-sweeps.md](CAP-09-incremental-whatif-and-sweeps.md) | Immutable snapshots + overlays; sub-ms deltas; candidate dedupe; parallel Node Power and upgrade sweeps. |
| CAP-10 | [CAP-10-build-config-and-combat-context.md](CAP-10-build-config-and-combat-context.md) | Config schema (enemy, boss presets, conditions, charges, counts), quest rewards, per-query overrides. |
| CAP-11 | [CAP-11-agent-interfaces-lib-cli-server.md](CAP-11-agent-interfaces-lib-cli-server.md) | Library API, `pob2` JSON CLI, warm daemon (stdio / Unix socket), error taxonomy, schema versioning. |
| CAP-12 | [CAP-12-oracle-parity-and-benchmarks.md](CAP-12-oracle-parity-and-benchmarks.md) | Differential harness against Lua `il-full`, build corpus, tolerance classes, divergence registry, perf budgets. |

## 2. Capability dependency graph

Arrows read "depends on". The graph is acyclic; CAP-07 and CAP-08 are co-designed (CAP-07 defines actors, CAP-08 runs them) but CAP-07 only consumes CAP-08's per-actor pipeline interface.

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
             CAP-11 Interfaces ◄── (02, 08, 09, 10, 01 search)│
                 ▲                                            │
             CAP-12 Oracle/Bench ◄── (02 corpus, 11 CLI, Lua oracle offline)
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
| CAP-11 | CAP-02, CAP-08, CAP-09, CAP-10 | CAP-12 |
| CAP-12 | CAP-02, CAP-11 | — |

## 3. Implementation phases (vertical slices)

Each phase ends with a **parity gate**: a CAP-12 run on the named builds and metrics with zero unregistered divergences. Phase N+1 starts only when the gate for phase N is green. Every phase ships through the CAP-11 CLI so an agent can use it the day it lands.

| Phase | Slice | Capabilities touched | Parity gate (oracle = Lua `il-full`) |
|---|---|---|---|
| **0 — Skeleton & oracle** | Pack builder for tree `0_5`, bases, uniques, gems, mods (raw IR + compiled pack); BuildDoc + GGG JSON import; `pob2 info/inspect`; oracle snapshot capture for moonlaif. | 01, 02, 11 (minimal), 12 | `info` fields match oracle (`Witch`/`Lich`/97, 128 allocated nodes, 10 socket groups); pack coverage report published; zero silent import drops on moonlaif. |
| **1 — Player pools & defence** | Mod algebra + parser (pack-time cache), tree mods incl. attribute choices and weapon-set conditions, items local/global, runes, quest rewards, base defences. | 03, 04, 05, 10, 08 (pools/defence stages) | moonlaif player: Str/Dex/Int, Life, Mana, ES, Spirit, Armour, Evasion, all resists (exact). |
| **2 — Player offence (single skill)** | Gem levels/quality, support eligibility, stat sets, hit/crit/speed/conversion/pen, ailments (ignite/bleed/poison, chill/shock/freeze buildup). | 06, 08 (offence) | moonlaif group 5 (Frost Bomb) `TotalDPS`/`CombinedDPS` = 575.60316666667 (rel 1e-9); one attack and one DoT archetype added to corpus. |
| **3 — Buffs, curses, reservation** | Spirit reservation, costs, auras/heralds/curses/marks/Blasphemy, charges, flasks/charms, exposure. | 05, 06, 10, 08 | moonlaif reservation and curse effects; reserved Spirit/Mana exact. |
| **4 — Minions, spectres, Infernal Legion** | Minion actors, level tables, inheritance, Presence/ally mods, spectre templates, IL self-burn and ignite actor. | 07, 08 | All six moonlaif minion baselines (Life, resists, Armour, Evasion, ES, CombinedDPS, Speed, CritChance) and both `IL_IgniteDPS` values. |
| **5 — Full DPS & EHP** | Multi-group Full DPS roll-up (best-of ailments, counts, cross weapon-set envs), EHP/max-hit, provenance breakdowns. | 08, 06, 07 | moonlaif `FullDPS` across groups {4, 8}; `TotalEHP` and per-type max hit within `iterative` tolerance class. |
| **6 — Incremental & sweeps** | Snapshots/overlays, delta evaluation, candidate dedupe, parallel Node Power, bounded sweeps, mutations, daemon. | 09, 11 | Node Power values equal full recalcs per node; perf budgets of DESIGN §4 met on the N150. |
| **7 — Breadth parity & export** | Archetype corpus (attack, spell, ailment, ES/evasion/armour, dual weapon set, minion), radius/timeless jewels, XML/share-code export round-trip. | all | Corpus green; export → PoB2 import → identical oracle outputs. |
| **Final — Parity sign-off** | Patch-refresh drill: rebuild pack from a newer fork commit, review coverage diff, re-run corpus. | 01, 12 | Full corpus green on the new pack with only registered divergences. |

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
- Diagnostics are collected per BuildDoc/evaluation and returned with every result. Nothing is dropped silently (DESIGN §5.5).

### 5.4 Determinism
Same Data Pack hash + BuildDoc + query ⇒ bit-identical outputs, independent of thread count, shard order and session history (DESIGN §5.2). Any parallel reduction uses a fixed, index-ordered merge.

### 5.5 Parity tolerance classes (used by every spec's acceptance criteria)

| Class | Rule | Typical metrics |
|---|---|---|
| `exact` | Equal after PoB2's own rounding. | Attributes, Life, Mana, ES, Spirit, resists, reservation, counts, levels. |
| `float` | `\|a−b\| ≤ 1e-9 · max(1, \|b\|)` (the bound the v0 harness already enforces). | DPS, average hit, speed, crit chance/multiplier, ailment DPS. |
| `iterative` | `\|a−b\| ≤ 1e-6 · max(1, \|b\|)`. | Outputs of PoB2's iterative solvers (EHP, max hit taken, hits-to-die). |

Loosening any metric requires a divergence-registry entry (CAP-12), never a silent tolerance change.

### 5.6 Spec format
Each spec has: Mapping to DESIGN, Goals, Non-goals, Domain model, Contracts, Behavioural rules, Edge cases, Diagnostics, Dependencies, Verification and parity acceptance. Specs describe behaviour and data contracts in prose and tables; none contains implementation code.
