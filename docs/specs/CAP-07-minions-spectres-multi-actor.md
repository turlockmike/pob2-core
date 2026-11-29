# CAP-07 — Minions, Spectres & Multi-Actor Simulation

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-07**: minions, spectres, companions, totems and mirages as first-class actors; monster/spectre base templates, level scaling, player-to-minion inheritance, minion-specific supports and minion offence/defence; multi-actor interactions and derived actors, specifically Infernal Legion's minion self-burn and enemy ignite actor; several minion/spectre groups at once inside Full DPS. Serves Goals 2 and 3 and the minion/IL rows of CAP-09 sweeps (`Minion.<key>`, `IL` targets). CAP-07 defines actors; CAP-08 runs them through its per-actor pipeline (README §2).

## 2. Goals
1. Every minion-creating active skill yields a **MinionActor** whose base stats, ModDB and skill list equal the oracle's `activeSkill.minion` after `createMinionSkills` + `initMinionModDB`.
2. The six moonlaif minion baselines and both Infernal Legion ignite values match the oracle (README phase 4 gate).
3. Derived actors (Infernal Legion ignite) are explicit records with their own provenance, never hidden adjustments to a minion's outputs.
4. Multiple minion groups (skeletons, spectres, companions) coexist in one evaluation without shared mutable state.

## 3. Non-goals
- Minion AI, pathing, uptime or attack-target simulation; minions attack with their main skill at computed speed, as in PoB2.
- Enemy monster simulation beyond the configured enemy actor (CAP-10).
- Player mirage and trigger simulation while the oracle has them disabled (CAP-06 §6.8); mirage actors are specified here and gated by the same option.
- Party-member actors (PoB2's Party tab export) in v1.

## 4. Domain model

### 4.1 Actor kinds
| Kind | Template source | Notes |
|---|---|---|
| Player | class data, CAP-04/05/06 | Parent of all friendly actors. |
| Minion | `Data/Minions.lua` (32 keys, e.g. `RaisedSkeletonWarriors`) | Selected by the summoning skill's minion list and the gem's `minion_choice`. |
| Spectre | `Data/Spectres.lua` (619 monster metadata ids) | `minionLevelTable`, `hiddenDamageFixup`, `spectreReservation`; skills from the monster's `skillList`. |
| Companion | spectre/beast data with `summonBeast` flag | Uses `companion*Resist` values and `companionReservation` (percent). |
| Totem | totem base skill | `totemLevel = minionLevelTable[totem skill level]` (`CalcActiveSkill`); totem Life and count follow the oracle's totem rules in CAP-08. |
| Mirage | `Modules/CalcMirages.lua` | Gated (§3). |
| Enemy | CAP-10 config | Parent of hostile minions. |
| Derived: IL ignite | minion + `InfernalLegion` hidden skill | §6.5. |

### 4.2 MinionTemplate (pack)
`{ name, life, energyShield?, armour?, evasion?, fireResist, coldResist, lightningResist, chaosResist, companion*Resist?, damage, damageSpread, attackTime, baseDamageIgnoresAttackSpeed?, skillList, modList, monsterTags, spectreReservation?, companionReservation?, hostile?, limit? }`.

### 4.3 MinionActor (derived, immutable per env)
`{ kind, template, level, parent (player or enemy), enemy, modDB (parent chain to the summoning skill's ModDB), skill_list, main_skill, weapon_data, item_list (minionUses / item set), count, diagnostics }`.

### 4.4 DerivedActor
`{ id = "<skill display name> (Infernal Legion)", owner minion, skill = InfernalLegion, count = 1, outputs = the CAP-08 harvest fields (§6.6) }`.

## 5. Contracts

| Operation | Input | Output |
|---|---|---|
| `build_minion` | ActiveSkill with minion type, env (player ModDB, enemy level, config) | MinionActor |
| `minion_skills` | MinionActor, summoning ActiveSkill supports | ordered minion ActiveSkills (CAP-06 rules on the minion actor) incl. `ExtraMinionSkill` skills |
| `derived_actors` | MinionActor | DerivedActor list (IL when present) |
| `actor_pipeline` (CAP-08 interface) | actor, env stage inputs | actor outputs; CAP-07 provides modDB, parent/enemy links, main skill, and the order constraints of §6.7 |

## 6. Behavioural rules

### 6.1 Level
`level` is, in order: enemy level if `minionLevelIsEnemyLevel`; `minionLevelTable[triggering skill level]` if `minionLevelIsTriggeredSkillLevel`; `min(character level, minionLevelIsPlayerLevel)` if that cap is set; explicit `minionLevel`; else `minionLevelTable[gem level]` (40 entries mapping gem levels 1–40 to 2–80); else 1. Clamped to 1..100. A gem level beyond the table falls to 1 in the oracle; Rust reproduces it and emits `minion.level_table_exhausted` (warning).
Minion skill level = highest `levels` row whose `levelRequirement ≤ minion level` when the skill has more than one row.

### 6.2 Base stats (`initMinionModDB`)
| Stat | Rule (rounding point) |
|---|---|
| Life | `floor(lifeTable[level] × template.life)` as BASE; `monsterAllyLifeTable` for allies, `monsterLifeTable × mapLevelLifeMult[enemy level]` for hostile. |
| Energy Shield | `LifeConvertToEnergyShield BASE = template.energyShield × 100` when present. |
| Armour / Evasion | `round(monsterArmourTable[level] × armour)`, `round(monsterEvasionTable[level] × evasion)` (multipliers default 1). |
| Accuracy | Minions get `CannotBeEvaded`, unless the player has `MinionAccuracyEqualsAccuracy`, in which case `Accuracy BASE = val(Accuracy) + val(Dex) × (DexAccBonusOverride or AccuracyPerDexBase 6)` from the player. |
| Crit multiplier | `CritMultiplier BASE = monsterConstants base_critical_hit_damage_bonus (30) + playerMinionIntrinsicStats base_critical_hit_damage_bonus (70)`. |
| Resists | template resists; companions (`summonBeast`) use the companion resist fields. |
| Misc | `ProjectileCount BASE 1`; heavy-stun buildup MORE mods from monster constants; `Damage MORE = hiddenDamageFixup × 100` (source "Hidden Level Scaling"); persistent minions auto-revive after `7.5 s` (`global_resummon_time_ms = 7500`, scaled by revive-speed mods such as *Idol of Ralakesh* `Minions Revive 8% faster`). |
| Base damage | `floor(damageTable[level]) × template.damage`, × `attackTime` unless `baseDamageIgnoresAttackSpeed`; `monsterAllyDamageTable` for allies, `monsterDamageTable` for monster-damage (spectre) and hostile minions. |
| Hidden damage fixup | spectres/monster-damage minions: `round(monsterAllyDamageTable[level] / damageTable[level] × SpectreBeastDamageFixup (1.25), 2) − 1`; others 0. |

### 6.3 Inheritance (strict order of `initMinionModDB` then `addMinionModifiers`)
1. Template `modList`, then the summoning skill's `extraSkillModList`.
2. Necromantic Talisman amulet mods (CAP-05 hook). *(PoE1 `The Iron Mass` does not exist in PoE2 0.5 and is excluded.)*
3. Bow + quiver mods for `minionUseBowAndQuiver` skills (quiver scaled by `EffectOfBonusesFromQuiver`); `minionUses` item slots or the minion's item set (set II slots via ` Swap`).
4. Attribute grants rounded from the player: `StrengthAddedToMinions` (`round(val(Str))`), `StrengthAddedToCompanions`, `HalfStrengthAddedToMinions` (`round(val(Str) × 0.5)`), `DexterityAddedToMinions`, `DexterityAddedToCompanions`.
5. `MinionModifier` LIST payloads from the summoning skill's ModDB (player tree, items, supports), filtered by optional minion `type`.
6. Buffs, auras and `AllyPresence` couplings exported by player skills (CAP-06 §4.4) whose recipients include minions. `Allies in your Presence …` lines parse to `ExtraAura` with `onlyAllies` (CAP-03 `newAuraOnlyAllies`) and reach every friendly minion (PoE2 base Presence radius is `40` units / 4 m; *Spirit Walker* Bear 8 m; the engine evaluates steady-state presence without a spatial distance model, matching the oracle).
Each inherited mod keeps its original source plus an inheritance marker so breakdowns show "player tree → minion".

### 6.4 Spectres and companions
- A spectre gem's `minion_choice` (monster metadata id) selects the template; unknown ids ⇒ `minion.unknown_spectre` (error) and the group yields no actor.
- Spectre-cast skills are re-sourced to `Spectre: <skill> - <monster>` for provenance; reservation comes from `spectreReservation` (flat) or `companionReservation` (percent) via CAP-06 §6.6. Companions default to 1 active (raised to 2 distinct companion types by the *Trusted Kinship* keystone); persistent minions auto-revive after `7.5 s` (`global_resummon_time_ms = 7500`).
- Totals for "damage taken from your Spectres'/Companion's Life before you" use the sum of spectre/companion Life after their pools are computed (§6.7).

### 6.5 Infernal Legion (fork-specific; hook `InfernalLegion.preDamageFunc`)
- Supports IL I/II/III (`SupportInfernalLegionPlayer{,Two,Three}`): `requireSkillTypes CreatesMinion`, `excludeSkillTypes MinionsAreUndamagable`, `addSkillTypes CausesBurning`, `gemFamily InfernalLegion` (shared with Catha's Brilliance, so only the last of them applies). Constants: minion takes 600 %/min of max Life as fire (`FireDegen` BASE, `PerStat Life` with `div 6000`, `GlobalEffect Buff`); `support_minions_ignite_for_%_max_life = 10` ⇒ minion `Multiplier:InfernalLegionBaseDamage = 10` plus `ExtraMinionSkill InfernalLegion`; burning radius 15 (I) / 20 (II, III); II and III add +20 % minion fire resistance.
- Hidden skill `InfernalLegion` (`Data/Skills/minion.lua`): `critChance 0`; base mods `selfFireExplosionLifeMultiplier = 0.01 × Multiplier:InfernalLegionBaseDamage`, `pseudoHitAilment = Ignite`, `timeOverride = 1.25`, `EnemyIgniteChance BASE 100`, `CritMultiplier BASE −50`.
- Native hook, before damage: base fire min = max = `minion Life output × selfFireExplosionLifeMultiplier`; add `CritChance INC = −0.5 × Sum(CritChance INC)` and `CritMultiplier INC = −0.5 × Sum(CritMultiplier INC)` (minion's increases half-effective).
- Pseudo-hit: only Ignite can be inflicted from it (no other ailment rides along); after ailments are derived, `AverageDamage`, `AverageHit` and `TotalDPS` are zeroed, so only `IgniteDPS` counts.
- Self-burn: the minion's `FireDegen` is an ordinary degen mod on the minion ModDB, consumed by CAP-08's degen/net-recovery stage like any other `<Type>Degen`; it never changes maximum Life, so the ignite base reads undamaged Life.

### 6.6 Minion and derived actors in Full DPS (`calcs.calcFullDPS`)
- A minion group contributes only when its socket group has `includeInFullDPS`. The minion actor's harvest fields (`TotalDPS`, `BleedDPS`, `IgniteDPS`, `PoisonDPS`, `ImpaleDPS`, `DecayDPS`, `TotalDot`, `CullMultiplier`, …) enter the roll-up with `count = getActiveSkillCount` (group count, else gem count) and `dotScale = 1`.
- If the minion has an `InfernalLegion` skill other than its main skill, the engine evaluates it as a separate DerivedActor named `<skill> (Infernal Legion)` with `count = 1`; its `IgniteDPS` competes in the best-ignite maximum (CAP-08 §6.6) and it never adds to the minion's own `CombinedDPS`.
- Several minion groups each run in their own env pass; passes merge in socket-group order (README §5.4 index-ordered merge).

### 6.7 Pipeline order constraints (consumed by CAP-08)
Player attributes and buffs → minion attributes/conditions (`doActorAttribsConditions`) → charges/misc for player then minion → minion Life/Mana/Spirit pools → spectre/companion Life totals → player defence (+ EHP) → player offence → minion defence (+ EHP when requested) → minion triggers → minion offence → derived actors. A minion stat may read player outputs computed earlier; no player stat reads a minion output except the spectre/companion Life totals.

## 7. Edge cases
- IL on a skill whose minions are undamageable is ineligible (`skill.support_ineligible`), and the IL derived actor does not exist.
- IL with the minion's main skill set to `InfernalLegion` itself: no separate DerivedActor (the oracle requires `s ≠ mainSkill`); the minion actor carries the ignite.
- Hostile minions use the enemy as parent and the player as enemy.
- Minion level > 100 from mods clamps to 100; skills with a single level row ignore minion level.
- Two groups summoning the same minion type are separate actors with separate counts.
- moonlaif has six minion types (`RaisedSkeletonWarriors`, `RaisedSkeletonCleric`, `RaisedSkeletonStormMage`, `RaisedSkeletonReaver`, spectres `TwilightOrderPlagueBringer` and `BogCorpseOneHandAxe`); only the two spectre groups (4 and 8) carry IL.

## 8. Diagnostics
`minion.unknown_minion`, `minion.unknown_spectre`, `minion.level_table_exhausted`, `minion.template_field_missing`, `minion.inheritance_unmodelled`, `minion.mirage_unmodelled`, `skill.unsupported_hook` (for minion-skill hooks without a native implementation).

## 9. Dependencies
CAP-01 (minion/spectre templates, monster tables, `minionLevelTable`, hidden IL skill), CAP-03 (`MinionModifier`, `PerStat`, `GlobalEffect`), CAP-05 (talisman, item sets, bow/quiver), CAP-06 (summoning skill, supports, reservation, couplings), CAP-10 (enemy level, minion counts, presence toggles), CAP-08 (per-actor pipeline interface).

## 10. Verification & acceptance
1. **moonlaif minions (`exact`):** for all six minion types, `Life` (e.g. Warriors 24318, Cleric 14195, StormMage 13298, Reaver 25073, PlagueBringer 81173, BogCorpse 38144), `LifeInc` 279, `LifeMore` 1.2, all resists (Fire 86, Cold 83, Lightning 83, Chaos 27), `Armour`, `Evasion`, `EnergyShield`, `HitChance` equal `moonlaif.baseline.json`.
2. **moonlaif minions (`float`):** `TotalDPS`, `CombinedDPS` (e.g. PlagueBringer 58965.523932533), `Speed`, `CritChance`, `CritMultiplier` (2.17), `AverageHit`, `LifeRegenRecovery`.
3. **Infernal Legion (`float`):** `IL_IgniteDPS` = 207688.32 (group 4, PlagueBringer) and 152753.664 (group 8, BogCorpseOneHandAxe); IL actors absent from minion `CombinedDPS`.
4. **Template sweep:** for every spectre and minion template at levels {1, 40, 65, 80, 90}, base Life, Armour, Evasion, base damage and `hiddenDamageFixup` equal the oracle (micro-harness).
5. **Inheritance:** toggling each inheritance source in §6.3 on a corpus build changes the minion ModDB exactly as the oracle does.
6. **Performance:** building all moonlaif minion actors (excluding offence) < 300 µs on the N150.
