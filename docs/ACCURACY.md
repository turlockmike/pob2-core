# Accuracy, Parity & Coverage Report

`pob2-core` verifies calculation accuracy through three complementary layers: differential parity against frozen legacy PoB2 (`Lua`) oracle snapshots, pack-wide modifier/hook coverage audits over PoE2 game data, and an explicit ledger of intentional divergences where `pob2-core` fixes PoB2 bugs or models PoE2 mechanics that PoB2 ignores.

- **Date:** `2026-12-09`
- **Commit:** `1b5f8ea` + `AllDps` fast-sweep fix (`crates/pob2-calc/src/sweep/node_power.rs`)
- **Data Pack:** `packs/poe2-0_5.pack` (PoE2 `0.5.5h`, fork commit `0a0f8e4ff27f58789e18c3bcd045407fd721a81c`)
- **Platform:** `x86_64-pc-windows-msvc`

---

## 1. Differential Parity vs. PoB2 Lua Oracle (`pob2-parity --phase 6`)

Fresh Phase 0–6 parity run across the `moonlaif` corpus, adversarial suites (`adv*`, `p5_*`, `p6_*`), and minion/spectre template sweeps (`1,863` report entries, `32.49 s` runtime):

| Metric Group | Result | Notes |
|---|---:|---|
| **Total metrics compared** | **494,561** | Phases 0–6 end-to-end (`info`, `player`, `offence`, `buffs`, `minions`, `fulldps`, `ehp`, `breakdown`, `whatif`, `nodepower`, `upgrade`, `rpc`) |
| **Verdict** | **GREEN (`exit 0`)** | Zero unexpected failures and zero oracle errors |
| **Passed** | **494,485 (99.985%)** | **0** failures in Phases 0, 2, 3, 4, and 6 (`moonlaif/rpc` & all `p6_*` sweeps: `0` fails) |
| **Registered `oracle_bug` divergences** | **76** | `oracle_bug.passive_spell_block_2609` automatically matched via [divergences.json](divergences.json) |
| **Unexpected failures / oracle errors** | **0 / 0** | Zero regressions across all phases |
| **Determinism checks** | **20 / 20 passed** | Bit-exact (`SHA-256`) across serial reruns and 1-thread vs. 4-thread sweeps |

### Why 76 metrics are marked `divergence` (`oracle_bug.passive_spell_block_2609`)

The frozen oracle snapshots in `fixtures/` were captured at upstream PoB2 commit `0a0f8e4ff`. Later upstream PoB2 PR `#2609` (`97b8e1d34`, ported to `pob2-core`) fixed `CalcDefence.lua` so ordinary `BlockChance` / `BlockChanceMax` applies to blockable spell hits (`SpellBlockChance`). `pob2-parity` loads [divergences.json](divergences.json) and reclassifies those **76** matching diffs as `divergence` (`oracle_bug.passive_spell_block_2609`, explicit corpus IDs only — wildcard entries never suppress regressions):

- `p5_03_ehp_armour_evasion_block_deflect`: `74` metrics (`SpellBlockChance`, `EffectiveAverageBlockChance`, `ConfiguredDamageChance`, `TotalEHP`, `EHPSurvivalTime`, `TotalNumberOfHits`, `NumberOfMitigatedDamagingHits` across 7 presets)
- `adv01_warrior_armour_block`: `1` metric (`player.SpellBlockChance`: oracle `0` vs. Rust `39`)
- `adv05_dual_weapon_sets`: `1` metric (`player.SpellBlockChance`: oracle `0` vs. Rust `26`)

### Parity Tolerance Classes

- **`exact`:** Strings, booleans, integer counts, ranked candidate IDs, error codes, and `SHA-256` determinism hashes must match identically.
- **`float`:** Offensive DPS, hit/ailment outputs, and non-iterative stats require relative error `<= 1e-9` (exact equality on integer values).
- **`iterative`:** Iterative EHP / hits-to-die estimates require relative error `<= 1e-6`.

---

## 2. Pack-Wide Parser & Mechanic Coverage (`0.5.5h`)

Measured by `crates/pob2-calc/tests/phase10_coverage_audit.rs` (`4/4` tests passed in `4.04 s`):

| Domain | Scope Scanned | Base PoB2 Mode | PoE2-Native Extensions Mode | Combat Gaps Remaining |
|---|---|---|---|---:|
| **Passive Tree (`0_5`)** | 4,914 nodes | `6,443 / 7,028` (91.68%) | **`7,019 / 7,019` (100.00%)** | **`0`** (`-585`) |
| **Unique Items (`443`)** | 443 uniques (`12` non-combat lines) | `3,794 / 4,195` (90.44%) | **`4,184 / 4,196` (99.71%, 100% combat)** | **`0`** (`-389`) |
| **Runes / Soul Cores / Idols** | `32` non-combat crafting lines | `1,042 / 1,222` (85.27%) | **`1,188 / 1,220` (97.38%, 100% combat)** | **`0`** (`-148`) |
| **Base Items & Affixes** | All implicits & affix pools (`120` non-combat lines) | `8,993 / 10,394` (86.52%) | **`10,273 / 10,392` (98.85%, 100% combat)** | **`0`** (`-1,281`) |
| **ModCache Zero-Regression** | `ModCache.lua` lines | `7,798` parsed | **`7,798 / 7,798` identical** + `1,495` newly parsed | **0 regressions** |
| **Skill `preDamageFunc` Hooks** | `1,437` effects (`400` active, `567` support) | `3 / 16` | **`16 / 16` (100.00%)** (`with_unimpl_hook = 0`) | **`0`** |
| **`UNMODELLED_FLAGS` (`offence`)** | Legacy PoB offence flags | — | `3` remaining (**`0` PoE2-active**) | **`0` PoE2-active** |

*(Line totals decrease slightly in PoE2-Native mode for Tree, Runes, and Bases+Affixes because multi-line modifiers now join cleanly into single modifiers.)*

---

## 3. Intentional Divergences (`docs/divergences.json`)

All **11** deliberate differences from legacy PoB2 are recorded in [divergences.json](divergences.json) (`2` PoB2 bug fixes, `9` PoE2-native mechanics that legacy PoB2 drops or leaves unmapped):

| ID | Kind | Summary |
|---|---|---|
| `oracle_bug.runic_ward_multihit` | `oracle_bug` | PoE2 `0.5` Runic Ward sits below Life and never breaks on hit (PoB2 zeroes Ward on multi-hit passes via PoE1 rules). |
| `oracle_bug.passive_spell_block_2609` | `oracle_bug` | Applies passive `BlockChance` / `BlockChanceMax` to blockable spell hits per upstream PoB2 PR `#2609`. |
| `beyond_pob.distance_more_damage` | `beyond_pob` | Models Shield Charge & Rake `base_additional_damage_from_distance_+%_final` (`MORE` damage at full charge distance). |
| `beyond_pob.native_support_stat_map` | `beyond_pob` | Maps 13 `0.5.5` support gems that PoB2 leaves unmapped (e.g., Mark for Death II, Uruk's Smelting, Cadence, Volt, Alignment, Cirel's Cultivation). |
| `beyond_pob.incinerate_fuel_stage_cap` | `beyond_pob` | Caps Incinerate stages at the gem's `incinerate_maximum_stages` Fuel rework limit. |
| `beyond_pob.poe2_condition_wiring` | `beyond_pob` | Wires PoE2 `Condition:`/`Multiplier:` aliases (`ArchonBuff`, `InvocationSpell`, `Parrying`, `EnemyParried`, `Volatility`, `UndeadMinion`, etc.). |
| `beyond_pob.poe2_stat_math` | `beyond_pob` | Implements `RecoupSpeed`, `AggravateBleedChance`, `SlamAdditionalAftershockChance`, `LuckySpellCritDamageChance`, overflow caps, and Remnant scaling. |
| `beyond_pob.sibling_skill_stats` | `beyond_pob` | Maps unmapped stats on Chaos Bolt, Wither, Hailstorm Rounds, Stampede, Whirling Slash, and Whirlwind Lance matching sibling skills. |
| `beyond_pob.multi_instance_supports` | `beyond_pob` | Models multi-instance supports (Splinter Totem, Branching Fissures, Echoing Cry, Fluke, Ixchel's Torment, Spectral Volley, Malady, Tectonic Slams). |
| `beyond_pob.infusion_and_skill_stats` | `beyond_pob` | Maps `0.5.5` active-skill & meta stats (Firestorm Infusion, War/Dread Banner, Glory, Meta Energy, Bone Offering, Volcano, Flame Breath, Arctic Howl, Blood Hunt). |
| `beyond_pob.batch4_support_stats` | `beyond_pob` | Maps 18 additional `0.5.5` support gems (Gambleshot, Elemental Armament III, Frostfire, Varashta's Blessing, Steadfast, etc.) + `AilmentThreshold`. |

---

## 4. PoE2 `0.5.5h` vs. `1.0.0` Rulesets

`pob2-core` supports both Early Access (`0.5` / `0.5.5h`) and Full Release (`1.0` / `1.0.0`, *Conquerors of Wraeclast*) calculation rulesets via `RulesVersion` (`crates/pob2-calc`):

- **Default:** Inferred from the loaded pack's `game_version` (`1.*` → `1.0`, otherwise `0.5`). On `packs/poe2-0_5.pack`, default remains `0.5` so all `0.5.5h` parity checks and `pob2 --selftest` stay bit-exact.
- **CLI / Env / RPC:** Pass `--rules 1.0` (or `--rules 0.5`) to `summary`, `whatif`, `breakdown`, or `realism`; set `POB2_RULES=1.0`; or pass `"rulesVersion": "1.0"` on RPC params (isolated by `SnapKey`).

| Mechanic | `0.5.5h` (`V0_5`) | `1.0.0` (`V1_0`) |
|---|---|---|
| Withered (`WitheredStack`, max 10) | `+5%` `ChaosDamageTaken` (+ Fire w/ Blackflame) | `+5%` `DamageTakenOverTime` across all DoT |
| Critical Weakness | `+0.5%` base `SelfCritChance` (max 20) | `+1%` flat `SelfTotalCritChance` post-inc (max 10) |
| Exposure | `-20%` base elemental resist | `-30%` base elemental resist |
| Damaging Ailments | Ignite `4 s`, Poison `2 s`, Bleed `15%` / `5 s` | Ignite `5 s`, Poison `4 s`, Bleed `30%` / `8 s` |
| Charms / Impale | `CharmLimit` `3`, `ImpaleStacksMax` `5` | `CharmLimit` `6`, `ImpaleStacksMax` `20` |
| Oracle Forced Outcome | `cc + 0.7 nc cc + 0.4 nc^2 cc + 0.1 nc^3 cc` | `cc + 0.5 nc cc` (`50%` less crit dmg per miss) |
| Armour Break / Volatility | Armour `Override = 0`; Volatility active | `+25%` Hit Phys taken on `ArmourFullyBroken`; Volatility removed |
| Item Quality / Jewel Radii | Uncapped quality; `1.0x` pack radii | `50%` quality cap; `0.7x` radii on `0.5` packs + dynamic `Baryanic Leylines` (`1.4x`) |
| Shields / Defences / Minions | `Shield`, `Buckler`; manual `multiplierUndeadMinion` | Adds `Tower Shield`, `Targe`, `Crest Shield`; `IndomitableWill`, `EmbraceTheNight`, `CannotDealDamageOverTime`, Spectre Muster |

The embedded encyclopedia (`crates/pob2-encyclopedia/data/poe2_mechanics_1_0_0.json`) and pre-launch overlay ([poe2-1.0.0-patch-notes.overlay.json](../packs/overlays/poe2-1.0.0-patch-notes.overlay.json)) reflect the `1.0.0` ruleset.

---

## 5. Reproducing These Checks

```bash
# Differential parity gate (Phases 0-6, requires packs/poe2-0_5.pack)
cargo run --release --offline --locked -p pob2-parity -- \
  --phase 6 --corpus fixtures/corpus.json --snapshots fixtures/snapshots \
  --pack packs/poe2-0_5.pack

# Pack-wide coverage & hook/flag audit (requires packs/poe2-0_5.pack)
cargo test --release --offline --locked -p pob2-calc --test phase10_coverage_audit -- --nocapture

# End-to-end CLI self-test (13/13 checks)
./target/release/pob2 --selftest
```
