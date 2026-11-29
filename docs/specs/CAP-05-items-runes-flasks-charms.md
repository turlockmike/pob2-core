# CAP-05 — Items, Equipment, Runes, Flasks & Charms

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-05**: resolve every PoE2 equipment slot including dual Weapon Sets, armour, jewellery, flasks and charms; separate local item modifiers (base weapon damage, crit chance, attack speed, armour, evasion, energy shield, block, quality) from global ones; socketed Runes / Soul Cores / Idols with slot-category-dependent effects; corruption, enchants and quality; attribute and level requirements; non-destructive hypothetical item swaps, crafting edits and rune replacements. Serves Goals 2 (parity), 3 (PoE2-native systems) and the "single-item what-if < 0.5 ms" row of DESIGN §4 via CAP-09 overlays. Bound by C2 (immutable state: no in-place mutation during hypotheticals).

## 2. Goals
1. Given a BuildDoc item set, the tree flags it depends on and the active weapon set, produce the **EquipmentState**: per slot the resolved item, its local-math results and its global mod list with sources, matching the oracle's `env.player.itemList` and `env.itemModDB` after `calcs.initEnv`.
2. Local item math is exact: every number `Item:BuildModListForSlotNum` produces (weapon min/max, attack rate, crit chance, armour/evasion/ES/ward, block, Spirit, charm limit, flask and charm data, requirements) matches under the `exact` class, with PoB2's rounding at the same points.
3. Augments resolve per slot category with no cross-category fallback; counters and bonded activation match the fork.
4. Swaps, rune replacements and crafting edits produce a new EquipmentState from an overlay, never by mutating the BuildDoc or the base snapshot.

## 3. Non-goals
- Crafting probabilities, affix weights, currency simulation or item generation; edits are deterministic (set/remove a line, set quality, set a rune, toggle corrupted).
- Trade/price data (DESIGN §5 Explicit Non-Goals) and tooltip rendering.
- PoE1 item mechanics (flask slots 3–5, tinctures, cluster jewel bases, influence crafting).
- Tree-altering jewel behaviour; CAP-04 owns radius/timeless effects. CAP-05 only places jewel items and returns their mod lists.

## 4. Domain model

### 4.1 Slots (verified in `Modules/CalcSetup.lua` and `Classes/ItemsTab.lua`)
| Slot | Rule |
|---|---|
| `Weapon 1`, `Weapon 2` | Weapon Set I (1.0 reserves 2H `TrapTool` weapon class from `Data/Bases/traptool.lua` alongside live weapon types). |
| `Weapon 1 Swap`, `Weapon 2 Swap` | Weapon Set II (`slot.weaponSet = 2`). With set II active the name loses ` Swap`, so every downstream rule sees `Weapon 1`/`Weapon 2`. |
| `Weapon 3`, `Offhand 3` | Druid / Talisman shapeshift form weapon slots (`InventorySlots.lua`). |
| `Helmet`, `Body Armour`, `Gloves`, `Boots`, `Amulet`, `Belt`, `Ring 1`, `Ring 2` | Always active. |
| `Ring 3` | Ignored unless the allocated-node mod list has flag `AdditionalRingSlot`; jewels socketed in it are removed with it. |
| `Flask 1`, `Flask 2` | Life / Mana flasks; `active` comes from the BuildDoc (CAP-10 flask toggles). |
| `Charm 1` … `Charm 3` | Activated in slot order up to `CharmLimit` (§6.6). |
| `Jewel <nodeId>` | Tree jewel sockets; effective only when the node is allocated (CAP-04). |
| `<slot> Jewel Socket N` | Item jewel sockets (`parentSlot`); valid while the parent item has `jewelSocketCount ≥ N`. |
| Character rune slots | GGG `Chakra` inventory (CAP-02); effective only with flag `SocketRunesOnCharacter`. |
| Arm / Leg limb slots | Incursion limbs from `ModIncursionLimb` (CAP-02 mapping). |

### 4.2 Item (from BuildDoc + pack)
`{ id, base, rarity, variant?, quality, crafted_quality, sections{implicit, explicit, enchant, rune, corrupted, crafted, fractured, desecrated}, runes[1..itemSocketCount], flags{corrupted, doubleCorrupted, sanctified, fractured, desecrated, mirrored}, granted_skills[], jewel_socket_count }`. Section lines carry pre-parsed mods (CAP-03); dynamic lines hit the parse cache.

### 4.3 Augment (pack `items.runes`, from `Data/ModRunes.lua`)
Keyed by augment name → slot category (`helmet`, `boots`, `gloves`, `body armour`, `armour`, `caster`, `sceptre`, `wand`, `staff`, `bow`, …) → `{ type ∈ Rune|SoulCore|Idol|AbyssalEye|CongealedMist, limit?, limitId?, localMod, lines, bonded_lines, levelReq, canSocketInUniqueItems, canSocketInJewellery, canSocketInCorruptedSanctified }` (includes the 63 *Aldur's Legacy Runes* introduced in 0.5).

### 4.4 ResolvedItem (derived, immutable, per slot number 1|2)
`{ weapon_data?, armour_data?, flask_data?, charm_data?, spirit_value?, charm_limit?, requirements{str, dex, int, level}, global_mods (source-tagged), counters_delta, diagnostics }`.

## 5. Contracts

| Operation | Input | Output |
|---|---|---|
| `resolve_item` | Item, slot number, bonded state (`all`, `idol`, none), pack | ResolvedItem |
| `equipment_state` | BuildDoc item set, active weapon set, tree flag set (`AdditionalRingSlot`, `GiantsBlood`, `InstrumentsOfPower`, `LordOfTheWilds`, `CanUseBonded`, `SocketRunesOnCharacter`, `CannotGainSpiritFromEquipment`), config | EquipmentState: slot → ResolvedItem, item counters/conditions, active flasks, active charms, granted item skills, requirement rows, diagnostics |
| `replace_item(slot, item)` | EquipmentState overlay | new EquipmentState (oracle `override.repSlotName/repItem`) |
| `replace_rune(slot, socket, augment)` / `replace_character_rune(slot, augment)` | overlay | new EquipmentState (`override.repRune`) |
| `toggle_flask(slot)` / `toggle_charm(slot)` | overlay | new EquipmentState (`override.toggleFlask`) |
| `edit_item(item, edit)` | Item, edit ∈ {add_line, remove_line, set_quality, set_rune, set_corrupted} | new Item + parse diagnostics |
| `validate_slot(item, slot)` | Item, slot | ok or `item.slot_invalid` |

## 6. Behavioural rules

### 6.1 Slot resolution (order of `calcs.initEnv`)
1. Tree flags are computed from the allocated-node mod list **before** items, because they gate slots (`AdditionalRingSlot`), off-hands and bonded lines.
2. Items granted skills are collected for **every** slot, including slots of the inactive weapon set, before the weapon-set skip; CAP-06 binds them by slot.
3. Slots whose `weaponSet` differs from the env's weapon set are skipped; for set II the ` Swap` suffix is stripped.
4. Off-hand compatibility when a two-handed weapon replaces `Weapon 1`: the off-hand stays only for **Giant's Blood** (two-hand sword/axe/mace + non-quiver), **Instruments of Power** (staff + focus), **Lord of the Wilds** (talisman + non-unique/non-relic sceptre), or **bow + quiver**; otherwise it is dropped with `item.offhand_blocked`. The oracle rewrites equipped items in `MAIN` mode when a keystone is lost (`ValidateWeaponSlots`); Rust never mutates the build and reports the same drop as a diagnostic.
5. Item disablers: `DisablesItem` tags (and `CanNotUseHelm` ⇒ Helmet) build disabler chains; along each chain every other item is disabled, cycles broken as in the fork. Skipped when config `ignoreItemDisablers` is set.
6. Tree jewel sockets: require an allocated node and a valid item; `Limited to N` jewels beyond the limit are disabled (key `Historic` for Timeless) unless `ignoreJewelLimits`. Item jewel sockets scale their jewel by the parent's `socketedJewelEffectModifier`; `containJewelSocket` nodes add `SocketedJewelEffect`; `jewelIncEffectFromClassStart` adds `distanceToClassStart × pct/100` except in `sinister` sockets.

### 6.2 Local vs global math (`calcLocal`)
A mod is **local** and consumed (removed from the item's global list) iff its name and kind match, `flags` equal the queried flags exactly, `keywordFlags = 0`, and it has no tag other than `InSlot`. Local results, with Q = quality:

| Quantity | Formula (rounding point) |
|---|---|
| Physical min/max | `round((base + flat) × (1 + PhysicalDamage INC/100) × (1 + Q/100))`; Q term is 0 when `AlternateQualityWeapon` is present. |
| Elemental min/max | `round((base + flat) × (1 + (Local<Type>Damage + LocalElementalDamage) INC/100))`; chaos takes flat only. |
| Attack rate | `round(AttackRateBase × (1 + attack Speed INC/100), 2)`; reload speed inherits attack speed INC. |
| Crit chance | `round((CritChanceBase + flat) × (1 + CritChance INC/100), 2)`. |
| Range | `Range + WeaponRange + 10 × WeaponRangeMetre` (+ alternate-quality term). |
| Armour / Evasion / ES | `round((own base + hybrid bases) × (1 + (own INC + hybrid INCs + Defences INC)/100) × (1 + Q/100))` with hybrids `ArmourAndEvasion`, `EvasionAndEnergyShield`, `ArmourAndEnergyShield`; Q term 0 under `AlternateQualityArmour`. Per-level variants are left unrounded. |
| Runic Ward | Live 0.5 (`Runeforged`/`Runemastered` bases via Verisium Runeforging; pure bonus `≤ ilvl 55`, trades base Armour/Evasion/ES `> ilvl 55`): `round((base Ward + flat Ward) × (1 + (Ward INC + Defences INC)/100) × (1 + Q/100))`; Q term 0 under `AlternateQualityArmour`. |
| Block | `floor((BlockChance base + flat) × (1 + INC/100))`. |
| Spirit | `round((base.spirit + flat) × (1 + Spirit INC/100))`, emitted as player `Spirit BASE` unless `CannotGainSpiritFromEquipment`, which also strips Spirit BASE lines from the item. |
| Requirements | `floor((req + flat) × (1 + INC/100))` per attribute; `NoAttributeRequirements` zeroes them; `AttributeRequirementsConverted*` redistributes before flooring. |

After local math, weapon `Accuracy`, `CritMultiplier`, attack `LifeOnHit`/`ManaOnHit`, attack physical leech and non-spell `ImpaleChance` mods gain `Condition: MainHandAttack|OffHandAttack`; non-spell `PoisonChance`/`BleedChance` likewise. Templates `{SlotName}`, `{Hand}`, `{OtherSlotNum}` are substituted per slot number; `SlotNumber`/`InSlot` tags filter lines by slot number. Each item adds `Multiplier:QualityOn<slot>`; base movement penalty becomes `MovementSpeed BASE` gated by `IgnoreMovementPenalties`.

### 6.3 Augments
- For socket i ≤ `itemSocketCount`, the augment's lines come from `ModRunes[name][slot category of the item]`. A missing category yields `item.unknown_rune_for_slot` and no mods; the engine never borrows another category's lines (CAP-01 §9).
- Effect scaling: `socketedRuneEffectModifier`, `socketedSoulCoreEffectModifier` and `socketedAugmentItemEffectModifier` (local INC) scale the augment's mods by type.
- **Bonded lines** apply when the tree grants `CanUseBonded` (state `all`) or, for Idol augments only, when the item has `SocketedIdolsUseBondedModifiers` (state `idol`). Bonded mods are prepended to the base list before local math.
- Counters: `IdolsInEquipment`, `NonIdolAugmentsInEquipment` (Runes + Soul Cores + other non-Idol types), `RunesSocketedIn<slot>`; per-name counts are summed per `limitId` (or name) and checked against `limit` ⇒ `item.augment_limit_exceeded` warning (oracle `augmentLimitWarning`); the oracle still applies the mods, and so does Rust.
- Placement legality (`canSocketInUniqueItems`, `canSocketInJewellery`, `canSocketInCorruptedSanctified`, `levelReq` vs character level) is enforced by PoB2's item editor (`ItemsTab` rune filter), not by its calc; Rust validates it as warnings and never removes mods, so calc parity holds for imported items that violate it.
- Character rune slots apply only with `SocketRunesOnCharacter`; their mods go straight to the item mod DB.

### 6.4 Item counters, conditions and special items
- Non-jewel, non-flask, non-charm items add `UniqueItem|RareItem|MagicItem|NormalItem` (relic counts as unique), condition `<Rarity>In<slot>`, `CorruptedItem` or `NonCorruptedItem`, and `<Type>Item` multipliers. *(PoE2 has 0 Abyss Jewel bases — Abyssal Eyes are gear Augments; legacy PoE1 `AbyssJewel` / `Have<BaseName>` counters are Phase 8 purge targets.)*
- Item-specific logic is a registered **behavior hook** with its own test, never inline special-casing: **PoE2 Mageblood** (live 0.5: 14 `Legacy of <Flask>` variants, 4 rolled slots with duplicates allowed, each distinct legacy applied once × `floor((1 + totalDuplicates × effectPerDupe/100) × base)`), Necromantic Talisman (node 39935: amulet mods become minion mods, CAP-07), Kalandra's Touch (copies the other ring, adjusts corrupted counters), Focus (`EffectOfBonusesFromFocus`), Quiver (`EffectOfBonusesFromQuiver`), corrupted-jewel effect scaling. *(PoE1-only uniques/skills `The Iron Mass`, `The Dancing Dervish`, and `Energy Blade` do not exist in PoE2 0.5 and are excluded / Phase 8 purge targets.)* Unregistered hooks ⇒ `item.unsupported_hook` warning.
- Class-restricted items set condition `<ItemTitle>` to the restriction; `charmLimit` items add `CharmLimit BASE`.

### 6.5 Flasks
- Flask data: `duration = round(base × (1 + Duration INC/100) / (1 + FlaskRecoveryRate INC/100) × Duration MORE, 1)`; `lifeBase|manaBase = base × (1 + Q/100) × (1 + FlaskRecovery INC/100)`, split into instant (`FlaskInstantRecovery` %) and gradual parts; `chargesMax = (base + flat) × (1 + INC/100)`; `chargesUsed = floor(base × (1 + INC/100))`; `effectInc = FlaskEffect INC + LocalEffect INC`.
- Recovery mods (`calcFlaskRecovery`) are produced only when the flask's effect is not removed at full (`<Type>FlaskEffectNotRemoved` on the item or player): total = `base × (1 − instant/100) × (1 + Flask<Type>Recovery INC/100) × MORE × (1 + duration INC/100)`; rate = total / adjusted duration as `<Type>Recovery BASE`, rerouted by `<Type>FlaskAppliesToEnergyShield|Life` and `LifeFlaskRecoveryAppliesToWard`.
- Effect = `1 + (FlaskEffect INC + item effectInc)/100`, applied by scaled insertion (CAP-03 §5) *(PoE2 has 0 Utility Flasks; legacy PoE1 `MagicUtilityFlaskEffect` is quarantined solely for PoB2 compat and slated for Phase 8 purge)*. Buffs of flasks sharing a key do not stack: per matching mod the larger value wins (`mergeBuff`). `FlasksDoNotApplyToPlayer` diverts buffs to non-player recipients. Flasks merge only in combat mode, then keystones are re-merged.
- Multipliers: `LifeFlaskRecovery` = highest life-flask total; `<subType><Slot>MaxCharges` per flask; condition `UsingFlask`.

### 6.6 Charms
- `CharmLimit = min(Override(CharmLimit) or Sum(BASE CharmLimit), 3)`. Sources: base `charmLimit` on the belt plus local `Has N Charm Slots`, quest `+1 Charm Slot` (CAP-10), `Cannot use Charms` ⇒ OVERRIDE 0.
- Active charms are ordered by slot index, then item id; the first `CharmLimit` are used, the rest report `item.charm_over_limit` (info); output `EmptyCharms` = unused limit.
- Charm data: `duration = round(base × (1 + Duration INC/100) × (1 + Q/100) × Duration MORE, 1)`; charges as flasks; effect = `1 + (CharmEffect INC + item effectInc [+ MagicCharmEffect if magic])/100`, scaled insertion and `mergeBuff` keyed by base name (uniques by title). Conditions `UsingCharm`, `Using<BaseName>`. The "Used when …" implicit and `utilityMods` are retained as text and parsed by CAP-03; activation is a CAP-10 toggle, not a simulation.

## 7. Edge cases
- The same flask or charm item in two slots keeps its earliest active slot index for ordering.
- A Weapon Set II build where only `Weapon 1 Swap` is filled: Weapon Set II env sees an empty `Weapon 2`; unarmed rules are CAP-08's.
- Range text on unrolled uniques must be resolved to a variant/roll before parsing (CAP-03 `parse.unresolved_range`).
- Default-quality normalisation (`NormaliseQuality`: non-unique, non-corrupted, non-mirrored, non-charm items below base quality) uses the quality recorded in the BuildDoc; the oracle's GUI default is pinned in the CAP-12 harness config.
- Imported GGG properties (armour, Spirit, charges) are recomputed; mismatches surface as CAP-02 `import.property_mismatch` and are kept as test oracles.
- Items in `Ring 3` without the flag still contribute granted skills to the skill list (rule 6.1.2 order), matching the fork.

## 8. Diagnostics
`item.slot_invalid`, `item.offhand_blocked`, `item.ring3_inactive`, `item.disabled_by_item`, `item.jewel_socket_unavailable`, `item.jewel_limit_exceeded`, `item.unknown_rune_for_slot`, `item.augment_limit_exceeded`, `item.augment_placement_invalid`, `item.augment_level_req`, `item.charm_over_limit`, `item.requirement_unmet`, `item.unsupported_hook`, `item.local_math_unmodelled`.

## 9. Dependencies
CAP-01 (bases, uniques, `ModRunes`, flask/charm bases), CAP-02 (items, item sets, flask/charm activation, character rune slots), CAP-03 (line parsing, local classification, scaled insertion), CAP-04 (allocated-node flags, jewel socket nodes). Consumed by CAP-06 (granted skills, `SocketedIn` mods), CAP-07 (talisman/item-set minion mods), CAP-08 (pools, weapon data) and CAP-09 (overlays).

## 10. Verification & acceptance
1. **moonlaif equipment:** all 15 equipped entries resolve; per slot, armour/evasion/ES/block, Spirit (`Rattling Sceptre`, quality 20, GGG property Spirit 180), requirements and global mod lists equal the oracle's `itemList` data (`exact`); runes `Greater Iron Rune`, `Primate Idol`, `Idol of Ralakesh`, `Amanamu's Gaze` contribute the oracle's mods; `CharmLimit`, active charms (Thawing Charm) and flask data match.
2. **Local-math property test:** randomized bases × random local lines (flat, INC, hybrid, quality, alternate quality) through a CAP-12 micro-harness calling the oracle's `Item` class; every field in §4.4 equal under `exact` after PoB2 rounding.
3. **Augment matrix:** for every augment × slot category in the pack, resolved mods equal the oracle's `itemMods.Runes` lookup, including bonded `all`/`idol` states.
4. **Weapon sets:** a corpus build with different weapons per set reproduces per-set weapon data, Spirit and requirements; each set's env matches the oracle evaluated with that set active.
5. **Overlays:** `replace_item`, `replace_rune` and `toggle_flask` overlays equal a full re-evaluation of the edited BuildDoc for every slot of moonlaif (CAP-09 invariant); the base snapshot is bit-identical afterwards.
6. **Performance:** `resolve_item` < 20 µs; full `equipment_state` for moonlaif < 200 µs on the N150.
