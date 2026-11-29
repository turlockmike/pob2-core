# CAP-06 — Skills, Supports, Triggers & Resources

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-06**: resolve socket groups, active skills, support gems, item-granted skills and weapon-set skill assignments with gem level and quality progression; enforce support eligibility and skill-part/stage selection; compute Spirit reservation, Mana/Life costs, cooldowns, cast/attack times and reservation budgets; model skill-provided buffs, auras, heralds, curses, marks, debuffs, banners and triggered/meta skills with explicit coupling rules. Serves Goals 2 and 3; the coupling rules are what CAP-09 uses to decide which cached skill passes stay valid.

## 2. Goals
1. Given BuildDoc socket groups, EquipmentState (CAP-05), effective tree (CAP-04) and config (CAP-10), produce the **SkillSet** for one env: the ordered active skill list, each with applied supports, level, quality, skill types, stat set, skill flags and a skill ModDB, equal to the oracle's `env.player.activeSkillList` after `calcs.initEnv` + `buildActiveSkillModList`.
2. Support eligibility and precedence are exact for every support × active skill pair in the pack.
3. Reservation (Spirit, Mana, Life) and costs match under `exact`; cast/attack/cooldown times under `float`.
4. Every cross-skill effect (buff, aura, curse, mark, exposure, banner, trigger) is an explicit, typed **coupling record**, so the engine and CAP-09 can see exactly what one skill exports to others.

## 3. Non-goals
- Monster skill AI, cast-sequence timing simulation beyond PoB2's trigger-rate model.
- PoE1 gem mechanics (socket colours, links, Vaal souls, Awakened gems) beyond what PoE2 data still carries.
- Gem acquisition, Uncut gem cutting UX; an Uncut gem is just a gem id + level in the BuildDoc.
- Player trigger-rate and mirage simulation while the oracle has them switched off (§6.8); the model is specified but gated.

## 4. Domain model

### 4.1 Gem and granted effect (pack, from `Data/Gems.lua`, `Data/Skills/*.lua`)
| Element | Fields |
|---|---|
| Gem | 967 gems (Support 567, Attack 155, Spell 99, Buff 93, Minion 32, Warcry 7, Totem 4, Mark 4, Banner 3, Shapeshift 1 by primary tag); `Tier`, `gemFamily`, `naturalMaxLevel`, `reqStr/reqDex/reqInt`, tags, `grantedEffectId`, `additionalGrantedEffects`, `isLineage`; supports in I/II/III tiers. |
| Granted effect | `skillTypes`, `addSkillTypes`, `excludeSkillTypes`, `requireSkillTypes` (postfix expressions), `minionSkillTypes`, `castTime`, `levels[n]` (`levelRequirement`, `cost`, `cooldown`, `storedUses`, reservation fields, `critChance`, `baseMultiplier`, `actorLevel`), `qualityStats`, `statSets[]` (`baseEffectiveness`, `incrementalEffectiveness`, `damageIncrementalEffectiveness`, `constantStats`, `stats`, `baseFlags`, `baseMods`, `statMap`), `cannotBeSupported`, `supportGemsOnly`, `plusVersionOf`, `isTrigger`, `ignoreMinionTypes`, behavior hook ids (`preDamageFunc`, statMap closures). |

### 4.2 SocketGroup (BuildDoc, CAP-02)
`{ label, enabled, includeInFullDPS, groupCount, weapon_set ∈ {both, set1, set2}, source ∈ {gem, item(slot), innate(slot)}, main_active_index, gems[{gem_id, level, quality, enabled, count, stat_set_index, skill_part, stage_count, minion_choice, corrupted_level}] }`. *(Phase 8 promotes weapon/item innate skills — Staves, Wands, Sceptres, Talismans, Crossbows, Uniques — from transient `item(slot)` bindings to first-class `innate(slot)` slots decoupled from item-instance destruction so socketed supports survive weapon swaps cleanly.)*

### 4.3 ActiveSkill (derived, immutable per env)
`{ group, active_effect{granted_effect, level, quality, src_gem}, supports[{effect, level, quality, superseded}], skill_types (after addSkillTypes), skill_flags, stat_set, skill_cfg (flags, keyword flags, skill name/id, slot), skill_mod_list (parent = actor ModDB), minion?, exports: [CouplingRecord] }`.

### 4.4 CouplingRecord
`{ kind ∈ Buff|Aura|Herald|Curse|Mark|Debuff|Exposure|Banner|Guard|Trigger|AllyPresence, source skill, effect name, recipients ∈ {self, allies, minions, enemy}, mods (GlobalEffect payloads, CAP-03 §4.2), effect multiplier, priority }`.

## 5. Contracts

| Operation | Input | Output |
|---|---|---|
| `resolve_skills` | BuildDoc groups, EquipmentState, EffectiveTree, config, weapon set | SkillSet (active skills, coupling records, granted item skills, diagnostics) |
| `can_support(support, active)` | granted effects | bool + reason code |
| `gem_level(gem, group, mods)` | gem instance, `GemProperty` list | effective level, quality, requirement row |
| `reservation(actor)` | actor with active skills | per skill per pool `{flat, percent}`, totals, unreserved |
| `cost(skill)` | ActiveSkill | per resource `{base, final}` |
| `set_main(group, index)` / `set_full_dps(group, bool)` / `set_gem(group, gem, edit)` | BuildDoc | new BuildDoc (used by CAP-09/11) |

## 6. Behavioural rules

### 6.1 Group resolution and weapon sets
- A group's set is `usingSkillSet` (`GetSocketGroupWeaponSet`): groups bound to the env's set or to both produce active skills in that env. Item-granted groups bind to their slot (` Swap` stripped for set II) and are created at `getGrantedSkillLevel` (below) when the gem data declares no explicit level; in Phase 8, weapon/item innate skills resolve via first-class `innate(slot)` slots so socketed supports persist across weapon swaps (with PoB2 XML translation quarantined inside `pob2-model`).
- **Other-set auxiliary context:** if any enabled, non-trivial group is bound to the other weapon set, the oracle builds a second env for that set (`weaponSetEnvs`) and swaps those groups' active skills in from it, so their buffs/debuffs are computed with that set's actor stats and still apply to the selected main skill. Rust builds the same paired env from the same snapshot.
- If no main skill exists, the default `MeleeUnarmedPlayer` level 1 is the main skill.
- Skills granted by support gems (deferred) build their mod lists after all others.
- Warnings: total gem groups > `SkillSlots` (base 9) ⇒ `skill.skill_slots_exceeded`; a lineage support used more than `MaxLineageCount` (base 1) ⇒ `skill.lineage_limit`.

### 6.2 Gem level, quality and requirements
- Effective level = authored level + matching `GemProperty` LIST mods (`+N to level of all <type> gems`, matched by `gemIsType`: `all`, `active skill`, tag names, gem names; *legacy `includeTransfigured` matching is a Phase 8 purge target — 0 transfigured gems in PoE2*), + supporting `SupportedGemProperty` (`grants_active_skill` keyword), then corrupted level: `max(level + corruptLevel, 1)`; quality likewise. A level above the granted effect's `levels` table clamps to the highest row (below 1 clamps to 1), matching PoB2 `calcLib.validateGemLevel` (`CalcTools.lua:66`), with `skill.level_out_of_table` (info); a level that still has no row after the clamp yields `skill.level_out_of_table` (error) and the skill is reported untrustworthy.
- Gem attribute requirement: `round((5 + (L − 3) × 1.7) × (multi/100)^0.9) + 4`, reported 0 when below 8, when `multi = 0`, or for supports (`getGemStatRequirement`).
- `getGrantedSkillLevel`: the highest level ≤ `naturalMaxLevel` whose `levelRequirement` ≤ character level and whose attribute requirements are met by `round(val(Str|Dex|Int))`; if none, the lowest defined level.

### 6.3 Support eligibility (`canGrantedEffectSupportActiveSkill`, exact order)
1. Active effect `cannotBeSupported` ⇒ no.
2. Support `supportGemsOnly` and the active effect has no gem ⇒ no.
3. Item-granted support vs item-granted (or item-sourced) active skill ⇒ no.
4. Effective types = the summoned skill's types for summon skills (`summonSkill.skillTypes`), else the active skill's; minion types = `minionSkillTypes` unless `ignoreMinionTypes`.
5. `excludeSkillTypes` matches effective types ⇒ no.
6. `isTrigger` support on a non-player actor ⇒ no.
7. Yes iff `requireSkillTypes` is empty or matches effective types ∪ minion types.
Type expressions are postfix with operators AND / OR / NOT over skill-type enums (`doesTypeExpressionMatch`); the pack stores them pre-tokenised.

### 6.4 Support precedence (`addBestSupport`)
Processed in socket order. Same granted effect: higher level, then higher quality, wins. Shared `gemFamily` (e.g. `InfernalLegion` is shared by IL I/II/III and Catha's Brilliance): the later support replaces the earlier. `plusVersionOf`: the plus version always wins. Losers are kept with `superseded = true` and `skill.support_superseded` (info). `addSkillTypes` of applied supports extend the active skill's types before the next eligibility check.

### 6.5 Stats and stat sets
- Instance stats (`buildSkillInstanceStats`): quality stats add `trunc(stat × quality)`; level stats come from `statSet.levels[level]` (fallback level 1). Interpolation 1 = value; 2 = linear between neighbouring defined levels by `levelRequirement`; 3 = effectiveness `round(SkillDamageBaseEffectiveness (3.885209) × baseEffectiveness × (1 + incrementalEffectiveness × (actorLevel − 1)) × (1 + damageIncrementalEffectiveness)^(actorLevel − 1) × value)`, `actorLevel` from the level row (or the instance when the set has < 5 levels).
- `statMap` maps stat ids to mods with `div`/`mult`; closure entries are behavior hooks. Unknown stat ids ⇒ `skill.unmapped_stat` (info, mirrors PoB2 ignoring them).
- Stat set index, skill part and stage count come from the gem instance; invalid indexes fall back to 1 with `skill.invalid_stat_set`.

### 6.6 Reservation (`doActorLifeManaSpiritReservation`)
- Applies to skills with `HasReservation` (or supported by autoexertion) and without `ReservationBecomesCost`, owned by this actor or flagged `reservesInAllWeaponSets`; totems with Ancestral Bond also reserve.
- Base: flat/percent per pool from skill data or level row; `ExtraSpirit` adds to Spirit flat; spectres use the monster's `spectreReservation`, companions `companionReservation` (percent); Blasphemy adds `blasphemyReservationFlat<Pool>` × number of supported curses; `ManaCostGainAsReservation`/`LifeCostGainAsReservation` replace the base; `BloodMagicReserved` moves Mana into Life; `LifeReservePercentPerSpirit` converts Spirit flat and percent into Life percent.
- Per pool: `mult = floor(More(ReservationMultiplier), 4)`; flat = `max(round(base × mult × (100 + INC)/100 × MORE / (1 + eff/100) / effMore, 0), 0)`, percent identical with 2 decimals, where `INC`/`MORE` read `<Pool>Reserved` + `Reserved`, `eff = max(<Pool>ReservationEfficiency + ReservationEfficiency INC, −100)`; zero when `MORE ≤ 0` or `INC ≤ −100`. Forced values override. `MultipleReservation` multiplies flat by `max(count − MinionFreeSpiritCount, 0)`; Blood Sacrament by stages + 1. *(Legacy PoE1 `Mines` active-mine-count multiplication is a Phase 8 purge target: 0 Mine gems in PoE2.)*
- Pools: `Spirit = floor(val(Spirit))` (CAP-08 rounding point); unreserved = pool − Σ flat − pool × Σ percent / 100 with PoB2's rounding; negative unreserved ⇒ `skill.over_reserved` warning (the oracle evaluates anyway).

### 6.7 Costs, cast time and cooldown
- Per resource (Mana, Life, ES, Ward [Runic Ward, Kalguuran skills], Glory [e.g. *Walking Calamity* 50 Glory], Rage, percent and per-minute variants; *legacy PoE1 `Soul` cost is a Phase 8 purge target — 0 Vaal active gems in PoE2*): `base = round(levelCost / Divisor, 2) + <Res>CostBase`; `final = floor(base × costMult + <Res>CostNoMult)`; hybrid Life/ES costs and Ward-from-other costs round as in `CalcOffence`; `ReservationBecomesCost` adds the skill's reservation to Mana cost. `Cost`/`<Res>Cost` BASE adds after.
- Cast/attack time from `castTime` or weapon attack rate (CAP-05) scaled by speed mods; cooldown from the level row with `CooldownRecovery`; tick rounding `ceil(t × ServerTickRate) / ServerTickRate` (ServerTickTime 0.033) wherever the oracle applies it (triggers, cooldown-bound rates) unless `ignoresTickRate`.

### 6.8 Buffs, curses, marks and triggers
- Buffs/auras/heralds/banners/guards export `GlobalEffect` payloads; recipients and effect scaling (`BuffEffect`, `AuraEffect`, per-skill INC/MORE, `unscalable`) are applied by scaled insertion. Same-name buffs do not stack. `Allies in your Presence` payloads go to minions (CAP-07) and are recorded as `AllyPresence` couplings.
- Curses apply only in effective mode and respect `Hexproof` unless `CursesIgnoreHexproof`/`ignoreHexproof`. Limits: `EnemyCurseLimit` (or maximum Power Charges with `CurseLimitIsMaximumPowerCharges`) and a separate `EnemyMarkLimit`; slots are filled by `determineCursePriority`, and skills with `ignoreCurseLimit` bypass slots. Dropped curses ⇒ `skill.curse_dropped` (info). Temporal Chains action-speed reduction is capped at `TemporalChainsEffectCap = 75`.
- Blasphemy: a non-support curse gem in a Blasphemy group (moonlaif group 9, Temporal Chains) becomes an aura-curse of that group.
- **Triggers:** the oracle runs `calcs.triggers` for minions only; the player call (and mirages) is commented out in `calcs.perform` at `il-full`. Rust implements the trigger model (default handler, Cast-while-Channelling, helmet-focus handler, tick-rounded trigger and cooldown rates) behind evaluation option `player_triggers`, **default off** so player outputs match the oracle; with it off, player skills with a trigger support or `Triggered` type emit `skill.trigger_unmodelled` (warning) and CAP-12 registers the shared gap.

## 7. Edge cases
- moonlaif group 5 (Frost Bomb + Overabundance II, Spell Echo, Potent Exposure, Cooldown Recovery II, Long Fuse II) exercises cooldown, exposure and repeat supports; Frost Bomb exposure compounding is a CAP-08 behaviour.
- A support of the same family authored twice in one group: kept as authored in the BuildDoc (CAP-02), resolved here by §6.4.
- Spectre and companion skills rename themselves (`Spectre: <name>`, `Companion: <name>`) for display; ids stay stable.
- A group bound to the inactive set that is also `includeInFullDPS` is evaluated in its own env by CAP-08, not dropped.
- Legacy PoB2-compat-only rule: `Energy Blade` env-restart (`AffectedByEnergyBlade`) is quarantined for PoB2 parity and slated for Phase 8 purge (0 `Energy Blade` gem in PoE2 0.5).

## 8. Diagnostics
`skill.unknown_gem`, `skill.no_active_skill`, `skill.support_ineligible`, `skill.support_superseded`, `skill.lineage_limit`, `skill.skill_slots_exceeded`, `skill.level_out_of_table`, `skill.gem_requirement_unmet`, `skill.invalid_stat_set`, `skill.unmapped_stat`, `skill.unsupported_hook`, `skill.over_reserved`, `skill.curse_dropped`, `skill.trigger_unmodelled`.

## 9. Dependencies
CAP-01 (gems, skills, stat maps, hook ids), CAP-02 (socket groups), CAP-03 (mods, `GemProperty`, `GlobalEffect`), CAP-04 (tree flags, weapon-set conditions), CAP-05 (granted item skills, weapon data, `SocketedIn` mods), CAP-10 (skill options, effective mode, counts). Consumed by CAP-07 (minion skills, minion supports) and CAP-08 (offence, buff application, reservation stage).

## 10. Verification & acceptance
1. **moonlaif skill set:** for all 10 groups, the active skill list, applied/superseded supports, effective levels and qualities, skill types and selected stat sets equal the oracle's; zero `error` diagnostics.
2. **Eligibility matrix:** for every support × every active granted effect in the pack (incl. summon skills and minion skill types), `can_support` equals the oracle's `canGrantedEffectSupportActiveSkill` through a CAP-12 micro-harness.
3. **Reservation:** moonlaif reserved Spirit and Mana, per-skill reserved values and unreserved pools `exact` (README phase 3 gate); property tests over random INC/MORE/efficiency/multiplier values match the oracle formula.
4. **Costs and times:** Mana cost, cast time, cooldown and uses for every moonlaif active skill match (`exact` for costs, `float` for times).
5. **Offence anchor:** moonlaif group 5 Frost Bomb `TotalDPS` = `CombinedDPS` = 575.60316666667 (`float`) once CAP-08 offence lands.
6. **Couplings:** group 9 Blasphemy + Temporal Chains and group 2 curse set produce the oracle's enemy curse effects; removing a buff group changes exactly the coupling records it exported (CAP-09 cache-validity test).
7. **Performance:** `resolve_skills` for moonlaif < 300 µs on the N150.
