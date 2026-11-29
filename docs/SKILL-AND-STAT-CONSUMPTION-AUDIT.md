# PoE2 0.5.5 Skill-Description & Stat-Consumption Empirical Audit

**Target Repo:** `/home/mike/projects/pob2-core-rust` (fork commit `0a0f8e4f`, PoE2 `0.5.5` / tree `0_5`)  
**Audit Question:** *"Did you read the descriptions for each skill to ensure it's correct?"*  
**Honest Empirical Answer:** **No — not at the mechanical simulation layer.** Achieving 0 unparsed (red) mod lines only proves **Layer A (Text Parsed)**. When measured empirically across **Layer B (Stat Mapped)** and **Layer C (Mechanically Simulated in `pob2-calc`)**, large swaths of PoE2 `0.5.5` active skills, support gems, and newly parsed passive/unique/rune modifiers are **not yet simulated in combat math**.

---

## Executive Summary: Layer A vs. Layer B vs. Layer C

| Audit Domain | Scope Audited | Layer A (Parsed / Loaded) | Layer B (Stat-Mapped) | Layer C (Simulated in `pob2-calc`) | Key Empirical Finding |
|---|---|---:|---:|---:|---|
| **Active Gem Granted Effects** | 399 active gems → **501 granted effects** (`1,506` distinct stats) | 100% loaded from `skills.json` | **423** (28.1%) mapped non-empty everywhere<br>**6** (0.4%) partially mapped *(sibling bugs!)*<br>**25** (1.7%) empty no-op `{}` | **946** (62.8%) **unmapped mechanical stats**<br>**106** (7.0%) display/anim/meta | **417 / 501 (83.2%)** active effects have ≥1 unmapped mechanical stat; **36 (7.2%)** have **0** non-empty mapped stats. |
| **Support Gem Granted Effects** | 567 support gems → **617 granted effects** (`924` distinct stats) | 100% loaded from `skills.json` | **420** (45.5%) mapped non-empty everywhere<br>**4** (0.4%) partially mapped *(sibling bugs!)*<br>**13** (1.4%) empty no-op `{}` | **471** (51.0%) **unmapped mechanical stats**<br>**16** (1.7%) display/anim/meta | **189 / 617 (30.6%)** support effects have **ZERO non-empty mapped stats** — equipping them changes 0 DPS/defence! |
| **All Player Effects Combined** | `act_*` + `sup_*` + `other.lua` (**1,126 granted effects**, `2,302` distinct stats) | 100% loaded (`7,209` skill-stat pairs) | **778** (33.8%) mapped non-empty<br>**10** (0.4%) partially mapped<br>**36** (1.6%) empty `{}` | **1,367** (59.4%) **unmapped mechanical**<br>**111** (4.8%) display/anim/meta | **769 / 1,126 (68.3%)** have ≥1 unmapped mechanical stat; **225 (20.0%)** are 100% unmapped engine no-ops. |
| **Layer C on `SkillStatMap` Itself** | Global `SkillStatMap` (976 entries) + all player local `statMap`s | 100% decoded by `gem.rs` | **562** emitted `Mod` names<br>**102** emitted `SkillData` keys | **324 / 562 (57.7%)** `Mod`s consumed<br>**51 / 102 (50.0%)** `SkillData` keys used | **238 `SkillStatMap` mods (42.3%)** and **51 `SkillData` keys (50.0%)** are unconsumed (incl. `ChainCountMax`/`ChainRemaining` & `radius`/`radiusExtra`!). |
| **`preDamageFunc` Hooks** | All **16** native hooks (`hooks.rs` + `infernal_legion.rs`) | 16 / 16 ported | 16 / 16 registered & called by `offence.rs` | **6 Clean PASS**, **7 Partial / Edge Issues**, **3 High/Critical `0.5.5` Discrepancies** | **Incinerate** was reworked in `0.5.5` (`max_stages=1, dmg_per_stage=0` — ported stage hook is obsolete!); **Detonating Arrow Explosion** drops +480% Fire gain; **Shield Charge** drops +100% distance MORE. |
| **PoE2 Parser Extensions (`poe2_ext*.rs`)** | `poe2_ext.rs` + `poe2_ext_tree.rs` + `poe2_ext_items.rs` (**1,114** distinct emitted stats/families) | **100%** parsed (0 red lines) | N/A (text → `Mod`) | **163 / 1,114 (14.6%)** actively calculated<br>**951 / 1,114 (85.4%)** **parsed ONLY (unconsumed)** | Furthermore, **26 / 36 (72.2%)** `Condition:` tags and **6 / 7 (85.7%)** `Multiplier:` tags emitted by `poe2_ext*.rs` are never set by `pob2-calc` or `config.json`. |

> **Methodology Note:** Every count above was measured by automated Python static analysis over `packs/ir/{skills,gems,trees,uniques,runes,bases,mods,config}.json`, `vendor/PathOfBuilding-PoE2/src/Data/Skills/*.lua`, `crates/pob2-mods/src/poe2_ext*.rs`, and **production-only** code in `crates/pob2-calc/src/*.rs` (`#[cfg(test)]` blocks and comments stripped; dynamic `format!` queries expanded strictly over their verified finite Rust domains with zero wildcard false positives).

---

## Part 1: Active Skills & Support Gems Audit (`Data/Skills/*.lua` + `SkillStatMap.lua`)

### 1.1 Exact Layer B & Layer C Mapping Counts

Note on catalog counts: `packs/ir/gems.json` contains **966 unique gem definitions** (`399` Active gems across Attack/Spell/Buff/Minion/Warcry/Totem/Mark/Banner/Meta/Shapeshift/Channelling — `SkillGemSkeletalSniper` is duplicated once in `Data/Gems.lua` for 967 definitions — plus `567` Support gems). Those map to **501 active granted effects** and **617 support granted effects** in `packs/ir/skills.json` (plus item/ascendancy/triggered effects in `other.lua` for **1,126 total player granted effects**).

| Subset | Granted Effects | Distinct Stats | Mapped Non-Empty Everywhere | Partially Mapped *(Sibling Bug)* | Mapped Empty `{}` | **UNMAPPED Mechanical Combat** | Unmapped Display / Anim / Meta | Effects w/ ≥1 Unmapped Mech Stat | Effects w/ ZERO Mapped Stats *(Engine No-Op)* |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Active Gem Effects** (`399` gems) | 501 | 1,506 | 423 (28.1%) | 6 (0.4%) | 25 (1.7%) | **946 (62.8%)** | 106 (7.0%) | **417 (83.2%)** | **36 (7.2%)** |
| **Support Gem Effects** (`567` gems) | 617 | 924 | 420 (45.5%) | 4 (0.4%) | 13 (1.4%) | **471 (51.0%)** | 16 (1.7%) | **350 (56.7%)** | **189 (30.6%)** |
| **All Player Effects** (`act`+`sup`+`other`) | 1,126 | 2,302 | 778 (33.8%) | 10 (0.4%) | 36 (1.6%) | **1,367 (59.4%)** | 111 (4.8%) | **769 (68.3%)** | **225 (20.0%)** |

*Skill-stat occurrence totals (all player effects):* `7,209` total pairs → `3,041` (42.2%) mapped non-empty, `121` (1.7%) empty no-op `{}`, **`4,047` (56.1%) unmapped**.  
*Display/Anim/Meta filter transparency:* The 111 excluded non-mechanical stats are strictly client/rendering/aiming/redundant-flag stats (`is_area_damage`, `base_is_projectile`, `display_*`, `quality_display_*`, `dummy_stat_*`, `visual_*`, `precise_cursor_*`, `projectile_uses_contact_*`, `action_requires_aiming_*`, `should_use_additive_aiming_animation`, `movement_speed_acceleration_+%_per_second_while_performing_action`, etc.).

### 1.2 Layer C Leak Inside `SkillStatMap` Itself (Mapped ≠ Simulated!)

Even when a skill stat **IS** mapped in `SkillStatMap` (Layer B), `pob2-calc` only consumes **57.7%** of the emitted `Mod` names and **50.0%** of the emitted `SkillData` keys:

- **Emitted `Mod` names (`SkillStatMap` + player local `statMap`s):** `562` total → **`324` (57.7%) consumed**, **`238` (42.3%) UNCONSUMED**.
- **Emitted `SkillData` keys:** `102` total → **`51` (50.0%) referenced**, **`51` (50.0%) UNREFERENCED**.
- **High-impact concrete casualties of this Layer B → Layer C drop:**
  1. **`ChainCountMax` / `ChainRemaining` (breaks `Arc` and all Chain scaling):** `ArcPlayer` locally maps `active_skill_projectile_damage_+%_final_for_each_remaining_chain` → `MORE Damage` per `PerStat:ChainRemaining`, and `arc_chains_gained_from_infusion_consumption` → `BASE ChainCountMax`. However, `crates/pob2-calc/src/` **never reads `ChainCountMax` and never computes `ChainRemaining`** (`grep` returns 0 hits in `pob2-calc`), so Arc's remaining-chain MORE multiplier and +6 Lightning-Infused chains contribute **0% DPS**!
  2. **`radius` / `radiusExtra` / `radiusSecondary` (`SkillData`):** None of the radius `SkillData` keys are consumed by `offence.rs`, and `AreaOfEffectRadius` is never populated in `output` — even `geometry.rs:171` calls `eval.output("AreaOfEffectRadius").unwrap_or(1.5)`, silently falling back to a hardcoded `1.5m` radius for every AoE skill!
  3. **Projectile behaviors:** `ForkChance`, `PierceChance`, `SplitCount`, `AdditionalProjectilesAddChainsInstead`, `AdditionalChainsAddSplitsInstead`, `CannotChain`, `CannotFork` are emitted by `SkillStatMap` but never evaluated in `offence.rs`.
  4. **PoE2 mechanics mapped in `SkillStatMap` but unconsumed in `pob2-calc`:** `AftershockChance`, `BarrageRepeats`, `BarrageRepeatDamage`, `BarrageAttackTimePenalty`, `ArmourBreakEffect`, `ArmourBreakColdDamageTaken`, `ArmourBreakLightningDamageTaken`, `ApplyCriticalWeakness`, `CanParry`, `parryDebuffBaseMagnitude`, `parryDebuffDuration`, `BreachFlameChaosGain`, `BleedFaster`, `Active*Limit` (all 13 minion cap mods like `ActiveSkeletonLimit`, `ActiveRagingSpiritLimit`, `ActiveZombieLimit`, `ActiveWolfLimit`), `triggerOnCrit`, `chanceToTriggerOnCrit`, `chanceToTriggerOnStun`, `chanceToTriggerOnMeleeKill`, `repeatFrequency`.

### 1.3 Ten "Partially Mapped" Sibling Bugs (Immediate Quick Wins)

These 10 `.datc64` stats are mapped in one skill's local `statMap` while left **completely unmapped** on a sibling tier/skill because they were never promoted to global `SkillStatMap.lua`:

| `.datc64` Stat ID | Mapped On | **Unmapped (Broken) On** | Real Impact |
|---|---|---|---|
| `marked_target_%_physical_damage_taken_as_armour_break` | `Mark for Death` (Tier I) | **`Mark for Death II`** | Upgrading Mark for Death I → II makes the support gem a 0-effect no-op! |
| `support_increased_armour_break_armour_break_amount_+%_final` | `Splinter I`, `Splinter II` | **`Uruk's Smelting`** (+70% MORE armour break!) | Lineage support loses its +70% MORE armour break (and its stacking phys-taken debuff is also unmapped). |
| `support_double_barrel_number_of_crossbow_bolts_+` | `Double Barrel I/II/III` + 1 | **`Ratha's Assault`** (+3 bolts!) | Lineage crossbow support loses its +3 loaded bolts! |
| `active_skill_withered_base_duration_ms` | 1 skill | **`Chaos Bolt`**, **`Wither`** | Wither duration unmapped on Chaos Bolt & Wither. |
| `rain_hit_delay_ms` | 3 rain skills | **`Hailstorm Rounds`** | Crossbow rain hit interval unmapped. |
| `active_skill_base_slow_debuff_movement_speed_+%_final` | 1 skill | **`Whirling Slash`**, **`Whirlwind Lance`** | Whirlwind slow debuff unmapped. |
| `skill_jagged_ground_base_duration_ms` | 1 skill | **`Stampede`** | Jagged ground duration unmapped on Stampede. |
| `circle_of_power_max_stages` | 1 skill | **`Rite of Restoration`** | Max stages unmapped. |
| `support_increased_area_damage_+%_final` | `Magnified Area II` | `Magnified Area I` | Value is `0` in `0.5.5` (cosmetic parity gap). |
| `display_herald_of_blood_behaviour` | `Herald of Blood` | `Herald of the Royal Queen` | Display/trigger flag parity gap. |

---

### 1.4 Top 40+ Most Impactful Unmapped Skill & Support Mechanics (With Exact `0.5.5` Descriptions)

Grouped across the 12 core PoE2 `0.5.5` combat archetypes. Every description below is quoted verbatim from `packs/ir/skills.json` (`Data/Skills/*.lua`).

#### Group A — Tornado, Twister & Wind Skills
1. **Tornado (`TornadoPlayer` — 8 unmapped mech / 6 mapped)**  
   *Description:* `"Create a storm that sucks in enemies and deals Physical damage over time. A Tornado that overlaps an Elemental Ground Surface absorbs that surface's Debuff, applying it to enemies inside the Tornado and causing the Tornado to deal extra damage of that element."`  
   *Unmapped:* `active_skill_base_elemental_damage_to_deal_per_minute`, `number_of_tornados_allowed`, `tornado_pull_strength_%`, `tornado_pull_interval_ms`, `tornado_slow_%_at_max_range`. *(Elemental-absorbed DoT DPS is completely missing!)*
2. **Twister (`TwisterPlayer` — 10 unmapped mech / 7 mapped)**  
   *Description:* `"Whip up a twister with a flick of your Spear. The twister moves forward erratically, Blinding and repeatedly Hitting enemies within. If a twister touches a Whirlwind from your other skills, it Consumes the Whirlwind to create additional twisters that deal more damage. Passing over Elemental Ground Surfaces or Consuming an elemental Whirlwind will grant twisters extra damage of that element."`  
   *Unmapped:* `twister_consumes_wind_storm`, `twister_hit_interval_ms`, `attacks_chance_to_blind_on_hit_%`, `twister_%_chance_for_additional_twister`, `twister_base_movement_speed`.
3. **Whirlwind Lance (`WhirlwindLancePlayer` — 6 unmapped mech / 8 mapped)** & **Whirling Slash (`WhirlingSlashPlayer` — 9 unmapped mech / 6 mapped)**  
   *Description (Whirlwind Lance):* `"Throw a Spear with enough force to kick up a Whirlwind where it lands, Slowing enemies and Blinding them in its area of effect. Entering the Whirlwind collapses it, dealing damage and causing Knockback. Consumes a Frenzy Charge if possible to create the Whirlwind with one more than its normal maximum number of stages."`  
   *Unmapped:* `windstorm_base_maximum_number_of_storms`, `active_skill_base_slow_debuff_movement_speed_+%_final`, `whirling_slash_knockback_distance_+%_final_per_stage`.
4. **Tornado Shot (`TornadoShotPlayer` — 4 unmapped mech / 10 mapped)**  
   *Description:* `"Fire a skyward shot that whips up a Tornado where it lands, dealing Physical damage over time and Hindering enemies standing in it. Arrows, thrown Spears and Crossbow bolts fired at the Tornado are sucked into it, causing the Tornado to spit out a ring of copied Projectiles. Copied Projectiles cannot be copied again, even by further Tornados."`  
   *Unmapped:* `tornado_shot_number_of_hits_allowed`, `base_number_of_tornado_shots_allowed`, `tornado_shot_projectile_damage_+%_final`.

#### Group B — Tempest Bell & Quarterstaff Combo
5. **Tempest Bell (`TempestBellPlayer` — 16 unmapped mech / 3 mapped!)**  
   *Description:* `"Build Combo by successfully Striking Enemies with other skills. After reaching maximum Combo, use this skill to cause the Bell on your staff to grow to massive size as you drop it on the ground. The Bell damages enemies on impact and can be Hit by your skills, creating a damaging shockwave. Elemental Ailments applied to the Bell cause its shockwaves to deal extra damage of the corresponding type, and Hits which would have caused Knockback increase the area of effect of the shockwaves."`  
   *Unmapped:* `base_number_of_tempest_bells_allowed`, `active_skill_required_number_of_combo_stacks`, `base_combo_stacks_decay_delay_ms`, `bell_hit_limit`, `bell_ailment_threshold`, `combo_only_stacks_from_hits_with_weapon_restriction`. *(Iconic Monk boss-killer mechanic is almost entirely unmodeled.)*
6. **Falling Thunder (`FallingThunderPlayer` — 5 unmapped mech / 6 mapped)**  
   *Description:* `"Suffuse your Quarterstaff with electrical energy, then Slam the ground to deal damage in a large cone in front of you. Consumes your Power Charges to fire Lightning Projectiles forwards from the impact."`  
   *Unmapped:* `zero_projectiles_if_no_power_charges`, `cascade_aftershock_additional_offset_distance`.
7. **Shattering Palm (`ShatteringPalmPlayer` — 2 unmapped mech / 5 mapped)** & **Charged Staff (`ChargedStaffPlayer` — 1 unmapped mech / 4 mapped)**  
   *Description (Shattering Palm):* `"Dash to an enemy and Strike them with an Attack that manifests a wave of cold, coating nearby enemies in shards of ice. Dealing enough damage to these enemies will shatter the shards, causing an icy explosion that deals Attack damage."`  
   *Unmapped:* `shattering_palm_debuff_damage_threshold`, `active_skill_requires_X_power_charges`.

#### Group C — Gas Arrow, Gas Grenade, Toxic Growth & Plants
8. **Toxic Growth (`ToxicGrowthPlayer` — 11 unmapped mech / 8 mapped)**  
   *Description:* `"Fire a rain of Toxic Pustules into the air. The Pustules deal damage on impact, then Detonate after a delay. They can also be Poisoned, causing them to Detonate faster and more violently."`  
   *Unmapped:* `toxic_pustule_burst_1%_more_damage_per_x_stored_poison`, `toxic_pustule_max_burst_damage_+%_final_from_stored_poison`, `toxic_pustule_duration_expires_1%_faster_per_x_stored_poison_damage_multiplied_by_sixty`, `pustules_grow_as_though_dealing_X_poison_damage_per_minute_when_wet`. *(Stored-poison burst MORE multiplier is completely unmapped!)*
9. **Gas Grenade (`ToxicGrenadePlayer` — 5 unmapped mech / 10 mapped)** & **Gas Arrow (`GasArrowPlayer` — 3 unmapped mech / 7 mapped)**  
   *Description (Gas Arrow):* `"Fire a noxious arrow at the ground, creating a cloud of flammable poisonous gas at the end of its flight. The cloud will detonate if hit by a Detonator skill or if an Ignited enemy touches it, creating a fiery explosion."`  
   *Unmapped:* `number_of_poison_cloud_allowed`, `active_skill_ground_effect_area_of_effect_+%_final_per_second`, `active_skill_ground_effect_area_of_effect_+%_final_per_second_max`.
10. **Vine Arrow (`VineArrowPlayer` — 4 unmapped mech / 8 mapped)**  
    *Description:* `"Fire an arrow into the air that lands after a short delay, damaging enemies and causing a plant to spring up at the impact location. The plant sprouts vines that latch onto nearby enemies, Slowing their movement speed and dealing Chaos damage over time. The plant can be Poisoned, causing it to deal more damage."`  
    *Unmapped:* `poison_vine_arrow_vine_stored_poison_damage_+%_final`, `plant_skill_damage_+%_final_when_wet`, `vine_arrow_area_of_effect_+%_final_when_wet`, `number_of_vine_arrow_pod_allowed`.

#### Group D — Elemental Infusions (Core PoE2 Spell Combo System)
11. **Firestorm (`FirestormPlayer` — 8 unmapped mech / 14 mapped)**  
    *Description:* `"Rain a storm of flaming bolts over the targeted area. Can Consume all three types of Elemental Infusion, creating a much larger storm when Fire-Infused, causing lightning bolts when Lightning-Infused, and raining ice bolts when Cold-Infused."`  
    *Unmapped:* `active_skill_consumes_a_fire_infusion`, `active_skill_consumes_a_cold_infusion`, `active_skill_consumes_a_lightning_infusion`, `firestorm_damage_+%_if_consumed_fire_infusion`, `firestorm_bolt_frequency_+%_if_consumed_fire_infusion`, `firestorm_secondary_radius_+_if_consumed_fire_infusion`, `firestorm_max_number_of_storms`.
12. **Comet (`CometPlayer` — 4 unmapped mech / 6 mapped)**  
    *Description:* `"Call down a mass of ice from the sky, dealing high damage at the targeted location. Targeting close to you will cause you to jump back as you cast. Consumes a Fire Infusion if possible to cause a devastating blast of ice and fire."`  
    *Unmapped:* `active_skill_consumes_a_fire_infusion`, `base_spell_%_chance_to_echo`, `comet_fall_time_ms`.
13. **Ice Nova (`IceNovaPlayer` — 5 unmapped mech / 11 mapped)** & **Frost Bomb (`FrostBombPlayer` — 4 unmapped mech / 11 mapped)**  
    *Description (Frost Bomb):* `"Create a pulsing Orb of frost. Each pulse inflicts Elemental Exposure on nearby enemies. When the Orb's duration ends, it Detonates, dealing Cold damage to surrounding enemies and leaving behind a Cold Infusion."`  
    *Unmapped:* `active_skill_consumes_a_cold_infusion`, `active_skill_all_elemental_exposure_compounding_magnitude`, `base_maximum_number_of_frost_bombs`, `ice_nova_number_of_frost_bolts_to_cast_on`.
14. **Spark (`SparkPlayer` — 5 unmapped mech / 10 mapped)** & **Arc (`ArcPlayer` — Layer C broken)**  
    *Description (Spark):* `"Launch a spray of sparking Projectiles that travel erratically along the ground until they hit an enemy or expire. Consumes a Cold Infusion if possible to fire many sparks in a circle."`  
    *Unmapped / Unconsumed:* `active_skill_consumes_a_cold_infusion` (on `TriggeredEmpoweredSparkPlayer`), `projectiles_nova`; on `Arc`, `ChainCountMax`/`ChainRemaining` is unconsumed in `pob2-calc`.

#### Group E — Banners & Glory (Core PoE2 Resource)
15. **War Banner (`WarBannerPlayer` — 4 unmapped mech / 5 mapped)** & **Dread Banner (`DreadBannerPlayer` — 5 unmapped mech / 4 mapped)**  
    *Unmapped:* **`base_skill_buff_banner_attack_speed_+%_to_apply`** (War Banner's attack speed buff!), **`base_skill_buff_additional_maximum_all_elemental_resistances_%_to_apply`** and **`base_skill_buff_ailment_threshold_+%_final_to_apply`** (Dread Banner's max res & ailment threshold buffs!), plus `active_skill_requires_X_glory` and `active_skill_generates_mp_%_glory_per_attack_hit` across all 3 banners.
16. **Ancestral Cry (`AncestralCryPlayer` — 8 unmapped mech / 5 mapped)**  
    *Description:* `"Perform a Warcry using Glory gained by Igniting enemies to turn you into an embodiment of Kaom. While embodying Kaom, you Trigger Volcanic Steps while travelling, Melee Strikes and Slams are Ancestrally Boosted, and your Melee Strikes Trigger Volcanic Eruption."`  
    *Unmapped:* `active_skill_requires_X_glory`, `active_skill_generates_mp_%_glory_per_ignite`, `ancestral_cry_non_skill_physical_to_fire_convert_%`, `ancestral_cry_empowered_attacks_strike_X_additional_enemies`, `ancestral_cry_duration_+%_final_per_removable_endurance_charge`.
17. **Hammer of the Gods (`HammerOfTheGodsPlayer`)** & **Apocalypse (`ApocalypsePlayer` — 4 unmapped mech / 4 mapped)**  
    *Description (Hammer of the Gods):* `"Build Glory by Heavy Stunning enemies. When you have maximum Glory you may entreat the Ancestors to crush your enemies, manifesting a massive hammer that falls from the sky onto your target, Slamming into the ground after a short duration and dealing immense damage based on your weapon."`  
    *Description (Apocalypse):* `"Build Glory by Hitting enemies with Elemental damage. When you have maximum Glory, you may become the walking Apocalypse for a duration, Triggering one of multiple powerful Elemental Skills at an interval while this Buff lasts."`  
    *Unmapped:* `active_skill_requires_X_glory` (appears on **12** Glory skills!), `active_skill_generates_mp_%_glory_per_heavy_stun`, `active_skill_generates_mp_%_glory_per_elemental_hit`, `unleash_the_elements_base_trigger_frequency_ms`, `unleash_the_elements_trigger_frequency_+%`.

#### Group F — Shapeshift (Druid / Talisman: Bear, Werewolf, Wyvern — NEW in `0.4`/`0.5`!)
18. **Arctic Howl (`WolfArcticHowlPlayer` — 8 unmapped mech / 11 mapped)**  
    *Description:* `"Shapeshift into a Werewolf and let out an icy howl that damages enemies and Freezes Primed enemies. If an enemy is Frozen or a Frozen enemy is Hit, this Skill Empowers your attacks with added Cold damage, causes Empowered Slams to create Chilled Ground, and grants your Allies added Cold damage. This Skill's cooldown can be bypassed by expending an Endurance Charge."`  
    *Unmapped:* `wolf_warcry_buff_cold_damage_min/max_per_5_power_up_to_cap`, `wolf_warcry_empowered_attack_cold_damage_min/max_per_5_power_up_to_cap`, `wolf_warcry_buff_freeze_buildup_+%`, `has_freeze_cull`. *(The entire Cold damage warcry buff is unmapped!)*
19. **Flame Breath (`WyvernFlameBreathPlayer` — 7 unmapped mech / 8 mapped)**  
    *Description:* `"Shapeshift into a Wyvern and take to the skies, immolating enemies with a jet of fire. Channelling ends after a short amount of time but can be prolonged by spending Rage. Consumes a Power Charge if possible to Empower the Skill, Gaining extra Lightning damage and spending Rage more slowly."`  
    *Unmapped:* `wyvern_devour_empowered_flame_breath_base_all_damage_%_to_gain_as_lightning`, `wyvern_devour_empowered_flame_breath_rage_consumption_+%`, `active_skill_compounding_ignites`, `skill_cannot_gain_rage_during_use`.
20. **Devour (`WyvernDevourPlayer` — 11 unmapped mech / 1 mapped)** & **Rampage (`BearRampagePlayer` — 7 unmapped mech / 3 mapped)**  
    *Description (Devour):* `"Shapeshift into a Wyvern and devour a Corpse or Cullable enemy, and additional nearby Corpses. For each enemy or corpse devoured, you regenerate life and gain a Power Charge. If the target is far enough away, you will leap to them and damage nearby enemies where you land."`  
    *Unmapped:* `wyvern_devour_life_restoration`, `wyvern_devour_near/far_target_attack_speed_+%_final`, `wyvern_devour_max_extra_corpses_to_consume`, `bear_skills_additional_base_attack_time_when_performing_from_default_stance`, `shapeshift_minimum_channel_time_ms_+`.
21. **Cross Slash (`WolfCrossSlashPlayer` — 6 unmapped mech / 2 mapped)** & **Summon Wolf (`WolfPounceSummonWolfPlayer` — 6 unmapped mech / 1 mapped)**  
    *Description (Cross Slash):* `"Shapeshift into a Werewolf and leap backwards as you gouge the ground with both claws. Enemies can be Hit separately by both gouges. Hitting a Marked enemy with both gouges will Activate the Mark and cause an additional shockwave. Ice Fragments will be pulled into the location where the gouges cross and explode. immediately."`  
    *Unmapped:* `wolf_pounce_mark_shockwave_delay_ms`, `skill_cross_slash_triggered_summon_+_wolves_if_rare`, `skill_cross_slash_triggered_summon_+_wolves_if_unique`.

#### Group G — Crossbow (Heat, Shotgunning, Reload, Riven Armour, Grenades)
22. **High Velocity Rounds (`HighVelocityRoundsPlayer` — 9 unmapped mech / 9 mapped)**  
    *Description:* `"Fire a powerful Piercing bolt that applies Riven Armour to enemies with Fully Broken Armour, causing any Hits against those enemies to deal extra damage."`  
    *Unmapped:* `exploit_debuff_attack_damage_to_convert_to_magnitude_%`, **`active_skill_damage_+%_final_vs_unique_enemies`**, **`active_skill_projectile_damage_+%_final_if_pierced_enemy`**. *(Boss MORE damage and Riven Armour debuff are both dropped!)*
23. **Rapid Shot (`RapidShotPlayer` — 7 unmapped mech / 4 mapped)** & **Cluster Grenade (`ClusterGrenadePlayer` — 9 unmapped mech / 11 mapped)**  
    *Description (Rapid Shot):* `"Fire a stream of heated bolts. Heat builds up on your Crossbow as you fire, and reaching maximum heat will prevent you from firing these bolts for a short time. However, other Skills can Consume Heat for extra benefits."`  
    *Unmapped:* `maximum_number_of_crossbow_heat_stacks`, `consume_X_heat_on_skill_use`, **`active_skill_all_damage_%_as_fire_if_heat_is_consumed`** (Cluster Grenade's Heat-consumed Fire gain!).
24. **Fragmentation Rounds (`FragmentationRoundsPlayer` — 10 unmapped mech / 11 mapped)** & **Galvanic Shards (`GalvanicShardsPlayer` — 7 unmapped mech / 6 mapped)**  
    *Description (Fragmentation Rounds):* `"Fire Piercing bolts that fragment in flight. Bolts that hit a Frozen enemy Consume the Freeze and cause an explosion of ice shards. These fragments can Merge."`  
    *Unmapped:* `projectiles_can_shotgun` (shotgunning/merging DPS multiplier!), `base_consume_enemy_freeze_on_hit`, `crossbow_barrage_recoil_per_shot` (10 crossbow skills).

#### Group H — Meta / Trigger / Invocation Energy (100% Unmapped Subsystem!)
25. **Cast on Elemental Ailment (`MetaCastOnElementalAilmentPlayer` — 6 unmapped mech / 0 mapped!)**  
    *Description:* `"While active, gains Energy when you Freeze, Shock, or Ignite enemies, and triggers socketed spells on reaching maximum Energy."`  
    *Unmapped:* `energy_generated_+%`, `generic_ongoing_trigger_triggers_at_maximum_energy` (**22 skills!**), `generic_ongoing_trigger_maximum_energy_is_total_of_socketed_skills` (**11 skills!**), `cast_on_ignite/shock/freeze_gain_X_centienergy_per_monster_power_*`.
26. **Elemental Invocation (`MetaElementalInvocationPlayer` — 5 unmapped / 0 mapped)**, **Feral Invocation (`MetaFeralInvocationPlayer` — 7 unmapped / 0 mapped)**, **Barrier Invocation**, **Cast on Crit / Cast on Block / Cast on Minion Death**  
    *Unmapped:* `generic_ongoing_trigger_1_maximum_energy_per_Xms_total_cast_time` (**15 meta supports!**), `triggered_by_generic_ongoing_trigger` (**16 meta supports!**), `feral_invocation_gain_1_energy_per_X_mana_spent`. *(ZERO trigger-rate DPS calculation exists for any PoE2 Energy-based Meta skill!)*
27. **Spell Totem (`SummonMetaTotemSpellTotemPlayer` — 9 unmapped mech / 6 mapped)**  
    *Description:* `"Consume any combination of 3 Power and/or Endurance Charges to raise a Totem that uses socketed Spells. Cannot use Skills with Cooldowns."`  
    *Unmapped:* **`spell_totem_damage_+%_final_per_power_charge_consumed`**, `spell_totem_maximum_life_+%_final_per_endurance_charge_consumed`, `spell_totem_totem_duration_+%_final_per_endurance_charge_consumed`, `active_skill_requires_X_power_or_endurance_charges`.
28. **Remnants of Kalguur (`MetaRemnantsOfKalguurPlayer` — 6 unmapped / 0 mapped)**  
    *Description:* `"While active, enemies you Stun or kill have a chance to generate a Runic Ward Remnant. These Remnants can Overflow your Runic Ward."`  
    *Unmapped:* `ward_remnants_gain_per_globe`, `ward_remnants_chance_to_spawn_orb_on_killing_enemy_%`, `ward_remnants_chance_to_spawn_remnant_on_stun_%`, `base_remnant_duration_ms` (10 skills).

#### Group I — Parry, Buckler & Blood Hunt
29. **Parry (`ParryPlayer` — 5 unmapped / 11 mapped)**, **Disengage (`DisengagePlayer` — 10 unmapped / 3 mapped)**, **Fangs of Frost (`FangsOfFrostPlayer` — 4 unmapped / 7 mapped)**  
    *Description (Parry):* `"Ready your Buckler to parry the next Hit you would take, Blocking the Hit and retaliating with a quick sweep that leaves enemies off balance, causing them to take massively increased Attack damage for a short duration. Parrying causes you to accumulate Heavy Stun buildup. You cannot Evade a Hit you could parry, but Evasion instead grants an equal chance to avoid this Heavy Stun buildup."`  
    *Unmapped / Unconsumed:* `consume_parry_debuff_on_hit_to_gain_X_frenzy_charges`, `consume_parried_on_hit`, `chance_to_not_consume_parried_%`, plus `Parry`'s `parryDebuffBaseMagnitude`/`CanParry` are unconsumed at Layer C.
30. **Blood Hunt (`BloodHuntPlayer` — 100% of explosion scaling unmapped!)**  
    *Description:* `"Lunge at a target and skewers them. Hitting an enemy that has suffered Blood Loss will cause a blood explosion and also Consume Bleeding. This skill cannot be Ancestrally Boosted."`  
    *Unmapped:* **`blood_hunt_explosion_%_blood_loss_to_deal_as_life_loss`** (25%), `blood_hunt_skill_area_of_effect_+%_final_per_X_blood_loss_consumed_up_to_500%`, `skill_track_enemy_blood_loss`.

#### Group J — Offerings, Volcano & Fissures
31. **Bone Offering (`BoneOfferingPlayer` — 4 unmapped / 4 mapped)**, **Pain Offering**, **Soul Offering**  
    *Description (Bone Offering):* `"Impale a Skeleton on a bone spike to shield your Minions while the spike remains, reducing the amount of damage taken from Hits. Taking a Hit that deals damage above a certain threshold will cause that Minion's shield to absorb all damage from that Hit, then explode."`  
    *Unmapped:* **`bone_offering_damage_taken_+%_final`**, `bone_offering_hit_threshold_%_of_maximum_life`, `base_number_of_bone/pain/power_offerings_allowed`.
32. **Volcano (`VolcanoPlayer` — 11 unmapped mech / 10 mapped)**  
    *Description:* `"Uplift a volcano from the earth, damaging enemies standing on it and releasing a spray of molten Projectiles. While the volcano persists, Slamming it will cause another Projectile spray. Channelling this Skill for longer makes the initial eruption more violent, but does not affect subsequent Projectile sprays."`  
    *Unmapped:* **`volcano_maximum_number_of_stages`**, **`volcano_initial_explosion_damage_+%_final_per_additional_stage`**, `volcano_initial_explosion_number_of_additional_projectiles_per_additional_stage`, `volcano_base_number_of_geysers_allowed`, `volcano_gain_stage_every_%_of_cast_time`.
33. **Rolling Magma (`RollingMagmaPlayer` — 8 unmapped mech / 7 mapped)**  
    *Description:* `"Shapeshift into a Wyvern and lob a ball of magma that deals area damage as it hits the ground. The skillChains, bouncing forward to deal damage multiple times. Impacts on Molten Fissures or Volcanos will activate them as though they were Slammed."`  
    *Unmapped:* **`active_skill_damage_+%_final_per_time_chained`**, `magma_orb_base_bounce_range`.

#### Group K — Top 15 High-Impact 100%-Unmapped Support Gems (0 Non-Empty Mapped Stats!)
Remember: **189 / 617 (30.6%)** support granted effects currently do **nothing** in `pob2-calc`! The highest-impact DPS/mechanic examples:

34. **Combo Finisher I & II (`SupportComboFinisherPlayer` / `Two`)** — `"Supports Melee Attacks you use yourself. Supported Skills cannot be used until enough Combo has been built up, but deal [massively] more damage."`  
    *Unmapped:* `support_combo_finisher_damage_+%_final`, `support_combo_finisher_required_number_of_combo_stacks`.
35. **Profanity I & II (`SupportProfanityPlayer` / `Two`)** — Consumes corpse(s) on use for huge MORE Chaos damage.  
    *Unmapped:* `support_chaos_damage_+%_final_if_corpse_consumed_on_use`, `support_chaos_damage_+%_final_per_corpse_consumed_on_use`.
36. **Tectonic Slams (`SupportSlamAftershocksPlayer`)** — `"Supports Slams you use yourself, causing them to create simultaneous Aftershocks behind the Slam, but lowering Aftershock damage and area of effect with Supported Skills."`  
    *Unmapped:* `number_of_dual_cascade_aftershocks`, `aftershock_damage_+%_final_from_support_dual_cascade_aftershocks`, `support_dual_cascade_aftershocks_attack_speed_+%_final`.
37. **Cadence (`SupportCadencePlayer`)** — `"Supports Attacks you use yourself. Supported Skills gain more Attack speed each time you use them, but will become unusable if used too frequently..."`  
    *Unmapped:* `support_measured_speed_attack_speed_+%_final_per_stack`, `support_measured_speed_maximum_stacks`.
38. **Volt (`SupportVoltPlayer`)** — `"Supports Projectile Attack Skills you use yourself. Supported Skills gain Voltaic Charge as you move, up to a maximum. When used, Supported Skills expend that Charge to gain extra Lightning Damage."`  
    *Unmapped:* `support_static_charge_%_damage_gained_as_lightning_per_10_charge`, `support_static_charge_maximum_charge`.
39. **Alignment I / II / III (`SupportAlignmentPlayer` / `Two` / `Three`)** — `"Supports Bow Attacks... Attacks from Supported Skills which match the indicated direction deal much more Damage [or fire additional Projectiles]."`  
    *Unmapped:* `support_called_shots_projectile_damage_+%_final_when_matching_direction`, `support_called_shots_additional_projectiles_when_matching_indicated_direction`.
40. **Spectral Volley (`SupportSpectralVolleyPlayer`)** — `"Supports Bow or Spear Projectile Attacks... Supported Skills deal lower damage initially, but generate Spectral Projectiles, which deal more damage when they fire."`  
    *Unmapped:* `support_spectral_arrows_damage_+%_final_with_spectral_projectiles`, `support_spectral_arrows_damage_+%_final_with_non_spectral_projectiles`, `support_spectral_arrows_maximum_spectral_arrows`.
41. **Fist of Kalguur (`SupportFistOfKalguurPlayer`)** — `"Supports Slams you use yourself, allowing them to spend large amounts of Runic Ward to become Runically Boosted. Runically Boosted Slams are Empowered with extra Physical damage and create a rune... erupts in an Aftershock."`  
    *Unmapped:* `runic_boosted_attack_damage_%_gained_as_physical`, `base_number_of_runic_aftershocks_allowed`, `support_slam_spend_%_supported_skill_cost_as_ward_for_runic_boost`.
42. **Cirel's Cultivation (`SupportCirelsCultivationPlayer`)** & **Splinter Totem I / II (`SupportSplinteringTotemPlayer` / `Two`)** — Totem MORE damage/AoE/speed scaling per nearby totem or per splinter (`damage_+%_final_per_totem_in_radius_from_support_greatwood`, `support_splinter_totem_damage/skill_speed_+%_final_each_splinter`).
43. **Branching Fissures I / II (`SupportBranchingFissuresPlayer` / `Two`)** — `number_of_branching_fissures`, `branching_fissure_damage_+%_final`, `branching_fissure_area_of_effect_+%_final`.
44. **Echoing Cry (`SupportEchoingCryPlayer`)** — `base_warcry_echo_X_times`, `support_echoing_cry_damage_+%_final`, `support_echoing_cry_warcry_monster_power_+%_final`.
45. **Fluke & Ixchel's Torment (`SupportFlukePlayer` / `Two`)** — `support_randomise_lower/higher_damage_+%_final`, `support_randomise_lower/higher_aoe_+%_final`, `support_randomise_lower/higher_recover_%_cost_on_use`.
46. **Malady (`SupportMaladyPlayer`)** — `"causing base chance to inflict Bleeding with Supported Skills to instead apply to base chance to Poison, and causing base chance to Poison to instead apply to Bleeding."` (`base_bleed_chance_is_poison_chance_instead`, `base_poison_chance_is_bleed_chance_instead`).
47. **Thrill of the Kill II (`SupportThrillOfTheKillPlayerTwo`)**, **Tecrod's Revenge (`SupportTecrodsRevengePlayer`)**, **Guatelitzi's Ablation (`SupportGuatelitzisAblationPlayer`)**, **Crystalline Shards (`SupportCrystallineShardsPlayer`)**, **Uruk's Smelting (`SupportUruksSmeltingPlayer`)**, **Mark for Death II (`SupportMarkForDeathPlayerTwo`)** — all 100% unmapped!

---

### 1.5 Spot-Check of All 16 `preDamageFunc` Hooks (`hooks.rs` + `infernal_legion.rs`) vs. `0.5.5` Skill Descriptions

Every single hook in `crates/pob2-calc/src/hooks.rs` and `crates/pob2-calc/src/infernal_legion.rs` is a faithful 1:1 Rust port of the PoB2 Lua `preDamageFunc`. However, checking them against the **actual PoE2 `0.5.5` gem descriptions and `statSets`** reveals **3 high/critical discrepancies** and **7 partial/edge-case gaps**:

| # | Hook / Skill | Ported Logic (`hooks.rs` / `infernal_legion.rs`) | Verdict vs. `0.5.5` Description & Stats | Discrepancy / Risk Detail |
|---|---|---|---|---|
| 1 | **`IncineratePlayer`** (`act_int.lua:13631`) | `channelTimeMultiplier = Σ BASE Multiplier:IncinerateStage` | **CRITICAL STALE HOOK** | **Reworked in `0.5.5`!** Gem now uses Mana-spent **Fuel** (`min 1000 / max 5000`), **Compounding Ignites**, and **Fire Infusion → Ignited Ground**. In `0.5.5` `constantStats`, `incinerate_maximum_stages = 1` and `incinerate_damage_+%_final_per_stage = 0`! The ported stage hook is obsolete while `active_skill_compounding_ignites`, `active_skill_consumes_a_fire_infusion`, and all 4 fuel stats are unmapped. |
| 2 | **`DetonatingArrowPlayer`** (`act_dex.lua:1186`) | `hitTimeMultiplier = channelTimeMultiplier = stage` | **HIGH DATA BUG** | Hook itself matches, **but StatSet[1] (`Explosion`) omits `detonating_arrow_all_damage_%_to_gain_as_fire_per_stage` from its local `statMap`** (and it is absent from global `SkillStatMap`). Only StatSet[0] (`Arrow`) gets the `+120%` Fire gain per stage (`+480%` at 4 stages); Explosion silently loses it! |
| 3 | **`ShieldChargePlayer`** (`act_str.lua:17069`) | `hitTimeMultiplier = channelTimeMultiplier = 1` | **HIGH MISSING MATH** | `constantStats` includes **`base_additional_damage_from_distance_+%_final = 100`** (up to +100% MORE damage from charge distance) — **UNMAPPED**! Also `display_charge_speed_is_move_speed` / `shield_charge_base_movement_speed` are unmodeled, and StatSet[0] lacks StatSet[1]'s `minChannelTime = 1.3` `baseMods` (though `base_minimum_channel_time_ms` maps globally on StatSet[0]). |
| 4 | **`BonestormPlayer`** (`act_int.lua:1863`) | `mult = ceil(stage / proj)`; `dpsMultiplier = stage` | **PARTIAL** | Hook matches channeled bone-spike math, **but** `constantStats` has **`active_skill_impale_magnitude_+%_final = 200`** (UNMAPPED — misses 200% MORE impale magnitude!). Also `stage == 0` (when config unset) sets `dpsMultiplier = 0` and `hitTimeMultiplier = 0` unless config defaults `BonestormStage`. |
| 5 | **`SuperchargedSlamPlayer`** (`act_str.lua:18887`) | `hitTimeMultiplier = channelTimeMultiplier = stage` | **PARTIAL** | Description states: *"This Skill has its own Attack time, which is not affected by your weapon's attack speed and cannot be modified."* Verify `offence.rs` locks attack time against all attack-speed modifiers! Also `baseMods` applies `MORE DPS 100 × stage` to **both** StatSet[0] (Impact) and StatSet[1] (Aftershock), which double-counts if both statSets are summed in Full DPS. |
| 6 | **`FlickerStrikePlayer`** (`act_int.lua:8672`) | `averageBurstHits = 1 + AdditionalFlickersPerPowerCharge` | **PARTIAL** | Hook matches description (*"+2 additional strikes per Power Charge consumed"*), and `offence.rs:2315` consumes `averageBurstHits`. Caveat: relies on PoB2's hardcoded `baseMods` `MORE Speed 285` heuristic against `attackSpeedMultiplier = -50`. |
| 7 | **`PlasmaBlastPlayer`** (`act_str.lua:11638`) | `channelTimeMultiplier = 1` | **PARTIAL** | StatSet[0] (`Projectile`) has `total_attack_time_+_ms = 2000` (mapped to `TotalAttackTime = +2.0s` charge), **but StatSet[1] (`Explosion`) omits `total_attack_time_+_ms = 2000`**, skewing Explosion DPS/APS if evaluated standalone! |
| 8 | **`SnipePlayer`** (`act_dex.lua:7276`) | `hitTimeMultiplier = channelTimeMultiplier = channelPercentOfAttackTime` | **PARTIAL** | StatSet[0] (`Arrow`) has `channelRelease = true` + `channel_end_duration_as_%_of_attack_time = 133`, **but StatSet[1] (`Explosion`) and StatSet[2] (`Icy Blast`) omit `channelRelease = true`**, even though the hook writes `channelTimeMultiplier`. Freeze-consumption trigger condition is also config-only. |
| 9 | **`TemperWeaponPlayer`** (`other.lua:18241`) | `channelTimeMultiplier = Multiplier:TemperWeaponStage` | **PARTIAL** | `imbue_weapon_max_exerts = 12` divides by 3 to `MaxStages = 4` (matches `temper_weapon_empowers_per_strike = 3`, which itself is unmapped). Temper Weapon deals no direct damage (`base_deal_no_damage`); actual damage comes from separate `TemperWeaponCombustionPlayer` (`Combust`), which has `statMap = []` (`imbue_weapon_combust_trigger_chance_%` unmapped). |
| 10 | **`InfernalLegion`** (`minion.lua:1149`) | `FireBonusMin/Max = Life × mult`; halves `INC CritChance` & `INC CritMultiplier` | **PARTIAL** | Faithful to `minion.lua` & `SupportInfernalLegionPlayer` (*"Ignite based on 10% of Minion Max Life"*). Caveat: `SupportInfernalLegionPlayerTwo/Three` add `infernal_legion_minion_burning_effect_radius = 20` (unmapped) and the 50% crit-inc penalty should be re-verified against `0.5.5` in-game patch notes (as PoE2 `0.5.5` Infernal Legion is a pseudo-hit ignite with 0% base crit unless enemy has Critical Weakness). |
| 11 | **`FlameblastPlayer`** (`act_int.lua:8517`) | `channelTimeMultiplier = Multiplier:FlameblastStage` | **PASS** | Matches `0.5.5`: 10 max stages, `+75% MORE` spell damage per stage, `+6` radius per stage (`radiusExtra` itself is unconsumed at Layer C, though damage/channel math is exact). |
| 12 | **`GatheringStormPlayer`** (`act_int.lua:10504`) | `hitTimeMultiplier = channelTimeMultiplier = channelPercentOfAttackTime` | **PASS** | Matches `channel_end_duration_as_%_of_attack_time = 85` + `total_attack_time_+_ms = 800` across all 4 statSets (Normal Dash, Perfect Dash, Shockwave, Tempest Shockwave). |
| 13 | **`PerfectStrikePlayer`** (`act_str.lua:15069`) | `hitTimeMultiplier = channelTimeMultiplier = channelPercentOfAttackTime` | **PASS** | Matches `channel_end_duration_as_%_of_attack_time = 35` and `perfectly_timed` → `Condition:PerfectTiming`. |
| 14 | **`ChaosFrogExplosionPlayer`** (`sup_int.lua:3184`) | `hitTimeMultiplier = ToadSpawnInterval / 1000` (or `∞` + `DealNoDamage`) | **PASS** | Matches `Doedre's Undoing` (`250ms` spawn interval, 4 max toads). Note: `curse_apply_as_curse_zone` and `maximum_curse_zones_allowed` are unmapped metadata. |
| 15 | **`MinionInstability`** (`minion.lua:1108`) | `FireBonusMin/Max = Life × selfFireExplosionLifeMultiplier` | **PASS** | Exact match to PoE2 Minion Instability explosion scaling off minion maximum Life. |
| 16 | **`EnemyExplode`** (`other.lua:21155`) | Populates `<Type>EffectiveExplodePercentage` & `output.ExplodeChance` | **PASS** | Faithful 1:1 port of single-source, ignore-chance, and combined-all-sources modes (incl. `RandomElement` 1/3 split and `CalcArmourAsThoughDealing`). |

---

## Part 2: Parsed-but-Unconsumed Stat Audit (`poe2_ext*.rs` vs. `pob2-calc`)

### 2.1 Exact Counts Across `poe2_ext.rs`, `poe2_ext_tree.rs`, and `poe2_ext_items.rs`

Extracting every emitted `Mod` stat name (literal, table-driven, and bounded `format!` expansions) from all three PoE2 parser extension modules and cross-checking against production code in `crates/pob2-calc/src/*.rs` (with `#[cfg(test)]` and comments excluded, and dynamic `format!` queries constrained strictly to their exact Rust value sets):

| Source File | Total Distinct Emitted Stats / Families | **Actively Calculated in `pob2-calc` (Layer C)** | **Parsed ONLY / Unconsumed (Layer A Only)** | Layer C Consumption Rate |
|---|---:|---:|---:|---:|
| `crates/pob2-mods/src/poe2_ext.rs` | 114 | 19 | **95** | **16.7%** |
| `crates/pob2-mods/src/poe2_ext_tree.rs` | 316 | 60 | **256** | **19.0%** |
| `crates/pob2-mods/src/poe2_ext_items.rs` | 740 | 114 | **626** | **15.4%** |
| **Combined Deduplicated Total** | **1,114** | **163** *(99 exact + 64 verified dynamic)* | **951** *(950 absent + 1 write-only `EnemyKnockbackChance`)* | **14.6%** |

> **Critical Precision Note:** A naive regex check of `format!` strings in `pob2-calc` (like `{}Effect` or `{from_dt}Damage`) would falsely inflate consumption to ~28.6%. Restricting every dynamic template to its true Rust iteration domain (`Physical|Lightning|Cold|Fire|Chaos`, `Life|Mana|EnergyShield|Ward`, finite ailment/buff lists) proves that **85.4% (951 / 1,114)** of the stats emitted by `poe2_ext*.rs` are **never read by any formula in `pob2-calc`**.

### 2.2 Secondary Layer C Trap: Unwired `Condition:` & `Multiplier:` Tags

Even when a `poe2_ext*.rs` rule emits a **consumed** stat like `"Damage"`, `"Speed"`, or `"CritChance"`, it frequently attaches a `Tag::condition(...)` or `TagKind::Multiplier` that is **never set** in `pob2-calc` or `packs/ir/config.json`, causing the mod to silently evaluate to **0**:

- **`Condition:` tags emitted by `poe2_ext*.rs`:** **36 distinct** → `10` wired, **`26` (72.2%) UNWIRED!**  
  *High-impact unwired conditions:* `ArchonBuff`, `BannerActive`, `EnemyArmourFullyBroken`, `EnemyParried`, `Parrying`, `InvocationSpell`, `ShieldRaised`, `LowWard`, `WardDamagedRecently`, `MinionDiedRecently`, `MinionRevivedRecently`, `NotLowLife`, `EnemyFullLife`, `EnemyBleeding`, `EnemyIgnited`, `EnemyShocked`, `EnemyNotShocked`, `MovementSkill`, `SocketedGem`, `RadiusAttributeThreshold`, `RadiusStrThreshold`.
- **`Multiplier:` tags emitted by `poe2_ext*.rs`:** **7 distinct** → `1` wired, **`6` (85.7%) UNWIRED (always 0)!**  
  *Unwired multipliers:* `Volatility`, `MissingManaPercent`, `MissingUnreservedLifePercent`, `RageSpentRecently`, `SecondsEnemyIgnited`, `UndeadMinion`.

*(Note: Several enemy-ailment conditions like `EnemyBleeding`/`EnemyIgnited`/`EnemyShocked` in `poe2_ext_items.rs` likely have a naming mismatch with PoB2's existing `ActorCondition { actor: enemy, var: Bleeding/Ignited/Shocked }` — fixing that tag encoding immediately unlocks those mods!)*

### 2.3 Top 35 Unconsumed Stat Families Ranked by PoE2 `0.5.5` Pack Dependency

Each row counts verified distinct references across all 5 PoE2 `0.5.5` data packs: **T** = Tree `0_5` passive nodes (`2,626` distinct lines), **U** = Uniques (`443` items), **R** = Runes/Soul Cores (`305` runes), **B** = Base implicits, **M** = Item mod-pool tiers (`7,573` distinct lines).

| Rank | Unconsumed Stat Family (`poe2_ext*.rs`) | Tree `0_5` | Uniques | Runes | Bases | Item Mods | Gameplay / DPS / EHP Impact |
|---:|---|---:|---:|---:|---:|---:|---|
| 1 | **`ParryDamage` / `ParriedDebuffMagnitude` / `ParriedDebuffDuration`** (+ `Condition:EnemyParried`, `Parrying`) | 33 | 9 | 5 | 49 | 17 | Entire Buckler/Huntress Parry loop (49 buckler bases + 33 passives + 9 uniques!). |
| 2 | **`CompanionDamage` / `Companion*Resist` / Companion stats** | 59 | 4 | 21 | 0 | 13 | Tamed Beast / Companion archetype (59 passives + 21 runes!). |
| 3 | **`MetaEnergyGain` / `InvokedSpellEnergyCost` / `TriggerEnergyHalfRefundChance`** | 45 | 7 | 12 | 0 | 27 | Cast on Crit / Cast on Elemental Ailment / Invocations trigger rate (45 passives + 12 runes). |
| 4 | **`ThornsOnMeleeHitChance` / `{ty}ReflectMin/Max{when}`** | 22 | 17 | 11 | 0 | 46 | Entire PoE2 Thorns build archetype (22 passives + 17 uniques + 11 runes + 46 affixes). |
| 5 | **`CrossbowReloadSpeed` / `BoltConsumeChance` / `GrenadeCooldownRecovery` / `GrenadeFuseDuration`** | 12 | 10 | 1 | 15 | 24 | Crossbow sustained DPS (reload time!) and Grenade builds. |
| 6 | **`SlowPotencyOnSelf` / `DebuffExpireRate`** | 41 | 4 | 5 | 4 | 24 | Defensive action-speed & debuff recovery scaling across 41 passives. |
| 7 | **`RemnantPickupRange` / `RemnantEffect` / `RemnantDoublePickupChance`** | 23 | 4 | 7 | 1 | 16 | Life/Mana/Soul/Infusion Remnant recovery & buff scaling. |
| 8 | **`ArchonBuffDuration` / `ArchonBuffEffect` / `ArchonRecoveryExpiryRate`** (+ `Condition:ArchonBuff`) | 32 | 1 | 5 | 0 | 12 | Entire PoE2 `0.4`/`0.5` Archon buff mechanic (32 passives + 5 runes!). |
| 9 | **`GloryGeneration` / `BannerGloryGeneration` / `BannerEffect` / `BannerArea`** (+ `Condition:BannerActive`) | 29 | 2 | 3 | 0 | 9 | Banners, Hammer of the Gods, Ancestral Cry, Apocalypse uptime & buff scaling. |
| 10 | **`LuckySpellCritDamageChance` / `EnemyHitDamageUnlucky` / `{ty}DamageTakenUnlucky`** | 9 | 15 | 9 | 0 | 24 | Direct hit DPS & EHP variance multipliers (15 uniques + 9 runes!). |
| 11 | **`MaxFire/Cold/Lightning/ElementalInfusions` / `ElementalInfusionDuration` / `*InfusionRemnantsBecome*`** | 27 | 1 | 3 | 1 | 15 | Core Elemental Spell Infusion economy (27 passives + 15 affixes). |
| 12 | **`VolatilityOnKillChance` / `VolatilityMaximum`** (+ `Multiplier:Volatility`) | 19 | 2 | 1 | 0 | 6 | Volatility chaos/self-damage scaling (19 passives). |
| 13 | **`ChainCountMax`** (and `ChainRemaining` in `offence.rs`) | 9 | 5 | 1 | 4 | 23 | Direct DPS bug for **Arc** (`PerStat:ChainRemaining`) and all chaining skills! |
| 14 | **`OfferingLife` / `OfferingDuration` / `OfferingEffect`** | 15 | 2 | 2 | 0 | 15 | Bone / Pain / Soul Offering minion & spell buff scaling. |
| 15 | **`WitheredEnemyReducedDamagePerStack` / `WitherNoExpireOnIgnited`** | 6 | 5 | 3 | 0 | 14 | Chaos/Wither defensive & DoT uptime modifiers. |
| 16 | **`EnemySlowMagnitude`** | 14 | 2 | 0 | 0 | 4 | Chill/Hinder/Temporal Chains/Wind slow magnitude. |
| 17 | **`AdditionalComboOnHitChance` / `ComboLossRate`** | 11 | 1 | 3 | 0 | 7 | Quarterstaff/Monk Combo generation (Tempest Bell, Combo Finisher). |
| 18 | **`SlamAdditionalAftershockChance` / `AftershockAreaOfEffect` / `AdditionalFissureChance`** | 12 | 3 | 4 | 0 | 8 | Slam/Mace/Bear Aftershock effective hit multiplier (+20–100% effective DPS!). |
| 19 | **`MinionReviveSpeed`** | 6 | 4 | 1 | 0 | 10 | Persistent minion uptime & sacrifice loops. |
| 20 | **`ForkChance` / `AdditionalForkProjectileChance`** | 3 | 4 | 2 | 1 | 21 | Projectile clear/overlap behavior. |
| 21 | **`RecoupSpeed`** | 10 | 1 | 1 | 0 | 1 | PoE2 Recoup-per-second recovery rate (default 8s → faster recoup = higher sustain!). |
| 22 | **`AggravateBleedChance` / `AggravateBleedOnHitChance`** | 4 | 4 | 1 | 0 | 6 | **2× Bleed DPS** when aggravated (treats target as moving)! Huge DPS gap for Bleed builds. |
| 23 | **`IntimidateOnHitChance` / `Condition:CanIntimidate` / `MaimOnHitChance`** | 4 | 5 | 1 | 4 | 17 | Intimidate (+10% damage taken / -10% dealt) & Maim debuffs. |
| 24 | **`PhysicalDamagePreventedRecoupedAsLife` / `BlockedDamageRecoupedAsMana`** | 2 | 3 | 3 | 0 | 3 | Armour/Block recoup sustain loops. |
| 25 | **`CharmGuard` / `CharmChainUseChance` / `AdditionalFreeCharmUseChance`** | 3 | 2 | 3 | 0 | 7 | PoE2 Charm Guard EHP & multi-charm procs. |
| 26 | **`CanOverflowLife/Mana/EnergyShield/Ward` & `{pool}OverflowCap`** | 0 | 4 | 0 | 0 | 6 | Effective max hit pool (+50% to +100% EHP for Grim Feast / Blood Mage / Overflow flasks!). |
| 27 | **`ArmourBreakDuration` / `ArmourBreakPercentOf*Damage`** | 6 | 0 | 1 | 0 | 10 | Armour Break uptime & elemental-to-armour-break conversion. |
| 28 | **`WindSkillsCountAsGroundBoosted` / `WindSkillsMultipleGroundBoosts`** | 0 | 5 | 0 | 0 | 8 | Wind/Tornado/Twister unique interactions. |
| 29 | **`DarknessReservation` / Embrace the Darkness** | 4 | 1 | 0 | 0 | 0 | Acolyte of Chayula's core defensive/offensive resource pool! |
| 30 | **`DodgeRollDistance`** / **`PuppetMasterStackOnCommandChance`** / **`StrikeSplash`** / **`TotemLifeRegenPercent`** / **`FlaskInstantLife/ManaOnUse`** | 23 | 9 | 5 | 5 | 51 | Mobility, minion command stacks, strike clear, totem sustain, instant flask recovery. |

*(Full machine-readable audit dumps are saved at `/home/mike/.gemini/antigravity-cli/brain/7d2ed6d5-1ca1-4711-8334-d9c2025c031d/scratch/exact_audit.json` and `ranked_unconsumed_exact.json`.)*

---

## Part 3: Concrete Prioritized Engineering Action Plan

To move `pob2-core` from **"100% parsed (Layer A)"** to **"true mechanical simulation (Layer C)"**, execute these **6 prioritized batches** in order of DPS/EHP accuracy gained per engineering effort:

### Batch 1 — Immediate Bugfixes & High-ROI Wiring (~1–2 days, HUGE instant accuracy gain)
1. **Promote all 10 partially-mapped sibling stats to global `SkillStatMap`** (`Mark for Death II`, `Uruk's Smelting`, `Ratha's Assault`, `Hailstorm Rounds`, `Chaos Bolt`/`Wither`, `Whirling Slash`/`Whirlwind Lance`, `Stampede`, `Rite of Restoration`).
2. **Fix the 3 confirmed `preDamageFunc` / StatSet bugs:**
   - Add `detonating_arrow_all_damage_%_to_gain_as_fire_per_stage` to `DetonatingArrowPlayer` StatSet[1] (`Explosion`) or global `SkillStatMap`.
   - Map `base_additional_damage_from_distance_+%_final` on `ShieldChargePlayer` (gated by distance config) and `active_skill_impale_magnitude_+%_final` on `BonestormPlayer`.
   - Fix `PlasmaBlastPlayer` StatSet[1] (`total_attack_time_+_ms`), `SuperchargedSlamPlayer` unscalable attack time + Full-DPS double-count check, and `IncineratePlayer` `0.5.5` rework (fuel + compounding ignites + fire infusion Ignited Ground).
3. **Wire `ChainCountMax` → `output.Chain` / `ChainRemaining` and `radius`/`radiusExtra` → `output.AreaOfEffectRadius`** in `offence.rs` (immediately fixes **Arc**, **Rolling Magma**, `geometry.rs`, and all AoE/Chain calculations).
4. **Fix `Condition:` tag naming mismatches in `poe2_ext_items.rs` & wire top combat multipliers:**
   - Map `EnemyBleeding`/`EnemyIgnited`/`EnemyShocked`/`EnemyArmourFullyBroken`/`EnemyFullLife`/`NotLowLife` to PoB2's existing `ActorCondition` / `Condition` names.
   - Wire **`AggravateBleedChance`** (2× bleed DPS!), **`RecoupSpeed`** (scale 8s recoup duration), **`CanOverflow*` / `*OverflowCap`** (EHP max-pool scaling), **`LuckySpellCritDamageChance`** / **`EnemyHitDamageUnlucky`**, **`IntimidateOnHitChance`**, and **`SlamAdditionalAftershockChance` / `AftershockChance`** (effective hit multiplier for Slams!).

### Batch 2 — Top 40 High-Impact 100%-Unmapped Support Gems (~2–3 days)
Eliminate the worst "silent no-op" support gems (currently **189/617 = 30.6%** of supports do nothing!):
- **Tier 1 DPS Supports (straightforward `SkillStatMap` + config entries):** `Combo Finisher I/II`, `Profanity I/II`, `Cadence`, `Volt`, `Alignment I/II/III`, `Tectonic Slams`, `Spectral Volley`, `Fist of Kalguur`, `Branching Fissures I/II`, `Echoing Cry`, `Cirel's Cultivation`, `Splinter Totem I/II`, `Fluke` / `Ixchel's Torment` (expected-value mean multiplier!), `Malady`, `Thrill of the Kill II`, `Uruk's Smelting`, `Mark for Death II`, `Tecrod's Revenge`, `Crystalline Shards`, `Reverberate`, `Punch Through`.
- Add a CI invariant test: **every Support Gem in `gems.json` must emit ≥1 non-empty mod or be explicitly allowlisted as purely mechanical/utility** (e.g., visual/targeting).

### Batch 3 — PoE2 Core Combat Subsystems in `pob2-calc` (~4–5 days)
Wire the 5 highest-footprint PoE2-native systems (together covering **200+ passives, 35+ uniques, 60+ runes, and 60+ gems**):
1. **Elemental Infusions:** Standardize `Condition:Consumed{Fire|Cold|Lightning}Infusion` + `Max*Infusions` + map infusion stats on `Firestorm`, `Comet`, `Ice Nova`, `Spark`, `Incinerate`, `Frost Bomb`.
2. **Meta / Trigger / Invocation Energy:** Model `EnergyMax = cast_time_ms / X`, `EnergyGainRate × (1 + MetaEnergyGain)`, and `TriggerRate` for `Cast on Crit`, `Cast on Elemental Ailment`, `Cast on Block`, `Elemental/Barrier/Feral Invocation`, and `Spell Totem` (charge-consumed MORE damage/life).
3. **Banners & Glory:** Map `WarBanner` (`attack_speed`), `DreadBanner` (`max_ele_res`, `ailment_threshold`), `AncestralCry`, `HammerOfTheGods`, `Apocalypse`, plus `GloryGeneration` & `Condition:BannerActive`.
4. **Archon & Volatility & Darkness:** Wire `Condition:ArchonBuff` + `ArchonBuffEffect`/`Duration`/`Recovery`, `Multiplier:Volatility` + `VolatilityMaximum`, and `Darkness` (Acolyte of Chayula defensive/offensive pool).
5. **Parry & Buckler:** Consume `CanParry`, `parryDebuffBaseMagnitude` (attack damage taken multiplier on `Condition:EnemyParried`), `ParryDamage`, and `Disengage`/`FangsOfFrost` parry-consume payoffs.

### Batch 4 — Flagship PoE2 Active Skill Mechanics (~3–4 days)
Audit & wire the high-profile active skills whose headline description mechanics are currently unmapped:
- **Druid / Shapeshift (`0.4`/`0.5`):** `Arctic Howl` (Cold warcry buff!), `Wyvern Flame Breath` (Power-Charge Lightning gain + compounding ignites), `Wyvern Devour`, `Bear Rampage`, `Tornado` (elemental-absorbed DoT!), `Volcano` (stage explosion scaling), `Rolling Magma` (damage per chain).
- **Crossbow:** Reload-time effective DPS (`CrossbowReloadSpeed` + magazine size + `Double Barrel`/`Ratha's Assault`), `Rapid Shot` Heat stacks & `Cluster Grenade` Heat-consumed Fire gain, `High Velocity Rounds` (`vs_unique`, `if_pierced`, Riven Armour), `projectiles_can_shotgun` merge multiplier for `Fragmentation Rounds`/`Galvanic Shards`.
- **Quarterstaff / Spear / Bow:** `Tempest Bell` (hit-rate & elemental-ailment shockwave scaling), `Toxic Growth` (stored-poison burst MORE damage), `Vine Arrow` (stored-poison & wet bonuses), `Blood Hunt` (25% blood-loss explosion), `Twister` (whirlwind consume & elemental ground gain), `Bone Offering` (minion hit damage reduction).

### Batch 5 — Companion, Thorns, Minion Cap & Remaining Passive/Unique Mechanics (~3–4 days)
- Wire **`Companion`** stat routing (59 passives + 21 runes) into `minions.rs` (including companion damage/resist/presence bonuses).
- Wire **Thorns** calculation (`{ty}ReflectMin/Max`, `ThornsOnMeleeHitChance`, 22 passives + 17 uniques + 11 runes).
- Consume all 13 `Active*Limit` minion cap mods from `SkillStatMap` in `minions.rs` / `fulldps.rs`.
- Wire `RemnantEffect`, `OfferingEffect`/`Duration`, `SlowPotencyOnSelf`, `DebuffExpireRate`, `CharmGuard`, and `ArmourBreakEffect`/`ArmourBreakDuration`.

### Batch 6 — Automated Layer C Coverage Gate (Permanent Regression Prevention)
Add a fast `pob2-parity` / CI audit check (modeling the exact script used for this report) that tracks and enforces:
1. **SkillStatMap Mechanical Coverage %** (target: >95% of mechanical stats on all 399 active + 567 support gems).
2. **`poe2_ext*.rs` Layer C Consumption %** (currently **14.6%** → drive systematically toward >85% of combat-relevant stats, explicitly tagging non-combat/QoL stats like `DodgeRollDistance` or `RemnantPickupRange` as `#[non_combat]` so true combat gaps are never hidden).
3. **Zero Unwired `Condition:` / `Multiplier:` Tags** (every tag emitted by `pob2-mods` must resolve in `pob2-calc` or `config-rules.json`).
