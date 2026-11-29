# Phase 10 Track C — Pack-Wide Coverage Audit & Burn-Down Report

- **Target Pack:** `packs/poe2-0_5.pack` (PoE2 `0.5.5` — *Return of the Ancients* / *Runes of Aldur*)
- **Automated Harness:** `crates/pob2-calc/tests/phase10_coverage_audit.rs`
- **Mod-Parser Extension Module:** `crates/pob2-mods/src/poe2_ext.rs` (opt-in via `ModParser::with_poe2_extensions(true)`, zero disturbance to Static PoB2 Parity Mode)
- **Native Skill & Offence Hooks:** `crates/pob2-calc/src/hooks.rs`, `crates/pob2-calc/src/offence.rs` (active unconditionally; exact PoB2 Lua ports)

---

## 1. Executive Summary — Before vs. After Batch #1

| Domain | Scope Scanned | Before (Baseline) | After (Batch #1) | Delta |
|---|---|---|---|---|
| **Passive Tree (`0_5`)** | 4,914 nodes (4,496 w/ stats) | `6,443 / 7,028` (**91.68%**) · `585` combat gaps (`301` partial, `284` unparsed) | `6,695 / 7,021` (**95.36%**) · `326` combat gaps | **+252 parsed · −259 combat gaps (−44.3%)** |
| **Unique Items** | 443 uniques | `3,794 / 4,195` (**90.44%**) · `399` combat gaps (`2` non-combat) | `3,875 / 4,195` (**92.37%**) · `318` combat gaps | **+81 parsed · −81 combat gaps (−20.3%)** |
| **Runes / Soul Cores / Idols** | 627 augment entries (Rune, SoulCore, Idol, AbyssalEye, CongealedMist) | `1,042 / 1,222` (**85.27%**) · `157` combat gaps (`23` non-combat crafting meta) | `1,099 / 1,220` (**90.08%**) · `98` combat gaps | **+57 parsed · −59 combat gaps (−37.6%)** |
| **Total Combat Modifier Lines** | `12,445` lines (`12,420` combat) | `11,279` parsed · `1,141` combat gaps | `11,669` parsed · `742` combat gaps | **+390 parsed · −399 combat gaps (−35.0%)** |
| **ModCache Zero-Regression Proof** | `10,022` `ModCache.lua` lines | `7,798` parsed by PoB2 | `7,798 / 7,798` **100.00% identical** + `217` newly parsed in PoE2-Native mode | **0 regressions** |
| **Skill `preDamageFunc` Hooks** | `16` hooks across `1,437` skills | `3 / 16` (**18.75%**) | `14 / 16` (**87.50%**) — **100% of damaging active & minion `preDamageFunc` hooks** | **+11 native hooks** |
| **`UNMODELLED_FLAGS` (`offence.rs`)** | `41` flags (`23` PoE2-active, `18` legacy PoE1) | `41` unmodelled (`23` PoE2-active) | `28` remaining (`10` PoE2-active, `18` legacy PoE1) | **−13 flags (−56.5% of PoE2-active)** |

> [!NOTE]
> Line totals decrease slightly in Passive Tree (`7,028 -> 7,021`) and Runes (`1,222 -> 1,220`) because multi-line modifiers (e.g. 2-line Power Charge max-gain and 2-line Elemental Infusion extra-gain stats) now successfully join into single fully parsed modifiers under PoB2's multi-line join rule!

---

## 2. Detailed Baseline Audit & Batch #1 Burn-Down

### 2.1 Non-Combat vs. Combat Classification
The audit separates structural, header, and crafting-only metadata from in-combat modifier lines:
- **Unique non-combat (`2` lines):** structural/restriction lines (`Requires ...`, `Can only be ...`, `Limited to: ...`, `Historic`, etc.).
- **Rune / Soul Core / Idol non-combat crafting meta (`23` lines):**
  - `Corrupting will always result in change` (4×)
  - `Can have 1 additional Crafted Modifier` (3×)
  - `Upgrades a socketed Rune` (3×)
  - `When socketed into a Unique Kalguuran or Ezomyte item, destroys the item to create a Rune imbued with that item's power` (3×)
  - `Can roll Destruction modifiers` (2×)
  - `Transforms all <Ele1> and <Ele2> modifiers on the item into equivalent <Ele3> modifiers` / `When socketed, transforms...` (8×)

### 2.2 Batch #1 Mod-Parser Rules Implemented (`crates/pob2-mods/src/poe2_ext.rs`)
All rules are general, data-driven, ASCII-normalized, zero-fixture-hack patterns with deterministic `@spec`-tagged unit tests (`poe2_ext::tests`):

1. **Overflow Mechanics** (unlocks *Mana Remnants*, *Life Remnants*, *Remnants of Kalguur*, *Meditate*, unique flasks/armours/belts):
   - `Can Overflow maximum {Life|Mana|Energy Shield|Runic Ward|Ward} [up to {N}%]` -> `CanOverflow{Pool}` (`FLAG`) + `{Pool}OverflowCap` (`BASE`)
   - `{Pool} Leech can Overflow [maximum] {Pool}` -> `{Pool}LeechCanOverflow{Pool}` + `CanOverflow{Pool}`
   - `{Pool} Recovery [from {Flasks|Regeneration|Remnants|Leech}] {can Overflow|Overflows} [maximum] {Pool} [during Effect]` -> `{Pool}{Source}CanOverflow{Pool}` + `CanOverflow{Pool}` (with `Condition:UsingFlask` when `during Effect`)
2. **Slowing Potency, Debuff Magnitude & Self Curse Duration** (59 occurrences):
   - `{N}% {reduced|increased} Slowing Potency of Debuffs on You` (40×) -> `SlowPotencyOnSelf` (`INC`)
   - `Debuffs you inflict have {N}% {increased|reduced} Slow Magnitude` (16×) -> `EnemySlowMagnitude` (`INC`)
   - `{N}% {reduced|increased} Duration of Curses on you` (3×) -> `SelfCurseDuration` (`INC`)
3. **Meta Skills, Remnants, Glory, Banners, Seals & Invocations** (63 occurrences):
   - `Meta Skills gain {N}% {increased|reduced} Energy` (16×) -> `MetaEnergyGain` (`INC`)
   - `Remnants can be collected from {N}% further away` (16×) -> `RemnantPickupRange` (`INC`)
   - `Remnants you create have {N}% {increased|reduced} effect` (2×) -> `RemnantEffect` (`INC`)
   - `{N}% chance to create an additional Remnant` (3×) -> `AdditionalRemnantChance` (`BASE`)
   - `{N}% {increased|reduced} Glory generation [for Banner Skills]` (19×) -> `GloryGeneration` / `BannerGloryGeneration` (`INC`)
   - `Banners gain {N} Glory per second`, `Banners always have maximum Valour`, `Banner Buffs linger on you for {N} seconds...`, `Banners also grant {N}% of Life Regenerated per second...`
   - `Sealed Skills have {N}% {increased|reduced} Seal gain frequency` (3×) -> `SealGainFrequency` (`INC`)
   - `Invocation Spells have {N}% {increased|reduced} Critical Damage Bonus` (2×), `Invocated Spells have {N}% chance to consume half as much Energy`, `Invocated skills have {N}% {increased|reduced} Maximum Energy`
4. **Archon Buffs & Elemental Infusions** (47 occurrences):
   - `{N}% {increased|reduced} Archon Buff duration` (11×), `{N}% {increased|reduced} effect of Archon Buffs on you` (8×), `Archon recovery period expires {N}% {faster|slower}` (8×), `Archon Buffs have no recovery period after you lose one`, `Archon Buffs also grant ...` (4×)
   - `{N}% {increased|reduced} Elemental Infusion duration` (8×), `{N}% chance when collecting an Elemental Infusion to gain an additional Elemental Infusion of the same type` (5×, 2-line join), `Skills have {N}% chance to not remove Elemental Infusions but still count as consuming them` (3×), `+{N} to maximum number of Elemental Infusions`
5. **Charges, Combo, Volatility, Parry, Offerings, Pin, Recoup & Corpse Mechanics** (84 occurrences):
   - `{N}% {increased|reduced} speed of Recoup Effects` (10×) -> `RecoupSpeed` (`INC`)
   - `{N}% chance when you gain a/an {Frenzy|Power|Endurance} Charge to gain an additional {Charge} Charge` (12×)
   - `{N}% chance that if you would gain {Endurance|Frenzy|Power} Charges, you instead gain up to [your] maximum [number of] {Charge} Charges` (12×, incl. 2-line Power Charge join)
   - `Recover {N}% of [your] maximum {Life|Mana} {for each|when you consume a} {Charge} Charge [consumed]` (8×)
   - `{N}% chance to gain Volatility {on Kill|when you are Stunned}` (9×)
   - `{N}% chance to build an additional Combo on Hit` (7×)
   - `{N}% Surpassing Chance to gain a Puppet Master stack whenever you use a Command Skill` (7×) + `{N}% {increased|reduced} Effect of Puppet Master` (3×)
   - `{N}% {increased|reduced} Stun Threshold while Parrying` (7×) + `{N}% {increased|reduced} Parry Hit Area of Effect` (5×)
   - `Offerings have {N}% {increased|reduced} Maximum Life` (5×)
   - `{N}% {increased|reduced} Armour Break Duration` (4×) + `{N}% {increased|reduced} Pin duration` (4×)
   - `{N}% chance to not destroy Corpses when Consuming Corpses` (3×) + `{N}% chance for Projectiles to Pierce Enemies within {N}m distance of you` (3×)
   - `Regenerate {N}% of maximum Life over {N} second[s] when Stunned` (2×)
6. **High-Frequency Unique & Rune/Idol Combat Lines** (72+ occurrences):
   - `Recover {N}% of [your] maximum {Life|Mana} when an Enemy dies in your Presence` (7×), `when one of your Minions is Revived` (2×), `Recover {N}% of Missing Life before being Hit by an Enemy` (4×)
   - `+{N}% to {E1} and {E2} Resistances per Equipped Item with a {E3} Resistance Modifier` (9×)
   - `Gain Arcane Surge when a Minion Dies` / `Gain Onslaught for {N} seconds when a Minion Dies` (6×)
   - `{N}% of your Base Life Regeneration is granted to Allies in your Presence` (4×)
   - `Increases Movement Speed by {N}%, plus {N}% per {N} Evasion Rating, up to a maximum of {N}%` (*Queen of the Forest*, 3×)
   - `{N}% chance for Slam Skills you use yourself to cause an additional Aftershock` (3×)
   - `{N}% chance to Intimidate Enemies for {N} seconds on Hit` (3×)
   - `{N}% chance for Spell Damage with Critical Hits to be Lucky` (3×)
   - `{N}% chance to deal your Thorns Damage to Enemies you Hit with Melee Attacks` (3×)
   - `Ignites you inflict spread to other Enemies that stay within {N} metres for {N} second[s]` (3×)
   - `Using a Mana Flask grants Guard equal to {N}% of Flask's recovery amount for {N} seconds` (3×), `Excess Life Recovery added as Guard for {N} seconds` (2×), `{N}% {increased|reduced} Guard gained` (2×)
   - `Take {N}% {less|more} Damage from Hits` (2×), `{Type} Skills Chain +{N} times` (2×), `Strikes deal Splash Damage` (2×), `Gain {N}% of Damage as {Type} Damage per Undead Minion` (2×), `Projectiles have {N}% chance for an additional Projectile when Forking` (3×), `{Type} Damage of Enemies Hitting you is Unlucky` / `{N}% chance for Damage of Enemies Hitting you to be Unlucky` (4×)
   - Runic Ward & Weapon Runes: `Attacks with this Weapon have {N}% chance to inflict Exposure`, `Attacks Break Armour equal to {N}% of maximum Runic Ward`, `Attacks spend {N}% of your maximum Runic Ward if possible to gain that much added Physical damage`, `Companions in your Presence have {N}% to {Type} Resistance`

### 2.3 Batch #1 Native Skill Hooks Ported (`crates/pob2-calc/src/hooks.rs`)
11 new `preDamageFunc` hooks ported verbatim from PoB2 Lua (`3/16` -> `14/16 = 87.5%`):
- `DetonatingArrowPlayer.preDamageFunc` — stage-scaled `hitTimeMultiplier` & `channelTimeMultiplier`
- `FlameblastPlayer.preDamageFunc` — stage-scaled `channelTimeMultiplier` (verified: 10-stage vs 1-stage `ChannelTime` & `8.5 / 1.75` MORE damage ratio)
- `FlickerStrikePlayer.preDamageFunc` — `averageBurstHits = 1 + AdditionalFlickersPerPowerCharge`
- `GatheringStormPlayer.preDamageFunc` — `channelPercentOfAttackTime` scaling
- `IncineratePlayer.preDamageFunc` — stage-scaled `channelTimeMultiplier`
- `MinionInstability.preDamageFunc` — `FireBonusMin/Max = output.Life * selfFireExplosionLifeMultiplier`
- `PerfectStrikePlayer.preDamageFunc` — `channelPercentOfAttackTime` scaling
- `PlasmaBlastPlayer.preDamageFunc` — `channelTimeMultiplier = 1`
- `ShieldChargePlayer.preDamageFunc` — `hitTimeMultiplier = channelTimeMultiplier = 1`
- `SnipePlayer.preDamageFunc` — `channelPercentOfAttackTime` scaling
- `SuperchargedSlamPlayer.preDamageFunc` — stage-scaled `hitTimeMultiplier` & `channelTimeMultiplier`

### 2.4 Batch #1 Offence Flags Ported (`crates/pob2-calc/src/offence.rs`)
13 PoE2-active flags removed from `UNMODELLED_FLAGS` (`41 -> 28`; PoE2-active unmodelled `23 -> 10`):
1. `Battlemage` (main-hand weapon base damage added to Spells)
2. `SkillDamageIncreasedPerRedSupport` (Gemling Integrated Efficiency — red supports)
3. `SkillSpeedIncreasedPerGreenSupport` (Gemling Integrated Efficiency — green supports)
4. `SkillCritChanceIncreasedPerBlueSupport` (Gemling Integrated Efficiency — blue supports)
5. `MinionDamageAppliesToPlayer` (*Spiritual Aid* / *Lord of Horrors*)
6. `MinionAttackSpeedAppliesToPlayer` (*Spiritual Command*)
7. `SpellDamageAppliesToAttacks` (*Crown of Eyes* / *Wandslinger*)
8. `CastSpeedAppliesToProjectileSpeed`
9. `CritChanceIncreasedByOvercappedLightningRes`
10. `FarShot` (`DistanceRamp` `{{10, -0.2}, {25, 0}, {70, 0.6}}`)
11. `CritChanceLucky` (`1 - (1 - p)^2`)
12. `InevitableCriticalHits` (roll-down crit bonus multiplier + 100% crit + Bifurcate interaction)
13. `ElementalDamageUsesLowestResistance` (minimum resist across Fire/Cold/Lightning + matching penetration)

### 2.5 Runic Ward Status (Verified)
- Base continuous `5%/s` Runic Ward regen (`BaseWardRegenerationPercentPerMinute = 300 / 60`) is seeded in `crates/pob2-calc/src/perform.rs:466` and evaluated into `WardRegenRecovery`, `NetWardRegen`, and `ComprehensiveNetWardRegen` in `recovery.rs` & `ehp.rs`.
- Multi-hit Runic Ward persistence is active in `ehp.rs:496` with `oracle_bug.runic_ward_multihit` registered in `docs/divergences.json`.
- Runic Ward Overflow lines (`Runic Ward recovery can Overflow maximum Runic Ward`, `Can Overflow maximum Runic Ward up to 200%`) are now parsed cleanly in `poe2_ext.rs` for Phase 10 resource/survival consumers.

---

## 3. Prioritized Batch #2 Backlog

### P0 — Highest-ROI Parser Patterns Remaining
1. **Passive Tree (every unparsed pattern >= 2× is ALREADY 0; only 2×–3× partials + 1× notables remain):**
   - `{N}% increased Fire Damage per Endurance Charge consumed Recently` (3×)
   - `{N}% reduced Armour Break taken` (3×)
   - `{N}% chance for {Mace|Shapeshift} Slam Skills you use yourself to cause an additional Aftershock` (4×) — generalize Batch #1's Slam Aftershock rule with optional weapon/form qualifier!
   - `Attacks have {N}% chance to Maim on Hit` (2×) / `{N}% chance to Hinder Enemies on Hit with Spells` (2×)
   - `Gain {N} Rage when your Hit Ignites a target` (2×)
   - `{N}% increased Cast Speed for each different Spell you've Cast in the last eight seconds` (2×)
   - `{N}% chance when a Charm is used to use another Charm without consuming Charges` (2×)
   - Ascendancy / Keystone 1× notables (`Pinpoint Shot` crit->accuracy, `Reactive Growth` / `Avatar of Evolution` adaptations, `Traveller's Wisdom` attribute passives, `Deep Wounds` bleed aggravate).
2. **Unique Items (`318` combat gaps remaining):**
   - Multi-line Wind Skill / Elemental Ground Surface lines (`Berek's Grip` / `Loreweave`, 7× + 2×)
   - `Other Modifiers to Movement Speed except for Sprinting do not apply` (`Queen of the Forest`, 3×)
   - `All Damage taken from Hits while {Bleeding|Poisoned} Contributes to Magnitude of Chill on you` (4×)
   - `Blocking Damage Poisons the Enemy as though dealing {N} Base Chaos Damage` (2×) & `Enemies in your Presence are Ignited as though dealt {N} Base Fire Damage` (2×)
   - `Effect is not removed when Unreserved Life is Filled` (2×) — critical for Life Flask sustain!
   - `{N}% of Physical Damage prevented Recouped as Life` (2×) & `Gain {N} Dark Whisper every second there is a Cursed Enemy in your Presence` (2×)
   - `Deal {N}% of Overkill damage to enemies within {N} metres of the enemy killed` (*Trampletoe*)
3. **Runes / Soul Cores / Idols (`98` combat gaps remaining):**
   - `On Hitting an enemy, gains maximum added Cold damage equal to the enemy's Power for {N} seconds, up to a total of {N}` (`Rune of Accumulation`, 3×)
   - `Rolls only the minimum or maximum Damage value for Physical Damage` (`Rune of Culmination`, 2×)
   - Runic Ward Bonded runes (`Warding Rune of Heart` Ward regen per Ward lost, `Warding Rune of Hollowing` +max ele res on full Ward, `Warding Rune of Bodyguards` unlucky enemy hits)
   - `Legacy of Alkem Eira` (`{N}% of damage Blocked is Recouped as Mana`), `Legacy of Legionstride` (`{N}% reduced Damage taken from Projectile Hits`), `Idol of Eramir` (Charm charge preservation & ally charge sharing)

### P1 — Remaining Skill & Offence Hooks
1. **Remaining `2 / 16` `preDamageFunc` hooks:**
   - `skills:skills.EnemyExplode.preDamageFunc` (requires wiring `explodeSource` metadata onto `ActiveSkill` for stat-set 1/2/3 explode percentages)
   - `skills:skills.TemperWeaponPlayer.preDamageFunc` (Smith of Kitava ascendancy utility buff — 1-line `channelTimeMultiplier = Multiplier:TemperWeaponStage`)
2. **Remaining `10` PoE2-active `UNMODELLED_FLAGS` in `offence.rs`:**
   - `CompanionDamageAppliesToPlayer` (*Inspiring Ally*)
   - `ThornsDamageApplyToAttackDamage`
   - `WarcryDamageAppliesToSkill`
   - `PinBuildupInsteadOfHeavyStunBuildup` / `FreezeBuildupInsteadOfStunBuildup`
   - `ClawDamageAppliesToUnarmed` / `ClawAttackSpeedAppliesToUnarmed` / `ClawCritChanceAppliesToUnarmed`
   - `AncestralEmpowerment`
   - `GainMainHandDmgFromParent`
   - *(The other `18` flags in `UNMODELLED_FLAGS` are legacy PoE1-only flags with `0` occurrences in PoE2 `0.5.5` data and are candidates for PoE1 cleanup.)*
3. **Engine Integration for Phase 10 PoE2-Native Mode:**
   - Wire `ModParser::with_poe2_extensions(true)` into the Phase 10 PoE2-Native evaluation entrypoints (alongside `resources.rs`, `survival.rs`, `geometry.rs`, `combo.rs`) so Overflow caps, Remnant pickup/effect, Meta Energy, Recoup Speed, and Glory/Banner mods flow automatically into the analytical Phase 10 calculators.
