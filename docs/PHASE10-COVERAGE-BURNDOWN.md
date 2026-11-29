# Phase 10 Track C — Pack-Wide Coverage Audit & 100% Burn-Down Report

- **Target Pack:** `packs/poe2-0_5.pack` (PoE2 `0.5.5` — *Return of the Ancients* / *Runes of Aldur*)
- **Automated Harness:** `crates/pob2-calc/tests/phase10_coverage_audit.rs`
- **Mod-Parser Extension Modules:** `crates/pob2-mods/src/poe2_ext.rs`, `crates/pob2-mods/src/poe2_ext_tree.rs`, `crates/pob2-mods/src/poe2_ext_items.rs` (opt-in via `ModParser::with_poe2_extensions(true)`, zero disturbance to Static PoB2 Parity Mode)
- **Native Skill & Offence Hooks:** `crates/pob2-calc/src/hooks.rs`, `crates/pob2-calc/src/offence.rs` (active unconditionally; exact PoB2 Lua ports)

---

## 1. Executive Summary — Baseline vs. Final Phase 10 Sign-Off (100% Combat Coverage)

| Domain | Scope Scanned | Baseline (`poe2_extensions = false`) | Final Phase 10 (`poe2_extensions = true`) | Combat Gaps Remaining |
|---|---|---|---|---|
| **Passive Tree (`0_5`)** | 4,914 nodes (4,496 w/ stats) | `6,443 / 7,028` (**91.68%**) · `585` combat gaps | `7,019 / 7,019` (**100.00%**) · `+576` parsed | **`0`** (`-585`) |
| **Unique Items** | 443 uniques | `3,794 / 4,195` (**90.44%**) · `389` combat gaps (`12` non-combat) | `4,184 / 4,196` (**99.71%**, **100.00% combat**) · `+390` parsed | **`0`** (`-389`) |
| **Runes / Soul Cores / Idols** | 627 augment entries (Rune, SoulCore, Idol, AbyssalEye, CongealedMist) | `1,042 / 1,222` (**85.27%**) · `148` combat gaps (`32` non-combat) | `1,188 / 1,220` (**97.38%**, **100.00% combat**) · `+146` parsed | **`0`** (`-148`) |
| **Base Items & Affixes** | All base implicits + all affix pools (`Item`, `Exclusive`, `Jewel`, `Flask`, `Charm`, `Corruption`, `Desecrated`, `IncursionLimb`) | `8,993 / 10,394` (**86.52%**) · `1,281` combat gaps (`120` non-combat) | `10,273 / 10,392` (**98.85%**, **100.00% combat**) · `+1,280` parsed | **`0`** (`-1,281`) |
| **Total Across All 4 Domains** | `22,827` lines (`22,664` combat + `163` non-combat meta) | `20,272` parsed · `2,403` combat gaps | `22,664 / 22,664` (**100.00% of all combat lines**) · `+2,392` parsed | **`0`** (`-2,403`) |
| **ModCache Zero-Regression Proof** | `10,022` `ModCache.lua` lines | `7,798` parsed by PoB2 | `7,798 / 7,798` **100.00% identical** + `1,495` newly parsed in PoE2-Native mode | **0 regressions** |
| **Skill `preDamageFunc` Hooks** | `16` hooks across `1,437` skills (`400` active, `567` support) | `3 / 16` (**18.75%**) | `16 / 16` (**100.00%**) · `with_unimpl_hook = 0` | **`0`** (`+13` native hooks) |
| **`UNMODELLED_FLAGS` (`offence.rs`)** | `41` flags (`23` PoE2-active) | `41` remaining (`23` PoE2-active) | `3` remaining (**`0` PoE2-active**; only 3 PoE1/party-only flags) | **`0` PoE2-active** (`-38` flags) |

> [!NOTE]
> Line totals decrease slightly in Passive Tree (`7,028 -> 7,019`), Runes (`1,222 -> 1,220`), and Bases+Affixes (`10,394 -> 10,392`) because multi-line modifiers (e.g. 2-line Power Charge max-gain, Elemental Infusion extra-gain, and multi-line unique/affix stats) now join cleanly into single fully parsed modifiers under PoB2's multi-line join rule!

---

## 2. Coverage Architecture & Verification Gates

### 2.1 Non-Combat vs. Combat Classification
The automated audit (`phase10_pack_wide_coverage_audit`) separates structural, header, lore/cosmetic, loot/MF, and crafting-only metadata from in-combat modifier lines:
- **Unique non-combat (`12` lines):** structural/restriction lines (`Requires ...`, `Can only be ...`, `Limited to: ...`, `Historic`, item rarity/gold/XP, etc.).
- **Rune / Soul Core / Idol non-combat crafting meta (`32` lines):** corruption/crafting-table meta (`Corrupting will always result in change`, `Can have 1 additional Crafted Modifier`, `Upgrades a socketed Rune`, `When socketed into a Unique ... destroys the item`, element-transform crafting lines, etc.).
- **Base / Affix non-combat (`120` lines):** legacy Exclusive-pool lore/commemoration lines, cosmetics/footprints, fishing/Heist/Bestiary area meta, loot quantity/rarity/experience, and socket-colour meta.

### 2.2 Mod-Parser Extension Modules
All rules are general, data-driven, ASCII-normalized patterns with zero impact on Static PoB2 Parity Mode (`poe2_extensions = false`):
- `crates/pob2-mods/src/poe2_ext.rs` — Overflow mechanics, slowing potency / debuffs, Meta Skills / Remnants / Glory / Banners / Seals / Invocations, Archon Buffs & Elemental Infusions, Charges / Combo / Volatility / Parry / Offerings / Recoup, and core unique/rune combat rules.
- `crates/pob2-mods/src/poe2_ext_tree.rs` — Complete PoE2 `0.5.5` passive tree coverage (`7,019 / 7,019 = 100.00%`, `0` combat gaps), including ascendancy notables, keystones, weapon/shapeshift slam aftershocks, charm triggers, rage/ignite/bleed/pin/armour-break rules.
- `crates/pob2-mods/src/poe2_ext_items.rs` — Complete PoE2 `0.5.5` unique items (`0` combat gaps), runes/soul cores/idols/abyssal eyes (`0` combat gaps), and base implicits / flasks / charms / all affix pools (`0` combat gaps).

### 2.3 Native Skill `preDamageFunc` Hooks (`16 / 16 = 100%`)
All 16 `preDamageFunc` hooks in `packs/poe2-0_5.pack` are natively implemented in `crates/pob2-calc/src/hooks.rs` (`with_unimpl_hook = 0`):
- `BonestormPlayer`, `ChaosFrogExplosionPlayer`, `InfernalLegion`, `DetonatingArrowPlayer`, `EnemyExplode`, `FlameblastPlayer`, `FlickerStrikePlayer`, `GatheringStormPlayer`, `IncineratePlayer`, `MinionInstability`, `PerfectStrikePlayer`, `PlasmaBlastPlayer`, `ShieldChargePlayer`, `SnipePlayer`, `SuperchargedSlamPlayer`, `TemperWeaponPlayer`.

### 2.4 `UNMODELLED_FLAGS` Burn-Down (`41 -> 3`, `0` PoE2-Active)
All PoE2-active offence flags are natively modelled in `crates/pob2-calc/src/offence.rs`, leaving only `3` legacy PoE1/party-only flags with `0` PoE2 `0.5.5` occurrences.

### 2.5 Runic Ward Verification
- Base continuous `5%/s` Runic Ward regen (`BaseWardRegenerationPercentPerMinute = 300 / 60`) is seeded in `crates/pob2-calc/src/perform.rs` and evaluated into `WardRegenRecovery`, `NetWardRegen`, and `ComprehensiveNetWardRegen` in `recovery.rs` & `ehp.rs`.
- Multi-hit Runic Ward persistence is active in `ehp.rs` with `oracle_bug.runic_ward_multihit` registered in `docs/divergences.json`.
- Runic Ward Overflow lines (`Runic Ward recovery can Overflow maximum Runic Ward`, `Can Overflow maximum Runic Ward up to 200%`) parse cleanly in `poe2_ext.rs`.

### 2.6 Regression Gates Locked in CI (`phase10_coverage_audit.rs`)
- `ext_tree.combat_gap == 0` AND `ext_tree.parsed == ext_tree.total` (`7,019 / 7,019`)
- `ext_uniques.combat_gap == 0` (`4,184 / 4,196`, `12` non-combat)
- `ext_runes.combat_gap == 0` (`1,188 / 1,220`, `32` non-combat)
- `ext_bases.combat_gap == 0` (`10,273 / 10,392`, `120` non-combat)
- `pre_damage_impl == 16` (`16/16`) AND `effects_with_unimpl_hook == 0`
- `UNMODELLED_FLAGS.len() == 3` (`0` PoE2-active)
- `mc_parsed_identical == 7798` (`7,798/7,798` ModCache lines bit-identical, `0` regressions)
