# CAP-01 — Game Data Ingestion & Compiled Data Pack

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-01**: ingest PoE2 static data from upstream PoB2 sources, validate/normalize/compile into a compact versioned pack, support multiple passive tree versions, and provide a repeatable update workflow that surfaces schema changes, new mod phrasings and unparsed entries. Serves Goal 6 (patch sustainability) and the performance row "cold startup + pack load < 100 ms" (DESIGN §4). Bound by C1 (pure Rust with zero external runtime, offline core, extracted game data kept separate from engine source).

## 2. Goals
1. One offline command rebuilds the Data Pack from a pinned PoB2 fork commit, deterministically (same inputs ⇒ byte-identical pack).
2. The runtime loads the pack in < 100 ms cold and < 150 MB RSS, with zero Lua/Python at runtime.
3. Every pack carries a machine-readable **coverage report**: entity counts, parse coverage, unresolved references, behavior hooks without a native implementation, and a diff against the previous pack.
4. Several tree versions coexist in one pack; builds resolve against the version they were made on.

## 3. Non-goals
- Shipping PoB2 source, Lua, or GGG art assets (tree `.dds.zst`/`.png` sprites are excluded).
- Network fetching at runtime. Syncing the fork is an explicit opt-in tool (`pob2-data sync`), never part of `pob2` itself.
- Reading the GGPK directly in v1 / Phases 0–7 (PoB2's own `src/Export` scripts turn GGPK tables into `src/Data`, which v1 consumes behind the Raw IR contract). **Superseded in Phase 8** (`README.md` §3): direct pure-Rust `.ggpk`/`.datc64` → single-file zstd-compressed `.pack` ingestion (folding `parser-rules` & `config-rules` into the pack) replaces Lua pack production while keeping PoB2 as an offline comparison oracle.
- PoE1 data of any kind (DESIGN §5 Explicit Non-Goals), including PoE1-shaped leftovers in the fork that PoE2 does not use (see §7).

## 4. Source inventory (verified in the fork)

| Domain | Fork source | Notes |
|---|---|---|
| Passive trees | `TreeData/0_1` … `TreeData/0_5/tree.json` (+ `tree.lua`) | `GameVersions.lua`: `treeVersionList = {0_1..0_5}`, latest `0_5`. `0_5` has 4,914 nodes, 8 classes (Ranger, Huntress, Warrior, Mercenary, Druid, Witch, Sorceress, Monk; expanding to 10 classes in 1.0 with Shadow & Duelist, and 12 post-1.0 with Marauder & Templar), 31 `jewelSlots` (18 standard `isJewelSocket` + 6 `sinister` + 1 `containJewelSocket`). |
| Timeless/legion | `TreeData/legion/tree-legion.lua`, `Data/TimelessJewelData/{LegionPassives,NodeIndexMapping,LegionTradeIds}.lua` | Node replacement/addition tables. |
| Jewel radii | `Modules/Data.lua` `data.jewelRadii` per tree version | Radius picked as the newest entry ≤ tree version; distance multiplier `PassiveTreeJewelDistanceMultiplier = 1.2`. |
| Item bases | `Data/Bases/*.lua` (28 files) | Includes `spiritValue`, weapon/armour/Runic Ward (`Runeforged`/`Runemastered`) data, implicits, `charmLimit`, socket counts; includes live/reserved 1.0 & post-1.0 weapon classes (`traptool.lua` for 1.0 Shadow 2H Traps, `dagger.lua`, `sword.lua`, `axe.lua`, `flail.lua`, `claw.lua`) and `incursionlimb.lua`. |
| Uniques | `Data/Uniques/*.lua`, `Data/Uniques/Special/*.lua` | Text-form uniques with variants (incl. 0.5 PoE2 `Mageblood`, `Voices`, `Split Personality`). |
| Mod pools | `Data/ModItem.lua`, `ModItemExclusive`, `ModJewel`, `ModFlask`, `ModCharm`, `ModCorrupted`, `ModVeiled`, `ModRunes`, `ModIncursionLimb`, `Essence`, `VerisiumCrafts` | Affix id, type (Prefix/Suffix/…), text, statOrder, level, group, weights, tags, trade hashes. |
| Runes & augments | `Data/ModRunes.lua` | Keyed by augment name → slot category (`helmet`, `boots`, `gloves`, `body armour`, `armour`, `caster`, `sceptre`, `wand`, `staff`, `bow`, …) → `{type, limit, localMod, lines, levelReq, canSocketIn*}`. Types present: Rune 435, SoulCore 102, Idol 77, AbyssalEye 12, CongealedMist 1 (incl. 63 *Aldur's Legacy Runes*). |
| Liquid Emotions | `Data/LiquidEmotions.lua` | Liquid Emotions (renamed from Distilled Emotions); Amulet anoints + 0.5 Jewel/Time-Lost crafting; `radiusJewel` flag and per-jewel-colour (Ruby/Sapphire/Emerald/Diamond) mod mapping. Instill recipes live on tree nodes (`recipe`, 875 notables in `0_5`). |
| Gems & skills | `Data/Gems.lua` (967 gems), `Data/Skills/{act_*,sup_*,minion,spectre,other}.lua`, `Data/SkillStatMap.lua` | Gem tiers, families, requirements, granted effects, stat sets, skill types, levels, `statMap`. |
| Minions/spectres | `Data/Minions.lua` (32), `Data/Spectres.lua` (619) | Life/damage multipliers, resists, reservations, skill lists, monster tags. |
| Bosses/areas | `Data/Bosses.lua`, `Data/BossSkills.lua`, `Data/WorldAreas.lua` | Boss armour/evasion multipliers, uber flags. |
| Constants | `Data/Misc.lua` (`gameConstants`, `characterConstants`, `monsterConstants`, `playerMinionIntrinsicStats`, monster life/damage/armour/evasion/accuracy/ailment/poise tables), `Modules/Data.lua` (`data.misc`) | e.g. `IgniteHitDamagePercentPerMinute = 1200`, `BaseIgniteDuration = 4`, `ArmourRatio = 10`, `MaxResistCap = 90`. |
| Stat descriptions | `Data/StatDescriptions/*.lua` | Stat id ↔ text templates; used by the parser (CAP-03) and the describer. |
| Parse cache | `Data/ModCache.lua` | 10,022 pre-parsed lines, 1,438 of them unparsed (`nil` mod list) — the oracle's own coverage baseline. |
| Config schema | `Modules/ConfigOptions.lua` | 549 options (CAP-10). |

## 5. Pipeline

```
fork@commit ──(1) export──► Raw IR (JSON, per domain) ──(2) validate──► (3) normalize ──► (4) compile ──► pack + coverage report
```

1. **Export (offline, may use LuaJIT).** PoB2 data files are Lua: some are plain tables, others embed constructors (`mod(...)`, `skill(...)`, `flag(...)`) and functions (`statMap` closures, `preDamageFunc`, Spectres' `return function(mod, flag)`). The exporter loads each module in a sandbox with recording stubs for the constructors, so constructor calls become plain records. Any embedded function is recorded as a **behavior hook** `{hook_id, owner, kind, source_file, line}` instead of being executed. Output: one JSON file per domain plus `manifest.json` (fork commit, file hashes, exporter version).
2. **Validate.** JSON-schema check per domain; referential checks (gem → granted effect → skill; support families; minion skill lists; unique base names; node connections; rune slot categories; spectre ids referenced by gems). Failures are diagnostics, not crashes.
3. **Normalize.** Intern all strings into a symbol table; convert skill-type names to dense enums; resolve node coordinates from group/orbit/orbitIndex using `constants.orbitRadii`/`orbitAnglesByOrbit`; strip GGG markup `[Tag|Display]` → `Display` in all text; canonicalize numeric ranges `(a-b)`.
4. **Compile.** Pre-parse every static mod line (tree node stats, unique lines, affix lines, rune lines, gem stat text) through CAP-03 and store typed mods plus per-line parse status. Build lookup indexes: node by hash/name, gem by name/id/family, base by name, unique by name, affix by id/group, rune by name+slot category, spectre by id/name, text search tokens (CAP-11 search).

## 6. Pack contract

| Section | Content | Access pattern |
|---|---|---|
| `header` | magic, pack schema version, game version label (e.g. `0.5`), fork commit, exporter + compiler versions, content hash | read first; mismatched schema ⇒ refuse with `pack.schema_mismatch` |
| `symbols` | interned strings | zero-copy |
| `trees[version]` | nodes, edges, groups, classes/ascendancies, jewel slots, radius table, recipes, legion tables | per version, lazily mapped |
| `items` | bases, uniques (+variants), affix pools, runes/augments, liquid emotions | indexed |
| `skills` | gems, granted effects, stat sets, levels, skill types, stat maps, hook ids | indexed |
| `monsters` | minions, spectres, bosses, level tables | indexed |
| `constants` | all named constants used by CAP-08 | flat |
| `mods` | compiled mod table, line → mod-range index, parse status | contiguous arrays |
| `config_schema` | CAP-10 option definitions (Phase 8: folded `config-rules` & `parser-rules` bundled in single-file `.pack`) | indexed |
| `encyclopedia` | Phase 9: structured, patch-versioned PoE2 Mechanics Encyclopedia entries & PoE1-vs-PoE2 index (CAP-11/CAP-13) | indexed, on demand |
| `coverage` | the coverage report (also emitted as JSON next to the pack) | on demand |
| `parser_rules`, `config_rules` (optional, schema 2) | Phase 8 single-file pack: `parser-rules.json` / `config-rules.json` as raw-deflate streams (pure-Rust `flate2`/miniz_oxide, fixed level 9), appended after the required sections in this order | inflated once on first calc use; engines fall back to the JSON files beside the pack when absent |

Invariants:
- The pack is immutable after build and safe to share across threads with no locking.
- Every cross-reference in the pack resolves inside the pack, or is listed in `coverage.unresolved` with a diagnostic code.
- Schema versions: a pack with no optional section is written as schema 1 (byte-identical to pre-Phase-8 compilers); a pack with `parser_rules` / `config_rules` is schema 2, and a schema-1-only reader refuses it with `pack.schema_mismatch`. Readers accept schemas 1..=2. `pob2-pack build --parser-rules/--config-rules` (or the files beside `--out`) and `pob2-pack embed` produce schema 2 packs.
- Content hash covers all sections; the engine embeds it in every result (`pack_hash`) so CAP-12 can pair results with oracle snapshots.

## 7. Behavioural rules
- **Multiple tree versions.** All `treeVersionList` entries are compiled. A BuildDoc names its version; missing version ⇒ `tree.unknown_version` error and no silent upgrade. Conversion between versions is an explicit CAP-04 operation.
- **Behavior hooks.** The coverage report lists every hook id and whether the engine has a native implementation registered (the engine exports its hook registry at build time). Unimplemented hooks used by a build are surfaced at evaluation time as `skill.unsupported_hook` warnings (CAP-06/07).
- **Fork-specific content.** The Infernal Legion data (`SupportInfernalLegionPlayer{,Two,Three}`, hidden minion skill `InfernalLegion`, `Catha's Brilliance` wiring in `Data/Skills/other.lua`) is ingested like any other data; the IL-specific `preDamageFunc` is a hook implemented natively (CAP-07).
- **PoE1 leftovers.** Verified PoE1-only tables (`Data/ClusterJewels.lua`, `Data/Pantheons.lua`, `Data/Uniques/tincture.lua`, utility flasks, Bandits, Passive Masteries, Spell Suppression/Dodge/Acrobatics, Spell Block, Alt-Quality/Awakened/Transfigured gems, and PoE1 Mine/Brand/Vaal-dual-gem leftovers) are excluded from the pack (and purged from Raw IR in Phase 8); exclusions are listed in the coverage report under `excluded`. Live 0.5 and confirmed 1.0/post-1.0 PoE2 tables MUST be retained/reserved: `traptool.lua` (1.0 Shadow 2H weapon class), `dagger.lua`, `sword.lua`, `axe.lua`, `flail.lua`, `claw.lua`, `VerisiumCrafts.lua`, `ModIncursionLimb.lua`, Runic Ward (`Runeforged`/`Runemastered`) bases, and PoE2 `Mageblood`.
- **Licensing boundary.** Extracted data lives only in the pack and Raw IR artifacts, never in the engine source tree; the pack header carries attribution for PoB2 and GGG data.

## 8. Update workflow
`pob2-data refresh --fork <path|commit>` runs export → validate → normalize → compile and writes `coverage.diff.json` against the current pack:
- added/removed/changed entities per domain (nodes, gems, uniques, affixes, runes, spectres);
- **new mod phrasings** (lines with no exact prior match) and their parse status;
- newly unparsed lines, newly resolved lines;
- schema changes (new/removed fields per domain);
- hooks added/removed and hooks lacking an implementation.
A refresh is accepted only after CAP-12's corpus re-runs on the new pack (README §3 final phase).

## 9. Edge cases
- Tree data older than the live game: GGG JSON may reference jewel sockets or nodes the bundled tree lacks. The v0 fork skips such jewels; the pack instead records `jewelSlots` length and CAP-02 reports `import.unknown_jewel_socket` (moonlaif's oracle note: "14 passive-tree node(s) failed to resolve … none in this character's allocation").
- Duplicate unique names with variants: keep all variants; the variant index is part of the item identity.
- Rune lines that exist only for some slot categories: compile per category; never fall back to another category's lines.
- Numeric precision in constants: preserve PoB2's float literals exactly (e.g. monster damage table values like `9.1599998474121`).

## 10. Diagnostics
`data.schema_violation`, `data.unresolved_ref`, `data.duplicate_key`, `data.hook_unimplemented`, `data.excluded_poe1`, `data.parse_unparsed`, `pack.schema_mismatch`, `pack.hash_mismatch`, `tree.unknown_version`.

## 11. Dependencies
- CAP-03 parser is invoked at compile time for static lines.
- CAP-12 consumes the manifest (fork commit) to pin the oracle to the same commit as the data.

## 12. Verification & acceptance
1. **Determinism:** building twice from the same fork commit yields the same content hash.
2. **Counts:** pack entity counts equal the Raw IR counts and the fork facts above (4,914 nodes in `0_5`; 967 gems; 619 spectres; 32 minions; rune type counts; 549 config options).
3. **Coverage:** the static-line parse rate is reported; the Rust parser's unparsed set over the 10,022 `ModCache` lines must be a subset of the oracle's 1,438 unparsed lines (no regression versus PoB2), with the delta listed.
4. **Round-trip spot checks:** 50 random nodes, gems, bases and uniques compared field-by-field with the oracle's loaded `data` tables.
5. **moonlaif resolvability:** every node hash, base type, unique, rune (`Greater Iron Rune`, `Primate Idol`, `Idol of Ralakesh`, `Amanamu's Gaze`), gem and support in `moonlaif.char.json` resolves in the pack.
6. **Performance:** cold load (open + header verify + index map) < 100 ms on the N150; full validation mode (`--verify`) may be slower and is not on the hot path.
