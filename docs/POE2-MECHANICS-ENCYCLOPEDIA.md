# Path of Exile 2 Mechanics & PoE1-vs-PoE2 Encyclopedia (`pob2-core-rust` Reference)

- **Last Verified:** `2026-11-28`
- **Patch Anchor:** PoE2 **0.5.5** (*Return of the Ancients* / **Runes of Aldur** league) → **PoE2 1.0** (*Conquerors of Wraeclast*, launching **2026-12-11**; 1.0 patch notes drop ~1 week prior)
- **Authoritative KB Copy:** `/home/mike/knowledge/topics/poe2/encyclopedia-poe2-mechanics.md`
- **Primary Ground Truth:** Vendored PoB2 0.5 client-extracted data (`vendor/PathOfBuilding-PoE2/src/Data/`, `TreeData/0_5/tree.lua`, `Modules/Calc*.lua`) cross-verified against official GGG patch notes (0.3–0.5.5 & 1.0 reveal), `poe2wiki.net`, and `poe2db.tw`.

> [!IMPORTANT]
> **PHASE 7 & PHASE 8 GUARDRAILS (`docs/specs/README.md` §3 Line 82 — UPDATED 2026-11-28):**
> `docs/specs/README.md` line 82, `docs/DESIGN.md`, and `docs/specs/CAP-01..13` have been audited and aligned to explicitly preserve these three live/1.0 PoE2 systems during the Phase 8 PoE1 baggage purge:
> 1. **`Ward` (`Runic Ward`) IS LIVE in PoE2 0.5.5** (*Runes of Aldur* — `Runeforged`/`Runemastered` armours & shields, below-1-Life hit pool, 5%/sec regen; already wired into `pob2-calc/src/defence.rs` and `recovery.rs`!).
> 2. **`Mageblood` IS LIVE in PoE2 0.5.5** (*Runes of Aldur* — completely redesigned around 4 `Legacy of <Flask>` variants + duplicate scaling, NO Utility Flasks!).
> 3. **`Trap` (`TrapTool`) IS COMING in PoE2 1.0 (Dec 11, 2026)** with **The Shadow** (*Assassin* / *Infiltrator*) as a brand-new 2H weapon class ALREADY present in `Data/Bases/traptool.lua`!
>
> Only **`Mastery`** (0 passive mastery nodes in `tree.lua`), **`Mine`** / **`Brand`** (PoE1 proxy calc branches — unconfirmed/merged), **PoE1 Utility-Flask Mageblood**, **PoE1 Spell Suppression / `Acrobatics`**, **Cluster Jewels**, **Bandits**, **Pantheon**, **Utility Flasks / Enkindling / Instilling / Tinctures**, **PoE1 Gear 6-Link Sockets**, **PoE1 Separate Spell Block**, and **PoE1 Alt-Quality / Awakened / Transfigured / Vaal-dual-gem calc branches** are genuine Phase 8 purge targets!

---

## 1. High-Impact PoE2 0.3–0.5 Mechanical Shifts (Common Pitfalls)

Before implementing Phase 7 archetype parity or Phase 8 standalone `.datc64` ingestion, note these major PoE2 changes that invalidate 0.1/0.2 era assumptions and generic SEO guides:

1. **Support-Once Rule Lifted (Patch 0.3.0):** Standard Support Gems can be used in **multiple copies across different active skills** (still limited to 1 per active skill + `gemFamily` exclusion + Tier I/II/III scaling). Only **Lineage Support Gems** (unique endgame supports) keep a **1-copy-per-character** cap (bypassable via uniques like *Solus Ipse*).
2. **Evasion Evades ALL Hits & `Acrobatics` Removed (Patch 0.3.0):** `Character.ot` sets `can_evade_spells = 1`. Evasion natively evades attacks, spells, and AoE hits except red-flash telegraphed boss skills. The `Acrobatics` keystone was completely removed (`0` nodes in `TreeData/0_5/tree.lua`).
3. **Flammability Fire Rework (Patch 0.3.0):** Fire hits inflict cumulative **Flammability** (`BaseFlammabilityDuration = 8s` on monsters, `4s` on players) rather than a raw flat Ignite chance; reaching 100% guarantees Ignite.
4. **Block Capped at 50% & Unified (Patch 0.3.0+):** `object_inherent_base_maximum_block_%_from_ot = 50` (raisable e.g. to 75% via Warbringer's *Turtle Charm* with 20% damage taken on blocked hits). Blocks all non-red-flash hits within a 210° frontal arc; **no separate Spell Block stat**.
5. **Runic Ward & Verisium Runeforging (Patch 0.5.0 *Runes of Aldur*):** Sits **below Life at 1 Life** (`CalcDefence.lua:660-677`), never breaks on hit, regenerates at **5%/sec** (`BaseWardRegenerationPercentPerMinute = 300`), trades base Armour/Evasion/ES above ilvl 55, adds to starting Honour in Trial of the Sekhemas, and acts as a spendable resource for Kalguuran skills.
6. **Redesigned Chase Uniques in 0.5 (*Runes of Aldur*):**
   - **Mageblood:** Utility Belt with 1–3 Charm Slots, 4 `Legacy of <Flask>` mods (14 variants, duplicates allowed), and `(25–50)% increased effect per duplicate`.
   - **Voices:** Sapphire Jewel that `Allocates (2/3/4) Sinister Jewel sockets` (accepts non-unique jewels only; replaces PoE1 Cluster Jewel synergy).
   - **Split Personality:** Ruby Jewel granting `Can Allocate Passive Skills from the <Class>'s starting point` (Mercenary, Ranger, Shadow, Sorceress, Templar, Warrior).
   - **Aldur's Legacy Runes:** 63 socketable Legacy Runes (`Data/ModRunes.lua`) created by sacrificing uniques.
7. **Transcendent Limbs (Patch 0.4.0 *Fate of the Vaal*):** Temporary arm/leg prosthetics from Atziri's Vaal Temple Flesh Surgeon (`Bases/incursionlimb.lua`, `ModIncursionLimb.lua`), stripped on death.
8. **Liquid Emotions (Renamed from Distilled Emotions):** Used for Amulet Instilled Anoints AND 0.5 deterministic Jewel / Time-Lost Jewel crafting (`Data/LiquidEmotions.lua`).

---

## 2. Core Systems

### 2.1 Spirit & Persistent Skill Reservation
- Flat resource (`Data/QuestRewards.lua`, Sceptre base Spirit, armour/amulet affixes, Soul Cores, *Grand Spectrum (Emerald)*) reserved by auras, heralds, meta triggers, persistent minions, companions, and *Ancestral Bond* totems (`75 Spirit` each).
- Reservation efficiency scales Spirit cost; Mana is primarily reserved for active skill costs.

### 2.2 Weapon Set I / II Splits
- `enable_weapon_sets = true`, `base_number_of_weapon_sets = 2`, `base_weapon_swap_duration_ms = 0` (`Character.ot`).
- Passive nodes support `allocMode = 0` (both), `1` (Set I), `2` (Set II) via campaign **Weapon Set Passive Skill Points**.
- Skills bind to Set I, Set II, or Both. `Weapon3`/`Offhand3` exist in `InventorySlots.lua` for Druid/Talisman shapeshift forms (`ignore_talisman_inherent_form_restriction = 1`).

### 2.3 Flasks & Charms
- **Only 2 Flask slots** (`Flask 1` Life, `Flask 2` Mana — `Data/Bases/flask.lua` has zero Utility Flasks).
- **1–3 Charm slots** (`Charm 1..3`) granted by Belt implicit + Act 2 *Valley of the Titans* quest reward. Auto-trigger on condition (Freeze, Bleed, Poison, Ignite, Shock, Stun, Slow, Elemental/Chaos hit, Curse, Rare/Unique kill).
- No PoE1 Enkindling or Instilling Orbs.

### 2.4 Augments (Runes, Soul Cores, Idols, Legacy Runes)
- Gear sockets (Artificer's Orb / Vaal corruption) accept **305** PoE2 augments (`Data/ModRunes.lua`): **132** Runes (incl. 0.5 influence runes), **48** Soul Cores (Trial of Chaos), **31** Idols, **63** Aldur's Legacy Runes, and **31** named faction/boss augments.
- Monk *Martial Artist* (0.5) adds *Runic Meridians* (socketing runes directly into the body).

### 2.5 Uncut Skill Gems, Supports & Weapon Innate Skills
- Active skills are cut from Uncut Skill/Spirit Gems and carry **2–5 support sockets** directly on the gem (Jeweller's Orbs + Vaal corruption).
- **Weapon/Item Innate Skills** (Staves, Wands, Sceptres, Talismans, Crossbows, Uniques) carry their own support sockets scaled by item level & *Arcanist's Etchers* quality. **Phase 8 goal:** Promote innate skills to first-class `BuildDoc` slots so swapping weapons preserves socketed supports cleanly while keeping PoB2 XML translation quarantined inside `pob2-model`.

### 2.6 Presence, Quest Rewards & Keystones
- **Presence:** `base_presence_radius = 40` units (4m), scalable via Presence AoE.
- **Quest Rewards (`Data/QuestRewards.lua`):** Replaces PoE1 Bandits with permanent Act 1–6 stat/Spirit/Charm/Weapon-Set-Point rewards.
- **Keystone Divergences from PoE1 (`TreeData/0_5/tree.lua`):**
  - *Chaos Inoculation:* Max Life = 1, Immune to Chaos **and Bleeding**.
  - *Mind Over Matter:* **100%** of damage taken from Mana before Life, `50% less Mana Recovery Rate`.
  - *Eldritch Battery:* **Converts 100% of max ES to max Mana**, Mana Costs Doubled.
  - *Vaal Pact:* `50% more Life Leeched`, `67% less quick`, Leech-only recovery, **Overleech**.
  - *Avatar of Fire:* **75%** Damage Converted to Fire, no Non-Fire Damage.
  - *Resolute Technique:* **Doubles Accuracy Rating** (does NOT bypass Evasion!), never Crit.
  - *Elemental Equilibrium:* Rotates **Infusion Remnants** (Fire→Lightning→Cold→Fire).
  - *Glancing Blows:* **Unlucky Evasion + Lucky Deflect**.
  - *Giant's Blood:* 1-hand 2H Axes/Maces/Swords, triple Martial Weapon attribute reqs, half Life from Strength.
  - *Hollow Palm Technique:* Unarmed attacks as Quarterstaff; Attack Speed from Item Evasion, Crit Chance from Item ES.
  - *Ancestral Bond:* 2× Totem Limit, no Charge cost, `75 Spirit` reserved per Totem.

---

## 3. Offence & Ailments

### 3.1 Two-Step Conversion (Final-Type Scaling Only)
- Implemented in `CalcOffence.lua:2432-2510`:
  1. **Step 1 (Skill Conversion):** Gem-native conversion runs first (capped at 100%).
  2. **Step 2 (Global Conversion & Gain-as-Extra):** Global conversions apply simultaneously to unconverted and skill-converted pools, rounded to whole percents.
- **No Double-Dipping:** Converted damage is scaled **ONLY** by modifiers to its **final** damage type (plus generic/attack/spell/weapon/skill modifiers). Original-type `% increased`/`% more` modifiers do NOT apply to converted damage.

### 3.2 Critical Hits, Accuracy & Stun
- **Base Crit Damage Bonus:** `+100%` (**200%** total crit hit damage vs PoE1's 150%; `Character.ot:160`).
- **Accuracy Range Falloff:** Up to `-90% less` between 20 and 90 units (`Data.lua:258-260`). `6` Accuracy per Dexterity.
- **Light & Heavy Stun:** Light Stun interrupts probabilistically (`min 15%`, `ratioScale 58`, `+50% more` melee/physical); Heavy Stun fills a buildup bar (`0.58` scale) for a **3.0s** stun (`base_heavy_stun_duration_ms = 3000`) with a `500%` threshold escalation for 16.5s.

### 3.3 Damaging & Non-Damaging Ailments (`Data/Misc.lua`)
Hit damage directly determines base ailment magnitude (no PoE1 separate ailment base-damage track); `AilmentMagnitude` multiplies the result.

| Ailment | Base Rate / Effect | Base Duration | PoE2 Rules (`Misc.lua`) |
|---|---|---|---|
| **Ignite / Flammability** | **20%/sec** of Fire hit (`1200%/min`) | **4s** | Fire hits build **Flammability** (`8s` monster / `4s` player; `IgniteChanceMultiplier = 20`); 100% triggers Ignite. Non-hit uses `0.8` mod (`50%` threshold). |
| **Bleeding / Aggravation** | **15%/sec** of Phys hit (`900%/min`) | **5s** | **Player vs Monster:** on players `no_extra_bleeding_damage_while_moving = 1` (`Character.ot:243`, requiring Aggravation for `2x`); on monsters `bleeding_moving_damage_%_of_base_override = 1` (`Monster.ot:280`, `CalcSetup.lua:1000`), so **`Moving OR BleedAggravated`** applies `+100% MORE` (`2x`). Blocked by ES (requires Life hit unless bypassed). |
| **Poison** | **20%/sec** of Phys+Chaos hit (`1200%/min`) | **2s** | **Max 1 stack baseline** (scaled via passives/Pathfinder/gear); bypasses ES to hit Life. |
| **Shock** | `+20%` Damage taken (`BaseShockMagnitude = 20`) | **8s** (4s player) | Chance vs Ailment Threshold (`ShockChanceMultiplier = 25`), scaled by Shock Magnitude. |
| **Chill** | Up to `50%` action-speed slow (`ChillMaxEffect = 50`) | **8s** (2s player) | Continuous scaling vs Ailment Threshold (`ChillEffectMultiplier = 100`). |
| **Freeze** | Incapacitate (buildup bar) | **4s** (2s player) | `FreezeDamageScale = 2.1`; `500%` threshold escalation for 14s. |
| **Electrocute** | Lightning incapacitate (buildup bar) | **5s** (2s player) | `ElectrocuteDamageScale = 1.7`; requires enabling tag (`LightningCanElectrocute`); `500%` escalation for 15s. |
| **Pin** | Physical immobilize (buildup bar) | **3s** (2s player) | `PinDamageScale = 4.2`; `500%` escalation for 13s. |

### 3.4 Impale (Extract Model)
- `ImpalePercentage = 0.3` (**30%** of pre-mitigation Phys hit stored), `ImpaleMaximumStacks = 60`, infinite duration on monsters (`Misc.lua:101-102`).
- Dormant until **Extracted** by a subsequent **Attack Hit**, adding the strongest stored stack to that hit's pre-mitigation Phys damage.
- *Oracle Caveat:* Legacy `Modules/Data.lua:276` still has a leftover `ImpaleStoredDamageBase = 0.1` constant — ensure `pob2-calc` follows PoE2's `0.3` / `60` Extract model.

### 3.5 Minions, Spectres, Companions, Totems & Banners
- Persistent minions reserve Spirit and auto-revive after **7.5s** (`global_resummon_time_ms = 7500`).
- **Spectres** (`Data/Spectres.lua`), **Companions** (*Tame Beast*, *Spirit Walker* Stag/Owl/Bear spirits, *Trusted Kinship* 2-companion keystone), **Totems** (*Ancestral Warrior*, *Shockwave*, *Spell Totem*), and **Banners** (*War*, *Dread*, *Defiance*, `1` baseline, Valour-charged).

---

## 4. Defence & Recovery

### 4.1 Armour
- **Formula:** $\text{DR} = \frac{\text{Armour}}{\text{Armour} + 10 \times \text{RawDamage}}$ (`ArmourRatio = 10`, cap **90%**).
- **Armour-to-Elemental:** `% of Armour also applies to Elemental Damage` (`CalcDefence.lua:395`).
- **Armour Break:** Strips Armour to 0 (or negative, bonus damage capped at `+100%`, `NegArmourDmgBonusCap = 100`).

### 4.2 Evasion & Deflect
- **Evasion:** Evades **all non-red-flash hits** (attacks, spells, AoE) since 0.3.0; 95% cap; entropy-based.
  - Monster vs Player: $\text{HitChance} = 1 - \frac{0.95 \cdot E}{E + 4 \cdot A}$
- **Deflect (`CalcDefence.lua:48-55, 1565`):** Replaces PoE1 Spell Suppression. Prevents **40%** of all hit + ailment damage (`BasePercentDamageDeflected = 40`), capped at **95%**:
  $$\text{DeflectChance} = \operatorname{clamp}\!\left(100 - \operatorname{round}\!\left(\frac{A}{A + 0.12 \cdot D} \cdot 150 - 50\right),\, 0,\, 95\right)$$

### 4.3 Block
- Base cap **50%** (`Character.ot:151`), 210° frontal arc, applies uniformly to attacks & spells (except red-flash attacks). *Warbringer* **Turtle Charm** raises cap to **75%** while taking `20%` of blocked hit damage. Active Block (`Raise Shield`) builds Heavy Stun on the blocker.

### 4.4 Runic Ward (0.5) & Sorcery Ward
- **Hit Pool Order (`CalcDefence.lua:660-677`):**
  `Allies/Aegis/Guard (e.g. Sorcery Ward)` → `Energy Shield` → `Mana (MoM)` → `Life down to 1` → **`Runic Ward`** → `Final 1 Life (Death)`.
- **Runic Ward Regen:** Continuous **5%/sec** (`BaseWardRegenerationPercentPerMinute = 300`), never breaks on hit, scales via `Ward`, `Defences`, `WardRegenPercent`, `WardOnBlock`, `EnergyShieldToWard`, `LifeFlaskRecoveryAppliesToWard`.
- **Verisium Runeforging Split:** Pure bonus on gear `≤ ilvl 55`; trades base Armour/Evasion/ES above `ilvl 55`. Adds to starting **Honour** in Trial of the Sekhemas.

### 4.5 Energy Shield, Low Threshold & Honour
- **ES Recharge:** `12.5%/sec` (`750%/min`) after `4.0s` delay. Chaos damage deals **2× damage to ES** (does not bypass ES directly; Poison/Bleed still target Life).
- **Low Life / Mana / ES Threshold:** **35%** (`DefaultLowStatusThresholdPercent = 35`, vs PoE1's 50%).
- **Honour (Trial of the Sekhemas):** Starting pool = `Life + ES + Runic Ward`, protected by hit defences + **Honour Resistance** (Relics).

---

## 5. PoE2 Unique Redesigns & Jewel Architecture

### 5.1 PoE2 Mageblood (`Uniques/belt.lua:166`, `CalcPerform.lua:66-143, 1554-1581`)
Utility Belt (`Has (1-3) Charm Slot`, `20% of Flask Recovery applied Instantly`). Rolls **4 variants** (duplicates allowed) from 14 Legacies + `All Mage's Legacies have (25-50)% increased effect per duplicate Mage's Legacy you have`. Each distinct Legacy applies **once**, multiplied by `1 + totalDuplicates * (effectPerDupe / 100)` (floored):

| Legacy Variant | Base Effect | Legacy Variant | Base Effect |
|---|---|---|---|
| `Legacy of Amethyst` | `+45% Chaos Res` | `Legacy of Quicksilver` | `+30% Movement Speed` |
| `Legacy of Basalt` | `+150% inc Armour` | `Legacy of Ruby` | `+60% Fire Res`, `+5% Max Fire Res` |
| `Legacy of Bismuth` | `+45% all Ele Res` | `Legacy of Sapphire` | `+60% Cold Res`, `+5% Max Cold Res` |
| `Legacy of Diamond` | `+75% inc Crit Chance` | `Legacy of Silver` | `+30% inc Skill/Warcry/Totem Speed` |
| `Legacy of Gold` | `+45% inc Item Rarity` | `Legacy of Stibnite` | `+150% inc Evasion` |
| `Legacy of Granite` | `+2000 flat Armour` | `Legacy of Sulphur` | `+60% inc Damage` |
| `Legacy of Jade` | `+2000 flat Evasion` | `Legacy of Topaz` | `+60% Lightning Res`, `+5% Max Lightning Res` |

### 5.2 PoE2 Jewel Ecosystem (`Uniques/jewel.lua`, `Uniques/Special/Generated.lua`)
- **18** standard `isJewelSocket` nodes (`+ 6 sinister + 1 containJewelSocket`; **31** total indexed `jewelSlots` in `TreeData/0_5/tree.json`), **0** cluster expansion sockets.
- **Time-Lost Jewels** (Radius), **Timeless Jewels** (*Heroic Tragedy* [Vorana/Medved/Olroth] & *Undying Hate* [Amanamu/Kulemak/Kurgal/Tecrod/Ulaman]), **Voices** (allocates 2–4 **Sinister Jewel Sockets**, non-unique jewels only), **Split Personality** (2nd class starting point), **Controlled Metamorphosis** (variable Ring allocation), **From Nothing** (Keystone radius allocation), **Against the Darkness**, **Megalomaniac** (3 anointables), **Prism of Belief** (`+1–3` named skill level), **Flesh Crucible** (Keystone + downside), **The Adorned** (`0–150%` Corrupted Magic Jewels), **Grand Spectrum** (Life/Spirit/Ele Res).

---

## 6. Classes, Weapons & 1.0 → Post-1.0 Roadmap

- **Live in 0.5 (8 Classes / 22 Ascendancies):**
  - Ranger (*Deadeye, Pathfinder*), Huntress (*Amazon, **Spirit Walker**, Ritualist*), Warrior (*Titan, Warbringer, Smith of Kitava*), Mercenary (*Tactician, Witchhunter, Gemling Legionnaire*), Druid (*Oracle, Shaman*), Witch (*Infernalist, Blood Mage, Lich, Abyssal Lich*), Sorceress (*Stormweaver, Chronomancer, Disciple of Varashta*), Monk (*Invoker, Acolyte of Chayula, **Martial Artist***).
  - Live Weapons: Bow, Crossbow, 1H/2H Mace, Quarterstaff/Staff, Sceptre, Spear, Talisman, Wand (+ Focus, Shield, Buckler, Quiver).
- **Coming in PoE2 1.0 (*Conquerors of Wraeclast*, 2026-12-11 — 10 Classes total):**
  - **The Shadow** (*Assassin, Infiltrator*): **Daggers** (`dagger.lua`), **Traps** (`traptool.lua` — 2H weapon class!), **Stealth / Ambush**.
  - **The Duelist** (*Knight, Master-at-Arms*): **1H/2H Swords** (`sword.lua`), **Stances** (*Ready / Blood / Sand*), parry/counter, Knight companion/banners.
  - Campaign Acts 5 & 6 + faction/stronghold Atlas endgame.
- **Deferred Post-1.0:**
  - **The Marauder** (Str — **Axes**, `axe.lua`), **The Templar** (Str/Int — **Flails**, `flail.lua`), remaining 3rd ascendancies.
  - **Claws** (`claw.lua`): Base data present in `.datc64`, exact post-1.0 release window **`UNCONFIRMED`**.

---

## 7. Pob2-Core Engine Decision Matrix (Phase 7 & Phase 8)

| Mechanic | Status | PoE2 vs PoE1 Key Difference | Engine Action | Notes & Sources |
|---|---|---|---|---|
| **Spirit & Persistent Reservation** | `Live 0.5` | Dedicated flat pool for persistent buffs/minions/companions/triggers; Mana for active costs. | `Keep` | `Data/QuestRewards.lua`, `CAP-06`, `CAP-08`. |
| **Weapon Set I/II Passive & Gear Splits** | `Live 0.5` | Dual weapon loadouts + `allocMode 0/1/2` passives + 0ms swap + per-skill binding. | `Keep` | `Character.ot`, `CAP-04`, `CAP-05`. |
| **Charms (Slots 1–3)** | `Live 0.5` | Reactive auto-trigger buffs replacing Utility Flasks; slot count from Belt + Act 2 quest. | `Keep` | `Bases/flask.lua`, `ModCharm.lua`, `CAP-05`. |
| **Life & Mana Flasks** | `Live 0.5` | 2 flask slots only (`Flask 1` Life, `Flask 2` Mana); zero Utility Flasks. | `Keep` | `Bases/flask.lua`, `Uniques/flask.lua`. |
| **Runes, Soul Cores, Idols & Legacy Runes** | `Live 0.5` | 305 gear-socket augments incl. 0.5 *Aldur's Legacy Runes* & *Runic Meridians*. | `Keep` | `Data/ModRunes.lua`, 0.5 *Runes of Aldur*. |
| **Verisium Runeforging & Runic Ward (`Ward`)** | `Redesigned in PoE2` | **LIVE 0.5!** Sits below Life at 1 Life, 5%/s continuous regen (`300%/min`), never breaks on hit, ilvl > 55 trade-off, adds to Honour, skill resource. | `Keep` | **DO NOT PURGE IN PHASE 8!** Already in `pob2-calc/src/defence.rs`, `recovery.rs`, `pob2-model/src/itemtext.rs`. |
| **Sorcery Ward (Witchhunter)** | `Live 0.5` | Ascendancy elemental (+ phys/chaos notable) barrier skill; distinct from Runic Ward. | `Keep` | `TreeData/0_5/tree.lua`, `Skills/other.lua`. |
| **PoE2 Mageblood** | `Redesigned in PoE2` | **LIVE 0.5!** Utility Belt with 4 `Legacy of <Flask>` mods (14 variants, dupes allowed) + `(25–50)%` inc effect per dupe. No Utility Flasks. | `Redesign` | **DO NOT PURGE!** Implement PoE2 14-Legacy calc (`CalcPerform.lua:66-143, 1554-1581`); purge ONLY PoE1 utility-flask Mageblood code. |
| **Uncut Skills, Tiered Supports (I–III) & Lineage Supports** | `Live 0.5` | 2–5 support sockets on gem; 0.3+ allows duplicate standard supports across skills; Lineage = 1/char. | `Keep` | `Data/Gems.lua`, 0.3.0 patch notes, `CAP-06`. |
| **Weapon / Item Innate Skills** | `Live 0.5` | Native skills on Staves/Wands/Sceptres/Talismans/Uniques with independent support sockets. | `Redesign` | Phase 8: promote to first-class `BuildDoc` slots so supports survive weapon swaps; quarantine XML mapping in `pob2-model`. |
| **Instilled Anoints & Liquid Emotions** | `Live 0.5` | 3 Liquid Emotions anoint a Notable onto Amulet; 0.5 also crafts Jewels & Time-Lost Jewels. | `Keep` | `Data/LiquidEmotions.lua`, `CAP-04`. |
| **Transcendent Limbs** | `Live 0.5` | 0.4 Vaal Temple Flesh Surgeon arm/leg prosthetics; lost on death. | `Keep` | `Bases/incursionlimb.lua`, `ModIncursionLimb.lua`. |
| **PoE2 Conversion (2-Step, Final-Type Only)** | `Redesigned in PoE2` | Skill conv → Global conv/gain; **no double-dipping** on original damage type. | `Keep` | `CalcOffence.lua:2432-2510`, `poe2wiki.net`. |
| **PoE2 Ailments (Flammability, Bleed Aggravate, Poison 1-stack, Shock/Chill/Freeze/Electrocute/Pin)** | `Redesigned in PoE2` | Hit damage directly scales ailment base; Flammability buildup; Bleed Aggravation; Poison 1-stack base; Electrocute & Pin bars. | `Keep` | `Misc.lua:55-118`, `CalcOffence.lua`, `CAP-08`. |
| **Armour (Factor-10 + Elemental + Break)** | `Redesigned in PoE2` | `Armour / (Armour + 10 * Damage)` (vs PoE1 `5`); Armour-to-Elemental; Armour Break to ≤0. | `Keep` | `Modules/Data.lua:261`, `CalcDefence.lua:57-65, 395`. |
| **Evasion (All-Hit Baseline)** | `Redesigned in PoE2` | Evades **all hits** (attacks, spells, AoE) except red-flash boss skills since 0.3.0; 95% cap. | `Keep` | `Character.ot` (`can_evade_spells = 1`), 0.3.0 patch notes. |
| **Deflect / Deflection Rating** | `Live 0.5` | Replaces Spell Suppression: rolls vs accuracy (95% cap), prevents **40%** of hit + ailment damage. | `Keep` | `Misc.lua:112`, `CalcDefence.lua:48-55, 1565`. |
| **Block (50% Cap, Unified)** | `Redesigned in PoE2` | 50% base cap (75% w/ *Turtle Charm*), 210° arc, blocks attacks & spells uniformly (no Spell Block). | `Keep` | `Character.ot:151, 216`, `TreeData/0_5/tree.lua`. |
| **Honour (Trial of the Sekhemas)** | `Live 0.5` | Pool = Life + ES + Runic Ward; mitigated by hit defences + Honour Resistance (Relics). | `Keep` | `poe2wiki.net`, 0.5 Runic Ward notes. |
| **Impale (Extract Loop)** | `Redesigned in PoE2` | Stores **30%** Phys hit, max **60 stacks**, infinite duration; Extracted by subsequent Attack Hit. | `Redesign` | Use PoE2 `0.3` / `60` (`Misc.lua:101-102`), NOT PoB2 leftover `0.1` (`Data.lua:276`). |
| **Presence & Minions / Spectres / Companions / Totems / Banners** | `Live 0.5` | 4m base Presence, 7.5s auto-revive minions, Spectres, Companions, Totems, Valour Banners. | `Keep` | `Character.ot`, `Skills/act_str.lua`, `CAP-07`. |
| **PoE2 Jewels (`Voices` Sinister Sockets, `Split Personality`, Time-Lost, Timeless)** | `Redesigned in PoE2` | No Cluster Jewels; *Voices* grants 2–4 Sinister non-unique sockets; *Split Personality* adds 2nd class tree start. | `Keep` | `Uniques/jewel.lua`, `PassiveSpec.lua:1142`, `CAP-04`. |
| **Traps (`TrapTool` 2H Weapon + Shadow)** | `Coming 1.0` | **LAUNCHING 2026-12-11!** Dedicated 2H weapon class (`Bases/traptool.lua`) + Stealth chains for Shadow. | `Reserve-for-1.0` | **DO NOT PURGE!** Keep `TrapTool` base ingestion & `KeywordFlags::TRAP` ready for 1.0 (`pob2-pack/src/testkit.rs` already tracks `traptool`). |
| **Shadow (Daggers, Stealth) & Duelist (Swords, Stances)** | `Coming 1.0` | Launching 2026-12-11 (*Conquerors of Wraeclast*); `dagger.lua` & `sword.lua` already loaded. | `Reserve-for-1.0` | Keep weapon & stance/stealth hooks extensible for 1.0 day-zero `.datc64` pack. |
| **Marauder (Axes) & Templar (Flails)** | `Coming 1.0` *(Post-1.0)* | Deferred past 1.0; bases already in `.datc64` (`axe.lua`, `flail.lua`). | `Reserve-for-1.0` | Data-driven ingestion handles automatically; do not strip weapon types. |
| **Claws (`Bases/claw.lua`)** | `Unconfirmed` | Base data in `.datc64`, 0 uniques in 0.5, release patch unannounced. | `Reserve-for-1.0` | Data-driven ingestion handles automatically. |
| **Mines (PoE1 Detonation Sequences)** | `Unconfirmed` | Zero Mine gems in 0.5; GGG consolidated proxies into Traps. PoB2 Mine math is PoE1 leftover. | `Purge-Phase-8` | Strip dead PoE1 mine-detonation/aura calc branches; extensibility remains via JSON overlay. |
| **Brands (PoE1 Attached Pulsing Spells)** | `Unconfirmed` | Zero player Brand gems in 0.5 (only Djinn minion `Ruzhan's Brand`); omitted/merged by GGG. | `Purge-Phase-8` | Strip dead PoE1 brand-attachment/recall calc branches. |
| **Vaal Active Skill Gems (PoE1 Soul-Charging)** | `Unconfirmed` | Zero Vaal active gems in 0.5; PoE2 Vaal = Vaal Orbs (gem corruption), Soul Cores, Vaal Temple, *Vaal Pact*. | `Purge-Phase-8` | Strip PoE1 `gemVaalGemIdForBaseGemId`, Soul Gain Prevention, & Vaal Arctic Armour; keep gem corruption. |
| **Bandits** | `PoE1-Only` | Replaced by Act 1–6 `QuestRewards`. | `Purge-Phase-8` | Strip from calc/config; quarantine `bandit="None"` strictly in `pob2-model` XML compat. |
| **Pantheon (`Data/Pantheons.lua`)** | `PoE1-Only` | Unused PoE1 leftover (`poe1_leftovers` in `pob2-pack`). | `Purge-Phase-8` | Remove `poe1_leftovers.pantheons` completely. |
| **PoE1 Utility Flasks, Enkindling/Instilling Orbs & Tinctures** | `PoE1-Only` | Zero Utility Flask or Tincture bases in PoE2; replaced by Charms + PoE2 Mageblood. | `Purge-Phase-8` | Strip `MagicUtilityFlaskEffect`, `UtilityFlaskChargesGenerated`, flask enchant rules, & `tincture`. |
| **PoE1 Gear Gem Sockets & Links (6-Link, R/G/B/W)** | `PoE1-Only` | Replaced by Uncut Skill Gem sockets + Gear Augment sockets. | `Purge-Phase-8` | Strip gear link-group/color calc logic; quarantine legacy XML attrs in `pob2-model`. |
| **PoE1 Passive Masteries (`masteryEffects`)** | `PoE1-Only` | **0** `isMastery` nodes in `TreeData/0_5/tree.lua` (wheel icons are art only; Mastery *supports* are just `+1 level`). | `Purge-Phase-8` | Strip from `pob2-tree`, `pob2-calc`, & `pob2-cli/src/sessions.rs`; quarantine `masteryEffects=""` in `pob2-model` XML compat. |
| **PoE1 Cluster Jewels (`Data/ClusterJewels.lua`)** | `PoE1-Only` | **0** `expansionJewel` sockets in `tree.lua`; replaced by Time-Lost + *Voices* Sinister Sockets. | `Purge-Phase-8` | Strip `AddToClusterJewelNode` in `pob2-mods/src/parser.rs` & `poe1_leftovers.cluster_jewels` in `pob2-pack`. |
| **PoE1 Spell Suppression, Spell Dodge & `Acrobatics` Keystone** | `PoE1-Only` | Replaced by **Deflect** + 0.3+ all-hit **Evasion**; *Acrobatics* removed in 0.3.0. | `Purge-Phase-8` | Strip `SpellSuppression*`, `SpellDodge*`, `ConvertSpellSuppressionToSpellDodge`, `Ancestral Vision` calc code. |
| **PoE1 Separate Spell Block** | `PoE1-Only` | PoE2 Block is unified (50% cap) across attacks & spells. | `Purge-Phase-8` | Strip separate `SpellBlockChance` calc paths. |
| **PoE1 Crafting Bench, Alt-Quality, Awakened & Transfigured Gems** | `PoE1-Only` | Replaced by Reforging/Salvage/Verisium Anvil, Tiered Supports (I–III), & Lineage Supports. | `Purge-Phase-8` | Strip `includeTransfigured`, alt-quality/awakened gem logic, & crafting-bench metadata. |

---

## 8. Concrete `pob2-core-rust` Phase 7 & Phase 8 Engineering Checklist

1. **Spec & Roadmap Alignment (`docs/specs/README.md` Line 82 + `DESIGN.md` + `CAP-01..13` — DONE `2026-11-28`):**
   - `README.md:82` explicitly preserves **`Runic Ward`**, **`PoE2 Mageblood`**, and **`Traps`** while restricting Phase 8 purging strictly to verified PoE1-only leftovers (`Pantheon`, `Bandits`, `ClusterJewels`, `Passive Masteries`, `Spell Suppression / Spell Dodge / Acrobatics`, `Separate Spell Block`, `Utility Flasks / Enkindling / Instilling / Tinctures`, `Gear 6-Link Gem Sockets`, `Alt-Quality / Awakened / Transfigured / PoE1 Vaal-dual-gem`, and dead PoE1 `Mine`/`Brand` calc branches).
   - All spec contradictions audited in `docs/KB-SPECS-AUDIT.md` (`F-01..F-34`) have been patched across `DESIGN.md`, `CAP-01..13`, and the local PoE2 KB.
2. **Phase 7 Parity Gaps to Cover in Archetype Corpus:**
   - **Runic Ward (`0.5`):** Verify `Runeforged` base items, below-1-Life hit-pool ordering, 5%/s regen, `EnergyShieldToWard`, and `LifeFlaskRecoveryAppliesToWard`.
   - **PoE2 Mageblood (`0.5`):** Implement & parity-test the 14 `Legacy of <Flask>` modifiers + `totalDuplicates * effectPerDupe` floored scaling against `CalcPerform.lua:66-143, 1554-1581`.
   - **PoE2 Voices & Split Personality (`0.5`):** Verify Sinister Jewel Sockets (non-unique restriction, no radius interaction) and secondary class start pathing.
   - **Deflect (`0.3+`) & 50% Block Cap:** Verify Deflection formula (`0.12 * Deflection`, 40% reduction, 95% cap, *Glancing Blows* Lucky Deflect) and *Turtle Charm* 75% Block override.
   - **Impale (`0.5`):** Verify `0.3` / `60`-stack Extract math.
3. **Phase 8 `.datc64` Ingestion & Purge Targets (Verified in Existing Crates):**
   - **KEEP:** `crates/pob2-calc/src/defence.rs` & `recovery.rs` (`Ward` / `Runic Ward`), `crates/pob2-model/src/itemtext.rs` (`"Runic Ward"`), `crates/pob2-mods/src/flags.rs` (`KeywordFlags::TRAP`).
   - **RESERVE FOR 1.0 (Dec 11):** Enable `traptool` base ingestion in `pob2-pack` (currently gated `loaded_by_pob: false` in `testkit.rs`), keep `dagger`/`sword`/`axe`/`flail`/`claw` base pipelines live.
   - **PURGE / QUARANTINE:** Remove `poe1_leftovers` (`cluster_jewels`, `pantheons`) from `pob2-pack/src/ir.rs`, remove `AddToClusterJewelNode` in `pob2-mods/src/parser.rs`, remove `mastery_effects` from `pob2-cli/src/sessions.rs` & `pob2-tree` (keep XML round-trip stub strictly inside `pob2-model/src/pob_xml.rs` & `ggg.rs` only while XML parity is needed).
