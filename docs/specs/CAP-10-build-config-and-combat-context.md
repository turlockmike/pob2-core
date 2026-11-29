# CAP-10 — Build Configuration & Combat Context

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-10**: PoE2 combat context — enemy level, boss/pinnacle presets, enemy resistances/armour/evasion/ailment thresholds, player and minion charges, active flasks and charms, enemy debuffs/curses/exposure/ailments, active minion/spectre counts, situational states (moving, low life, recently hit/killed, …), party buffs, custom modifiers — plus temporary per-query overrides that never mutate the loaded build. Serves Goal 3 (PoE2-native modelling) and Goal 4 (self-describing outputs: an agent can list, explain and set every option). Bound by C2 (determinism: same config ⇒ same output; overrides are layered, not in-place) and C3 (unknown options are diagnosed, never ignored).

## 2. Goals
1. Reproduce the fork's `Modules/ConfigOptions.lua` option set exactly: the same `var` names, types, defaults, list values and the same mods produced by each option's `apply`, so CAP-12 diffs config-sensitive outputs 1-to-1.
2. A typed, self-describing **ConfigSchema** compiled into the Data Pack (CAP-01 `config_schema` section) that CAP-11 can list, search and validate against.
3. A **ConfigContext** value (BuildDoc config set + per-query overrides) that is cheap to derive, hash and compare, so CAP-09 can treat config edits as overlays and CAP-11 can run "mapping vs pinnacle" comparisons without mutating state.
4. Quest-reward import from GGG `quest_stats` identical to the fork's `ImportQuestRewardConfig`, incl. its Spirit disambiguation.

## 3. Non-goals
- GUI behaviour (control layout, columns, tooltips colouring, collapse state). Labels and tooltips are kept as plain text for agents and for UIs built on the CAP-11 SDK (CAP-13 renders them unchanged).
- Inventing options PoB2 does not have. New Rust-only knobs (e.g. sweep flags) live in CAP-09/11 query parameters, not in the ConfigSchema.
- Simulating fight timelines (charge decay, flask uptime over time). Options are steady-state assumptions, exactly as in PoB2.

## 4. Schema facts (verified in the fork)

| Item | Fact |
|---|---|
| Static options | 549 `{ var = … }` entries in `ConfigOptions.lua`: When In Combat 242, Skill Options 143, For Effective DPS 104, General 31, Enemy Stats 29; section Custom Modifiers holds no options (custom lines are blocks, §6.5). |
| Types | `check` 332, `count` 148, `countAllowZero` 38, `list` 29, `integer` 1 (`enemyPhysicalReduction`), `float` 1 (`linkedSourceRate`) (one check and one list more are generated per quest reward, §6.6). |
| Visibility gates | `ifSkill` 206, `ifCond` 161, `ifFlag` 88, `ifMult` 49, `ifEnemyCond` 34, `ifOption` 29, `ifSkillFlag` 9, `ifSkillType` 5, `ifStat` 3, `ifMinionCond` 3, `ifPlayerFlag` 1, plus `ifGemFamily`, `ifSkillData` 2, `ifTagType` 1. |
| Implications | `implyCond` 54, `implyCondList` 6 (e.g. `conditionHitSpellRecently` also sets `Condition:HitRecently`; `conditionEnemyIgnited` implies `Burning`). |
| Defaults | `defaultState` 19, `defaultIndex` 11, `defaultPlaceholderState` 20 (e.g. `enemySpeed` 700 ms, `enemyCritChance` 5, `multiplierCurrentEnergyShield` 10). |
| Key defaults | `enemyIsBoss` list None/Boss/Pinnacle/Uber, `defaultIndex = 3` ⇒ **Pinnacle**; `resistancePenalty` 0/−10/…/−60, `defaultIndex = 7` ⇒ **Endgame −60**; `enemyLevel` count, capped by `MaxEnemyLevel = 85`. |
| Quest rewards | `Data/QuestRewards.lua`: 29 rewards, 17 with `useConfig = true` (importable); rewards with `Stat` become `check` options (`defaultState = true`), rewards with `Options` become `list` options (default `None`). Var name = `"quest" .. Description .. Area .. Info`. |

## 5. Domain model

| Entity | Content |
|---|---|
| `ConfigOption` | `var`, `section`, `type` (check/count/countAllowZero/integer/float/list), `list` values (val + label), `default` (from `defaultState`/`defaultIndex`), `default_placeholder`, `gates[]` (kind + operand(s), list-valued gates keep list semantics), `implies[]`, `label`, `tooltip` (markup stripped), `apply_rule_id` and its compiled effect (§6.2). |
| `ConfigSet` | One BuildDoc config set (PoB `ConfigSet`): `input` map var → value, `placeholder` map var → value, custom modifier blocks `{title, enabled, text}`. BuildDocs may hold several; one is active (CAP-02 `selection`). |
| `ConfigContext` | Resolved view for one evaluation: active ConfigSet ⊕ preset expansion ⊕ per-query overrides, plus derived values (effective enemy level, boss placeholders) and diagnostics. Has a stable `context_hash`. |
| `Override` | Per-query map var → value (or `null` to clear to default) and extra custom-mod lines; never written back into the BuildDoc unless the caller commits (CAP-11 `set_config`). |
| `ConfigModLists` | Output of resolution: player ModDB additions and enemy ModDB additions, each mod carrying source `Config` / `Boss` / `Unique` / `Map Boss` / `Xesht` / `Quest:<Description>: <Area>` / `Custom:<block title>` exactly as the fork tags them (provenance, CAP-08). |

Invariants:
- Every var in a BuildDoc or override resolves to a ConfigOption, or yields `config.unknown_option` (warning) and is retained verbatim for export; it contributes no mods.
- Values are type-checked: wrong type or a list value outside the option's list ⇒ `config.invalid_value` (error for that option; the option falls back to its default and the fallback is reported).
- ConfigContext resolution is a pure function of (ConfigSchema, ConfigSet, overrides, character level, build facts needed by gates).

## 6. Behavioural rules

### 6.1 Value resolution (mirrors `ConfigTab:BuildModList`)
Options are processed in schema order. For each option with an effect:
- `check`: applies when `input[var]` is true.
- `count`/`integer`/`countAllowZero`/`float`: applies `input[var]` when present and (non-zero or type ≠ `count`); otherwise applies `placeholder[var]` under the same rule. So `count` 0 means "unset", while `countAllowZero` 0 is a real value (enemy resist 0%).
- `list`: applies `input[var]` when present; default list values come from `defaultIndex`.
Gates **do not** disable application: the fork's `ifCond`/`ifSkill`/… only control GUI visibility (`shownFuncs`), and `BuildModList` applies every set value regardless. Rust reproduces this and additionally reports `config.inactive_option` (info) for set options whose gate is false for the current build, so agents learn that a toggle is irrelevant.

### 6.2 Effects
Each `apply` closure is ingested as a behavior hook (CAP-01) and compiled into one of: (a) a static mod template list with the value substituted (the common case: `Condition:X` FLAG, `Multiplier:X` BASE, `XCharges` OVERRIDE, enemy stat BASE/OVERRIDE), each with its original tag (e.g. `{type: Condition, var: Combat}` or `Effective`); (b) a named native rule for closures with logic (boss presets, enemy level, damage-type selection, skill-specific stage counts). A closure with neither ⇒ `data.hook_unimplemented` at pack build and `config.unsupported_option` (warning) when a build sets it.

### 6.3 Combat / Effective modes
Config mods tagged `Condition: Combat` or `Condition: Effective` apply only when the env's mode flags are set. Non-GUI evaluation uses PoB's `EFFECTIVE` buff mode (`mode_buffs`, `mode_combat`, `mode_effective` all true), which is the mode the oracle uses for `CALCULATOR` runs. Rust exposes `buff_mode` (`effective` default, `combat`, `buffed`, `unbuffed`) as a query parameter for breakdown questions; parity runs use the default only.

### 6.4 Enemy presets and level
- `enemyLevel`: `min(MaxEnemyLevel, input)` when set > 0, else `min(MaxEnemyLevel, placeholder)` when > 0, else `min(MaxEnemyLevel, character level)` (`ConfigTab:UpdateLevel`).
- `enemyIsBoss` sets placeholders (used only where the user left the field empty) and enemy/player mods:

| Preset | Enemy mods (fork) | Placeholders |
|---|---|---|
| None | — | resists empty; enemy level = character level; damage `round(monsterDamageTable[lvl] × 1.5 × normalEnemyDPSMult (1/4.4))`, chaos = that / 2.5; armour/evasion from monster tables; no penetration |
| Boss | `Condition:Unique`, `RareOrUnique`; `CurseEffectOnSelf` MORE −50, `ExposureEffectOnSelf` MORE −50, `SlowEffectOnSelf` MORE −50, `KnockbackDistanceOnSelf` MORE −75, `MinimumMovementSpeed` 20, `PoiseThreshold` MORE 500 and MORE 213 (Map Boss); player `WarcryPower` 20, `Multiplier:EnemyPower` 20 | ele resists 30, chaos 0; damage × `stdBossDPSMult` (4/4.4) |
| Pinnacle (default) | Boss set + `Condition:PinnacleBoss`, `PoiseThreshold` MORE 838 (Xesht) instead of 213 | ele resists 50, chaos 0; enemy level `max(82, enemyLevel)`; damage × `pinnacleBossDPSMult` (8/4.4), chaos = that / 2.5; penetration `pinnacleBossPen` = 3; armour/evasion × `PinnacleArmourMean`/`PinnacleEvasionMean` % |
| Uber | Pinnacle set + `DamageTaken` MORE −70 | ele resists 50; level `max(82, enemyLevel)`; damage × `uberBossDPSMult` (10/4.25), chaos = that / 4; penetration `uberBossPen` = 8; armour/evasion × `UberArmourMean`/`UberEvasionMean` % |

All enemy-damage placeholders feed CAP-08 EHP/max-hit; enemy resist/armour/evasion feed hit chance, armour DR and effective DPS. Live 0.3–0.5 combat-context hooks include **Flammability** buildup, **Aggravated Bleed/Ignite** (`conditionBleedAggravated`, `conditionIgniteAggravated`), **Runic Ward** recovery/state, and Trial of the Sekhemas **Honour** resistance.

### 6.5 Custom modifiers
Lines from every enabled custom block are stripped of escapes, trimmed and parsed by CAP-03 (kind `config-custom`); fully parsed lines add their mods with source `Custom:<title>` (legacy single `customMods` text uses source `Custom`; the saved value applies only when no block has text, a per-query override of `customMods` is appended to the blocks). Lines that fail to parse or leave a remainder are **not** applied (PoB: `mods and not extra`) and are reported as `parse.unparsed_line` / `parse.partial_line` with `subject = config.custom`.

### 6.6 Quest rewards (port of `ImportQuestRewardConfig`)
1. Each GGG `quest_stats` line is reduced to a numberless key + value (`"+30 to [Spirit|Spirit]"` ⇒ `"+# to spirit"`, 30); `"# broken boss faces"` sets `placeholder.configBossFaceBroken` instead (moonlaif: 59).
2. Totals are summed per key. Keys shared by three or more quests are resolved by exact total first: `+# to spirit` 30 ⇒ King In The Mists; 40 ⇒ Lythara; 60 ⇒ King In The Mists + Ignagduk; 70 ⇒ King In The Mists + Lythara; 100 ⇒ all three (moonlaif: 100). Resolved totals are zeroed.
3. Remaining `useConfig` rewards in data order: a `Stat` reward is enabled iff the totals still cover every line (consuming them); an `Options` reward selects the first option whose lines are covered, else its default.
4. Rewards with `useConfig = false` keep their `defaultState`. Unmatched leftover totals ⇒ `config.quest_unmatched` (warning) listing key and value.
Imported values land in the ConfigSet `input` (not overrides), so XML export round-trips them.

### 6.7 Per-query overrides
`ConfigContext = resolve(active set ⊕ overrides)`: an override value replaces the input value for that query only; `null` resets to the schema default. Overrides are a CAP-09 `set_config` overlay, so only config-dependent layers recompute. The response echoes the `context_hash` and the effective values of overridden vars. Named **context presets** shipped with the CLI are thin override bundles over real vars only: `mapping` (`enemyIsBoss = None`), `boss` (`Boss`), `pinnacle` (`Pinnacle`), `uber` (`Uber`).

### 6.8 Counts and charges
Active minion/spectre counts (`Multiplier:SummonedMinion`, `MinionPresenceCount` derived from minion `limit` outputs), charges (`use<X>Charges` + `override<X>Charges` OVERRIDE gated by `ifOption`), `multiplierNearbyEnemies`, Rage and similar counters are ordinary options; derived counts from CAP-06/07 are tagged `Condition: Combat` exactly as the fork does. In Phase 8, standalone versioned `config-rules` are folded directly into the single-file `.pack` (detached from PoB2 Lua), keeping the data-driven schema extensible for PoE2 1.0 combat states such as **Shadow Stealth / Ambush** and **Duelist Stances (`Ready` / `Blood` / `Sand`)**.

## 7. Edge cases
- XML `Placeholder` elements are preserved separately from `Input` (CAP-02); placeholders never override an explicit input.
- Character level change re-derives `enemyLevel` defaults (None/Boss) but not Pinnacle/Uber (floor 82).
- An option whose list values changed between pack versions: stored value not in the new list ⇒ `config.invalid_value`, default used, value kept for export.
- Multiple config sets: only the active one applies; switching sets is a `set_config_set` overlay.
- Options gated on skills absent from the build still apply if set (§6.1) — e.g. a stale `demonFormStacks` — and are reported `config.inactive_option`.

## 8. Diagnostics
`config.unknown_option` (warning), `config.invalid_value` (error), `config.inactive_option` (info), `config.unsupported_option` (warning), `config.quest_unmatched` (warning), `config.preset_unknown` (error), plus CAP-03 `parse.unparsed_line` / `parse.partial_line` for custom lines.

## 9. Dependencies
- CAP-01: compiled ConfigSchema and quest reward table; behavior hooks for non-template `apply` closures; monster damage/armour/evasion tables and `bossStats`.
- CAP-02: ConfigSet storage, GGG `quest_stats`, XML `Config/ConfigSet/Input|Placeholder|CustomModifierBlock`.
- CAP-03: parser for custom lines and quest stats; mod tags.
- Consumed by CAP-06/07/08 (conditions, counts, enemy), CAP-09 (overlays), CAP-11 (`config list|get|set`, `--config`, presets).

## 10. Verification & parity acceptance
1. **Schema parity:** the pack's ConfigSchema has 549 static options with the exact section, type, default and list counts of §4; a field-by-field dump matches the oracle's loaded `varList`.
2. **Mod parity:** for every option, applying a representative value (true / 1 / each list value) to an empty build yields player and enemy ModDB contents structurally equal to the oracle's `configTab.modList` / `enemyModList` (stat, kind, value, tags, source) — automated over all 549 options plus generated quest options.
3. **Preset parity:** for each `enemyIsBoss` value × `enemyLevel ∈ {unset, 70, 84, 90}`, the effective enemy level, resists, armour, evasion, penetration and damage placeholders match the oracle (`exact`), and moonlaif `CombinedDPS`/`TotalEHP` match (`float` / `iterative`).
4. **Quest import:** moonlaif import resolves all three Spirit quests (+100), sets `configBossFaceBroken = 59`, reports no `config.quest_unmatched`, and player Spirit/Life/Mana/resists match the oracle (`exact`). Synthetic totals 30/40/60/70/100 map to the table in §6.6.
5. **Override isolation:** `summary --config enemyIsBoss=None` followed by a plain `summary` returns the original outputs bit-identically; the BuildDoc hash is unchanged.
6. **Custom lines:** a mixed block (parsed, partial, unparsed lines) applies only the parsed ones and reports the others with `subject = config.custom`.
7. **Performance:** resolving a ConfigContext for moonlaif < 50 µs; a config-override what-if meets the CAP-09 < 0.5 ms budget.
