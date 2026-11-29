# CAP-08 — Core Calculation Engine & Provenance Breakdowns

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-08**: a staged, deterministic pipeline for attributes, Spirit, Life, Mana, Energy Shield and reservations; offence (per-type hit damage, conversion and gained-as-extra chains, crits, accuracy/hit chance, attack/cast speed, penetration, exposure, culling, ailments, DoT skills); defence and survivability (armour, evasion, deflection, energy shield, block, resistances and caps, physical damage reduction, maximum hit taken, recovery, EHP under configurable hit profiles); Full DPS roll-ups across skills and actors; and an optional provenance mode. Carries the DESIGN §4 rows "warm full build summary < 5 ms" and, through CAP-09, the sweep budgets. Bound by C2 (determinism across OS, architecture and thread count; no in-place mutation) and C3 (explainability by design).

## 2. Goals
1. For one Env, produce every output key the oracle's `calcs.perform` + `calcs.defence` + `calcs.buildDefenceEstimations` + `calcs.offence` produce for the player, the main minion and derived actors, with the oracle's names (README §4 "Output key").
2. Full DPS equals the oracle's `calcs.calcFullDPS` including cross-weapon-set envs, minion groups and Infernal Legion actors.
3. Exact reproduction of PoB2 rounding at every named rounding point (§6.9); `exact`/`float`/`iterative` classes per README §5.5.
4. Breakdown mode returns, for any requested output, its formula inputs, multiplier buckets and contributing mods with sources, at ≤ 3 % cost when off (CAP-03 §11.4).

## 3. Non-goals
- Stochastic or spatial combat simulation (movement, positioning, hit-by-hit RNG Monte Carlo); deterministic static evaluation with CAP-10 config is the default for PoB2 parity, complemented by an opt-in deterministic Combo / APL timeline evaluator (§6.10, Phase 10).
- Re-deriving formulas PoB2 encodes differently from the game; parity with `il-full` comes first and deviations go to the divergence registry (CAP-12).
- Display formatting (CalcSections/CalcBreakdown text); CAP-11 renders structured breakdowns.
- Player triggers and mirages while the oracle has them disabled (CAP-06 §6.8, CAP-07 §3).

## 4. Domain model

| Element | Content |
|---|---|
| **Env** | Immutable inputs for one evaluation: Data Pack, EffectiveTree (CAP-04), EquipmentState (CAP-05), SkillSet (CAP-06), actors (CAP-07), config + combat context (CAP-10), active weapon set, main skill, mode flags. |
| **Mode flags** | `combat` (flasks/charms/buffs merged; oracle `mode_combat`), `effective` (enemy-side effects: curses, exposure, enemy resist/armour; oracle `mode_effective`), `skip_ehp` (Full DPS passes skip EHP, as the oracle does). |
| **ActorState** | Per actor: ModDB (parent chain), conditions, multipliers, outputs (dense output-key ids), optional breakdown rows. Written once per stage; later stages read, never rewrite earlier outputs except where the oracle recomputes (re-merged keystones, second charges pass). |
| **StageResult** | Output keys a stage produced, plus diagnostics. Stages are pure functions of (Env, prior StageResults). |
| **Breakdown** | `{ output key, formula id, inputs[{name, value}], buckets{base, inc, more, override, flags}, rows[{value, mod, source}] (from CAP-03 Tabulate), children }`. |

## 5. Contracts

| Operation | Input | Output |
|---|---|---|
| `evaluate(env, query)` | Env; query = output keys / actor selector (`player`, `minion`, `Minion.<key>`, `IL`, `AllDPS`) / breakdown flag | Result `{ outputs per actor, full_dps?, breakdowns?, diagnostics, pack_hash }` |
| `full_dps(build, config)` | BuildDoc + context | `{ combined, skills[{name, dps, count, source}], TotalDotDPS, best ailment sources }` |
| `actor_pipeline(actor, env)` | one actor (CAP-07 interface) | ActorState |
| `breakdown(env, key, actor)` | Env | Breakdown tree |

## 6. Behavioural rules

### 6.1 Stage order (mirrors `calcs.perform`, `il-full`)
| # | Stage | Notes |
|---|---|---|
| 1 | Keystone merge | Re-run after flasks/charms and after buffs (stages 4, 13). |
| 2 | Minion skills | Build minion actors and skills for every minion-creating skill (CAP-07). |
| 3 | Banners | Banner state/valour from config. |
| 4 | Flasks & charms | `combat` only; recovery mods, flask/charm buffs, charm limit (CAP-05 §6.5–6.6). |
| 5 | Attributes & conditions | Str/Dex/Int with attribute-derived bonuses; player then minion. |
| 6 | Requirements | Item and gem attribute requirements vs attributes ⇒ `calc.requirement_unmet`. |
| 7 | Auras & heralds count | Active auras/heralds affecting self; Consecrated Ground. |
| 8 | Buff/debuff collection | CAP-06 coupling records, including other-weapon-set contexts. |
| 9 | Charges | Charges early, so stats depending on charge count resolve. |
| 10 | Curses & marks | Curse limit, mark slots, priorities (CAP-06 §6.8). |
| 11 | Guard buffs, buff application | Apply buffs/debuffs to recipients with effect scaling. |
| 12 | Extra auras, ally/curse-affected mods | Second keystone merge. |
| 13 | Misc | Charges + misc for player then minion. |
| 14 | Non-damaging ailments | Strongest chill/shock/etc. configured or applied. |
| 15 | Pools | Life/Mana/Spirit (player, then each minion); reservation (CAP-06 §6.6). |
| 16 | Enemy | Enemy charges/misc, chill and shock multipliers, enemy ModDB from config. |
| 17 | Minion pools totals | Spectre/companion Life totals. |
| 18 | Player defence | Resists, armour, evasion, deflection, block, ES, recovery. |
| 19 | Exposure | Frost Bomb compounding (2 % per configured pulse over base 20 %, capped) and other exposures applied. |
| 20 | Player EHP | Skipped when `skip_ehp`. |
| 21 | Player offence | Main skill (triggers off, §3). |
| 22 | Minion defence, EHP, triggers, offence | Main minion; derived actors (CAP-07 §6.6). |

### 6.2 Pools and attributes
- Attributes, Life, Mana, ES, Spirit are `val(stat)` (CAP-03) with the oracle's flooring at the stage they are produced; `Spirit = floor(val(Spirit))`; low-pool conditions use `LowLifePercentage` or `LowPoolThreshold = 0.35`.
- Reserved and unreserved pools per CAP-06 §6.6; `LifeReservePercentPerSpirit` interactions resolved there.

### 6.3 Offence
- **Base damage** from the skill level row (`baseMultiplier`, effectiveness-interpolated added damage) or weapon data (CAP-05) for attacks; minions from CAP-07 base damage.
- **Conversion:** PoE2 two-step conversion (`CalcOffence.lua:2432-2510`): Step 1 applies inherent **Skill Conversion** (`SkillDamageConvertTo*`, capped at 100%, proportional scaling `100/total` if over 100%); Step 2 applies **Global Conversion** and **Gain-as-Extra** simultaneously on remaining unconverted and skill-converted pools (supporting arbitrary directions such as *Blackflame Covenant* Fire→Chaos, scaling over-100% shares proportionally). Gained-as-extra adds to the destination without removing the source. **Converted damage is scaled ONLY by modifiers matching its final damage type (plus generic/attack/spell/weapon/skill tags); original-type `% increased`/`% more` modifiers do NOT apply (no PoE1 double-dipping).**
- **Crit:** chance from skill/weapon base with INC/MORE, capped per oracle; multiplier `1 + CritMultiplier/100` (player base 100, minion base 30 + 70).
- **Hit chance:** `clamp(round(acc × 1.25 / (acc + eva × 0.3) × 100), 5, 100)`; 5 when accuracy < 0; `CannotBeEvaded` ⇒ 100. Accuracy suffers distance falloff up to `−90% less` between 20 and 90 units (`AccuracyFalloffStart = 20`, `AccuracyFalloffEnd = 90`; `6` Accuracy per Dexterity).
- **Speed:** attack rate (weapon, dual-wield alternation) or `1 / castTime`, × `(1 + INC/100) × MORE` × action-speed (`TemporalChainsEffectCap 75`); cooldown-bound skills limited by tick-rounded cooldown.
- **Mitigation by enemy:** resist after penetration (`calcHitResist`), floor `ResistFloor −200`; enemy armour `A/(A + raw × ArmourRatio 10)` with physical cap 75 % (monster constant); exposure lowers resist; boss presets' enemy resist/armour from CAP-10.
- **Culling:** threshold by enemy rarity Normal 35, Magic 20, Rare 10, Unique 5 (`CullingStrike*Threshold`) for `CanCull` (or `CullPercent` override); critical cull (`CritCanCull`) is reduced to `crit × (1 − (1 − CritChance/100)^hitRate)` capped at itself; `CullPercent = max(critical, regular) × (1 + CullPercent INC/100)`; `CullMultiplier = 100/(100 − CullPercent)`.
- **Impale (PoE2 Extract model):** stores `30%` of pre-mitigation Physical hit damage (`ImpalePercentage = 0.3`), up to `60` stacks (`ImpaleMaximumStacks = 60`), infinite duration on monsters, dormant until **Extracted** by a subsequent Attack Hit (rejecting PoB2's legacy `Data.lua:276` `0.1` fallback constant via a CAP-12 `oracle_bug` registry entry).
- **Infernal Legion pseudo-hit:** CAP-07 §6.5 (ignite only; hit outputs zeroed after ailments).

### 6.4 Ailments
| Ailment | Rule |
|---|---|
| Ignite / Flammability | 20 %/s of the source hit for 4 s base (`IgniteHitDamagePercentPerMinute 1200`, `BaseIgniteDuration 4`); 0.3 fire rework: Fire hits build cumulative **Flammability** (`8 s` monster / `4 s` player; 100 % triggers Ignite; non-hit uses `0.8` mod at `50 %` threshold; `Aggravated Ignite` = `2×`); one strongest ignite counts. |
| Bleed / Aggravation | 15 %/s for 5 s (`900`/min); on monsters, `Moving OR BleedAggravated` applies `+100 % MORE` magnitude (`Monster.ot:280`, `CalcSetup.lua:1000`), whereas on players `no_extra_bleeding_damage_while_moving = 1` (`Character.ot:243`, requiring Aggravation for `2×`). Blocked by Energy Shield (requires Life damage unless bypassed). |
| Poison | 20 %/s for 2 s (`1200`/min); **base limit is 1 stack** (scaled via passives, Pathfinder, supports, gear; stacks per `DotCanStack`); bypasses Energy Shield to damage Life directly. |
| Chill / Shock | durations 8 s (player 2 s / 4 s); Chill scales continuously up to `ChillMaxEffect = 50` % slow; Shock base magnitude 20; scaled by `monsterAilmentThresholdTable[enemy level] × mod(EnemyAilmentThreshold)`. |
| Freeze / Electrocute / Stun / Pin | poise buildup `<Ailment>DamageScale / floor(monsterPoiseThresholdTable[lvl] × mod(…)) × (1 + INC/100) × MORE × 100`; Freeze 4 s (player 2 s), Electrocute 5 s (player 2 s), **Pin** 3 s (player 2 s), **Heavy Stun** 3.0 s (`base_heavy_stun_duration_ms = 3000`); **Light Stun** interrupts probabilistically (`min 15%`, `ratioScale 58`, `+50% more` melee/physical). |
| DoT cap | Every DoT DPS and the Full DPS `TotalDotDPS` are capped at `DotDpsCap = 35791394`. |

### 6.5 Defence and EHP
- Resist max = `Override or min(MaxResistCap 90, Σ <Elem>ResistMax [+ ElementalResistMax])` (base 75); totem resists analogous; floor −200.
- **Block (unified, 50% base cap):** `min(Override or base + mods, BlockChanceCap)` with PoE2 base cap **50%** (`object_inherent_base_maximum_block_%_from_ot = 50`, overrideable e.g. to **75%** via Warbringer's *Turtle Charm* with 20% damage taken on blocked hits), 210° frontal arc, blocking all non-red-flash hits uniformly (attacks, spells, AoE) — **no separate Spell Block** *(legacy PoB2 `SpellBlockChance` is quarantined solely for oracle compat until Phase 8 purge)*. **Evasion (0.3+ all-hit):** evades all non-red-flash hits (attacks, spells, AoE; `can_evade_spells = 1`, `Acrobatics` removed), cap 95 (`DefaultMaxEvadeChancePercent`). **Deflect:** `max(min(100 − round(acc/(acc + defl × 0.12) × 150 − 50), 95), 0)`, deflected share 40 % base. Physical DR cap 90 % for the player.
- Armour DR = `A/(A + raw × 10) × 100` (negative armour mirrored; integer variant rounds); supports `% of Armour also applies to Elemental Damage` after elemental resistances (`CalcDefence.lua:395`) and **Armour Break** (strips Armour to 0 or negative, bonus damage capped at `+100%`, `NegArmourDmgBonusCap = 100`).
- Monster hit chance vs player: `clamp(round((1 − 0.95 × eva/(eva + 4 × acc)) × 100), 5, 100)`.
- Recovery: regen, leech (`LeechRateBase 0.02`), ES recharge (`12.5 %/s` = `750 %/min`, delay 4.0 s), **Runic Ward** continuous regen (`5 %/s` = `300 %/min`, never breaks on hit; scales with `WardRegenPercent`, `WardOnBlock`, `EnergyShieldToWard`, `LifeFlaskRecoveryAppliesToWard`), recoup, flask recovery from stage 4, net of degens (incl. IL `FireDegen`).
- EHP: incoming hit profile from CAP-10 boss preset — normal `1/4.4`, standard boss `4/4.4`, pinnacle `8/4.4` with penetration `15/5`, uber `10/4.25` with penetration `40/5` of monster damage per type; `numberOfHitsToDie` and max-hit solvers with `ehpCalcMaxIterationsToCalc = 50`, `ehpCalcSpeedUp = 8`, `ehpCalcMaxDamage = 1e8`, `maxHitSmoothingPasses = 8`; damage applied through `reducePoolsByDamage` following PoE2 0.5 hit-pool depletion order: `Allies/Aegis/Guard (incl. Witchhunter Sorcery Ward)` → `Energy Shield` (**Chaos deals 2× damage to ES**, does not bypass ES directly) → `Mana (MoM 100%)` → `Life down to 1` → **`Runic Ward` (live 0.5)** → `Final 1 Life (Death)`, plus life-loss prevention and spectre/companion life sharing. Trial of the Sekhemas **Honour** pool = `Life + ES + Runic Ward`, mitigated by hit defences + Honour Resistance (Relics). Outputs: `TotalEHP`, `<Type>MaximumHitTaken`, hits-to-die; class `iterative`.

### 6.6 Full DPS (`calcs.calcFullDPS`)
1. Iterate active skills in socket-group order; include a skill only if its group has `includeInFullDPS` and `getActiveSkillCount` reports it enabled.
2. A skill bound to a different weapon set than the current env (or any paired-env case) gets a fresh env for its set; otherwise the env is rebuilt with acceleration from the previous one. Each pass runs the pipeline with `skip_ehp`.
3. Each pass yields actors: the minion (if any; count = skill count, `dotScale 1`), the IL DerivedActor (count 1), the mirage (gated), and the player skill (count = skill count, `dotScale = count` when `DotCanStack`, else 1).
4. Merge per actor: `TotalDPS × count` adds to combined; **max** over actors for `BleedDPS`, `CorruptingBloodDPS`, `IgniteDPS`, `BurningGroundDPS`, `PoisonDPS`, `CausticGroundDPS` (source remembered); **add** `ImpaleDPS × count` (using PoE2's `0.3` / 60-stack Extract model, §6.3) and `DecayDPS`; `TotalDot × dotScale` adds to Full DoT; `CullMultiplier` takes the max above 1.
5. `TotalDotDPS = min(Σ best ailments + Decay + Full DoT, DotDpsCap)`; `combined += Impale + TotalDotDPS`; culling: `combined += combined × (cullMulti − 1)`. Output `FullDPS = combined`, with the per-skill list for breakdowns.
6. Passes merge in index order regardless of parallel scheduling (README §5.4). CAP-09 owns pass caching; CAP-08 guarantees a pass is a pure function of (skill inputs, coupling surface).

### 6.7 Provenance
Breakdowns are built only when requested: queries run through CAP-03 `Tabulate` to list `(value, mod, source)` rows per bucket; each formula stage records its inputs by name. Off by default; the off path neither allocates breakdown rows nor resolves source labels.

### 6.8 Determinism and parallelism
Stages within one Env run sequentially; independent Envs (Full DPS passes, weapon-set contexts, CAP-09 candidates) may run in parallel on read-only shared state and merge in fixed order. No global caches are written during evaluation except the idempotent parse cache (CAP-03 §6.3).

### 6.9 Rounding points (normative list; each has a parity test)
Item local math (CAP-05 §6.2); attribute totals; `Spirit` floor; Life/Mana/ES pool rounding; reservation flat `round(…, 0)` and percent `round(…, 2)`; `ReservationMultiplier floor(…, 4)`; ModDB `More` per layer `round(…, 2)` or high-precision floor (CAP-03 §5); scaled insertion rounding; minion Life floor, Armour/Evasion round, damage-table floor, `hiddenDamageFixup round(…, 2)`; skill effectiveness `round`; hit chance `round`; armour DR integer variant; deflect `round`; cost `floor`; trigger/cooldown tick ceil; poise threshold floor.

### 6.10 PoE2 Combo Engine — Auto-Combos & Custom APLs (Phase 10)
Because PoE2 builds rely heavily on cross-skill synergies rather than scaling a single skill in isolation, the engine adds an opt-in, strictly deterministic (C2, zero RNG) **Combo & Action Priority List (APL)** evaluator layered on top of CAP-08 stages and CAP-09 `BaseSnapshot` / `Overlay`:

1. **Auto-Combo Inference (Producer → Consumer Graph):** Inspects all enabled socket groups, supports, and Weapon Set bindings to classify **producers** (e.g., *Frost Bomb* Cold Exposure + pulse cadence, curses/marks, *Pain Offering*, *Flame Wall* projectile fire bonus, *Armour Breaker* → Fully Broken Armour, *Gas Cloud*, *Tempest Bell*, charge/infusion/seal/combo generators, Weapon Set II debuff setups) and **consumers / beneficiaries** (detonators, broken-armour spenders, charge/infusion spenders, projectiles passing through walls, independent persistent minions/totems). Emits both an inspectable interaction graph and a synthesized default APL.
2. **Custom APL (Action Priority List):** Accepts a structured, user- or agent-authored priority list of `action if condition` rules (predicates on skill cooldowns, buff/debuff remaining durations, charges, infusions, seals, combo stacks, broken armour, weapon set, and resource pools). Users can override the auto-generated APL to prove and compare their exact rotation.
3. **Deterministic Window Evaluation:** Steps analytically over a deterministic fight window (e.g. 30 s / 60 s boss cycle) accounting for player cast/attack time, weapon-swap time, cooldowns, debuff/buff durations, consumed states (e.g. Broken Armour or charges consumed on payoff), and independent minion/totem uptime (minions keep attacking while the player casts *Frost Bomb* or curses, whereas self-cast setup skills consume player action time). Each distinct combat state evaluates through cached `Overlay` snapshots.
4. **Combo Outputs & What-If Attribution:** Produces **Sustained Rotation DPS**, **Burst Window DPS**, per-skill uptime / action-time share, **Combo Attribution** (*direct DPS* vs. *enabled DPS contributed to other skills/actors*), and **Combo-Aware What-Ifs** (so swapping a gem, passive, or item on a setup skill like *Frost Bomb* reports its true net combo DPS delta).
5. **Parity Guardrail:** Static PoB2 evaluation (§6.1–§6.6) remains the default mode for all PoB2 oracle parity gates (Phases 0–8); Combo/APL mode is explicitly requested via CLI/SDK/UI and carries full provenance breakdowns.

### 6.11 PoE2-Native Realism Layer — Hit Geometry, Sustained Resources & 4-Profile Survival Matrix (Phase 10)
Complementing PoB2 parity (§6.1–§6.6) and the Combo/APL engine (§6.10), see [POE2-BEYOND-POB-AUDIT.md](../../POE2-BEYOND-POB-AUDIT.md) for exact `0.5.5` formulas:
1. **Hit Geometry & Cumulative Ailments:** Explicit `TargetScenario` (`SingleBoss`, `BossPlusAdds`, `PackClear(N)`) and `HitGeometry` for behavior-changing supports (*Split*, *Chain*, *Fork*, *Multishot*, *Payload*, *Spell Cascade*, *Tempest Bell* echoes), plus cumulative **Flammability** buildup (`TimeToIgnite` & fight-window uptime), PoE2 **Light Stun** (`min 15%`, `ratioScale 58`), poise escalation cycles, and Bleed `TimeToStripES`.
2. **Resource Economy & Remnants:** Reconciles `ManaPerSecondCost` / Life costs against total recovery including `0.5.5` **Mana Remnants** (`281` Mana, `2.0 s` crit ICD / `25%` kill, `2×` Overflow), **Life Remnants**, **Remnants of Kalguur** (Runic Ward), and boss flask charge generation; outputs `NetManaRate`, `TimeToOOM`, `SustainableDPS`, and the `resource_deficit` Red Flag.
3. **4-Profile PoE2 Survival Matrix:** Deterministic (`< 0.5 ms`) survivability decomposition replacing reliance on a single PoB1 `TotalEHP` scalar:
   - **`RedFlashSlam`:** `Evasion = 0%`, `Block = 0%`, dual-bound Deflect (`GuaranteedMaxHit` vs `DeflectedMaxHit` + `OneShotRisk`), Armour collapse, exact `0.5` pool stack.
   - **`PackSwarm`:** Entropy hit rate, Block/Deflect/Armour mitigation, exact **ES Recharge Interruption** (`Δt_hit < 4.0 s` → `ESRecharge = 0/s` vs uninterruptible `5%/s` Runic Ward), and 99th-percentile 1-second burst risk.
   - **`SustainedDoT`:** Zero hit avoidance; split across Ele Ground (`1×` ES), Non-Poison Chaos (`2×` ES), Poison (`100%` ES bypass), and Bleed (`1×` moving on players / `2×` Aggravated).
   - **`PinnacleBossCycle`:** Chip + degen + periodic Red-Flash Slams every `T_slam` (4 s / 6 s) → `BossCycleStable`, `SlamRecoveryTime_s`, and `SurvivableSlamsInRow`.

## 7. Edge cases
- Builds with no main skill evaluate the default unarmed attack; Full DPS = 0 with no groups flagged.
- moonlaif `FullDPS` spans groups {4, 8} (spectres) whose IL actors feed the best ignite; the larger IL value wins, not the sum.
- A skill whose only DPS is its pseudo-hit ailment (IL) has `TotalDPS = 0` and contributes through the ailment maximum only.
- Groups bound to the inactive set evaluate in their own env even when the main skill is in the other set.
- Over-100 % conversion and negative armour are legal inputs and follow the formulas above.
- Unparsed lines (CAP-03) and unimplemented hooks never abort evaluation; affected outputs carry `warning` diagnostics.

## 8. Diagnostics
`calc.requirement_unmet`, `calc.unsupported_hook`, `calc.ehp_iteration_limit` (solver exhausted 50 iterations; value underestimated, as in the oracle), `calc.dot_cap_reached` (info), `calc.trigger_unmodelled`, `calc.mirage_unmodelled`, `calc.output_unavailable` (requested key not produced for this actor/skill).

## 9. Dependencies
CAP-03 (ModDB queries, Tabulate), CAP-04 (effective tree, weapon-set conditions), CAP-05 (equipment, weapon data, flasks/charms), CAP-06 (skills, reservation, couplings), CAP-07 (actors, derived actors), CAP-10 (config, enemy, boss presets, counts). Consumed by CAP-09 (snapshots, pass reuse), CAP-11 (summary, breakdown), CAP-12 (parity metrics).

## 10. Verification & acceptance
1. **Phase 1 (pools/defence, `exact`):** moonlaif player Str/Dex/Int, Life, Mana, ES, Spirit, Armour, Evasion and all resists equal the oracle.
2. **Phase 2 (offence, `float`):** moonlaif group 5 Frost Bomb `TotalDPS` = `CombinedDPS` = 575.60316666667; one attack and one DoT corpus archetype match `AverageHit`, `Speed`, `CritChance`, `CritMultiplier`, `HitChance`, ailment DPS.
3. **Phase 4 (minions):** CAP-07 §10 values through this pipeline.
4. **Phase 5 (Full DPS & EHP):** moonlaif `FullDPS` across groups {4, 8} (`float`); `TotalEHP` and per-type maximum hit taken (`iterative`) under the default Pinnacle preset and under Uber.
5. **Formula unit parity:** hit chance, deflect, armour DR, conversion scaling, culling, ailment base rates and every §6.9 rounding point tested against the oracle's functions through the CAP-12 micro-harness on generated inputs.
6. **Determinism:** moonlaif Full DPS on 1, 2 and 4 threads is bit-identical; repeated evaluations in one session are bit-identical.
7. **Breakdowns:** for `Life`, `Spirit`, `TotalDPS` and `IgniteDPS`, breakdown rows sum to the output (BASE/INC) and multiply to it (MORE) with the oracle's sources.
8. **Performance (N150):** warm fresh moonlaif summary (player + minions + Full DPS) < 5 ms; breakdown-off overhead ≤ 3 %.
