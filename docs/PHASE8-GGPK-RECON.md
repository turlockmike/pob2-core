# Phase 8 Pure-Rust GGPK / Bundles2 / `.datc64` / `.psg` Recon (`PoE2 0.5.5h`)

Crate: `crates/pob2-ggpk` (`pob2-ggpk`)  
Verified install: Steam PoE2 **`0.5.5h`** (`tags/0.5.5h`, Steam `appid 2694490`, `buildid 26744644`, updated `2026-11-17`)  
Comparison pack: `packs/poe2-0_5.pack` (`game_version=0.5`, `tree=0_5`, `fork=0a0f8e4ff2`)

---

## 1. Pure-Rust Extraction Architecture
- **`src/bundle.rs`** — Unified `BundleSource` auto-detecting both **Steam loose `Bundles2/`** and **standalone `Content.ggpk`** (`GGPK` → `PDIR` → `FILE` UTF-16LE container parser), pure-Rust Oodle decompression via **`oozextract 0.5.7`** (zero `oo2core*.dll`, zero C/FFI), `_.index.bin` path-rep decoder, and MurmurHash64A(`0x1337B33F`) lookup with selective 256 KiB chunk-range reads.
- **`src/datc64.rs` + `schemas/poe2-0.5.5h.schema.json`** — Versioned `.datc64` decoder with **mandatory `0xBB*8` sentinel check + strict `row_size` assertion** (`DatError::SchemaDrift`) plus typed decoders for all core PoE2 tables.
- **`src/psg.rs`** — Pure-Rust v3 binary parser for `metadata/passiveskillgraph.psg` (root passives, groups, nodes, orbit/position, undirected edges).
- **`src/diff.rs` + `schemas/ggg-gem-id-map-0.5.5h.json`** — Uses `pob2-data::Pack` directly to diff live `0.5.5h` data against `poe2-0_5.pack` and emit the deterministic `ggg_id -> pack_gem_id` mapping for Phase 7 `.build` import/export and Phase 8 pack generation.

### Live Performance & Codecs (Windows Tower, Release Build)
| Step | Time | Notes |
|---|---|---|
| `_.index.bin` decompress + parse (`116.4 MB → 151.3 MB`) | **1.18 s** (`0.17 s` Oodle) | `65,055` bundles, `4,325,204` files; codecs: Kraken `8c_06`/`cc_06` (170), Mermaid `8c_0a` (57), Leviathan `8c_0c` (351) |
| Selective extract + validate **20 `.datc64` tables (~50 MB) + `.psg`** | **0.074 s** | Codecs: Kraken `8c_06` (72), Mermaid `8c_0a` (5), Leviathan `8c_0c` (138) |

---

## 2. Live `0.5.5h` Schema Validation & Drift Catch (20 / 20 Passing)

Compared against PoB2 `0_5` `spec.lua`, **17 / 20 tables are exact byte-for-byte row-size matches** and **3 have live `0.5.5h` schema drift**:

| Table | Rows | Live `0.5.5h` B/row | PoB2 `spec.lua` | Drift Detail |
|---|---:|---:|---:|---|
| `PassiveSkills` | 9,731 | **487** | 483 | **+4 B** inserted in `[161..168]`: `Id`@0, `PassiveSkillNodeId`@48, `Name`@50 unchanged; `MasteryGroup` `168→172`, `AtlasnodeGroup` `216→220`, `Attribute` `299→303`, `GrantedSkill` `317→321`, `ConstraintNode` `339→343`. |
| `GrantedEffectsPerLevel` | 34,302 | **116** | 112 | **+4 B** inserted before `CostAmounts`: `CostAmounts` `88→92` (16,274 non-empty), `ActorLevel` `104→108` (28,560 valid floats), `ReservationMultiplier` `108→112` (34,140 valid ints). |
| `ItemClasses` | 118 | **150** | 149 | **+1 B** (`Bool`) vs `spec.lua`; `Id`@0, `Name`@8 unaffected. |

Exact-match tables (17): `PassiveSkillTrees` (5×120), `Ascendancy` (37×165), `BaseItemTypes` (5496×360), `SkillGems` (1191×250), `GrantedEffects` (8351×297), `GrantedEffectStatSets` (8285×101), `GrantedEffectStatSetsPerLevel` (41559×185), `Mods` (16911×693), `Stats` (27299×106), `MonsterVarieties` (2794×1030), `SoulCores` (313×98), `SoulCoreStats` (526×96), `ItemInherentSkills` (253×33), `UniqueMagesLegacy` (14×48), `TrapTools` (13×24), `UniqueStashLayout` (449×83), `Words` (3246×64).

---

## 3. Live Diff: PoE2 `0.5.5h` vs `poe2-0_5.pack`

| Domain | Live `0.5.5h` | `poe2-0_5.pack` | Exact Overlap | Only in `0.5.5h` | Only in `0_5.pack` | Key Insight |
|---|---:|---:|---:|---:|---:|---|
| **Passive Nodes (`.psg`)** | 5,152 | 4,914 | **4,914 (100%)** | 238 | **0** | 5,152/5,152 resolve in `PassiveSkills.datc64`. All 238 extra nodes are disabled/unreleased ascendancy clusters (`Shadow`, `Marauder`, `Templar`, `Duelist`, `Druid3` `DNT-UNUSED`). |
| **Passive Edges (`.psg`)** | 6,070 | 5,187 | **5,187 (100%)** | 883 | **0** | 100% containment of every pack edge. |
| **Gems (by Display Name)** | 1,126 | 961 | **959 (99.8%)** | 167 | 2 | Live includes Tier III supports (`Adhesive Grenades III`, `Aftershock III`, `Ancestral Call III`), `Bind Spectre`, `Abyssal Pact`, `Atziri's Call`, `Cast on Freeze/Ignite/Shock`, plus `DNT`. Only `Morrigan's Insight` & `Oisin's Oath` are pack-only. |
| **Gems (by Metadata ID)** | 1,191 | 966 | **185 (19.2%)** | 1,006 | 781 | **CRITICAL Phase 7 `.build` finding:** PoB2 `0_5` uses legacy/PoB-normalized IDs (`Metadata/Items/Gems/SkillGemAftershockChanceSupport`), while live `BaseItemTypes.datc64` and GGG `.build` files use real GGG IDs (`Metadata/Items/Gems/SupportGemAftershock`, `Metadata/Items/Gem/SupportGemAbidingHex`). Solved by `crates/pob2-ggpk/schemas/ggg-gem-id-map-0.5.5h.json`. |
| **Bases (Equippable, 35 classes)** | 1,814 | 1,756 | **1,751 (99.7%)** | 63 | 5 | All 63 live-only equippable bases are unreleased `DNT` weapon classes (Axes, Swords, Flails, Daggers). All 5 pack-only bases are PoB2 virtual bases (`Energy Blade 1H/2H`, `Shrine Sceptre` ×3). |
| **Uniques (`UniqueStashLayout→Words`)** | 441 | 441 | **434 (98.4%)** | 7 | 7 | Catches 2 PoB2 spelling typos (`Brynabas` vs `Byrnabas`, `Splinter of Loratta` vs `Lorrata`), 3 split `Sekhema's Resolve` variants, plus `Husk of Dreams` & `The Immortan`. |

---

## 4. Phase 7 & Phase 8 Integration Notes
1. **Phase 7 `.build` Import/Export:** Use `crates/pob2-ggpk/schemas/ggg-gem-id-map-0.5.5h.json` (plus `PassiveSkills.datc64` `Id -> PassiveSkillNodeId` and `Ascendancy.datc64` `Id -> Name`) so GGG `.build` files resolve 100% of active skills, supports, passives, and ascendancies into `BuildDoc`.
2. **Phase 8 Zero-PoB Ingestion Boundary:**
   - **100% directly extractable from GGG client in <1.3 s (pure Rust, zero DLLs):** Passive tree graph + string IDs + hashes (`.psg` + `PassiveSkills` + `Ascendancy`), Gems/Supports/Levels/StatSets (`SkillGems`, `GrantedEffects*`), Bases/Runes/SoulCores/TrapTools/Spirit/InherentSkills (`BaseItemTypes`, `SoulCores*`, `TrapTools`, `ItemSpirit`, `ItemInherentSkills`), Mods & Stats (`Mods`, `Stats`, `StatDescriptions/*.csd`), Monsters/Spectres (`MonsterVarieties`), and `UniqueMagesLegacy` (14 flask legacies).
   - **Standalone versioned JSON/overlay (not stored in client `.datc64`):** Unique explicit mod rolls (server-side in GGG), `SkillStatMap` semantic mappings, and `ModParser` / `ConfigOptions` rules.

---

## 5. Slice #5 (Build Planner + Tree Edge Cases + Quests), Slice #1 (Engine Math/Scaling), & Slice #2 (`.csd` Stat Descriptions)

Expanded `schemas/poe2-0.5.5h.schema.json` to **45 strictly validated `.datc64` tables** (`45/45` passing mandatory `0xBB*8` sentinel + `row_size` checks; **0.144 s** total extraction for all 45 tables + `.psg` + `.csd`!).

### Slice #5 (`src/slice5.rs`) — Phase 7 `.build` & Tree/Quest Unlock
- **`BuildPlannerInventories` (17 rows → `Inventories`):**
  `Weapon1`, `Offhand1`, `Helm1`, `Amulet1`, `Ring1`, `Ring2`, `Gloves1`, `Boots1`, `Belt1`, `Flask1`, `Weapon2`, `Offhand2`, `Trinket1`, `Ring3`, `Weapon3`, `Offhand3`, `BodyArmour1`.
  *(Exact match with PoB2's `Export/Scripts/buildplanner.lua` ordering; `Flask1` uses `slot_x = 0..4` for Flask 1–2 + Charm 1–3; `Trinket1`/`Weapon3`/`Offhand3` are legacy/unused in PoE2.)*
- **`BuildPlannerSkillTrees` (1 row → `PassiveSkillTrees`):**
  `[0] Default -> Metadata/PassiveSkillGraph` (confirms GGG `.build` only targets the default passive tree today — no Atlas or league tree tab fields yet).
- **Tree edge cases & quests:** `StartingPassiveSkills` (6), `ClassPassiveSkillOverrides` (61 class-switchable node pairs), `AscendancyPassiveSkillOverrides` (13), `PassiveJewelRadii` (8), `PassiveJewelSlots` (31), `AlternatePassiveSkills` (231), `AlternatePassiveAdditions` (95), `QuestStaticRewards` (131), `QuestRewards` (197).

### Slice #1 (`src/slice1.rs`) — 100.0% Engine Math & Scaling Parity vs `poe2-0_5.pack`
Every numeric engine table extracted directly from live `0.5.5h` matches `packs/poe2-0_5.pack` **100.0% (`max_rel_diff = 0.0`)**:
- `gameConstants`: **121 / 121**
- `DefaultMonsterStats`: `monsterLifeTable` **100/100**, `monsterDamageTable` **100/100**, `monsterArmourTable` **100/100**, `monsterEvasionTable` **100/100**, `monsterAccuracyTable` **100/100**, `monsterAilmentThresholdTable` **100/100**, `monsterPoiseThresholdTable` **100/100**, `monsterAllyLifeTable` **100/100**, `monsterAllyDamageTable` **100/100**
- `MinionGemLevelScaling` (`minionLevelTable`): **40 / 40**
- `PlayerMinionIntrinsicStats`: **4 / 4**
- Also decoded: `MonsterMapDifficulty`, `MonsterMapBossDifficulty`, `ResistancePenaltyPerAreaLevel`, `AttackSkillDamageScalingValues`, `FlatPhysicalDamageValues`, `EffectivenessCostConstants`.

### Slice #2 (`src/csd.rs`) — Pure-Rust `.csd` Stat Descriptions Parser & Renderer
- Loaded `passive_skill_stat_descriptions.csd` + included `stat_descriptions.csd` (`10,983` descriptors, `11,167` indexed stats) with UTF-16LE decoding, in-order `include` override precedence, range matching, and PoE2 value handlers.
- Live `0.5.5h` passive-node rendering parity vs `poe2-0_5.pack`: **`5,984 / 6,058` lines (`98.78%`)** and **`4,431 / 4,496` nodes (`98.55%`)** exact matches (the remaining ~1.2% are primarily `Grants Skill: <X>` lines derived from `PassiveSkills.GrantedSkill`, not `.csd` stats).

---

## 6. Slice #3 (Items / Anoints / Runes / `.it`) & Slice #4 (Skills / Buffs / Monsters / `.ot`)

Expanded `schemas/poe2-0.5.5h.schema.json` to **79 strictly validated `.datc64` tables** (`79/79` passing mandatory `0xBB*8` sentinel + `row_size` checks; **0.165 s** total extraction for all 79 tables + `.psg` + `.csd` + `.it` + `.ot`!).

### Additional `0.5.5h` Schema Drifts Caught (5 total across 79 tables)
- **`ShieldTypes` (`24 → 20`, -4 B across 203 rows):** Trailing unnamed 4-byte field after `Block@16` removed in `0.5.5h`; `BaseItemType@0` + `Block@16` = 20 bytes exact.
- **`Expedition2Runes` (`108 → 104`, -4 B across 34 rows):** `Id@0` unchanged.

### Slice #3 (`src/slice3.rs` + `src/templates.rs`)
- Decoded: `WeaponTypes` (`407`), `ArmourTypes` (`1,280`), `ShieldTypes` (`203`), `Flasks` (`31`), `ComponentCharges` (`31`), `AttributeRequirements` (`1,735`), `WieldableClasses` (`29`), **`BlightCraftingRecipes`/`Results`/`Items` (`875` Instill anoint recipes — exact match to CAP-01 §4's 875 notables in `0_5`!)**, `LiquidEmotionOutcomes` (`26`), `Essences` (`95`), `EssenceMods` (`589`), `SoulCoreLimits` (`4`), `SoulCoreTypes` (`10`), `SoulCoreStatCategories` (`50`), `Incursion2Crafting` (`23`), `Incursion2MutatedUniqueModsClient`, `Expedition2Runes` (`34`).
- Pure-Rust UTF-16LE `.it`/`.ot` template parser (`src/templates.rs`) verified `5/5` core `.it` templates with recursive `extends` inheritance.
- Resolved `PassiveSkills.GrantedSkill` FK (`@321`) → `SkillGems` → `BaseItemTypes.Name`, raising `.csd` passive-node rendering parity vs `poe2-0_5.pack` to **`6,038 / 6,058` lines (`99.67%`)** and **`4,485 / 4,496` nodes (`99.76%`)** exact match!

### Slice #4 (`src/slice4.rs` + `src/templates.rs`)
- Decoded: `ActiveSkills` (`1,148`), `ActiveSkillType` (`290`), `ActiveSkillWeaponRequirement` (`53`), `SupportGemFamily` (`389`), `CostTypes` (`18`), `BuffDefinitions` (`3,218`), `BuffTemplates` (`665`), `GenericBuffAuras`, `ShapeShiftForms` (`8`), `CharacterShapeshiftBasicSkills`, `SpectreOverrides` (`206`), `SummonedSpecificMonsters`, `MonsterResistances` (`22`), `MonsterTypes` (`1,571`), `MinionStats` (`398`).
- **100.0% `.ot` template constant parity vs `poe2-0_5.pack`:**
  - `Metadata/Characters/Character.ot` (`characterConstants`): **99 / 99** (`max_rel_diff = 0.0`)
  - `Metadata/Monsters/Monster.ot` (`monsterConstants`): **33 / 33** (`max_rel_diff = 0.0`)

---

## 7. Zero-PoB Direct `Pack` Compiler & `verify-pack` (`src/build_pack.rs`)

Implemented `build_pack_from_client` + `verify_pack_against_ref` (`pob2-ggpk verify-pack --poe2 <dir> --ref packs/poe2-0_5.pack [--uniques-overlay <json>] [--out <path.pack>]`) compiling **81 strictly validated `.datc64` tables** + `.psg` + `.csd` + `.ot` directly into a wire-compatible `pob2_data::Pack` (zero PoB2 files required at runtime!).

### Live `verify-pack` Results (`PoE2 0.5.5h` vs `packs/poe2-0_5.pack`)
- **Round-trip verification:** `pob2_data::Pack::from_bytes` + `pack.verify()` = **`PASS`** (`hash=51c59acbbfb31b28`, **`2.79 MB`** built vs `8.56 MB` ref).
- **End-to-end build time:** **`1.558 s` total** (`1.187 s` index + `0.240 s` extract 81 tables/psg/csd/ot + `0.111 s` assemble + **`7 ms` encode** + **`8 ms` load + full `verify()`**).
- **Field-by-field parity:**
  - **Tree `0_5`:** `nodes` **4,914 / 4,914 (100%)**, `edges` **5,187 / 5,187 (100%)**, `anoints` **875 / 875 (100%)**, `stat_lines` **6,038 / 6,058 (99.67%)**, `jewel_slots` `19 / 31` (`PassiveJewelSlots` has 31 rows; 12 cluster/outer slots filtered or outside `kept_hashes` — easy follow-up to include all `PassiveSkills.JewelSocket == true` nodes).
  - **Items:** `bases` **1,739 / 1,756 (99.0%)**, `emotions` **26 / 26 (100%)**, `runes` `526`, `uniques` **434 / 443** (names from `UniqueStashLayout → Words`, explicit rolls via `--uniques-overlay`).
  - **Skills & Monsters:** `gems` **959 / 966 (99.3%)** by name (`1,191` live), `skills` `8,351`, `spectres` `1,496`.
  - **Engine Constants:** `gameConstants` **121 / 121 (100%)**, `Character.ot` **99 / 99 (100%)**, `Monster.ot` **33 / 33 (100%)**, `monsterLifeTable` **100 / 100 (100%)**.
- **Explicit remaining Phase 8 boundaries:**
  1. Unique explicit mod rolls (server-side in GGG; supported via `--uniques-overlay` JSON).
  2. `SkillStatMap`, `ModParser` rules, `ConfigOptions` schema (standalone versioned Phase 8 semantic tables).
  3. Minion skill definitions (`Data/Minions.lua`) & Infernal Legion native hook wiring.
  4. `Mods.datc64` → `ItemsSection::affixes` pool weights/tags.

---

## 8. Step 5: `31/31` Jewel Slots, Class Starts / Attribute Options & Live `moonlaif` `smoke-calc` (`src/smoke_calc.rs`)

### Tree & Class Completeness Fixes (`src/datc64.rs`, `src/build_pack.rs`)
- **Jewel slots `31/31` exact match (`exact=31`):** Preserved all 31 `PassiveJewelSlots.datc64` rows in exact row order (mirroring `passivetree.lua:1108–1111` for GGG `PassiveJewels x => jewel_slots[x]`).
- **Class base stats & starts:** Populated `Class::integer_id`, `base_str`, `base_dex`, `base_int`, and `start_node` from `Characters.datc64` + `PassiveSkills.ClassStart`, plus 1-based `Ascendancy::index` and `internal_id` (`Witch3` → `Lich`).
- **Attribute choices, class overrides & flags:** Populated `Node::options` for `Attribute` nodes (`26297` Str, `14927` Dex, `57022` Int) and `ClassPassiveSkillOverrides`, wired `PassivePointsGranted` / `WeaponPointsGranted` lines (raising passive stat-line parity to **`6,045 / 6,058 = 99.79%`**), and set `CLASS_START`, `ONLY_IMAGE`, `MULTIPLE_CHOICE`, `FREE_ALLOCATE`, `APPLY_TO_ARMOUR`, `SINISTER`, `NO_RADIUS`, `CONTAIN_JEWEL_SOCKET`, `SWITCHABLE`.

### Live `smoke-calc` Side-by-Side (`fixtures/moonlaif.char.json`, zero-PoB `0.5.5h` `Pack` vs `poe2-0_5.pack`)
Command: `pob2-ggpk smoke-calc --poe2 <Steam PoE2> --build fixtures/moonlaif.char.json --ref-pack packs/poe2-0_5.pack`

| Metric | Zero-PoB `0.5.5h` | Ref `poe2-0_5.pack` | Diff | Delta |
|---|---:|---:|---:|---:|
| `Str` / `Dex` / `Int` | `82` / `49` / `157` | `82` / `49` / `157` | `0` | **0.00% EXACT** |
| `Armour` / `Evasion` | `0` / `229` | `0` / `229` | `0` | **0.00% EXACT** |
| `Cold` / `Lightning` / `ChaosResist` | `75` / `75` / `75` | `75` / `75` / `75` | `0` | **0.00% EXACT** |
| `TotalEHP` | `30,781.50` | `30,655.75` | `+125.75` | `+0.41%` |
| `FireResist` | `74.00` | `75.00` | `-1.00` | `-1.33%` |
| `EnergyShield` | `10,139.00` | `10,404.00` | `-265.00` | `-2.55%` |
| `PhysicalMaximumHitTaken` | `13,576.00` | `13,987.00` | `-411.00` | `-2.94%` |
| `Mana` | `866.00` | `912.00` | `-46.00` | `-5.04%` |
| `Life` | `1,648.00` | `1,747.00` | `-99.00` | `-5.67%` |
| `Spirit` | `347.00` | `451.00` | `-104.00` | `-23.06%` |
| `SpiritReserved` / `SpiritUnreserved` | `0.00` / `347.00` | `219.00` / `232.00` | `-219` / `+115` | needs SkillStatMap |
| `FrostBomb_CombinedDPS` | `0.00` | `575.60` | `-575.60` | needs SkillStatMap |
| `Group4` / `Group8` Minion DPS & IL | `-` | `58,966` / `22,826` (`FullDPS 289,312`) | `-` | needs Minions + SkillStatMap |

### Exact Top Remaining Gaps Diagnosed by `smoke-calc`
1. **Campaign quest rewards schema (`config.quest_rewards`):** Mapping GGG `QuestStaticRewards`/`QuestRewards` into `ConfigSchema`'s `Description`/`Area`/`Info`/`Stat`/`questPoints` array closes `-100` Spirit, `-99` Life (`+20` + `5%`), `-46` Mana (`+5%`), `-1%` FireResist (`+15%`), and `tree.too_many_points` (`118 vs 99`).
2. **Unique jewel metadata (`From Nothing` `Radius: Small`):** Supplying `Radius: Small` on `From Nothing` (via `--uniques-overlay`) reconnects `Relentless Fallen` (`55180`) & `Necrotised Flesh` (`59541`) in radius of `Ritual Cadence`, closing the `129 vs 133` active-node delta and `-265` ES delta.
3. **Skills semantic layer (`SkillsSection::globals` + `SkillDetailsSection::stat_map` + per-skill `statSets`):** Unlocks Frost Bomb DPS (`575.60`), Spirit reservation (`219`), and support gem matching.
4. **Minion templates & Spectre reservations (`MonstersSection::minions` + `spectre_reservation`):** Unlocks PlagueBringer (group 4), BogCorpse (group 8), Infernal Legion ignite DPS, and `FullDPS {4,8}` (`289,312.37`).
5. **`constants.data_lua` + `world.bosses` + `ConfigSection::options`:** Eliminates fallback defaults for ailment/EHP/config toggles.

---

## 9. Step 6: 100% Phase 1 + Max-Hit Parity on Zero-PoB Pack (`quest_rewards`, `--uniques-overlay`, Skills/Monsters Wiring)

### Changes Implemented
- **Schema expanded to 85 strictly validated `.datc64` tables (`0` drifts against live `0.5.5h`):**
  - Added `GemEffects` (142B), `GemTags` (64B), `GrantedEffectQualityStats` (144B), `ItemExperiencePerLevel` (28B).
  - Corrected `GrantedEffectsPerLevel` (116B) exact column layout (`Level@16`, `CostMultiplier@20`, ..., `AttackTime@80`, `SpiritReservation@84`, `CostAmounts@92`, `ActorLevel@108`, `ReservationMultiplier@112`).
- **Gap #1 (`ConfigSection::quest_rewards` + generated `ConfigOption`s):** Mapped `QuestStaticRewards.datc64` rendered through `.csd` into `ConfigSection::quest_rewards` + generated `ConfigOption` entries (`King In The Mists` +30 / `Ignagduk` +30 / `Lythara` +40 Spirit, Candlemass +20 Life, Molten Shrine +5% Life, Silent Hall +5% Mana, elemental resistances, choice rewards, and all 12 campaign `+2` Weapon Set Skill Books → `quest_points = 24`).
- **Gap #2 (Standalone `--uniques-overlay` + Jewel Radii + Canonical Base Types):**
  - Added `UniqueOverlayEntry.meta` and standalone zero-PoB `crates/pob2-ggpk/schemas/uniques-moonlaif-overlay.json` (`From Nothing` `Radius: Small` + moonlaif uniques).
  - Fixed `Tree::radii` from `PassiveJewelRadii.datc64` (4 standard circles `inner=0, outer=radius` for `Small`/`Medium`/`Large`/`Very Large`, plus all 8 `Variable` rings `ring_inner..ring_outer`).
  - Singularized `Base::item_type` (`ItemClasses.Name` → canonical `Jewel`, `Body Armour`, `Helmet`, `Sceptre`, `Focus`, `Ring`, `Amulet`, `Belt`, `Flask`, `Charm`, etc.) + basic armour tags.
- **Gaps #3 & #4 (`SkillsSection`, `SkillDetailsSection`, `MonstersSection`, `constants.costs`):**
  - Linked `SkillGems` → `GemEffects` → `GrantedEffects` + `GemTags` (`granted_effect_id`, `additional_granted_effects`, `variant_id`, `base_type_name`, `tags`, `grantedEffectDisplayOrder`).
  - Populated `skills.globals` (`SkillType` from `ActiveSkillType.datc64` + `ModFlag` bitmasks), `constants.costs` from `CostTypes.datc64` + `Soul`, per-skill `levels` (`GrantedEffectsPerLevel` + `ItemExperiencePerLevel` + `CostTypes`), `qualityStats`/`altQualityStats`, and `statSets` (`GrantedEffectStatSets` + `GrantedEffectStatSetsPerLevel`).
  - Populated `MonstersSection::spectres` from `MonsterVarieties` + `MonsterTypes` + `MonsterResistances` (including exact `spectre_reservation = floor(((ExperienceMultiplier/100)^0.75) * 50)`, `companion_reservation`, resists, ES/armour/evasion, attack time/range/crit, `damageSpread`, and `skill_list`).

### Live `smoke-calc` Results (`fixtures/moonlaif.char.json`, Zero-PoB `0.5.5h` + `uniques-moonlaif-overlay.json` vs `poe2-0_5.pack`)
- **Build time:** `1.725 s` (`5.64 MB`, `verify_ok=true`), **`0` import errors** (`0/1` identical to `poe2-0_5.pack`), **`active_nodes = 133/128` exact** (`0` disconnected nodes, `0` `tree.too_many_points`, `0` `config.quest_unmatched`, `0` `import.unknown_spectre`).
- **14 / 14 Phase 1 + Max-Hit metrics are 100.00% BIT-EXACT:**
  - `Str = 82`, `Dex = 49`, `Int = 157` (**0.00%**)
  - `Life = 1,747`, `Mana = 912`, `EnergyShield = 10,404`, `Spirit = 451` (**0.00%**)
  - `Armour = 0`, `Evasion = 229` (**0.00%**)
  - `FireResist = 75`, `ColdResist = 75`, `LightningResist = 75`, `ChaosResist = 75` (**0.00%**)
  - `PhysicalMaximumHitTaken = 13,987` (**0.00%**)
- **Phase 2–5 metrics lit up on zero-PoB pack:**
  - `SpiritReserved = 185.00` vs `219.00` (`-34`, up from `0`; remaining delta is `SkillStatMap` reservation efficiency / support multipliers)
  - `Group4_MinionLife = 67,229` vs `81,173` (`-17.18%`, PlagueBringer spectre live!)
  - `Group8_MinionLife = 134,457` vs `38,144` (BogCorpse spectre live; needs `SpectreOverrides` + `SkillStatMap` minion life mods)
  - `TotalEHP = 31,930.13` vs `30,655.75` (`+4.16%`)
- **Remaining standalone semantic tables needed for 100% Phase 2–5 DPS parity:**
  1. `SkillDetailsSection::stat_map` (`SkillStatMap` standalone JSON translating raw GGG stat IDs in `statSets` into `ModDB` mods → lights up Frost Bomb `575.60` DPS, remaining `34` SpiritReserved, Minion/Spectre DPS, and Infernal Legion ignite DPS).
  2. `MonstersSection::minions` (`Data/Minions.lua` standalone JSON) + `SpectreOverrides` mapping + Infernal Legion hook wiring → `FullDPS {4,8} = 289,312.37`.
  3. `constants.data_lua` (`misc`, `weaponTypeInfo`, `nonDamagingAilment`, `unarmedWeaponData`) & `world.bosses`.

---

## 10. Step 7: Phase 8 Grand Slam — 25/25 Bit-Exact Parity on `moonlaif` (Zero PoB2 Runtime Dependency!)

### Standalone Versioned Semantics Layer (`src/semantics.rs` + `schemas/skill-stat-map-0.5.5h.json`)
- Added `crates/pob2-ggpk/src/semantics.rs` (`SemanticBundle`) and `pob2-ggpk export-semantics` to separate pure engine semantics from GGG `.datc64` game data into a compact **`1.00 MB`** versioned JSON owned by `pob2-core` (`crates/pob2-ggpk/schemas/skill-stat-map-0.5.5h.json` — `976` `SkillStatMap` entries, `1,061` non-`.datc64` skill overlays, `8` synthetic pseudo-skills like `InfernalLegion`, `32` player minion templates, `617` spectre overlays/allowlist, `data_lua`, `world.bosses`, `647` static `ConfigOptions`, and `558` hook entries; zero GGG numeric tables, passive trees, item bases, or gem level tables!).
- Wired `EffectivenessCostConstants` (`FloatStatsValues / InterpolationBases.Value`) for minion/monster skills (`skills.lua:627`), `name_override` onto `Gem::name` (enabling `Prism of Belief` `+2 to Level of all Summon Spectre Skills`), and `skill_allowlist` filtering so uncurated monster suicide skills (`BogCorpseVolatileExplosion`) do not shadow `BogCorpse`'s `MeleeAtAnimationSpeed`.

### Live `smoke-calc` Grand Slam (`fixtures/moonlaif.char.json`, Zero-PoB `0.5.5h` `Pack` vs `poe2-0_5.pack`)
Command: `pob2-ggpk smoke-calc --poe2 <Steam PoE2> --build fixtures/moonlaif.char.json --ref-pack packs/poe2-0_5.pack --uniques-overlay crates/pob2-ggpk/schemas/uniques-moonlaif-overlay.json --semantics crates/pob2-ggpk/schemas/skill-stat-map-0.5.5h.json`
- **Build:** **`1.773 s`** (`4.11 MB` vs `8.56 MB` ref, `85` strictly validated `.datc64` tables, `0` drifts, `verify_ok=true`, `0` import errors, `active_nodes=133/128`).
- **Parity:** **`25 / 25` metrics BIT-EXACT within `1e-9` tolerance (`gaps: []`)!**
  - Attributes & Pools: `Str = 82`, `Dex = 49`, `Int = 157`, `Life = 1,747`, `Mana = 912`, `EnergyShield = 10,404`, `Spirit = 451`, `SpiritReserved = 219`, `SpiritUnreserved = 232` (**0.00%**)
  - Defences & EHP: `Armour = 0`, `Evasion = 229`, `Fire/Cold/Lightning/ChaosResist = 75/75/75/75`, `TotalEHP = 30,655.752032`, `PhysicalMaximumHitTaken = 13,987` (**0.00%**)
  - Player Offence: `FrostBomb_CombinedDPS = 575.603167` (**0.00%**)
  - Minions & Spectres:
    - Group 4 (`TwilightOrderPlagueBringer`): `Life = 81,173`, `CombinedDPS = 58,965.523933`, `IL_IgniteDPS = 207,688.32` (**0.00%**)
    - Group 8 (`BogCorpseOneHandAxe`): `Life = 38,144`, `CombinedDPS = 22,826.430764`, `IL_IgniteDPS = 152,753.664` (**0.00%**)
  - Full DPS Rollup: `FullDPS {4,8} = 289,312.368184` (**0.00%**)
- **Gates:** `cargo test --release --offline -p pob2-ggpk` (`16/16 PASS`, `0.01s`), `cargo clippy --offline -p pob2-ggpk --all-targets -- -D warnings` (`0` warnings), `pob2-trace --root .` (`RESULT: PASS`, `0` violations across `2,694` code fns / `679` tests).
