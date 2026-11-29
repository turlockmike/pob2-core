# PoE2 True Mechanics vs. PoB1 Inherited Noise — Engineering Audit & Phase 10 Blueprint

- **Audit Date:** `2026-11-28`
- **Target System:** `pob2-core-rust` (Phases 7–10, moving beyond legacy PoB2 parity to a genuinely PoE2-native engine)
- **Patch Anchor:** PoE2 **0.5.5** (*Return of the Ancients* / *Runes of Aldur*) → PoE2 **1.0** (*Conquerors of Wraeclast*, `2026-12-11`)
- **Primary Evidence Sources:**
  - Client-extracted PoE2 0.5 data (`vendor/PathOfBuilding-PoE2/src/Data/Misc.lua`, `Data/Skills/*.lua`, `Data/ModCache.lua`, `Modules/CalcOffence.lua`, `Modules/CalcDefence.lua`)
  - Current Rust calculation crates (`crates/pob2-calc/src/{ailments,offence,defence,recovery,ehp,overlay,sweep}.rs`)
  - Specifications (`docs/POE2-MECHANICS-ENCYCLOPEDIA.md`, `docs/KB-SPECS-AUDIT.md`, `docs/DESIGN.md`, `docs/specs/CAP-08-core-calculation-engine.md`)

> [!IMPORTANT]
> **Parity vs. Beyond-PoB2 Boundary:** All Phase 0–8 differential oracle checks remain anchored to **Static PoB2 Mode** (the default). Every PoE2-native model below is designed to run cleanly in **PoE2-Native / Phase 10 Mode** (opt-in via CLI/SDK/UI and Combo/APL engine, `< 2 ms` deterministic analytical math, zero Monte Carlo RNG, full CAP-03/CAP-08 provenance breakdowns) while also exposing concrete PoB1/PoB2 bugs for our Phase 8 cleanup and `CAP-12` `oracle_bug` registry.

---

## 1. Ailments & Behavior-Changing Supports (Geometry, Multi-Hit & Buildup)

### 1.1 Exact PoE2 0.5.5 Ailment Mechanics vs. PoB1/PoB2 Assumptions

Legacy PoB2's `CalcOffence.lua`—and therefore our current parity port in `crates/pob2-calc/src/ailments.rs`—still models PoE2 ailments largely as PoE1 single-hit static probabilities. That creates severe blind spots across every major PoE2 ailment:

#### A. Ignite via Cumulative Flammability (`0.3–0.5.5` Fire Rework)

- **Verified PoE2 0.5.5 Client Constants (`Data/Misc.lua:73, 88, 97, 114–118`):**
  - `IgniteChanceMultiplier = 20` (base Flammability per Fire hit = `20%` per `100%` of enemy Ailment Threshold, i.e., `1%` Flammability per `5%` Ailment Threshold).
  - `BaseFlammabilityDuration = 8` s on monsters (`BaseFlammabilityDurationPlayer = 4` s on players).
  - `IgniteHitDamagePercentPerMinute = 1200` (**20%/sec** of triggering Fire hit damage), `BaseIgniteDuration = 4` s (total **80%** of hit over 4 s).
  - `IgniteNonHitFlammabilityModifier = 0.8` and `NonHitFlammabilityPermyriadThresholdToIgnite = 5000` (non-hit Fire effects like Ignited Ground / *Flame Wall* apply `0.8×` Flammability and auto-ignite once target Flammability reaches **50%**).
  - **Aggravated Ignite:** `2×` magnitude (`+100% MORE`; `ailments.rs:329–331`).
  - **Stacking:** Non-stacking—only the highest active Ignite deals damage.
- **Smoking-Gun Bug in PoB2 Lua & Current `pob2-calc`:**
  - `Data/ModCache.lua:1836` maps `"X% increased Flammability Magnitude"` directly onto `EnemyIgniteChance`.
  - `crates/pob2-calc/src/ailments.rs:519–543` then computes an **independent per-hit Bernoulli chance** (`min(100, (hit_avg / threshold * 20 + base) * (1 + inc/100) * more)`) and multiplies it by `HitSpeed * IgniteDuration` (`ailments.rs:297–306`).
  - **Zero accumulation across hits over the 8 s Flammability window**, zero Time-to-Ignite, zero non-hit 50% threshold, and zero cross-skill Flammability priming!
- **Why Single-Hit DPS Actively Misleads Slow vs. Fast Hit Skills:**
  Let `EnemyAilmentThreshold = 100,000` (endgame boss) and suppose a build has `+100% increased Flammability Magnitude` (`M_flam = 2.0`):
  - **Slow Slam (`0.8 APS`, `25,000` Fire hit):** Single-hit Flammability `f_hit = (25,000 / 100,000) * 20 * 2.0 = 10%` per hit. PoB2 displays a misleading static `10% Ignite Chance` and reports full `IgniteDPS` weighted by `roll_average` as if Ignite is active immediately. In reality, cumulative Flammability after hit `k` within the 8 s window is `F(k) = min(100, k * 10%)`. Across 8 s the slam only lands `floor(8 * 0.8) = 6` hits (`F_max = 60%`), **never even reaching guaranteed 100% Flammability** (`E[N_ign] ≈ 4.16` hits → **`T_ignite ≈ 5.20 s`** ramp delay!).
  - **Fast Multi-Hit Fire Skill (`6.0 APS`, `5,000` Fire hit):** Single-hit Flammability `f_hit = (5,000 / 100,000) * 20 * 2.0 = 2%` per hit. PoB2 displays a dismal `2% Ignite Chance`! In reality, over `8 s` it lands `48 hits`, accumulating `96%` Flammability in `8 s` (and with `2.5×` Flammability Magnitude reaches **100% guaranteed Ignite at hit 20 = `3.33 s`**), keeping Ignite permanently refreshed!
  - **Combo Priming (Phase 10):** A fast primer (*Flame Wall* / *Solar Orb* / *Incinerate*) pre-stacks Flammability to `100%`, letting a single massive slow nuke (*Flameblast* / *Supercharged Slam* / *Snipe*) trigger a **100% guaranteed Crit Ignite on Hit #1** with zero Flammability investment on the payoff skill!
- **Deterministic Analytical Flammability Model (Phase 10):**
  For a hit rate $r = \text{HitSpeed} \cdot (\text{HitChance}/100)$, effective Flammability duration $W = 8 \cdot M_{\text{flam\_dur}}$ s, and per-hit Flammability gain:
  $$f_{\text{hit}} = \min\!\left(100,\; \left(\frac{D_{\text{fire,eff}}}{T_{\text{ailment}}} \cdot 20 + f_{\text{base}}\right) \cdot \left(1 + \frac{\text{INC}_{\text{flam}}}{100}\right) \cdot \text{MORE}_{\text{flam}}\right)$$
  Let $N_W = \max(1, \lfloor r \cdot W \rfloor)$ be the maximum hits fitting inside the rolling 8 s window.
  - **Steady-State Flammability Cap:** $F_{\text{ss}} = \min(100,\; N_W \cdot f_{\text{hit}})$.
  - **Cumulative Flammability at Hit $k$ ($k \ge 1$):** $F(k) = \min(F_{\text{ss}},\; k \cdot f_{\text{hit}})$ (plus any `external_flammability` from a primer skill in Combo mode).
  - **Exact Expected Hits to First Ignite (zero RNG):**
    $$E[N_{\text{ign}}] = \sum_{k=0}^{K_{\max}-1} \prod_{j=1}^{k}\left(1 - \frac{F(j)}{100}\right) + \frac{\prod_{j=1}^{K_{\max}}(1 - F(j)/100)}{F_{\text{ss}}/100}$$
    where $K_{\max} = \min(N_W, \lceil 100 / f_{\text{hit}} \rceil)$.
  - **Time to First Ignite:** $T_{\text{ignite}} = E[N_{\text{ign}}] / r$.
  - **Window-Adjusted Effective Ignite Uptime (over fight window $T_{\text{fight}}$):**
    $$U_{\text{ignite}}(T_{\text{fight}}) = \max\!\left(0,\; \frac{T_{\text{fight}} - T_{\text{ignite}}}{T_{\text{fight}}}\right) \cdot \min\!\left(1,\; \frac{r \cdot D_{\text{ignite}}}{1 / (F_{\text{ss}}/100)}\right)$$
  - **Non-Hit Ignite Criterion:** Fires deterministically at $T_{\text{nonhit}} = \frac{\max(0, 50 - F_{\text{ext}})}{0.8 \cdot f_{\text{nonhit/s}}}$.

#### B. Poise Buildup Ailments (Freeze, Electrocute, Pin, Heavy Stun) & Light Stun

- **Verified PoE2 0.5.5 Client Constants (`Data/Misc.lua:45–70, 189–190, 207–208, 217, 222–224, 268–271`):**

| Mechanic | Damage Scale | Base Duration (Monster / Player) | Threshold Escalation | Poise Decay (Monster / Player) | Current `pob2-calc` Status (`ailments.rs`) |
|---|---|---|---|---|---|
| **Freeze** | `2.1` | `4.0 s` / `2.0 s` | `+500%` for `14 s` | `8 s` delay, `5%/s` / `2 s` delay, `50%/s` | `ailments.rs:482,516` only outputs 1-hit `FreezeBuildupAvg` and hard-zeroes `FreezeChanceOnHit = 0`! |
| **Electrocute** | `1.7` | `5.0 s` / `2.0 s` | `+500%` for `15 s` | `8 s` delay, `5%/s` / `2 s` delay, `50%/s` | Requires `LightningCanElectrocute`; `ailments.rs:485,516` only outputs 1-hit `ElectrocuteBuildupAvg`! |
| **Pin** | `4.2` | `3.0 s` / `2.0 s` | `+500%` for `13 s` | `8 s` delay, `5%/s` / `2 s` delay, `50%/s` | `ailments.rs:516` only outputs 1-hit `PinBuildupAvg`; no Pin duration/uptime output. |
| **Heavy Stun** | `0.58` (`+50%` melee, `+50%` phys) | `3.0 s` / `2.0 s` (monster vs player) | `+500%` for `16.5 s` | `8 s` delay, `5%/s` / `2 s` delay, `50%/s` | `ailments.rs:516` outputs 1-hit `HeavyStunBuildupAvg`; misses melee/phys `1.5×` escalation & cycle uptime! |
| **Light Stun** | `ratioScale = 58` (player `44`), min `15%`, `+50%` melee / `+50%` phys | `500 ms` (`stun_base_duration_override_ms`) | Player: `+50%` more threshold per stun in past `4 s` | N/A (per-hit roll) | **MISSING!** `ailments.rs:624–627` still uses PoE1 `EnemyStunThreshold` formula! |

- **Exact Analytical Buildup & Uptime Formulas to Add (Phase 10):**
  - Per-hit poise buildup %: $b_{\text{hit}} = \frac{D_{\text{poise}} \cdot S_{\text{ailment}}}{\lfloor T_{\text{poise}} \cdot M_{\text{thresh}} \rfloor} \cdot (1 + \text{INC}/100) \cdot \text{MORE} \cdot 100$.
  - **Net Buildup Rate with Decay:** If hit interval $\Delta t = 1/r > t_{\text{decay\_delay}}$ (`8.0 s` monster), decay $5\% \cdot (\Delta t - 8.0)$ subtracts between hits; if $b_{\text{hit}} \le 5\% \cdot \max(0, \Delta t - 8.0)$, proc is **impossible** ($T_{\text{proc}} = \infty$).
  - **First Proc Time:** $N_1 = \lceil 100 / b_{\text{hit}} \rceil$, $T_1 = N_1 / r$.
  - **Escalated Repeat Proc Cycle (Accounting for `+500%` = `6×` Threshold Escalation over $T_{\text{esc}}$):**
    During the escalation window $T_{\text{esc}} \in \{13, 14, 15, 16.5\}$ s after incapacitation ends, effective buildup per hit drops to $b_{\text{hit}} / 6$.
    Let progress accumulated during $T_{\text{esc}}$ be $P_{\text{esc}} = \min(100, \lfloor r \cdot T_{\text{esc}} \rfloor \cdot b_{\text{hit}} / 6)$.
    - If $P_{\text{esc}} \ge 100$: $T_{\text{repeat}} = \lceil 600 / b_{\text{hit}} \rceil / r$.
    - Else: $T_{\text{repeat}} = T_{\text{esc}} + \lceil (100 - P_{\text{esc}}) / b_{\text{hit}} \rceil / r$.
    - **Steady-State CC Uptime:** $U_{\text{CC}} = \frac{D_{\text{proc}}}{D_{\text{proc}} + T_{\text{repeat}}}$ (crucial for *Cast on Freeze* / *Cast on Shock* / *Herald of Ice* / Heavy Stun payoff skills!).
  - **Light Stun Interrupt Probability:**
    $$p_{\text{raw}} = \frac{D_{\text{hit}} \cdot M_{\text{melee}} \cdot M_{\text{phys}}}{T_{\text{stun}}} \cdot 58 \cdot (1 + \text{INC}/100) \cdot \text{MORE}, \qquad P_{\text{light\_stun}} = \begin{cases} 0 & p_{\text{raw}} < 15\% \\ \min(100\%,\; p_{\text{raw}}) & p_{\text{raw}} \ge 15\% \end{cases}$$

#### C. Chill, Shock, Poison & Bleed Gaps in `pob2-calc`

- **Chill (`Data/Misc.lua:77–78, 92–93`):** Continuous slow up to `ChillMaxEffect = 50%` (`8 s` monster / `2 s` player). `ailments.rs:471–476` only checks `cold > threshold / 100` for a binary `100%` chance and leaves `ChillSourceEffect` unpopulated for hit skills (`ailments.rs:584` only runs for `ChillingArea`/`NonHitChill`). Fix: emit `AppliedChillSlow = clamp(100 * D_cold / T_ailment * ChillMag, 0, ChillMax)`.
- **Shock (`Data/Misc.lua:72, 76, 94–95`):** Base `+20%` Damage Taken (`BaseShockMagnitude = 20`) scaled by `AilmentMagnitude`, applied with threshold-scaled chance (`ShockChanceMultiplier = 25`), `8 s` duration (`4 s` player). **PoE1 Ghost Code in `ailments.rs:54–56`:** `pub fn shock_effect` still implements PoE1's `50 * (damage / threshold)^0.4 * effect_mod`! Replace with PoE2's `20 * ShockEffectMod` and compute steady-state Shock uptime $U_{\text{shock}} = 1 - (1 - p_{\text{shock}})^{r \cdot D_{\text{shock}}}$.
- **Poison (`Data/Misc.lua:89, 96`):** `20%/s` of Phys+Chaos hit for `2 s` base, **1-stack base cap** (scaled by passives/Pathfinder/supports), **bypasses ES directly to Life**. Gap: `ailments.rs` does not report effective Life-only TTK bypass value against ES bosses, nor compute ramp-to-max-stacks time ($T_{\text{cap}} = \text{MaxStacks} / (r \cdot p_{\text{poison}})$).
- **Bleed (`Data/Misc.lua:87, 91, 243, 280`):** `15%/s` of Phys hit for `5 s` base; on monsters **`Moving OR BleedAggravated` = `2×`** (`Monster.ot:280`), while on players `no_extra_bleeding_damage_while_moving = 1` (`Character.ot:243`). **Crucial PoE2 Rule Ignored by PoB2 & `ailments.rs`:** Bleed is **blocked by Energy Shield** (a hit that fails to deal Life damage cannot inflict Bleed unless bypassed!). Against bosses with ES pools, Bleed has **0% uptime** for the initial $T_{\text{strip\_ES}} = \text{BossES} / \text{DPS}_{\text{hit}}$ seconds!

---

### 1.2 Behavior-Changing Supports & Projectile / AoE Geometry

In `crates/pob2-calc/src/offence.rs:977–988` (mirroring `CalcOffence.lua:1429–1490`), `ProjectileCount`, `ChainMax`, `SplitCount`, and `ForkCountMax` are computed purely as **cosmetic strings/counters**. They NEVER modify DPS! Worse, because PoE2 behavior supports carry explicit damage/speed trade-offs (`Data/Skills/sup_dex.lua`), PoB2/pob2-calc reports almost all of them as **strict DPS downgrades**:

| Support (`Data/Skills/sup_*.lua`) | Verified 0.5.5 Mechanical Stats | What PoB2 / `pob2-calc` Reports Today | True PoE2 Single-Target vs. Pack Reality |
|---|---|---|---|
| **Multishot I / II** (`sup_dex.lua:3136–3180`) | `+2` projectiles, `-35% MORE` dmg, `-20% MORE` speed | **−48% DPS loss** (ignores `+2` proj!) | Non-shotgunning projectiles: `-48%` ST, **`+56%` Pack Clear** (`3 × 0.52`). Shotgunning AoE/Grenades/Secondary explosions: up to **`+56%` ST** (overlap-dependent)! |
| **Nova Projectiles II** (`sup_dex.lua:3344`) | `+6` projectiles in 360° circle, `8 s` CD, less dmg | Pure single-projectile CD nerf | Massive pack coverage (`+6` directions) or wall-ricochet / AoE overlap burst. |
| **Chain I / II / III** (`sup_dex.lua:809–881`) | `+1` / `+2` chains (with damage penalty) | Pure penalty | `1×` ST unless **adds/Tempest Bell/terrain Ricochet** exist; `2–3×` Pack Clear! |
| **Fork** (`sup_dex.lua:2246`) | Projectiles fork into 2 (`-30% MORE` forked dmg) | `0%` DPS change (or `-30%` if `ForkedCount >= 1`) | `1×` ST (unless wall/bell/add); `1 + 2 × 0.7 = 2.4×` Pack Clear! |
| **Ricochet I / II** (`sup_dex.lua`) | `40%` / `50%` chance to chain 1 extra time off terrain | **0% effect** | Turns single-target boss arena walls into `+40–50%` extra ST hits (or `> 100%` with *Spark* / *Lightning Bolt*)! |
| **Payload** (`sup_dex.lua`) | `50%` chance Grenade explodes twice | **0% effect** (`unmodelled`) | Deterministic **`1.50×` MORE** Grenade hit & ailment rate! |
| **Spell Cascade** (`sup_int.lua`) | `+1` cascade per side (3 AoEs in a line) | Pure AoE/dmg penalty | `2×` ST overlap on medium/large bosses if `AoE_radius` exceeds cascade spacing; `3×` Pack Clear! |
| **Tempest Bell** (`act_int.lua:21121`) | Requires `4` Combo stacks; `0.5 s` CD; echoes player strikes/projectiles as AoE shockwaves + ailment extra dmg | Ignored or evaluated as standalone `average damage` | Acts as a **single-target hit multiplier + Chain/Split anchor** (`1 + echo_efficiency` DPS on bosses)! |
| **Flame Wall** (`act_int.lua:8229`) | Adds flat Fire damage to **any projectile passing through** | Manual `FlameWallAddedDamage` checkbox | Auto-wired in Combo mode with exact uptime `min(1, dur / cast_interval)` and cast-time opportunity cost! |

#### Concrete Rust Data Model Proposal (Zero Manual `count` Hacking)

Add two first-class structs to `pob2-calc` (data-driven via a compact `.pack` `skill_geometry` overlay so every skill ships with sane defaults):

```rust
/// Explicit combat target topology (replaces single-target-only PoB1 assumption).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TargetScenario {
    /// Isolated pinnacle boss (e.g. Arbiter, Xesht, Olroth).
    SingleBoss {
        boss_radius_m: f64,      // default 1.2 m (scales AoE overlap)
        arena_wall_factor: f64,  // 0.0 open arena .. 1.0 tight corner/wall
        boss_has_es: bool,       // gates Bleed until ES stripped
        kills_per_sec: f64,      // always 0.0
    },
    /// Boss with periodic adds / totems / Tempest Bell anchor.
    BossPlusAdds {
        add_count: u32,          // e.g. 3 nearby adds
        avg_spacing_m: f64,      // e.g. 2.5 m (within Chain/Fork/Splash range)
        arena_wall_factor: f64,
        kills_per_sec: f64,      // e.g. 0.5 kills/s
    },
    /// Mapping pack clear (e.g. Tier 15 Breach / Delirium pack).
    PackClear {
        pack_size: u32,          // default 12 monsters
        density_m: f64,          // avg spacing 1.5 m
        kills_per_sec: f64,      // e.g. 4.0 kills/s (drives Remnants & Flasks!)
    },
}

/// How multiple projectiles / secondary AoEs from ONE skill use interact with a single target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShotgunMode {
    /// PoE2 default for standard projectiles: at most 1 primary projectile per cast hits a given target.
    NoPrimaryShotgun,
    /// Secondary AoE explosions CAN overlap on the same target (Grenades, Explosive Shot, Gas Arrow,
    /// Fireball secondary blasts, Spell Cascade). Overlap fraction scales analytically with AoE radius.
    SecondaryAoEOverlap {
        base_spread_m: f64,      // geometric dispersion radius of projectiles/cascades
        max_overlap_cap: u32,    // hard skill cap if any
    },
    /// Sequential barrage / volley (each projectile fires in sequence and can hit the same target).
    SequentialBarrage,
    /// Re-hit gated by per-cast internal cooldown (e.g. Spark: 0.66 s re-hit CD, Ball Lightning tick rate).
    RehitCooldown { rehit_cd_s: f64, proj_duration_s: f64 },
}

/// Per-skill geometric hit-resolution profile (populated from Data Pack + active supports).
#[derive(Debug, Clone, PartialEq)]
pub struct HitGeometry {
    pub shotgun_mode: ShotgunMode,
    pub proj_count: f64,
    pub split_count: f64,
    pub fork_count: f64,
    pub fork_dmg_mult: f64,           // e.g. 0.70 from Fork support
    pub chain_count: f64,
    pub terrain_ricochet_chance: f64, // 0.40 / 0.50 from Ricochet I/II
    pub payload_double_chance: f64,   // 0.50 from Payload support
    pub aoe_radius_m: f64,
    pub cascade_count: u32,           // 1 (normal) or 3 (Spell Cascade)
    pub bell_echo_active: bool,       // auto-detected when Tempest Bell is in build
    pub flame_wall_pass_through: bool,// auto-detected when Flame Wall is in build
}
```

**Deterministic Effective-Hit Multiplier `H_eff(scenario, geom)`:**
- **Single Target (`SingleBoss`):**
  - `NoPrimaryShotgun`: $H_{\text{primary}} = 1.0 + p_{\text{ricochet}} \cdot w_{\text{wall}} \cdot \min(1, N_{\text{chain}} + 1)$ (plus `+1` chain bounce if `bell_echo_active`, where the Bell itself also emits a separate shockwave hit!).
  - `SecondaryAoEOverlap`: overlap probability per extra projectile $p_{\text{ov}} = \min\!\left(1,\; \left(\frac{R_{\text{AoE}} + R_{\text{boss}}}{R_{\text{spread}}}\right)^2\right)$, giving $H_{\text{ST}} = \left(1 + (N_{\text{proj}} - 1) \cdot p_{\text{ov}}\right) \cdot (1 + p_{\text{payload}})$.
  - `SequentialBarrage`: $H_{\text{ST}} = N_{\text{proj}} \cdot (1 + p_{\text{payload}})$.
- **Pack Clear (`PackClear(N)`):**
  $$H_{\text{pack}} = \min\!\Big(N,\; N_{\text{proj}} \cdot \big(1 + N_{\text{split}} + N_{\text{fork}} \cdot 2 \cdot M_{\text{fork}} + N_{\text{chain}}\big) \cdot \max(1, \text{cascade})\Big) \cdot (1 + p_{\text{payload}})$$
- Result: The engine automatically reports **both** `SingleBossDPS` and `PackClearDPS` (plus `HitsPerUse_ST` and `HitsPerUse_Clear`) with full breakdown provenance—users never touch a manual `count` override again!

---

## 2. Attack/Cast Frequency, Cooldowns, Reloads & Combo Action Budgets

### 2.1 What PoB1/PoB2 Ignores (and Exact Gaps in Current `pob2-calc`)

| Cadence Mechanic | Current `pob2-calc` State | Exact Gap / PoB1 Artifact | True PoE2 0.5.5 Analytical Formula |
|---|---|---|---|
| **Cooldown & Multi-Charge Skills** | `offence.rs:1746–1769, 1898` clamps `speed = min(speed, 1/cd * reps)`; Trap/Totem CD (`offence.rs:1747`) & Warcry cast time (`offence.rs:1878`) are `unsupported`! | Conflates **Burst Rate** (dumping `storedUses = U` charges at full `R_cast`) with **Sustained Rate** (`1/cd`), and assumes the player stands idle during cooldown instead of spending `T_cast / CD` action share and weaving a primary skill! | **Burst window:** $U$ casts in $T_{\text{burst}} = U / R_{\text{cast}}$ (`BurstDPS = Hit * R_cast`). **Sustained rate:** $R_{\text{sus}} = \min(R_{\text{cast}}, 1/\text{CD})$. **Action-time share:** $\alpha = \min(1, R_{\text{sus}} / R_{\text{cast}})$; remaining $1 - \alpha$ goes to filler/primary skill! |
| **Crossbow Clip, Reload & Ammo Switch** | `offence.rs:1022–1094` DOES compute `FiringRate`, `EffectiveBoltCount`, `EffectiveReloadTime`, and reload-averaged `Speed`. | (1) Ignores **`crossbow_ammo_switch_time_ms = 300 ms`** (`Data/Misc.lua:221`) when rotating ammo types! (2) `offence.rs:1033` reads only `Weapon 1` (breaks Weapon Set II crossbows!). (3) `cost_per_second` (`offence.rs:949–953`) fails to separate load-time Mana spikes vs intra-clip firing. (4) Does not expose `ClipBurstDPS` vs `SustainedDPS` vs `ReloadDutyCycle`! | **Sustained APS:** $R_{\text{sus}} = \frac{B_{\text{eff}}}{B_{\text{eff}}/R_{\text{fire}} + T_{\text{reload,eff}}}$, where $B_{\text{eff}} = \frac{B}{1 - p_{\text{no\_consume}}}$ and $T_{\text{reload,eff}} = T_{\text{reload}}(1 - p_{\text{instant}})$. **Ammo-Switch Cycle (2-ammo combo):** $T_{\text{cycle}} = \frac{B_1}{R_1} + 0.30 + T_{\text{reload},2} + \frac{B_2}{R_2} + 0.30 + T_{\text{reload},1}$. |
| **Channel & Stage Skills** (*Flameblast*, *Snipe*, *Supercharged Slam*) | `offence.rs:1006–1015, 1926–1940` only sets `ChannelTime` or static `hitTimeMultiplier`. | Cannot compute **Optimal Release Stage $s^*$**, ignores *Flameblast* `10 s` CD (`act_int.lua:8495`, `+75% MORE/stage`, max `10` stages), ignores *Supercharged Slam* (`+40% MORE/stage`, max `3` stages, `act_str.lua:18917–18918`), and ignores *Snipe* Perfect-Timing vs Over-Channel release! | For a skill with $S$ stages, stage time $t_s$, recovery $t_{\text{rec}}$, cooldown $\text{CD}$, and damage $D(s)$: $T_{\text{use}}(s) = \max(s \cdot t_s + t_{\text{rec}},\; \text{CD})$, **Optimal Stage** $s^* = \arg\max_{1 \le s \le S} \frac{D(s)}{T_{\text{use}}(s)}$ (or max-hit $s = S$ when optimizing Ignite / burst!). |
| **Unleash Seals Cadence** (`SupportUnleash`, *Unleash* staff skill) | `offence.rs:1528–1573` ports PoB2's seal math—**including an actual PoB2 unit-mismatch bug on line 1558!** | **Bug (`offence.rs:1558, 1568`):** `f64::max(time_max, total_cast_speed * 1.1)` compares **seconds** (`time_max`) against **casts/second** (`total_cast_speed`) instead of `1.0 / total_cast_speed`! Also cannot model weaving another skill while seals recharge (`200%` of cast time per seal, max `2` seals, `-50% MORE` repeat dmg; `sup_int.lua:8444–8447`)! | Wait-for-$k$-seals ($k \in \{0,1,2\}$): $T(k) = \max(t_{\text{cast}},\; k \cdot t_{\text{seal}})$, damage $D(k) = D_0 \cdot (1 + k \cdot M_{\text{repeat}})$. In standalone mode, solve $k^* = \arg\max_k D(k)/T(k)$. In APL mode, casting a filler/setup skill while seals recharge makes seal buildup **free** (zero idle wait!). |
| **Combo Builders / Spenders** (*Tempest Bell*, *Siphoning Strike*, *Flicker*) | **Not modeled at all** in `pob2-calc` (`Combo` stack requirements ignored). | *Tempest Bell* (`act_int.lua:21121`) requires `4` Combo stacks built by melee Strikes before dropping; PoB2 evaluates it either as `0` DPS or unconstrained `1 / 0.5 s`! | Builder hit rate $r_B$ generates Combo at $r_B$ stacks/s. Spender requiring $C$ stacks has steady-state rate $R_{\text{spender}} = \min\!\left(\frac{1}{\text{CD}},\; \frac{r_B}{C + r_B \cdot t_{\text{spender}}}\right)$ and action share $\alpha_{\text{spender}} = R_{\text{spender}} \cdot t_{\text{spender}}$. |
| **Weapon Set Swap Time** | `Data/Misc.lua:206`: `base_weapon_swap_duration_ms = 0`! | PoE1 players/assumptions penalize swaps, while Druid *Shapeshift* has `ShapeshiftVisualsDurationPlayer = 1.2 s` (`Misc.lua:119`) and Crossbow ammo switch has `300 ms` (`Misc.lua:221`). | Set `swap_cost_s = 0.0` for standard Weapon Set I ↔ II swaps, `0.30 s` for crossbow ammo swaps, and `t_morph` only for explicit shapeshift transitions—charged accurately on state transitions! |

### 2.2 Plugging Directly into the Phase 10 Auto-Combo + Custom APL Engine (`CAP-08 §6.10`)

Every active skill in the build emits a normalized `SkillCadenceSpec`:

```rust
pub struct SkillCadenceSpec {
    pub cast_or_attack_time_s: f64,      // 1 / CastRate (before CD clamping!)
    pub cooldown_s: f64,                 // 0.0 if none
    pub stored_uses: u32,                // 1 default
    pub reload_cycle: Option<CrossbowCycle>, // { clip_size, fire_time, reload_time, ammo_switch_s: 0.30 }
    pub channel_stages: Option<ChannelSpec>, // { max_stages, time_per_stage, optimal_stage }
    pub unleash: Option<UnleashSpec>,        // { max_seals, seal_interval_s, repeat_mult }
    pub combo_cost: u32,                 // e.g. 4 for Tempest Bell
    pub combo_generated_per_hit: u32,    // e.g. 1 for Quarterstaff Strikes
    pub weapon_set: WeaponSet,           // Set1 | Set2 | Both (swap_time = 0.0 s)
    pub independent_actor: bool,         // true for persistent Minions / Totems (0 player action budget!)
    pub resources_per_use: ResourceCost, // Mana / Life / ES / Ward / Glory / Charges / Infusions
}
```

**Event-Driven Deterministic Timeline Evaluator (CAP-08 §6.10):**
Instead of fixed `dt` polling, step an exact priority queue of next-event timestamps (`player_free_at`, `cooldown_ready[i]`, `debuff_expires[d]`, `seal_gained[i]`, `flammability_window`, `minion_attack[m]`) over a deterministic fight window (e.g., `T = 30.0 s` boss cycle):
1. At each `player_free_at`, evaluate the Auto-Combo or Custom APL rules top-down; pick the first ready action whose cooldown, combo/charge/seal/resource requirements are met.
2. Advance `player_free_at += action.cast_time + transition_cost(prev_set, next_set, prev_ammo, next_ammo)` (0 ms for Weapon Set I↔II, 300 ms for Crossbow ammo switch).
3. Update deterministic state timers (Exposure, Curses, *Pain Offering*, Broken Armour, *Flame Wall*, *Tempest Bell* hit counter, Flammability buffer, Poise bars, Mana/Life/Ward pools) and look up DPS from memoized CAP-09 `Overlay` state keys (typically only `4–12` distinct buff/debuff combinations → **`< 1.5 ms` total**!).
4. Emit **Sustained Rotation DPS**, **6 s Burst Window DPS**, **Action-Time Budget Breakdown** (`%` spent on setup vs reload vs spender vs idle-OOM), and **Per-Skill Attribution** (*Direct DPS* vs *Enabled DPS*).

---

## 3. Resource Economy & Sustain Reality (Time-to-OOM, Remnants, Flasks, Spirit)

### 3.1 Why Peak APS DPS Actively Lies

Currently, `crates/pob2-calc/src/offence.rs:912–971` computes `ManaPerSecondCost` for a single active skill, and `crates/pob2-calc/src/recovery.rs:171–225` computes `ManaRegenRecovery`—**but the two are never reconciled into a net combat budget!**
- `overlay.rs:378` defines only 3 Red Flags: `["resist_uncapped", "attribute_unmet", "spirit_over_reserved"]`. A build spending `420 Mana/sec` with `95 Mana/sec` regen and `450` unreserved Mana goes **OOM in `1.38 seconds`**, yet `pob2-calc` happily celebrates its peak `6.5 APS` DPS with **zero warnings**!
- `recovery.rs:48–102` (`merge_flask_recovery`) ONLY counts flasks with `effect_not_removed_at_full` (`Enduring`-style), assigning **0/s** to standard PoE2 Life and Mana Flasks and ignoring charge generation entirely (`Data/Misc.lua:253`: `monster_base_flask_charges_percent_of_monster_power = 50`).
- All PoE2 **Remnant** and **Overflow** mechanics are completely absent: `Data/ModCache.lua:8477, 8490, 8560, 9330` leave every `"can Overflow"` line unparsed (`nil`), and `Mana Remnants` / `Life Remnants` / `Remnants of Kalguur` contribute **0 recovery** in PoB2 Lua and `pob2-calc`.

### 3.2 Concrete Sustained Resource Model (Mana, Life, ES, Runic Ward, Spirit)

For each spendable resource $X \in \{\text{Mana}, \text{Life}, \text{ES}, \text{Ward}\}$ under a given `TargetScenario`:

#### 1. Total Combat Drain Rate $C_X$ (per second)
$$C_X = \sum_{i \in \text{APL}} R_{\text{use},i} \cdot \text{Cost}_{X,i} + \sum_{j \in \text{Triggers}} R_{\text{trig},j} \cdot \text{Cost}_{X,j} + C_{\text{upkeep},X} + C_{\text{MoM},X}$$
- Includes **all active rotation skills**, **meta-triggered skills** (e.g. *Cast on Crit/Freeze/Shock* mana costs!), **ongoing percentage drains** (e.g. *Mana Tempest* `ManaPercentPerMinute = 60` = `1%/s` + scaling cost; `act_int.lua:15226`), and—when evaluating **Mind Over Matter** (`100%` damage taken from Mana before Life, `50% less Mana Recovery Rate`) under incoming boss chip—the incoming hit Mana drain $C_{\text{MoM}}$!
- Respects *Eldritch Battery* (`100%` ES → Mana, **Mana Costs Doubled**), *Blood Magic* / *Lifetap* (Mana → Life), and *Crossbow* reload-cycle cost timing.

#### 2. Total Combat Recovery Rate $R_X(\text{scenario})$ (per second)
$$R_X = R_{\text{regen},X} + R_{\text{leech},X} + R_{\text{recoup},X} + R_{\text{on\_hit},X} + R_{\text{on\_kill},X}(\text{scenario}) + R_{\text{flask\_sus},X}(\text{scenario}) + R_{\text{remnant},X}(\text{scenario})$$
- **Base Regen (`Character.ot:148`):** Inherent `240%/min` (**4.0%/s**) Mana regen × `(1 + INC) × MORE × ManaRecoveryRateMod` (halved by PoE2 MoM's `50% less Mana Recovery Rate`). Runic Ward: `300%/min` (**5.0%/s**, never breaks on hit).
- **Leech (`Data/Misc.lua:131`):** Bounded by PoE2's `EffectiveMaxDamageForLeech = 40,000` per hit, enemy leech resistance, and `Max<X>LeechRate` (`recovery.rs:148–162`).
- **Recoup:** $\text{Recoup\%}_X \cdot \text{DamageTakenPerSec}_{\text{scenario}}$ (zero in goldfishing, non-zero in Profile 2/4 combat!).
- **On-Hit / On-Kill:** $R_{\text{on\_hit}} = \text{GainOnHit}_X \cdot r_{\text{hits}}$; $R_{\text{on\_kill}} = \text{GainOnKill}_X \cdot \lambda_{\text{kills}}(\text{scenario})$ (strictly **`0`** in `SingleBoss`!).
- **Flasks (Sustained vs. Finite Boss Reserve):**
  - Sustained flask recovery: $R_{\text{flask\_sus},X} = \frac{q_{\text{passive}} + q_{\text{kills}}(\text{scenario})}{q_{\text{per\_use}}} \cdot V_{\text{use},X}$, where $q_{\text{passive}}$ is charges/s from passives/affixes/charms and $q_{\text{kills}} = 0$ on `SingleBoss`!
  - Finite burst flask reserve (for `TimeToOOM` on bosses): $B_{\text{flask},X} = \lfloor \frac{Q_{\max}}{q_{\text{per\_use}}} \rfloor \cdot V_{\text{use},X}$.

#### 3. PoE2 0.5.5 Remnant Mechanics Model (Client-Verified!)

> [!WARNING]
> **Critical 0.1 → 0.5 Correction on *Grim Feast*:** Many legacy 0.1 guides still describe *Grim Feast* as an Energy Shield Remnant generator (2× ES overflow). In PoE2 **0.5.5** (`Data/Skills/act_int.lua:11140–11234`), **Grim Feast was reworked into a Minion Revival skill** (`30 Spirit`, stores `35%` of reviving Minions' max Life on death in Presence into a `Grim Remnant`, capped at `66,124` Life at Lv20, consumed by *Grim Resurrection*). Do NOT model 0.5 *Grim Feast* as ES recovery! ES overflow in 0.5 comes from *Meditate* (Monk Invoker, `Data/Skills/other.lua:10955`) and specialized recovery sources, while **Runic Ward Remnants** come from **Remnants of Kalguur** (`Data/Skills/other.lua:MetaRemnantsOfKalguurPlayer`).

Exact verified 0.5.5 Remnant parameters:

| Remnant Skill (0.5.5 Data) | Spirit | Lv20 Base Value / Globe | Generation Trigger (`SingleBoss` vs. `PackClear`) | Overflow Cap | Remnant Duration |
|---|---|---|---|---|---|
| **Mana Remnants** (`act_int.lua:15087`) | `30` | `281` Mana (`+2`/qual) | **Boss:** Crit vs Ele-Ailment enemy, ICD **`2.0 s`** (`≤ 0.5/s`). **Pack:** `+ 25%` chance on killing Ele-Ailment enemy. | Up to **`2.0×`** max Mana | `8.0 s` |
| **Life Remnants** (`other.lua:10200`, Blood Mage) | `0` (Asc.) | `410` Life | **Boss:** On Hit vs enemy, ICD **`3.0 s`** (`≤ 0.333/s`). **Pack:** `+ 25%` (`+0.5%/qual`) chance on kill. | Up to **`1.5×`** max Life *(configurable per source)* | `8.0 s` |
| **Remnants of Kalguur** (`other.lua`, 0.5) | `30` | `205` Runic Ward | **Boss:** On Stun (`Heavy/Light Stun` cadence). **Pack:** `+ 25%` chance on kill. | Up to **`2.0×`** max Ward | `8.0 s` |
| **Sanguine Revelry** (`other.lua`) | `30` | Rage + Life scaled by current Rage | **Boss:** Hit Bleeding enemy (ICD). **Pack:** Kill Bleeding enemy. | Life recovery (non-overflow) | `8.0 s` |
| **Grim Feast** (`act_int.lua:11140`, 0.5 Rework) | `30` | `35%` dead reviving Minion max Life (cap `66,124`) | `100%` on reviving Minion death in Presence (`4 m` base) → fuels *Grim Resurrection* (NOT player ES!). | N/A (stored minion Life pool) | `8.0 s` |

**Deterministic Remnant Recovery Formula:**
$$g_{\text{boss}} = \min\!\left(\frac{1}{\text{ICD}},\; r_{\text{trigger\_hits}} \cdot p_{\text{cond}}\right), \qquad g_{\text{pack}} = g_{\text{boss}} + p_{\text{kill}} \cdot \lambda_{\text{kills}} \cdot p_{\text{cond}}$$
$$R_{\text{remnant},X}(\text{scenario}) = g_{\text{scenario}} \cdot V_{\text{globe}} \cdot (1 + M_{\text{potency}}) \cdot \eta_{\text{pickup}}$$
where $M_{\text{potency}}$ scales with *Remnant Potency I/II/III* (`+20%` / `+40%` effect, `sup_str.lua`) and $\eta_{\text{pickup}} \in [0, 1]$ models deterministic pickup cadence (defaults: `0.75` Melee / `0.45` Ranged, boosted by *Harmonic Remnants I/II* / *Magnetic Remnants* `+35%` pickup range and `+chance` for extra remnant). When $R_{\text{remnant},X} > C_X - R_{\text{base},X}$ in `PackClear`, the steady-state starting pool rises to $\min(\text{Max}_X \cdot M_{\text{overflow}},\; \text{Max}_X + \text{surplus} \cdot 8\text{ s})$, giving a genuine starting Overflow buffer for `TimeToOOM` and `MaxHit`!

### 3.3 Mandatory New Outputs & Red-Flag Constraint Gate

Add these outputs to `pob2-calc` (`CAP-08` & `CAP-11`) and extend `overlay.rs:378` `RED_FLAG_CODES`:

1. **`NetManaRate`** (`R_mana(scenario) - C_mana`) and **`NetLifeRate`** (for Blood Mage / *Lifetap* / *Vaal Pact*).
2. **`TimeToOOM`** (seconds, reported **both** `no_flask` and `with_boss_flasks`):
   $$T_{\text{OOM}} = \begin{cases} \infty & R_X \ge C_X \\ \dfrac{\text{Pool}_{\text{unreserved},X} \cdot M_{\text{start\_overflow}} + B_{\text{flask},X}}{C_X - R_X} & R_X < C_X \end{cases}$$
3. **`SustainableDPS`** (effective steady-state DPS throttled by real resource budget):
   $$\text{DutyCycle}_X = \text{clamp}\!\left(\frac{R_X}{C_X},\; 0,\; 1\right), \qquad \text{SustainableDPS} = \text{PeakDPS} \cdot \min_{X \in \text{spent}} \text{DutyCycle}_X$$
   *(Plus `BurstDPS_BeforeOOM = PeakDPS` over `[0, TimeToOOM]` so builds see clearly: "650k Peak DPS for 1.4 s, then 148k Sustainable DPS"!)*
4. **New Red Flag: `resource_deficit`** (added alongside `resist_uncapped`, `attribute_unmet`, `spirit_over_reserved` in `overlay.rs:378`):
   - **`Error` (Hard Fail):** `TimeToOOM_no_flask < 4.0 s` on `SingleBoss` **OR** `SustainableDPS / PeakDPS < 0.75` **OR** single-use `ManaCost > ManaUnreserved` (`unusable_skill`).
   - **`Warning`:** `4.0 s <= TimeToOOM_no_flask < 12.0 s` on `SingleBoss`, or sustain relies solely on finite boss flask charges (`TimeToOOM_no_flask < 12 s` while `TimeToOOM_with_flasks >= 12 s`).

---

## 4. The PoE2 Survivability Roller Coaster (Replacing Single-Number PoB1 `TotalEHP`)

### 4.1 Why PoB1's Single-Scalar `TotalEHP` Actively Misleads PoE2 Players

Inspecting `crates/pob2-calc/src/ehp.rs:497–585` and `1443–1550` (our exact parity port of `CalcDefence.lua`) exposes **four structural flaws** inherited straight from PoB1:

1. **Harmonic Mixing of Orthogonal Defence Layers (`ehp.rs:1514, 1548–1550`):**
   ```rust
   damage[i] = taken_hit[i] * (block_effect * suppression_effect * deflect_multi * (1.0 - avoid / 100.0));
   total_hits = NumberOfMitigatedDamagingHits / (1.0 - ConfiguredNotHitChance / 100.0);
   TotalEHP = total_hits * total_enemy_damage_in;
   ```
   Multiplying Evasion, 50% Block, and 40%-DR Deflect into a single scalar creates massive illusions: a **1,800 Life** Deadeye with `90%` Evasion, `50%` Block, and `90%` Deflect (`0.64×` expected) displays **`TotalEHP > 56,000`**, yet dies **100% of the time** to any `2,000`-damage red-flash boss slam (where `Evasion = 0%`, `Block = 0%`, and `10%` of slams don't even Deflect)!
2. **Zero Time Dimension — Invisible ES Recharge Interruption:**
   `number_of_hits_to_die` (`ehp.rs:490`) has **no concept of `hits/sec`**. It never checks `BaseShieldRegenCooldownTimeMs = 4000 ms` (`Data/Misc.lua:104`). In PoE2, **every single hit (or DoT tick) that deals damage resets the 4.0 s ES recharge delay**—even a `20%` blocked hit through Warbringer's *Turtle Charm*! Under pack swarm pressure (`10–15 hits/s`), an ES character's advertised `1,500/s` ES Recharge drops to **`0/s`**, whereas **Runic Ward's `5%/s` regen NEVER interrupts on hit**!
3. **PoE1 Expedition Ward Ghost Bug (`ehp.rs:497–498`):**
   ```rust
   if din.cycles > 1.0 {
       pools.ward = 0.0;
   }
   ```
   Inherited verbatim from PoE1's breaking Expedition Ward (`CalcDefence.lua`)! In PoE2 0.5, **Runic Ward NEVER breaks on hit** and regenerates continuously at `5%/s` below 1 Life. Zeroing `pools.ward` on recursive multi-hit cycles undervalues Runic Ward in multi-hit EHP!
4. **Hidden DoT & Chaos Vulnerability:**
   `TotalEHP` evaluates hits by default, hiding the lethal PoE2 triple threat on DoTs: `Evasion = Block = Deflect = Armour = 0%`, **Chaos deals `2×` damage to ES**, and **Poison bypasses ES completely** (`100%` straight to Life unless *Chaos Inoculation* or 0.5 *Decree of Loyalty*).

---

### 4.2 Concrete 4-Profile PoE2 Survival Matrix (Deterministic Analytical Math, `< 0.5 ms`)

Replace the headline `TotalEHP` scalar in PoE2-Native / Scorecard mode with a **4-Profile Survival Matrix**. Every profile is **100% deterministic** (zero RNG, bit-identical across runs), runs in `< 100 µs` each (total `< 0.5 ms`), and returns full breakdown provenance.

Let the build's ordered hit/DoT pools be `P_full = { aegis, sorcery_ward, es, mana_mom, life, runic_ward }`, resolved via `reduce_pools_by_damage` (`ehp.rs:316–443`) using PoE2's exact depletion stack:
$$\text{Allies/Aegis/SorceryWard} \;\longrightarrow\; \text{ES}\;(\text{Chaos } 2\times) \;\longrightarrow\; \text{Mana (MoM 100\%)} \;\longrightarrow\; \text{Life to 1} \;\longrightarrow\; \text{Runic Ward} \;\longrightarrow\; \text{Final 1 Life (Death)}$$

---

#### Profile 1: Boss Red-Flash One-Shot Slam (`RedFlashSlam`)
*Tests pure single-hit survival against telegraphed pinnacle boss slams (e.g. Arbiter / Xesht / Olroth).*

- **Forced Mechanics Overrides:**
  - `Evasion = 0%`, `Block = 0%` (red-flash attacks are unevadable and unblockable).
  - **Armour DR Collapse:** Evaluated at the **actual slam magnitude** $D_{\text{raw}}$ (NOT small chip damage!):
    $$\text{DR}_{\text{phys}}(D_{\text{raw}}) = \min\!\left(\frac{A}{A + 10 \cdot D_{\text{raw}}},\; 0.90\right), \qquad \text{DR}_{\text{ele}}(D_{\text{raw}}) = \min\!\left(\frac{A_{\text{ele}}}{A_{\text{ele}} + 10 \cdot D_{\text{raw}}(1 - r_{\text{ele}})},\; 0.90\right)$$
  - **Deflect Dual-Bound (Never Average Deflect into Max Hit!):** Because `DeflectionChanceCap = 95%` (`Misc.lua` / `defence.rs:49`), a build can NEVER guarantee Deflect (`100%` is unreachable). Solve `max_hit` **twice**:
    1. **`GuaranteedMaxHit[type]`** (`Deflect = 0%`): largest raw hit survived with `100%` certainty (`1.0×` damage).
    2. **`DeflectedMaxHit[type]`** (`Deflect = 40%` base): largest raw hit survived when Deflect triggers (`0.60×` damage).
    3. **`RedFlashOneShotRisk(D_bench)`:**
       - `0%` if $D_{\text{bench}} \le \text{GuaranteedMaxHit}$
       - $1 - p_{\text{deflect}}$ (e.g. `5%` at 95% Deflect) if $\text{GuaranteedMaxHit} < D_{\text{bench}} \le \text{DeflectedMaxHit}$
       - `100%` if $D_{\text{bench}} > \text{DeflectedMaxHit}$
- **Key Outputs:** `RedFlashMaxHit.{Phys,Fire,Cold,Light,Chaos}` (Guaranteed + Deflected), `RedFlashWeakestType`, `RedFlashMargin = GuaranteedMaxHit / BenchmarkSlam`, `RedFlashOneShotRisk`.

---

#### Profile 2: Rapid Pack Swarm — Multi-Hit Roller Coaster (`PackSwarm`)
*Tests sustained multi-hit mitigation, avoidance entropy, burst spike survival, and **ES Recharge Interruption** under dense mapping pressure (default preset: $\lambda_{\text{in}} = 12\text{ hits/s}$ of $D_{\text{raw}} = 0.45 \times \text{monsterDamage}[\text{lvl}]$ mixed Phys/Ele).*

- **Exact Analytical Evasion Entropy & Block/Deflect Flow:**
  - Monster hit chance vs player (`CAP-08 §6.5`): $h_{\text{ev}} = \text{clamp}\!\left(1 - \frac{0.95 \cdot E}{E + 4 \cdot A_{\text{mon}}},\; 0.05,\; 1.00\right)$.
  - Because PoE2 Evasion is **entropy-based**, landed hits arrive at an exact deterministic cadence:
    $$\lambda_{\text{ev}} = \lambda_{\text{in}} \cdot h_{\text{ev}}, \qquad \Delta t_{\text{ev}} = \frac{1}{\lambda_{\text{ev}}}$$
  - Block (`B <= 0.50`, or `<= 0.75` with *Turtle Charm* where `b_taken = 0.20`, else `b_taken = 0.0`):
    - Full-negation block chance $B_{\text{full}} = B \cdot \mathbb{I}[b_{\text{taken}} == 0]$.
    - Expected block damage multiplier $M_{\text{block}} = (1 - B) + B \cdot b_{\text{taken}}$.
  - Deflect (`p_defl <= 0.95`, reduction `d_defl = 0.40`): expected multiplier $M_{\text{defl}} = 1 - p_{\text{defl}} \cdot d_{\text{defl}}$.
  - Mitigated damage per unblocked/undeflected hit: $D_{\text{mit}}$ (Armour shines here because $D_{\text{raw}}$ is small, pushing $A/(A+10 D_{\text{raw}})$ high!).
  - **Mean Swarm Incoming DPS:**
    $$\text{DPS}_{\text{swarm}} = \lambda_{\text{ev}} \cdot M_{\text{block}} \cdot M_{\text{defl}} \cdot D_{\text{mit}}$$
- **Exact ES Recharge Interruption Criterion:**
  - Mean interval between hits that deal `> 0` damage:
    $$\Delta t_{\text{hit\_dmg}} = \frac{1}{\lambda_{\text{ev}} \cdot (1 - B_{\text{full}})}$$
    *(Note: *Turtle Charm* blocked hits deal `20%` damage, so $B_{\text{full}} = 0$ — they STILL interrupt ES Recharge!)*
  - Let $T_{\text{delay}} = \text{EnergyShieldRechargeDelay}$ (`4.0 s` base / `(1 + FasterStart/100)`).
  - Under deterministic entropy spacing, ES Recharge is **completely suppressed** whenever $\Delta t_{\text{hit\_dmg}} < T_{\text{delay}}$ (unless *Wicked Ward* / uninterruptible flag is active):
    $$R_{\text{ES\_recharge,swarm}} = \begin{cases} 0 & \Delta t_{\text{hit\_dmg}} < T_{\text{delay}} \text{ and not uninterruptible} \\ R_{\text{ES\_recharge}} \cdot \dfrac{\Delta t_{\text{hit\_dmg}} - T_{\text{delay}}}{\Delta t_{\text{hit\_dmg}}} & \Delta t_{\text{hit\_dmg}} \ge T_{\text{delay}} \end{cases}$$
  - **Runic Ward Contrast:** `R_ward_swarm = Ward * 0.05 * WardRegenMod + lambda_ev * B * WardOnBlock` — **NEVER interrupted!**
  - **Active Swarm Recovery:**
    $$R_{\text{swarm}} = R_{\text{life\_regen}} + R_{\text{life\_leech}} + R_{\text{ES\_regen/leech/ZO}} + R_{\text{ES\_recharge,swarm}} + R_{\text{ward\_swarm}} + R_{\text{recoup}}(\text{DPS}_{\text{swarm}}) + \lambda_{\text{ev}} \cdot B \cdot G_{\text{on\_block}} + R_{\text{remnants}}(\text{PackClear})$$
- **Deterministic Roller-Coaster Spike Check (1-Second Bad-Luck Window):**
  Even if $R_{\text{swarm}} \ge \text{DPS}_{\text{swarm}}$ on average, Evasion/Block/Deflect builds die to short **unlucky streaks**. Compute the exact deterministic 99th-percentile ($p_{99}$) unblocked/undeflected hit count $k_{99}$ out of $n = \lceil \lambda_{\text{ev}} \cdot 1.0\text{ s} \rceil$ hits via the closed-form Binomial inverse CDF (or exact finite sum over $0..n$ since $n \le 20$ takes `< 2 µs`!):
  $$D_{\text{spike,1s}} = k_{99} \cdot D_{\text{mit}}, \qquad \text{SwarmRollerCoasterRisk} = \frac{D_{\text{spike,1s}} - R_{\text{swarm}} \cdot 1.0}{\text{TotalHitPool}}$$
- **Key Outputs:** `SwarmIncomingDPS`, `SwarmActiveRecovery`, `SwarmNetSustain`, `SwarmTimeToDie` ($\infty$ if Net $\ge 0$, else $\text{Pool} / (-\text{Net})$), `EsRechargeActiveInSwarm: bool`, `SwarmSpikeRatio1s`.

---

#### Profile 3: Sustained DoT / Ground Degen / Chaos Profile (`SustainedDoT`)
*Tests survival against Burning/Chilled/Shocked Ground, Caustic Chaos Ground, Poison, and Bleed.*

- **Forced Mechanics Overrides:**
  - `Evasion = 0%`, `Block = 0%`, `Deflect = 0%`, `Armour = 0%`.
  - **ES Recharge = `0/s`** (continuous damage interrupts recharge every server tick unless uninterruptible!).
- **Four Separate Sub-Channels (Never Averaged!):**
  1. **Elemental Ground DoT (Fire/Cold/Light):** Mitigated by `(1 - Res) * DotTakenMult`. Depletes `ES (1×) → MoM → Life → Runic Ward`.
     $$\text{Pool}_{\text{EleDoT}} = \text{ES} + \text{MoM\_eff} + \text{Life} + \text{Ward}, \qquad \text{TTD}_{\text{EleDoT}} = \frac{\text{Pool}_{\text{EleDoT}}}{\max(0,\; D_{\text{raw}}(1 - r_{\text{ele}})M_{\text{dot}} - R_{\text{dot\_active}})}$$
  2. **Non-Poison Chaos DoT (e.g. Caustic Ground):** **Deals `2×` damage to ES** (`ChaosNotDoubleESDamage` exception)!
     $$\text{Pool}_{\text{ChaosDoT}} = \frac{\text{ES}}{2} + \text{MoM\_eff} + \text{Life} + \text{Ward}$$
  3. **Poison DoT (Bypasses ES Completely):** Ignores ES (`0` contribution unless *CI* or 0.5 *Decree of Loyalty* `"Damage over Time cannot bypass your Energy Shield"`). Depletes `MoM (if applies) → Life → Runic Ward` directly!
     $$\text{Pool}_{\text{Poison}} = \text{Life} + \text{Ward} \quad (\text{or } \infty \text{ if CI})$$
  4. **Bleed DoT (Player Rule):** Targets Life (+ Ward below 1 Life); `1×` while moving (`Character.ot:243`: `no_extra_bleeding_damage_while_moving = 1`), `2×` if Aggravated (`CI` is immune to Bleeding in PoE2!).
- **Key Outputs:** `DoT_MaxSurvivableDPS.{Ele,Chaos,Poison,Bleed}` (steady-state `R_active / taken_mult`), `DoT_TimeToDie.{Ele,Chaos,Poison,Bleed}` against benchmark endgame degen (`1,000` raw/s Ele, `500` raw/s Chaos/Poison/Bleed).

---

#### Profile 4: Mixed Pinnacle Boss Fight — Chip + Periodic Slam + Degen (`PinnacleBossCycle`)
*Answers the single most important real-world PoE2 bossing question: **"If I survive Red-Flash Slam #1, can I recover before Slam #2 lands in $T_{\text{slam}}$ seconds while taking boss chip & ground degen?"***

- **Preset Parameters (Configurable in CAP-10):**
  - Continuous chip stream: $\lambda_{\text{chip}} = 2.0\text{ hits/s}$ of $D_{\text{chip}}$ (evadable/blockable/deflectable; **tests ES recharge interruption during bossing!**).
  - Background arena degen: $D_{\text{degen}}$ (e.g. `250/s` Ele/Chaos).
  - Periodic Red-Flash Slam: $D_{\text{slam}}$ (unevadable/unblockable, undeflected worst-case) every $T_{\text{slam}} = 4.0\text{ s}$ (or `6.0 s` standard boss).
- **Exact Deterministic 2-Slam Cycle Solver (Per-Pool Tracking!):**
  1. **Slam #1 Impact:** `P1 = reduce_pools_by_damage(P_full, D_slam_mit)`.
     - If `P1.life <= 0`: `SurvivableSlamsInRow = 0`, `BossCycleStable = false` (instant 1-shot!).
  2. **Recovery Window $[0, T_{\text{slam}}]$ under Chip + Degen:**
     - Compute ES recharge active fraction during window: if $\Delta t_{\text{chip\_dmg}} < T_{\text{delay}}$ OR $D_{\text{degen}} > 0$, `R_es_recharge = 0/s`! (If $D_{\text{degen}} == 0$ and $\Delta t_{\text{chip\_dmg}} > T_{\text{delay}}$, recharge runs for $T_{\text{slam}} - T_{\text{delay}}$ seconds.)
     - Compute per-pool net recovery over $T_{\text{slam}}$ (including `Life/Mana` leech, regen, recoup of Slam #1 + chip, `5%/s` Runic Ward regen, and Life/Mana Flask recovery rate over $T_{\text{slam}}$):
       $$\Delta P_{\text{rec}}[q] = \left(R_{\text{active}}[q] - \text{DPS}_{\text{chip+degen}}[q]\right) \cdot T_{\text{slam}}, \qquad q \in \{\text{ES}, \text{Mana}, \text{Life}, \text{Ward}\}$$
     - Update pools before Slam #2: $P_2[q] = \text{clamp}(P_1[q] + \Delta P_{\text{rec}}[q],\; 0,\; P_{\text{full}}[q])$.
  3. **Slam #2 Impact & Stability:**
     - `P_after_2 = reduce_pools_by_damage(P2, D_slam_mit)`.
     - **Slam Recovery Time:** $T_{\text{recover}} = \max_q \frac{P_{\text{full}}[q] - P_1[q]}{\max(10^{-6},\; R_{\text{active}}[q] - \text{DPS}_{\text{chip+degen}}[q])}$.
     - **Cycle-Stable Criterion:** `BossCycleStable = (P_after_2.life > 0) && (T_recover <= T_slam)` (can sustain indefinite slam cycles without depleting flasks!).
     - **Survivable Slams in a Row:** Exact count $k \ge 1$ iterating $P_{n+1} = \text{recover}(\text{slam}(P_n), T_{\text{slam}})$ until `life <= 0` (capped at `10`, `< 5 µs`!).
- **Key Outputs:** `BossCycleStable: bool`, `SlamRecoveryTime_s`, `SurvivableSlamsInRow`, `LifeBeforeSlam2Pct`, `EsBeforeSlam2Pct`, `EsRechargeInterruptedByBoss: bool`.

> [!TIP]
> **5-Dimension Scorecard Integration (`overlay.rs:381`):** Replace the single misleading `TotalEHP` metric in the `ehp` scorecard dimension with the 4-Profile headline tuple: `RedFlashWeakestMaxHit`, `SwarmTimeToDie`, `DoT_WeakestTimeToDie`, and `BossSlamRecoveryTime_s`, plus add a new Red Flag `oneshot_vulnerable` / `dot_collapse` when `RedFlashMargin < 1.0` or `EsRechargeActiveInSwarm == false && SwarmNetSustain < 0`!

---

## 5. PoB1 Noise Elimination Checklist

Concise audit of the **12 highest-impact PoB1 assumptions/artifacts** still lurking in PoB2's Lua engine (`vendor/PathOfBuilding-PoE2/`) and our current `pob2-calc` parity port, mapped to concrete Phase 8 (purge) and Phase 10 (upgrade) actions:

| # | PoB1 Leftover / False Assumption | Where It Lurks Today (PoB2 Lua & `pob2-calc`) | Verified PoE2 0.5.5 Ground Truth | Engine Plan (Phase 8 / Phase 10) |
|---|---|---|---|---|
| 1 | **Separate `SpellBlockChance` & 90% Block Cap** | `ehp.rs:1453, 1468` (`EffectiveSpellBlockChance`, `EnergyShieldOnSpellBlock`), `defence.rs:5`, `CAP-11:123` | Unified Block across attacks & spells (210° arc, all non-red-flash hits); **50% base cap** (`Character.ot:151`), `75%` w/ *Turtle Charm* (`20%` taken). | **Phase 8:** Purge `SpellBlockChance` / `EnergyShieldOnSpellBlock` from calc & summary; keep XML alias quarantined only if needed. |
| 2 | **Spell Suppression, Spell Dodge & `Acrobatics`** | `ehp.rs:1150, 1473–1487` (`SpellSuppression*`, `LifeOnSuppress`, `EnergyShieldOnSuppress`) | Completely removed in PoE2 (`0` *Acrobatics* nodes in `0_5/tree.lua`); replaced by **0.3+ all-hit Evasion** (`can_evade_spells = 1`) + **Deflect** (`40%` DR, `95%` cap). | **Phase 8:** Purge all `SpellSuppression*` / `SpellDodge*` branches from `defence.rs` & `ehp.rs`. |
| 3 | **Vaal Active Gems & `VaalArcticArmour`** | `ehp.rs:506, 512, 1409–1412`, `offence.rs:1757` (`VaalStoredUses`), `CAP-06` (`Soul` cost) | Zero Vaal active gems in PoE2 0.5; Vaal = gem corruption, Soul Cores, Vaal Temple, *Vaal Pact*. | **Phase 8:** Strip `VaalArcticArmour*`, `VaalStoredUses`, `Soul` cost branches (keep gem corruption). |
| 4 | **PoE1 Breaking Ward (`pools.ward = 0` on multi-hit)** | `ehp.rs:497–498` (`if din.cycles > 1.0 { pools.ward = 0.0; }`) | **Runic Ward (0.5)** sits below 1 Life, **NEVER breaks on hit**, and regens continuously at `5%/s` (`300%/min`). | **Phase 8 (`oracle_bug`) & Phase 10:** Fix multi-hit Ward persistence & continuous `5%/s` regen in 4-Profile Survival Matrix! |
| 5 | **PoE1 Impale `0.1` Fallback Constant** | `vendor/.../Modules/Data.lua:276` (`ImpaleStoredDamageBase = 0.1`); `ailments.rs:628–630` (`unsupported`) | PoE2 Impale Extract loop: **`30%` stored (`0.3`)**, **60 max stacks**, infinite duration, extracted by subsequent Attack Hit (`Misc.lua:101–102`). | **Phase 7/8:** Implement `0.3`/60 Extract model in `pob2-calc` & log `Data.lua:276` in `CAP-12` `oracle_bug` registry. |
| 6 | **PoE1 Single-Hit Ignite Chance & Shock `pow(0.4)`** | `Data/ModCache.lua:1836` (`Flammability → EnemyIgniteChance`), `ailments.rs:54–56, 519–543` | Ignite uses **cumulative Flammability** (`8 s` monster / `4 s` player, `100%` threshold, non-hit `0.8×` at `50%`); Shock is flat **`20%`** base × `AilmentMagnitude`. | **Phase 8:** Remove dead `shock_effect` `pow(0.4)` helper. **Phase 10:** Implement cumulative Flammability `TimeToIgnite` & uptime! |
| 7 | **PoE1 `EnemyStunThreshold` Instead of Light/Heavy Stun** | `ailments.rs:624–627`, `ehp.rs:1174–1220` | PoE2 separates **Light Stun** (`min 15%`, `ratioScale 58`, `+50%` melee/phys, `500 ms`) from **Heavy Stun** poise bar (`0.58` scale, `3.0 s`, `+500%` / `16.5 s` escalation). | **Phase 10:** Add Light Stun interrupt chance + Heavy Stun/Freeze/Electrocute/Pin cycle uptime & escalation math. |
| 8 | **Unleash `max(time_max, total_cast_speed * 1.1)` Unit Bug** | `offence.rs:1558, 1568` (ported verbatim from PoB2 `CalcOffence.lua`) | Compares seconds (`time_max`) to casts/sec (`total_cast_speed`) instead of `1.0 / total_cast_speed` (seconds/cast)! | **Phase 7/8:** Log in `CAP-12` `oracle_bug` registry; fix in PoE2-Native / Phase 10 APL seal-weaving model. |
| 9 | **Static 100%-Uptime Buff Checkboxes & Vacuum Skill Eval** | `CAP-10` static toggles (`Flame Wall`, Exposure, Broken Armour, Offerings, *Tempest Bell* ignored) | PoE2 is combo-centric: setup skills cost player action time (or `0 ms` Weapon Set II swap + cast time, `300 ms` crossbow ammo switch) and consume/produce states. | **Phase 10 (`CAP-08 §6.10`):** Auto-Combo Producer→Consumer graph + deterministic Custom APL timeline with true combo attribution! |
| 10 | **Single-Scalar `TotalEHP` Ignoring Red-Flash & ES Interruption** | `ehp.rs:1443–1550` (harmonic scalar mixing Evasion, Block, Deflect, Armour; zero time dimension) | Red-flash boss slams bypass Evasion & Block (`0%`); multi-hit swarms & DoTs reset `4.0 s` ES Recharge to **`0/s`**; Chaos deals `2×` to ES; Poison bypasses ES. | **Phase 10:** Ship the deterministic **4-Profile PoE2 Survival Matrix** (`RedFlashSlam`, `PackSwarm`, `SustainedDoT`, `PinnacleBossCycle`). |
| 11 | **Ignoring OOM, Flask Charges, Remnants & Overflow** | `offence.rs:912` vs `recovery.rs:48, 171` disconnected; `ModCache.lua:8477–9330` unparsed; `overlay.rs:378` lacks OOM Red Flag | Peak APS is fake if `NetManaRate < 0`; PoE2 has **2 Flask slots** only, plus **Mana Remnants** / **Life Remnants** / **Remnants of Kalguur** with Overflow (`1.5–2.0×`) and boss-vs-pack drop gaps. | **Phase 10:** Add Sustained Resource Model (`TimeToOOM`, `SustainableDPS`, `resource_deficit` Red Flag, verified 0.5.5 Remnants & Overflow). |
| 12 | **Utility Flasks, Cluster Jewels, Masteries, Pantheons, Bandits, Mines/Brands** | `recovery.rs:91–93` (`MagicUtilityFlaskEffect`), `offence.rs:929, 1711` (`Mine`), `pob2-pack` (`cluster_jewels`, `pantheons`), `pob2-tree` (`mastery_effects`) | Confirmed **PoE1-Only** (`0` Utility Flasks, `0` Cluster sockets, `0` Masteries, `0` Mine/Brand player gems in 0.5). **Preserve:** `Runic Ward`, `PoE2 Mageblood` (14-Legacy), and `TrapTool` (1.0 Shadow)! | **Phase 8:** Complete PoE1 purge per `docs/POE2-MECHANICS-ENCYCLOPEDIA.md §7–8` while strictly preserving `Runic Ward`, `PoE2 Mageblood`, and 1.0 `TrapTool`. |

---

## 6. Recommended Phase 10 Implementation Order (Highest Player-Value First)

1. **P10.1 — Resource Economy & `resource_deficit` Red Flag (`< 1 day`):** Wire `NetManaRate` / `NetLifeRate`, `TimeToOOM`, `SustainableDPS`, boss-vs-pack Flask charge sustain, and verified 0.5.5 Remnants (`Mana Remnants`, `Life Remnants`, `Remnants of Kalguur` + Overflow) into `pob2-calc` & `overlay.rs` Red Flags.
2. **P10.2 — 4-Profile PoE2 Survival Matrix (`2–3 days`):** Implement deterministic `RedFlashSlam`, `PackSwarm` (with exact ES recharge interruption & `k_99` roller-coaster check), `SustainedDoT` (Ele / `2×` Chaos-ES / ES-bypassing Poison / Bleed), and `PinnacleBossCycle` (2-slam recovery stability) — zero RNG, `< 0.5 ms`, feeding the 5-Dimension Scorecard.
3. **P10.3 — Cumulative Flammability, Poise Cycle Uptime & `TargetScenario` / `HitGeometry` (`2–3 days`):** Replace static 1-hit Ignite chance with cumulative 8 s Flammability (`TimeToIgnite`, ramp uptime), add Light Stun + Freeze/Electrocute/Pin/Heavy Stun escalation cycle uptime, and ship `TargetScenario` (`SingleBoss` / `BossPlusAdds` / `PackClear`) + data-driven `HitGeometry` so *Multishot*, *Chain*, *Fork*, *Ricochet*, *Payload*, *Spell Cascade*, and *Tempest Bell* stop looking like DPS losses.
4. **P10.4 — Event-Driven Auto-Combo + Custom APL Timeline (`CAP-08 §6.10`, `4–5 days`):** Unify cooldown multi-charges, crossbow clip/reload/300 ms ammo-switch, optimal channel stage release, fixed Unleash seal weaving, Combo builder→spender loops (*Tempest Bell*), and `0 ms` Weapon Set II debuff casting into one deterministic priority-queue evaluator with CAP-09 `Overlay` memoization and per-skill combo attribution.
