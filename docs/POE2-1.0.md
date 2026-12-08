# Path of Exile 2 — Content Update 1.0.0 (`Conquerors of Wraeclast`)

`pob2-core` supports both Early Access (`0.5` / `0.5.5h`) and Full Release (`1.0` / `1.0.0`) calculation rulesets via `RulesVersion` (`crates/pob2-calc`).

## Selecting the Ruleset

- **Default:** Inferred from the loaded Data Pack's `game_version` (`1.*` -> `1.0`, otherwise `0.5`). On `packs/poe2-0_5.pack`, default remains `0.5` so all existing `0.5.5h` parity checks and `pob2 --selftest` stay bit-exact.
- **CLI:** Pass `--rules 1.0` (or `--rules 0.5`) to `summary`, `whatif`, `breakdown`, or `realism`, or set `POB2_RULES=1.0`.
- **RPC / SDK:** Set `"rulesVersion": "1.0"` on `SummaryParams`, `EvaluateParams`, `WhatifParams` / `HoverDeltaParams`, `BreakdownParams`, or `RealismParams`. Snapshots (`SnapKey`) isolate cached `BaseSnapshot`s per ruleset.

## Engine Mechanics Changed in `1.0.0`

| Mechanic | `0.5.5h` (`RulesVersion::V0_5`) | `1.0.0` (`RulesVersion::V1_0`) |
|---|---|---|
| Withered (`WitheredStack`, max 10) | `+5%` `ChaosDamageTaken` (+ `FireDamageTaken` w/ Blackflame) per stack | `+5%` `DamageTakenOverTime` per stack (applies across all DoT / Blackflame / Withering Disintegration) |
| Critical Weakness | `+0.5%` base `SelfCritChance` per stack (max 20), scaled by `% inc Crit` | `+1%` flat `SelfTotalCritChance` per stack (max 10 = `+10%`), applied post-`% inc Crit` before `CritChanceCap` |
| Exposure | `-20%` base elemental resist | `-30%` base elemental resist |
| Damaging Ailments | Ignite `4 s`, Poison `2 s`, Bleed `15%` base / `5 s` | Ignite `5 s`, Poison `4 s`, Bleed `30%` base / `8 s` |
| Charms | `CharmLimit` cap `3` | `CharmLimit` cap `6` |
| Oracle Forced Outcome | `cc + 0.7 nc cc + 0.4 nc^2 cc + 0.1 nc^3 cc` | `cc + 0.5 nc cc` (`50%` less Critical Damage Bonus per miss) |
| Impale | `ImpaleStacksMax` `5` | `ImpaleStacksMax` `20` |
| Armour Break / Sundered Armour | Armour `Override = 0` on Fully Broken | Also adds `+25%` Hit `PhysicalDamageTaken` on `ArmourFullyBroken` |
| Volatility | Active from config | Removed (`Multiplier:Volatility` skipped) |
| `CannotDealDamageOverTime` | Standard DoT path | Zeroes DoTs & damaging ailments |
| Undead Minions / Muster | Manual `multiplierUndeadMinion` | Counts Undead minions (incl. `Summon Spectre`); includes `Summon Spectre` in `PersistentMinionTypes` |
| Defences | Base `pob2-calc` rules | `IndomitableWill` (`50%` Armour to Elemental hits fallback), `EmbraceTheNight` / `Nightguard` |
| Shield Item Classes | `Shield`, `Buckler` | `Shield`, `Tower Shield`, `Targe`, `Crest Shield`, `Buckler` |
| Item Quality Cap | Uncapped | Hard-capped at `50%` |
| Jewel Radii | Pack `radii` (`1.0x`) | Scaled `0.7x` (`-30%`) over `0.5` packs; `Baryanic Leylines` derived dynamically (`1.4x`) |

## Encyclopedia, Mod Parser Extensions & Pre-Launch Overlay

- **Encyclopedia (`crates/pob2-encyclopedia`):** Updated embedded catalog to `data/poe2_mechanics_1_0_0.json` (`patch: "1.0.0"`), promoted `duelist-class`, `shadow-class`, and `traps` to `Live`, updated ailment/combat entries, and added `1.0.0` trap claims (Withered chaos-only, old Critical Weakness, Volatility).
- **Mod Parser Extensions (`crates/pob2-mods`):** Added `1.0.0` passive and item modifier lines (`CannotDealDamageOverTime`, `WitheringDisintegration`, `IndomitableWill`, `EmbraceTheNight`, `Nightguard`, `TotalCritChance`, `ApplyCriticalWeakness`, `TrapThrowingSpeed`, `ActiveTrapLimit`, Trap/Sword/Dagger damage).
- **GGPK & Pre-Launch Overlay (`crates/pob2-ggpk`, `packs/overlays/`):** Added `Tower Shields` / `Targes` / `Crest Shields` class mappings in `build_pack/items.rs` and `packs/overlays/poe2-1.0.0-patch-notes.overlay.json` (`pob2-overlay/1`).
