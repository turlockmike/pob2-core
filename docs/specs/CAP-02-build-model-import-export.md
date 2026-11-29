# CAP-02 — Build Model, Import & Export

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-02**: a canonical immutable-friendly build document covering class, ascendancy, level, passive allocations incl. Weapon Set splits, items and item sets, flasks/charms, socket groups/gems/spectres and configuration; import & export across every native GGG format and community build-sharing format (PoB2 XML, PoB2 share codes, GGG Character API JSON, GGG in-game Build Planner `.build` JSON, and community sharing formats such as `poe.ninja` / `pobb.in` payloads); explicit structured diagnostics instead of silent drops. Performance target: load build < 50 ms (DESIGN §4). Bound by C1 (offline core: import from local input only; optional network fetchers live outside the core engine) and C3 (structured diagnostics, never silent drops).

## 2. Goals
1. One canonical **BuildDoc** that all other capabilities read; no capability reads raw XML/JSON.
2. Lossless round trip for PoB2 XML: `import(xml) → export → import` yields an equal BuildDoc, and PoB2 opens the exported XML with identical calc outputs.
3. Native GGG & community interoperability: support every format GGG natively supports (Character API JSON, in-game Build Planner `.build` JSON) and standard community sharing formats (PoB2 XML, PoB2 share codes as exported by PoB2 / `poe.ninja` / `pobb.in`, and any future standard community build-sharing schemas).
4. GGG JSON import reproduces the v0 fork importer (`Classes/ImportTab.lua` `ImportItemsAndSkills` + `ImportPassiveTreeAndJewels`) field for field.
5. Every piece of input that is not mapped appears in diagnostics with its location.

## 3. Non-goals
- Downloading characters from GGG (separate opt-in tool; the CLI takes a file or stdin).
- PoE1 PoB XML (`<PathOfBuilding>` root) — rejected with `import.poe1_build`.
- Preserving PoB GUI-only state beyond what export needs (tree view zoom, UI panel widths). Such elements are retained verbatim as opaque `passthrough` nodes so export does not lose them.

## 4. Domain model (BuildDoc)

| Field | Type / content | Source mapping |
|---|---|---|
| `schema` | BuildDoc schema version | — |
| `game_version` / `tree_version` | e.g. `0.5.5g` / `0_5` | GGG `metadata.version`; XML `Spec@treeVersion` |
| `character` | class, ascendancy, secondary ascendancy, level, name, league | GGG `class` = `Witch3` ⇒ class Witch, ascendancy index 3 (Lich); XML `Build@className/ascendClassName` |
| `passives` | allocated node set; per-node weapon set (0/1/2); attribute choice per attribute node (Str/Dex/Int); switchable-node choice; jewel socket → item; granted-passive sources are *not* stored (derived by CAP-04). *(PoE2 has 0 Passive Masteries; legacy XML `masteryEffects=""` is quarantined strictly in `passthrough`/XML-compat and never part of core `BuildDoc.passives`, slated for Phase 8 cleanup.)* | GGG `hashes`, `specialisations.set1/set2`, `skill_overrides`, `jewel_data`, `alternate_ascendancy`; XML `Spec@nodes`, `WeaponSet1/2@nodes`, `Overrides/AttributeOverride@strNodes/dexNodes/intNodes`, `Sockets/Socket` |
| `items` | item table keyed by stable item id; each item keeps raw text lines by section (implicit, explicit, enchant, rune, corrupted, crafted, fractured, desecrated, mutated) plus structured fields (base, rarity, quality, ilvl, sockets, socketed augments, local Runic Ward / defences, influence-like flags: corrupted, doubleCorrupted, mutated, sanctified, fractured, desecrated, mirrored) | GGG equipment/jewels; XML `Items/Item` text |
| `item_sets` | named sets mapping slot → item id, incl. `Weapon 1/2`, `Weapon 1 Swap/2 Swap`, `Weapon 3/Offhand 3` (Talisman shapeshift), `Flask 1/2`, `Charm 1..3`, `Jewel <nodeId>`, `Ring 3`, `Transcendent Arm/Leg` (`IncursionArm*/Leg*`), rune slots on character | GGG `inventoryId` mapping (§6.1); XML `ItemSet/Slot` |
| `skill_sets` | socket groups: label, enabled, includeInFullDPS, groupCount, weapon set binding (`set1`/`set2`), source (gem/item-granted; Phase 8 promotes weapon/item innate skills to first-class `innate(slot)` slots decoupled from item-instance destruction so supports survive weapon swaps cleanly while keeping PoB2 XML translation quarantined in `pob2-model`), main active skill index; gems: gem id, level, quality, enabled, count, stat set index, skill part, stage count, minion selection (spectre id), corrupted level | GGG `skills[]` with `socketedItems`; XML `Skills/SkillSet/Skill/Gem` attributes |
| `spectres` | spectre/companion ids available to the build | XML `Build/Spectre@id`, `BeastCompanion@id`; GGG spectre gems (`Spectre: <name>`) |
| `config` | config sets: option var → value; custom modifier lines | XML `Config/ConfigSet/Input\|Placeholder\|CustomModifierBlock`; GGG `quest_stats` (via CAP-10) |
| `selection` | main socket group, active item/skill/config set, Full DPS membership | XML `Build@mainSocketGroup` etc.; GGG: largest group (PoB's `GuessMainSocketGroup`) |
| `passthrough` | unrecognised but well-formed XML elements, preserved for export | — |
| `diagnostics` | import diagnostics | — |

Invariants:
- BuildDoc is a value: edits produce a new BuildDoc (structural sharing allowed). Hypothetical evaluations never mutate it (CAP-09).
- Every referenced id (node, gem, base, unique, rune, spectre, config var) is either resolved in the Data Pack or carried with an `unresolved` marker plus diagnostic.
- Item ids are stable across edits; slot references never dangle.

## 5. Formats

| Format | Detection | Notes |
|---|---|---|
| PoB2 XML | root element `PathOfBuilding2` | Sections saved by PoB2: `Build`, then `Calcs`, `Config`, `Import`, `Items`, `Notes`, `Party`, `Skills`, `Tree`, `TreeView` (sorted). |
| Share code | base64url text (`-`/`_` alphabet, padding optional, whitespace ignored) that inflates (zlib) to PoB2 XML | Decode: strip whitespace, map `-`→`+`, `_`→`/`, base64-decode, zlib-inflate. Encode: deflate, base64, map back. Covers PoB2, `poe.ninja`, `pobb.in`, and community build-share codes. |
| GGG Character JSON | object with `character` (or the character object itself) containing `class`, `passives`, `equipment` | `realm: poe2` required, else `import.wrong_realm`. |
| GGG Build Planner `.build` | JSON object whose `passives` is an array and that has none of `character`, `class`, `equipment` | The in-game planner file (`Documents/My Games/Path of Exile 2/BuildPlanner/*.build`, also served by `poe.ninja`): `name`, `author`, `ascendancy` (internal id, `Mercenary3`), `passives[]{id: stringId, weapon_set?: 1\|2}`, `skills[]{id, support_skills[]{id}}`. Unparsable JSON keeps the character-JSON route (`import.json_malformed`). |

Detection is content-based (the v0 `load_input` sniffing test: `<PathOfBuilding2/>` ⇒ XML, `{"character":…}` ⇒ GGG Character JSON, Build Planner JSON ⇒ `.build`, base64 text ⇒ code); an explicit format flag overrides.

## 6. Import rules

### 6.1 GGG JSON (mirrors `ImportTab.lua`)
- **Slots:** `Weapon`→Weapon 1, `Offhand`→Weapon 2, `Weapon2`→Weapon 1 Swap, `Offhand2`→Weapon 2 Swap, `Weapon3`→Weapon 3 / `Offhand3`→Offhand 3 (Talisman shapeshift), `Helm`→Helmet, `BodyArmour`, `Gloves`, `Boots`, `Amulet`, `Ring`→Ring 1, `Ring2`→Ring 2, `Ring3`→Ring 3, `Belt`, `IncursionArm*/Leg*`→Transcendent Arm/Leg slots.
- **Flask inventory:** `x ≤ 1` ⇒ `Flask x+1`; `x ≥ 2` ⇒ `Charm x−1` (moonlaif: Thawing Charm at x=2 ⇒ Charm 1).
- **Jewels:** `PassiveJewels` item at `x` ⇒ socket node `tree.jewelSlots[x+1]`; unknown index ⇒ diagnostic, jewel retained unassigned (the v0 fork silently skipped it).
- **Character rune slots:** `Chakra` inventory ⇒ character rune slot by `x` (only effective when `SocketRunesOnCharacter` is granted; CAP-05).
- **Socketed items:** jewel-type socketed items (Diamond/Emerald/Ruby/Sapphire) go to `<slot> Jewel Socket N`; everything else is an augment name appended to the item's rune list (`Greater Iron Rune`, `Primate Idol`).
- **Item text:** GGG markup `[Tag|Display]` is reduced to `Display`; `explicitMods` entries may be strings or `{description, flags}` (e.g. `flags.desecrated`); `runeMods`, `enchantMods`, `implicitMods`, `utilityMods` (charms), `fracturedMods`, `desecratedMods`, and `mutatedMods` (Vaal Cultivation Orb) are kept in their sections, along with `Runic Ward` (`Runeforged`/`Runemastered`) properties. Lines prefixed `Bonded:` are kept verbatim (activation is CAP-05's job).
- **Quality / properties:** quality from `[Quality]` property; base Spirit, defences and charges from `properties` are retained for cross-checking but recomputed by CAP-05 (mismatch ⇒ `import.property_mismatch` info).
- **Passives:** `hashes` plus every id in `specialisations.setN` (added to the allocation with weapon set N); `skill_overrides` named Strength/Dexterity/Intelligence set the attribute choice of that attribute node; `jewel_data` gives socket type/radius hints; `quest_stats` lines feed CAP-10 quest reward config; `level` sets character level with auto-level off; resistance penalty defaults to Endgame (−60%).
- **Skills:** each top-level gem with `socketedItems` becomes one socket group (order preserved; moonlaif has 10). Support detection uses `support: true`; a non-support gem socketed in another skill (Temporal Chains under Blasphemy) is an active gem of that group. Spectre gems named `Spectre: <name>` resolve the spectre by name to its metadata id. Item-granted skills (`grantedSkills`, e.g. "Level 18 Skeletal Warrior Minion" on the sceptre) become item-sourced groups.
- **Main group:** the group with the most gems (PoB's `GuessMainSocketGroup`), recorded as a guess (`import.main_group_guessed` info).

### 6.2 PoB2 XML
- Parse all attributes listed in §4. Unknown attributes on known elements are preserved in `passthrough` and reported as `import.unknown_attribute` (info).
- Gem identity resolution order: `gemId` → `variantId` → `skillId` → `nameSpec` (PoB's own order); failure ⇒ `import.unknown_gem` and the gem is kept disabled.
- Items are PoB item text; parsing to structured fields uses the same rules as PoB2 `Item:ParseRaw` (rarity, name/base lines, `Quality:`, `Runic Ward:` / `Ward:`, `Sockets:`/`Rune:` lines, `Implicits: N`, `{crafted}`/`{fractured}`/`{enchant}`/`{rune}`/`{mutated}` tags, `Corrupted`, `Sanctified`).

### 6.3 GGG Build Planner `.build`
- **Character:** `ascendancy` is an ascendancy `internalId` (`Mercenary3` ⇒ class Mercenary, ascendancy Gemling Legionnaire; `Witch3b` ⇒ Abyssal Lich) resolved against the pack's latest tree; a bare class name gives the class without ascendancy; an unknown number ⇒ `import.unknown_ascendancy` (class kept), unknown class ⇒ `import.unknown_class`. `name` is the character name; `author` is kept in `passthrough` for export. Level is not in the file: level 1 with auto-level.
- **Passives:** each `id` is a tree node `stringId` (`attributes107`, `jewel_slot1974`, `AscendancyMercenary3Notable1_`), resolved to the node hash through the pack's `Node.string_id`. `weapon_set` 1/2 ⇒ weapon set 1/2, absent ⇒ 0 (both); any other value ⇒ 0 plus `import.unknown_node`. An unknown `stringId` ⇒ `import.unknown_node` and the entry is kept in `passthrough` (`GggBuild/Passive`) so export writes it back.
- **Skills:** each `skills[]` entry becomes one socket group: the skill gem first, then `support_skills` in file order. Gem ids are gem `gameId`s, written by GGG with either the `Metadata/Items/Gem/` or `Metadata/Items/Gems/` prefix; matching folds both to one form and tries the pack `gameId`, then the pack metadata id. The support flag comes from the pack gem (a skill gem under `support_skills`, Tornado under Cast on Dodge, stays an active gem). Unknown gems ⇒ `import.unknown_gem`, kept disabled with the raw id. Gems are at their natural max level, quality 0.
- **Main group:** as §6.1 (`import.main_group_guessed`).
- **Partial format:** every import emits `import.ggg_build_partial` (info) stating that gear, jewels, attribute choices, level, gem levels and configuration are absent, with resolved/unresolved counts in `data`. Unknown keys ⇒ `import.unknown_attribute` (info). Malformed entries (wrong JSON types) never panic; they become diagnostics.

## 7. Export rules
- XML export writes `PathOfBuilding2` with the section order PoB2 uses and the `passthrough` elements restored in place.
- Weapon-set allocations are written as `WeaponSet1`/`WeaponSet2` elements with sorted node lists; attribute choices as `AttributeOverride`; jewel sockets as `Sockets/Socket@nodeId,itemId`.
- Values the engine computes (`PlayerStat`, `MinionStat`, `FullDPSSkill`) are written from the Rust engine's outputs so PoB2's build list shows correct numbers; they are never read back as inputs.
- Share code = deflate(XML) → base64url without line breaks.
- `.build` export (`--format build`, any BuildDoc, needs the pack): deterministic pretty JSON (2-space indent) with keys `name`, `author`, `ascendancy`, `passives`, `skills` in that order so users can drop an optimized `pob2` plan straight into PoE2's in-game Build Planner. `ascendancy` is the ascendancy `internalId` (from the document, else looked up by ascendancy name, else the class name). Passives: allocated node hashes → `stringId`, sorted by hash, `weapon_set` written only for weapon-set nodes, class-start roots left out (the ascendancy start node is written, as GGG does), unresolved `.build` passives appended from `passthrough`. Skills: gem-origin socket groups of the active skill set, first gem as `id` and the rest as `support_skills`, each as the pack gem's `gameId` (GGG's spelling), else the gem id as imported. Item-granted groups (`export.item_skill_skipped`), nodes without a `stringId` (`export.unknown_node`) and gems without any id (`export.unknown_gem`) are left out with a diagnostic.

## 8. Edge cases
- Weapon-swap items ignored option (`charImportItemsIgnoreWeaponSwap` in PoB) is an import flag, default off.
- Legacy PoB2-XML-compat-only naming hacks (`Two-Toned Boots` and `Energy Blade` — neither exists in PoE2 0.5) are quarantined behind named compat rules with tests while PoB2 XML parity is active and scheduled for Phase 8 removal rather than treated as PoE2 domain requirements.
- Gems whose level exceeds the gem's max level for the pack (`naturalMaxLevel` + bonuses) are kept as given and flagged `import.gem_level_out_of_range`.
- Unknown class string (`Witch9`) ⇒ `import.unknown_ascendancy`, class imported without ascendancy.
- Empty item names (`name: ""`): base is found by longest base-name match inside `typeLine`, yielding prefix/suffix for magic items (PoB's behaviour).
- Duplicated support of the same family in one group is kept as authored; precedence is CAP-06's job.

## 9. Diagnostics
`import.unknown_format`, `import.poe1_build`, `import.wrong_realm`, `import.xml_malformed`, `import.code_inflate_failed`, `import.unknown_class`, `import.unknown_ascendancy`, `import.unknown_node`, `import.unknown_jewel_socket`, `import.unknown_base`, `import.unknown_unique`, `import.unknown_rune`, `import.unknown_gem`, `import.unknown_spectre`, `import.unknown_slot`, `import.unknown_attribute`, `import.property_mismatch`, `import.gem_level_out_of_range`, `import.main_group_guessed`, `import.ggg_build_partial`; `.build` export: `export.unknown_node`, `export.unknown_gem`, `export.item_skill_skipped`. Each carries a location (`equipment[3].explicitMods[2]`, `Skills/SkillSet[1]/Skill[4]/Gem[2]`).

## 10. Dependencies
CAP-01 (id resolution, tree jewel slots, gem/spectre names). CAP-04/05/06/10 consume the BuildDoc. CAP-12 uses the corpus round-trip.

## 11. Verification & acceptance
1. **moonlaif GGG import** equals the oracle's loaded build: class Witch, ascendancy Lich, level 97, 128 allocated nodes, tree `0_5`, 15 equipment entries mapped (10 gear slots + Flask 1–2 + Charm 1–3 from `Flask` x = 0..4), 5 jewels on sockets, 10 socket groups with the gem lists of `moonlaif.baseline.json` `player_groups`, Amulet anoint line `Allocates Warlord Leader`, quest stats incl. `+100 to Spirit` and `+1 Charm Slot`. Zero `error` diagnostics.
2. **XML round trip:** for every corpus build, `import(xml) == import(export(import(xml)))` (BuildDoc equality, `passthrough` included).
3. **Oracle round trip:** the Rust-exported XML loaded into the oracle produces the same CAP-12 metric snapshot as the original input (all tolerance classes).
4. **Share code:** decode(encode(xml)) == xml byte-for-byte; the v0 test path "load the engine's own XML export and the same build as a PoB build code" passes.
5. **Sniffing:** the v0 three-file sniff test passes (XML, JSON, code each detected exactly once).
6. **Fuzz:** malformed XML/JSON/base64 inputs never panic; they return `import.*` errors.
7. **Performance:** moonlaif GGG JSON import (incl. item text parse, excluding first pack load) < 50 ms on the N150.
8. **`.build` round trip:** `fixtures/ggg-build/moon_blaster.poe-ninja.build` imports as Mercenary / Gemling Legionnaire with 156 resolved passives (108 shared, 24 weapon set 1, 24 weapon set 2), 12 socket groups with 41 supports, all gems resolved, zero `error` diagnostics. `import → export → import` gives equal passives, weapon sets, character and skill sets; the export has the original's (stringId, weapon_set) set and its skill/support id lists byte for byte; export is a fixpoint. GGG character JSON and PoB2 XML documents export to `.build` and re-import, with explicit diagnostics for omitted gear/config fields.
