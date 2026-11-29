//! PoE2-Native 4-Profile Survival Matrix (`CAP-08 §6.11`, Phase 10).
//!
//! Replaces reliance on a single PoB1 harmonic `TotalEHP` scalar with four strictly deterministic
//! (`< 0.5 ms`, zero RNG) PoE2 survival profiles:
//! 1. [`RedFlashSlamReport`]: unevadable/unblockable boss slams, Armour DR collapse at slam scale,
//!    dual-bound Deflect (`GuaranteedMaxHit` vs `DeflectedMaxHit` + `OneShotRisk`, never averaged),
//!    and exact `0.5` pool depletion (`Aegis/SorceryWard -> ES (Chaos 2x) -> MoM -> Life to 1 ->
//!    Runic Ward -> 1 Life`).
//! 2. [`PackSwarmReport`]: entropy-paced multi-hit swarm, 50% Block / Deflect / Armour mitigation,
//!    exact **ES Recharge Interruption** (`dt_hit_dmg < 4.0 s -> ESRecharge = 0/s`, incl. Turtle
//!    Charm 20% blocked chip, contrasted against uninterruptible `5%/s` Runic Ward), and closed-form
//!    99th-percentile 1-second burst spike (`swarm_roller_coaster_risk`).
//! 3. [`SustainedDoTReport`]: zero hit avoidance (`Evasion = Block = Deflect = Armour = ESRecharge = 0`),
//!    split cleanly across 4 separate channels: Elemental Ground (`1x` ES), Non-Poison Chaos (`2x` ES),
//!    Poison (`100%` ES bypass unless CI / Decree of Loyalty), and Bleed (`1x` moving on players,
//!    `2x` Aggravated, CI immune).
//! 4. [`PinnacleBossCycleReport`]: continuous chip + degen + periodic Red-Flash Slams every
//!    `T_slam` seconds (`4 s` / `6 s`) -> `boss_cycle_stable`, `slam_recovery_time_s`, and
//!    `survivable_slams_in_row`.

use serde::{Deserialize, Serialize};

use crate::constants::{CombatData, GameData};
use crate::ehp::{armour_reduction_f, DMG_TYPES};
use crate::phase2::Phase2Evaluation;

const PHYS: usize = 0;
const LIGHTNING: usize = 1;
const COLD: usize = 2;
const FIRE: usize = 3;
const CHAOS: usize = 4;

/// Sanitize a floating-point value for JSON wire safety: non-finite values (`inf`, `-inf`, `NaN`)
/// become `None` (immune / unbounded) so `serde_json` round-trips never fail deserializing `null`.
// @spec CAP-08#6.11
#[inline]
fn finite_opt(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// Configurable parameters for the 4-Profile PoE2 Survival Matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurvivalConfig {
    /// Enemy level (defaults to evaluation config enemy level, min 82 for pinnacle benchmarks).
    pub enemy_level: f64,
    /// Benchmark Red-Flash slam raw damage multiplier over base monster hit damage (default `2.5`).
    pub slam_damage_mult: f64,
    /// Optional explicit raw Red-Flash slam damage override (bypasses monster table scaling).
    pub slam_raw_override: Option<f64>,
    /// Interval between pinnacle boss Red-Flash slams in seconds (default `4.0`).
    pub slam_interval_s: f64,
    /// Swarm incoming raw hit rate (hits/s, default `12.0`).
    pub swarm_hits_per_sec: f64,
    /// Swarm raw hit damage as a fraction of monster table hit damage (default `0.45`).
    pub swarm_hit_scale: f64,
    /// Benchmark Elemental Ground DoT raw DPS (default `1000.0`).
    pub dot_ele_raw_dps: f64,
    /// Benchmark Chaos / Poison / Bleed DoT raw DPS (default `500.0`).
    pub dot_chaos_poison_bleed_raw_dps: f64,
    /// Pinnacle boss continuous chip stream rate (hits/s, default `2.0`).
    pub boss_chip_hits_per_sec: f64,
    /// Pinnacle boss chip hit raw damage scale relative to monster damage (default `0.60`).
    pub boss_chip_scale: f64,
    /// Pinnacle boss arena background degen raw DPS (default `250.0`).
    pub boss_degen_raw_dps: f64,
    /// Optional remnant pack-clear life/es/ward recovery/s injected from `resources.rs`.
    pub pack_remnant_recovery_per_sec: f64,
    /// Optional boss-cycle life/ward/mana flask recovery/s injected from `resources.rs`.
    pub boss_flask_recovery_per_sec: f64,
}

impl Default for SurvivalConfig {
    // @spec CAP-08#6.11
    fn default() -> Self {
        Self {
            enemy_level: 82.0,
            slam_damage_mult: 2.5,
            slam_raw_override: None,
            slam_interval_s: 4.0,
            swarm_hits_per_sec: 12.0,
            swarm_hit_scale: 0.45,
            dot_ele_raw_dps: 1000.0,
            dot_chaos_poison_bleed_raw_dps: 500.0,
            boss_chip_hits_per_sec: 2.0,
            boss_chip_scale: 0.60,
            boss_degen_raw_dps: 250.0,
            pack_remnant_recovery_per_sec: 0.0,
            boss_flask_recovery_per_sec: 0.0,
        }
    }
}

/// Extracted player defensive state consumed by all 4 survival profiles.
#[derive(Debug, Clone, PartialEq)]
pub struct SurvivalInputs {
    pub life: f64,
    pub es: f64,
    pub mana_unreserved: f64,
    pub runic_ward: f64,
    pub shared_aegis: f64,
    pub ele_aegis: f64,
    pub guard_absorb: f64,
    pub guard_rate: f64,
    /// Share of damage taken from Mana before Life (0..=1.0).
    pub mom_share: f64,
    pub chaos_inoculation: bool,
    pub chaos_not_double_es: bool,
    /// True if 0.5 Decree of Loyalty / equivalent prevents DoT from bypassing ES.
    pub dot_cannot_bypass_es: bool,
    /// True if Wicked Ward / equivalent prevents ES recharge interruption on hit/DoT.
    pub es_recharge_uninterruptible: bool,
    pub armour: f64,
    /// Fraction of Armour that also applies to Elemental hit damage (0.0..=1.0+).
    pub armour_applies_to_ele_frac: f64,
    pub evasion: f64,
    /// Unified PoE2 Block chance (0.0..=0.75, base cap 0.50).
    pub block_chance: f64,
    /// Fraction of damage still taken on a blocked hit (`0.0` normal, `0.20` Turtle Charm).
    pub damage_taken_on_block: f64,
    /// Deflect chance (0.0..=0.95).
    pub deflect_chance: f64,
    /// Deflect damage reduction fraction (default `0.40`).
    pub deflect_effect: f64,
    /// Resistances in `[Phys, Light, Cold, Fire, Chaos]` as fractions (e.g. `0.75` = 75%).
    pub resists: [f64; 5],
    /// Generic hit-damage-taken multipliers `[Phys, Light, Cold, Fire, Chaos]` (excluding armour/resists).
    pub hit_taken_mult: [f64; 5],
    /// DoT-damage-taken multipliers `[Phys, Light, Cold, Fire, Chaos]` (including resist & DoT mods).
    pub dot_taken_mult: [f64; 5],
    pub life_regen: f64,
    pub es_regen: f64,
    pub mana_regen: f64,
    pub ward_regen: f64,
    pub life_leech: f64,
    pub es_leech: f64,
    pub es_recharge_rate: f64,
    pub es_recharge_delay_s: f64,
    pub life_recoup_frac: f64,
    pub es_recoup_frac: f64,
    pub life_on_block: f64,
    pub ward_on_block: f64,
    pub monster_damage_base: f64,
    pub monster_accuracy_base: f64,
    pub enemy_ele_pen: f64,
    pub enemy_chaos_pen: f64,
}

impl SurvivalInputs {
    /// Extract all survival inputs from a completed [`Phase2Evaluation`] and [`GameData`].
    // @spec CAP-08#6.11, CAP-08#6.5
    pub fn from_eval(eval: &Phase2Evaluation, game: &GameData, cfg: &SurvivalConfig) -> Self {
        let g = |k: &str| eval.output(k).unwrap_or(0.0);
        let life_max = g("Life").max(0.0);
        let life = eval.output("LifeUnreserved").unwrap_or(life_max).max(0.0);
        let es = g("EnergyShield").max(0.0);
        let mana_unreserved = g("ManaUnreserved").max(0.0);
        let runic_ward = g("Ward").max(0.0);
        let shared_aegis = g("sharedAegis").max(0.0);
        let ele_aegis = g("sharedElementalAegis").max(0.0);
        let guard_absorb = g("sharedGuardAbsorb").max(0.0);
        let guard_rate = (g("sharedGuardAbsorbRate") / 100.0).clamp(0.0, 1.0);
        let mom_share = (g("sharedMindOverMatter") / 100.0).clamp(0.0, 1.0);
        let ci = g("ChaosInoculation") > 0.5;

        let resists = [
            (g("PhysicalResist") / 100.0).clamp(-2.0, 0.90),
            (g("LightningResist") / 100.0).clamp(-2.0, 0.90),
            (g("ColdResist") / 100.0).clamp(-2.0, 0.90),
            (g("FireResist") / 100.0).clamp(-2.0, 0.90),
            if ci { 1.0 } else { (g("ChaosResist") / 100.0).clamp(-2.0, 0.90) },
        ];

        // DoT taken multipliers: prefer engine-emitted `<Type>TakenDotMult` if available, else `1 - resist`.
        let mut dot_taken_mult = [1.0; 5];
        for i in 0..5 {
            if i == CHAOS && ci {
                dot_taken_mult[i] = 0.0;
                continue;
            }
            let key = format!("{}TakenDotMult", DMG_TYPES[i]);
            dot_taken_mult[i] = eval
                .output(&key)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or_else(|| (1.0 - resists[i]).max(0.0));
        }

        let armour = g("Armour").max(0.0);
        let evasion = g("Evasion").max(0.0);
        let block_chance = (g("EffectiveBlockChance").max(g("BlockChance")) / 100.0).clamp(0.0, 0.75);
        let damage_taken_on_block = (g("DamageTakenOnBlock") / 100.0).clamp(0.0, 1.0);
        let deflect_chance = (g("DeflectChance") / 100.0).clamp(0.0, 0.95);
        let deflect_effect = {
            let de = g("DeflectEffect");
            if de > 0.0 {
                (de / 100.0).clamp(0.0, 0.95)
            } else {
                0.40
            }
        };

        let life_regen = eval
            .output("NetLifeRegen")
            .or_else(|| eval.output("LifeRegenRecovery"))
            .unwrap_or(0.0)
            .max(0.0);
        let es_regen = eval
            .output("NetEnergyShieldRegen")
            .or_else(|| eval.output("EnergyShieldRegenRecovery"))
            .unwrap_or(0.0)
            .max(0.0);
        let mana_regen = eval
            .output("NetManaRegen")
            .or_else(|| eval.output("ManaRegenRecovery"))
            .unwrap_or(0.0)
            .max(0.0);
        // PoE2 0.5 Runic Ward continuous regen: 5%/s (300%/min) base, never interrupted by hits.
        let ward_regen = eval
            .output("NetWardRegen")
            .or_else(|| eval.output("WardRegenRecovery"))
            .filter(|v| *v > 0.0)
            .unwrap_or(runic_ward * 0.05)
            .max(0.0);

        let life_leech = g("LifeLeechGainRate").max(0.0);
        let es_leech = g("EnergyShieldLeechGainRate").max(0.0);
        let es_recharge_rate = g("EnergyShieldRecharge").max(0.0);
        let es_recharge_delay_s = {
            let d = g("EnergyShieldRechargeDelay");
            if d > 0.0 { d } else { 4.0 }
        };
        let life_on_block = g("LifeOnBlock").max(0.0);

        let level = cfg.enemy_level.max(eval.config.enemy_level).max(1.0);
        let monster_damage_base = CombatData::at(&game.minion.monster_damage, level).max(100.0);
        let monster_accuracy_base = CombatData::at(&game.monster_accuracy, level).max(100.0);
        let (enemy_ele_pen, enemy_chaos_pen) = match eval.config.boss.as_str() {
            "Uber" => (0.40, 0.05),
            "Pinnacle" => (0.15, 0.05),
            _ => (0.0, 0.0),
        };

        Self {
            life,
            es,
            mana_unreserved,
            runic_ward,
            shared_aegis,
            ele_aegis,
            guard_absorb,
            guard_rate,
            mom_share,
            chaos_inoculation: ci,
            chaos_not_double_es: false,
            dot_cannot_bypass_es: false,
            es_recharge_uninterruptible: false,
            armour,
            armour_applies_to_ele_frac: 0.0,
            evasion,
            block_chance,
            damage_taken_on_block,
            deflect_chance,
            deflect_effect,
            resists,
            hit_taken_mult: [1.0; 5],
            dot_taken_mult,
            life_regen,
            es_regen,
            mana_regen,
            ward_regen,
            life_leech,
            es_leech,
            es_recharge_rate,
            es_recharge_delay_s,
            life_recoup_frac: 0.0,
            es_recoup_frac: 0.0,
            life_on_block,
            ward_on_block: 0.0,
            monster_damage_base,
            monster_accuracy_base,
            enemy_ele_pen,
            enemy_chaos_pen,
        }
    }

    /// Total effective hit pool (`Aegis + ES + MoM_eff + Life + Runic Ward`).
    // @spec CAP-08#6.11
    pub fn total_hit_pool(&self) -> f64 {
        let mom_eff = if self.mom_share >= 1.0 {
            self.mana_unreserved
        } else if self.mom_share > 0.0 {
            let max_by_life = self.life * self.mom_share / (1.0 - self.mom_share);
            self.mana_unreserved.min(max_by_life)
        } else {
            0.0
        };
        self.shared_aegis + self.es + mom_eff + self.life + self.runic_ward
    }
}

/// Snapshot of mutable player pools during exact PoE2 `0.5` hit depletion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolSnapshot {
    pub aegis: f64,
    pub ele_aegis: f64,
    pub guard: f64,
    pub es: f64,
    pub mana: f64,
    pub life: f64,
    pub ward: f64,
    pub overkill: f64,
}

impl PoolSnapshot {
    // @spec CAP-08#6.11
    pub fn full(inp: &SurvivalInputs) -> Self {
        Self {
            aegis: inp.shared_aegis,
            ele_aegis: inp.ele_aegis,
            guard: inp.guard_absorb,
            es: inp.es,
            mana: inp.mana_unreserved,
            life: inp.life,
            ward: inp.runic_ward,
            overkill: 0.0,
        }
    }
}

/// Exact PoE2 `0.5` pool depletion stack for one post-mitigation hit of type `dmg_idx`:
/// `Aegis/SorceryWard/Guard -> ES (Chaos 2x) -> MoM Mana -> Life to 1 -> Runic Ward -> Final 1 Life`.
// @spec CAP-08#6.11, CAP-08#6.5
pub fn deplete_hit_pools(
    mut p: PoolSnapshot,
    dmg_idx: usize,
    post_mit_damage: f64,
    inp: &SurvivalInputs,
) -> PoolSnapshot {
    if post_mit_damage <= 0.0 || (dmg_idx == CHAOS && inp.chaos_inoculation) {
        return p;
    }
    let mut rem = post_mit_damage;
    let is_ele = (1..=3).contains(&dmg_idx);

    // 1. Elemental Aegis / Sorcery Ward, Shared Aegis, Guard
    if is_ele && p.ele_aegis > 0.0 {
        let t = rem.min(p.ele_aegis);
        p.ele_aegis -= t;
        rem -= t;
    }
    if p.aegis > 0.0 && rem > 0.0 {
        let t = rem.min(p.aegis);
        p.aegis -= t;
        rem -= t;
    }
    if p.guard > 0.0 && inp.guard_rate > 0.0 && rem > 0.0 {
        let t = (rem * inp.guard_rate).min(p.guard);
        p.guard -= t;
        rem -= t;
    }

    // 2. Energy Shield (Chaos deals 2x damage to ES in PoE2 unless ChaosNotDoubleESDamage)
    if p.es > 0.0 && rem > 0.0 {
        let es_mult = if dmg_idx == CHAOS && !inp.chaos_not_double_es { 2.0 } else { 1.0 };
        let absorbed = rem.min(p.es / es_mult);
        p.es -= absorbed * es_mult;
        rem -= absorbed;
    }

    // 3. Mind over Matter (100% in PoE2 default or configured share)
    if inp.mom_share > 0.0 && p.mana > 0.0 && rem > 0.0 {
        let absorbed = (rem * inp.mom_share).min(p.mana);
        p.mana -= absorbed;
        rem -= absorbed;
    }

    // 4. Life down to 1 -> Runic Ward (0.5: below 1 Life, never breaks on hit) -> Final 1 Life
    if p.life > 0.0 && rem > 0.0 {
        let above_one = (p.life - 1.0).max(0.0);
        let t1 = rem.min(above_one);
        p.life -= t1;
        rem -= t1;

        if p.ward > 0.0 && rem > 0.0 {
            let tw = rem.min(p.ward);
            p.ward -= tw;
            rem -= tw;
        }
        if rem > 0.0 {
            let t_last = rem.min(p.life);
            p.life -= t_last;
            rem -= t_last;
        }
    }
    p.overkill += rem;
    p
}

/// Mitigate one raw hit of type `dmg_idx` (`0..5`) against Armour + Resistance (+ optional Deflect).
/// Evasion and Block are intentionally excluded here (handled explicitly by each profile).
// @spec CAP-08#6.11, CAP-08#6.5
pub fn mitigate_hit_raw(
    dmg_idx: usize,
    raw: f64,
    inp: &SurvivalInputs,
    apply_pen: bool,
    deflected: bool,
) -> f64 {
    if raw <= 0.0 || (dmg_idx == CHAOS && inp.chaos_inoculation) {
        return 0.0;
    }
    let post_mit = match dmg_idx {
        PHYS => {
            let armour_dr = (armour_reduction_f(inp.armour, raw, 10.0) / 100.0).clamp(-1.0, 0.90);
            let total_dr = (armour_dr + inp.resists[PHYS]).clamp(-2.0, 0.90);
            raw * (1.0 - total_dr) * inp.hit_taken_mult[PHYS]
        }
        LIGHTNING | COLD | FIRE => {
            let pen = if apply_pen { inp.enemy_ele_pen } else { 0.0 };
            let eff_res = (inp.resists[dmg_idx] - pen).clamp(-2.0, 0.90);
            let after_res = raw * (1.0 - eff_res);
            let after_armour = if inp.armour_applies_to_ele_frac > 0.0 && inp.armour > 0.0 {
                let a_ele = inp.armour * inp.armour_applies_to_ele_frac;
                let dr = (armour_reduction_f(a_ele, after_res, 10.0) / 100.0).clamp(0.0, 0.90);
                after_res * (1.0 - dr)
            } else {
                after_res
            };
            after_armour * inp.hit_taken_mult[dmg_idx]
        }
        CHAOS => {
            let pen = if apply_pen { inp.enemy_chaos_pen } else { 0.0 };
            let eff_res = (inp.resists[CHAOS] - pen).clamp(-2.0, 0.90);
            raw * (1.0 - eff_res) * inp.hit_taken_mult[CHAOS]
        }
        _ => raw,
    };
    let defl_mult = if deflected { (1.0 - inp.deflect_effect).clamp(0.0, 1.0) } else { 1.0 };
    (post_mit * defl_mult).max(0.0)
}

/// Deterministic bisection solver for the exact largest raw single hit survived (`life > 0`).
/// Returns `None` when immune (e.g. Chaos Inoculation vs Chaos) or non-finite.
// @spec CAP-08#6.11
fn solve_max_hit(dmg_idx: usize, inp: &SurvivalInputs, deflected: bool) -> Option<f64> {
    if dmg_idx == CHAOS && inp.chaos_inoculation {
        return None;
    }
    let full = PoolSnapshot::full(inp);
    if full.life <= 0.0 {
        return Some(0.0);
    }
    let survives = |raw: f64| -> bool {
        let post = mitigate_hit_raw(dmg_idx, raw, inp, true, deflected);
        let after = deplete_hit_pools(full, dmg_idx, post, inp);
        after.life > 0.0 && after.overkill <= 0.0
    };
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    while hi < 1e8 && survives(hi) {
        lo = hi;
        hi *= 2.0;
    }
    if hi >= 1e8 && survives(hi) {
        return Some(1e8);
    }
    for _ in 0..56 {
        let mid = 0.5 * (lo + hi);
        if survives(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    finite_opt(lo)
}

/// Per-damage-type dual-bound max hit for Profile 1 (`RedFlashSlam`).
/// `None` denotes immunity / infinite max hit (e.g. Chaos Inoculation vs Chaos).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PerTypeMaxHit {
    pub physical: Option<f64>,
    pub fire: Option<f64>,
    pub cold: Option<f64>,
    pub lightning: Option<f64>,
    pub chaos: Option<f64>,
}

impl PerTypeMaxHit {
    // @spec CAP-08#6.11
    pub fn weakest(&self) -> (&'static str, Option<f64>) {
        let pairs = [
            ("Physical", self.physical),
            ("Fire", self.fire),
            ("Cold", self.cold),
            ("Lightning", self.lightning),
            ("Chaos", self.chaos),
        ];
        pairs
            .into_iter()
            .min_by(|a, b| {
                a.1.unwrap_or(f64::INFINITY)
                    .total_cmp(&b.1.unwrap_or(f64::INFINITY))
            })
            .unwrap_or(("Physical", Some(0.0)))
    }
}

/// Profile 1: Boss Red-Flash One-Shot Slam (`Evasion = 0%`, `Block = 0%`, dual-bound Deflect).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedFlashSlamReport {
    /// Guaranteed max raw hit survived with 100% certainty (undeflected, `Evasion = Block = 0%`).
    pub guaranteed_max_hit: PerTypeMaxHit,
    /// Max raw hit survived when Deflect triggers (`40%` base DR; never guaranteed since cap is 95%).
    pub deflected_max_hit: PerTypeMaxHit,
    /// Weakest damage type under guaranteed (undeflected) Red-Flash slam.
    pub weakest_type: String,
    /// Weakest guaranteed max hit (`None` if immune to all types).
    pub weakest_guaranteed_max_hit: Option<f64>,
    /// Benchmark raw Red-Flash slam damage used for margin and one-shot risk.
    pub benchmark_slam_raw: f64,
    /// `weakest_guaranteed_max_hit / benchmark_slam_raw` (`>= 1.0` means 0% one-shot risk; `None` if unbounded/immune).
    pub red_flash_margin: Option<f64>,
    /// One-shot probability `[0.0, 1.0]` (`0.0` if guaranteed, `1 - deflect_chance` if deflect-gated, `1.0` if fatal even deflected).
    pub one_shot_risk: f64,
}

/// Evaluate Profile 1: Boss Red-Flash One-Shot Slam.
// @spec CAP-08#6.11
pub fn evaluate_red_flash_slam(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> RedFlashSlamReport {
    let guaranteed = PerTypeMaxHit {
        physical: solve_max_hit(PHYS, inp, false),
        fire: solve_max_hit(FIRE, inp, false),
        cold: solve_max_hit(COLD, inp, false),
        lightning: solve_max_hit(LIGHTNING, inp, false),
        chaos: solve_max_hit(CHAOS, inp, false),
    };
    let deflected = PerTypeMaxHit {
        physical: solve_max_hit(PHYS, inp, true),
        fire: solve_max_hit(FIRE, inp, true),
        cold: solve_max_hit(COLD, inp, true),
        lightning: solve_max_hit(LIGHTNING, inp, true),
        chaos: solve_max_hit(CHAOS, inp, true),
    };

    let (weak_name, weak_g) = guaranteed.weakest();
    let weak_d = match weak_name {
        "Physical" => deflected.physical,
        "Fire" => deflected.fire,
        "Cold" => deflected.cold,
        "Lightning" => deflected.lightning,
        _ => deflected.chaos,
    };

    let bench = cfg
        .slam_raw_override
        .unwrap_or(inp.monster_damage_base * cfg.slam_damage_mult);
    let margin = match weak_g {
        Some(wg) if bench > 0.0 => finite_opt(wg / bench),
        _ => None,
    };
    let one_shot_risk = match weak_g {
        None => 0.0,
        Some(wg) if bench <= wg => 0.0,
        Some(_) => match weak_d {
            None => (1.0 - inp.deflect_chance).clamp(0.0, 1.0),
            Some(wd) if bench <= wd => (1.0 - inp.deflect_chance).clamp(0.0, 1.0),
            Some(_) => 1.0,
        },
    };

    RedFlashSlamReport {
        guaranteed_max_hit: guaranteed,
        deflected_max_hit: deflected,
        weakest_type: weak_name.to_string(),
        weakest_guaranteed_max_hit: weak_g,
        benchmark_slam_raw: bench,
        red_flash_margin: margin,
        one_shot_risk,
    }
}

/// Closed-form deterministic binomial inverse CDF: smallest `k in 0..=n` with `P(X <= k) >= target_cdf`.
/// Computed in log-space so large `n` and `p >= 0.97` never underflow `q^n`.
// @spec CAP-08#6.11
fn binomial_quantile(n: u32, p: f64, target_cdf: f64) -> u32 {
    let p = p.clamp(0.0, 1.0);
    if n == 0 || p <= 0.0 || target_cdf <= 0.0 {
        return 0;
    }
    if p >= 1.0 || target_cdf >= 1.0 {
        return n;
    }
    let q = 1.0 - p;
    let ln_p = p.ln();
    let ln_q = q.ln();
    let n_us = n as usize;
    let mut ln_fact = vec![0.0_f64; n_us + 1];
    for i in 1..=n_us {
        ln_fact[i] = ln_fact[i - 1] + (i as f64).ln();
    }
    let ln_n_fact = ln_fact[n_us];
    let mut cdf = 0.0_f64;
    for k in 0..=n_us {
        let ln_pmf = ln_n_fact - ln_fact[k] - ln_fact[n_us - k]
            + (k as f64) * ln_p
            + ((n_us - k) as f64) * ln_q;
        cdf += ln_pmf.exp();
        if cdf >= target_cdf {
            return k as u32;
        }
    }
    n
}

/// Profile 2: Rapid Pack Swarm — Multi-Hit Roller Coaster & ES Recharge Interruption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackSwarmReport {
    /// Post-evasion entropy hit arrival rate (hits/s).
    pub landed_hits_per_sec: f64,
    /// Mean time between hits that deal >0 damage (`None` if 0 damaging hits/s).
    pub dt_damaging_hit_s: Option<f64>,
    /// Whether ES Recharge can activate during swarm pressure (`false` whenever `dt_damaging_hit_s < delay`).
    pub es_recharge_active_in_swarm: bool,
    /// Effective ES Recharge/s during swarm (`0.0` when interrupted).
    pub es_recharge_effective_per_sec: f64,
    /// Uninterruptible `0.5` Runic Ward recovery/s during swarm.
    pub ward_recovery_per_sec: f64,
    pub swarm_incoming_dps: f64,
    pub swarm_active_recovery: f64,
    pub swarm_net_sustain: f64,
    /// Seconds to die under sustained swarm (`None` / infinite when `swarm_net_sustain >= 0`).
    pub swarm_time_to_die_s: Option<f64>,
    /// Deterministic 99th-percentile 1-second burst spike damage.
    pub spike_1s_damage: f64,
    /// `(spike_1s_damage - swarm_active_recovery).max(0) / total_hit_pool` (`>= 1.0` = burst death risk).
    pub swarm_roller_coaster_risk: f64,
}

/// Evaluate Profile 2: Rapid Pack Swarm.
// @spec CAP-08#6.11
pub fn evaluate_pack_swarm(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> PackSwarmReport {
    // Monster hit chance vs player (CAP-08 §6.5): clamp(1 - 0.95*E/(E + 4*A_mon), 0.05, 1.0)
    let h_ev = if inp.evasion > 0.0 {
        (1.0 - (0.95 * inp.evasion) / (inp.evasion + 4.0 * inp.monster_accuracy_base)).clamp(0.05, 1.0)
    } else {
        1.0
    };
    let lambda_ev = (cfg.swarm_hits_per_sec * h_ev).max(0.0);

    // Block (50% base cap; Turtle Charm deals 20% chip so `b_full = 0` — STILL interrupts ES Recharge!)
    let b = inp.block_chance;
    let b_taken = inp.damage_taken_on_block;
    let b_full = if b_taken <= 1e-9 { b } else { 0.0 };
    let m_block = (1.0 - b) + b * b_taken;
    let m_defl = 1.0 - inp.deflect_chance * inp.deflect_effect;

    // Mixed swarm hit: 50% Physical + 50% Elemental (split evenly across Fire/Cold/Light)
    let d_raw = (inp.monster_damage_base * cfg.swarm_hit_scale).max(1.0);
    let d_mit_phys = mitigate_hit_raw(PHYS, d_raw * 0.5, inp, false, false);
    let d_mit_ele = (mitigate_hit_raw(FIRE, d_raw * (0.5 / 3.0), inp, false, false)
        + mitigate_hit_raw(COLD, d_raw * (0.5 / 3.0), inp, false, false)
        + mitigate_hit_raw(LIGHTNING, d_raw * (0.5 / 3.0), inp, false, false))
        .max(0.0);
    let d_mit = d_mit_phys + d_mit_ele;

    let swarm_incoming_dps = lambda_ev * m_block * m_defl * d_mit;

    // Exact ES Recharge Interruption Criterion
    let lambda_dmg = lambda_ev * (1.0 - b_full);
    let dt_hit_dmg = if lambda_dmg > 1e-9 { finite_opt(1.0 / lambda_dmg) } else { None };
    let t_delay = inp.es_recharge_delay_s.max(0.01);
    let es_recharge_effective = if inp.es_recharge_rate <= 0.0 {
        0.0
    } else if inp.es_recharge_uninterruptible {
        inp.es_recharge_rate
    } else {
        match dt_hit_dmg {
            None => inp.es_recharge_rate,
            Some(dt) if dt < t_delay => 0.0,
            Some(dt) => inp.es_recharge_rate * ((dt - t_delay) / dt).clamp(0.0, 1.0),
        }
    };
    let es_recharge_active = es_recharge_effective > 0.0;

    // Runic Ward NEVER interrupts on hit (continuous 5%/s regen + WardOnBlock)
    let ward_recovery = inp.ward_regen + lambda_ev * b * inp.ward_on_block;
    let recoup = (inp.life_recoup_frac + inp.es_recoup_frac) * swarm_incoming_dps;
    let on_block = lambda_ev * b * inp.life_on_block;
    let active_recovery = inp.life_regen
        + inp.life_leech
        + inp.es_regen
        + inp.es_leech
        + es_recharge_effective
        + ward_recovery
        + recoup
        + on_block
        + cfg.pack_remnant_recovery_per_sec;

    let net_sustain = active_recovery - swarm_incoming_dps;
    let total_pool = inp.total_hit_pool().max(1.0);
    let ttd = if net_sustain >= -1e-9 {
        None
    } else {
        finite_opt(total_pool / (-net_sustain))
    };

    // Deterministic 99th-percentile 1-second burst spike (closed-form Binomial quantile)
    let n_1s = lambda_ev.ceil().clamp(1.0, 200.0) as u32;
    let p_full_unmit = ((1.0 - b) * (1.0 - inp.deflect_chance)).clamp(0.0, 1.0);
    let k99 = binomial_quantile(n_1s, p_full_unmit, 0.99);
    // Remaining `n_1s - k99` hits in the 1s window still contribute their expected deflected/blocked chip
    let rem_hits = f64::from(n_1s.saturating_sub(k99));
    let rem_mult = if p_full_unmit < 1.0 {
        ((m_block * m_defl - p_full_unmit).max(0.0)) / (1.0 - p_full_unmit)
    } else {
        0.0
    };
    let spike_1s = (f64::from(k99) + rem_hits * rem_mult) * d_mit;
    let roller_coaster_risk = ((spike_1s - active_recovery).max(0.0)) / total_pool;

    PackSwarmReport {
        landed_hits_per_sec: lambda_ev,
        dt_damaging_hit_s: dt_hit_dmg,
        es_recharge_active_in_swarm: es_recharge_active,
        es_recharge_effective_per_sec: es_recharge_effective,
        ward_recovery_per_sec: ward_recovery,
        swarm_incoming_dps,
        swarm_active_recovery: active_recovery,
        swarm_net_sustain: net_sustain,
        swarm_time_to_die_s: ttd,
        spike_1s_damage: spike_1s,
        swarm_roller_coaster_risk: roller_coaster_risk,
    }
}

/// Metrics for one individual DoT channel in Profile 3 (`SustainedDoT`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DotChannelReport {
    /// Effective pool absorbing this DoT channel (`None` = immune / infinite).
    pub effective_pool: Option<f64>,
    pub active_recovery_per_sec: f64,
    pub taken_multiplier: f64,
    /// Maximum raw DoT DPS sustainable indefinitely (`None` / infinite if immune).
    pub max_survivable_raw_dps: Option<f64>,
    pub benchmark_raw_dps: f64,
    pub benchmark_taken_dps: f64,
    /// Seconds to die under benchmark raw DoT (`None` if sustained indefinitely or immune).
    pub time_to_die_s: Option<f64>,
}

/// Profile 3: Sustained DoT / Ground Degen / Chaos / Poison / Bleed (`Evasion = Block = Deflect = Armour = ESRecharge = 0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SustainedDoTReport {
    /// Elemental Ground DoT (`1x` ES, worst of Fire/Cold/Lightning).
    pub ele_ground: DotChannelReport,
    /// Non-Poison Chaos DoT (e.g. Caustic Ground, `2x` damage to ES unless CI or `ChaosNotDoubleESDamage`).
    pub non_poison_chaos: DotChannelReport,
    /// Poison DoT (`100%` ES bypass straight to Life+Ward unless CI or 0.5 Decree of Loyalty).
    pub poison: DotChannelReport,
    /// Bleed DoT on player (`1x` moving per `Character.ot:243`, CI immune).
    pub bleed_standard: DotChannelReport,
    /// Aggravated Bleed DoT on player (`2x`, CI immune).
    pub bleed_aggravated: DotChannelReport,
    pub weakest_channel: String,
    pub weakest_time_to_die_s: Option<f64>,
}

// @spec CAP-08#6.11
fn eval_dot_channel(
    pool: f64,
    recovery: f64,
    taken_mult: f64,
    bench_raw: f64,
    immune: bool,
) -> DotChannelReport {
    if immune || taken_mult <= 1e-12 {
        return DotChannelReport {
            effective_pool: if immune { None } else { finite_opt(pool) },
            active_recovery_per_sec: recovery,
            taken_multiplier: 0.0,
            max_survivable_raw_dps: None,
            benchmark_raw_dps: bench_raw,
            benchmark_taken_dps: 0.0,
            time_to_die_s: None,
        };
    }
    let taken_dps = bench_raw * taken_mult;
    let max_raw = finite_opt(recovery / taken_mult);
    let net_loss = taken_dps - recovery;
    let ttd = if net_loss <= 1e-9 {
        None
    } else {
        finite_opt(pool / net_loss)
    };
    DotChannelReport {
        effective_pool: finite_opt(pool),
        active_recovery_per_sec: recovery,
        taken_multiplier: taken_mult,
        max_survivable_raw_dps: max_raw,
        benchmark_raw_dps: bench_raw,
        benchmark_taken_dps: taken_dps,
        time_to_die_s: ttd,
    }
}

/// Evaluate Profile 3: Sustained DoT across 4 separate channels (never averaged).
// @spec CAP-08#6.11
pub fn evaluate_sustained_dot(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> SustainedDoTReport {
    let mom_eff = if inp.mom_share >= 1.0 {
        inp.mana_unreserved
    } else if inp.mom_share > 0.0 {
        inp.mana_unreserved
            .min(inp.life * inp.mom_share / (1.0 - inp.mom_share))
    } else {
        0.0
    };
    // ES Recharge is 0/s under continuous DoT unless uninterruptible.
    let es_rec = inp.es_regen
        + inp.es_leech
        + if inp.es_recharge_uninterruptible { inp.es_recharge_rate } else { 0.0 };
    let life_ward_rec = inp.life_regen + inp.life_leech + inp.ward_regen;
    let mom_rec = if inp.mom_share > 0.0 { inp.mana_regen } else { 0.0 };
    let full_dot_rec = life_ward_rec + es_rec + mom_rec;

    // 1. Elemental Ground DoT (1x ES, worst of Fire / Cold / Lightning)
    let worst_ele_mult = inp.dot_taken_mult[FIRE]
        .max(inp.dot_taken_mult[COLD])
        .max(inp.dot_taken_mult[LIGHTNING]);
    let ele_pool = inp.es + mom_eff + inp.life + inp.runic_ward;
    let ele_ground = eval_dot_channel(ele_pool, full_dot_rec, worst_ele_mult, cfg.dot_ele_raw_dps, false);

    // 2. Non-Poison Chaos DoT (2x ES unless ChaosNotDoubleESDamage or CI)
    let es_chaos_div = if inp.chaos_not_double_es { 1.0 } else { 2.0 };
    let chaos_pool = inp.es / es_chaos_div + mom_eff + inp.life + inp.runic_ward;
    let chaos_rec = life_ward_rec + es_rec / es_chaos_div + mom_rec;
    let non_poison_chaos = eval_dot_channel(
        chaos_pool,
        chaos_rec,
        inp.dot_taken_mult[CHAOS],
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );

    // 3. Poison DoT (100% ES bypass unless CI or Decree of Loyalty)
    let (poison_pool, poison_rec) = if inp.dot_cannot_bypass_es {
        (chaos_pool, chaos_rec)
    } else {
        (inp.life + inp.runic_ward, life_ward_rec)
    };
    let poison = eval_dot_channel(
        poison_pool,
        poison_rec,
        inp.dot_taken_mult[CHAOS],
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );

    // 4. Bleed DoT (1x moving on players, 2x Aggravated; CI is immune to Bleeding in PoE2)
    let bleed_pool = inp.life + inp.runic_ward;
    let bleed_std = eval_dot_channel(
        bleed_pool,
        life_ward_rec,
        inp.dot_taken_mult[PHYS],
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );
    let bleed_agg = eval_dot_channel(
        bleed_pool,
        life_ward_rec,
        inp.dot_taken_mult[PHYS] * 2.0,
        cfg.dot_chaos_poison_bleed_raw_dps,
        inp.chaos_inoculation,
    );

    let channels = [
        ("ele_ground", ele_ground.time_to_die_s),
        ("non_poison_chaos", non_poison_chaos.time_to_die_s),
        ("poison", poison.time_to_die_s),
        ("bleed_standard", bleed_std.time_to_die_s),
        ("bleed_aggravated", bleed_agg.time_to_die_s),
    ];
    let mut weakest_name = "none";
    let mut weakest_ttd: Option<f64> = None;
    for (name, ttd) in channels {
        if let Some(t) = ttd {
            if weakest_ttd.is_none_or(|cur| t < cur) {
                weakest_ttd = Some(t);
                weakest_name = name;
            }
        }
    }

    SustainedDoTReport {
        ele_ground,
        non_poison_chaos,
        poison,
        bleed_standard: bleed_std,
        bleed_aggravated: bleed_agg,
        weakest_channel: weakest_name.to_string(),
        weakest_time_to_die_s: weakest_ttd,
    }
}

/// Profile 4: Mixed Pinnacle Boss Fight — Continuous Chip + Degen + Periodic Red-Flash Slams.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnacleBossCycleReport {
    pub slam_interval_s: f64,
    pub slam_raw_damage: f64,
    pub boss_cycle_stable: bool,
    /// Seconds required to recover pools after Slam #1 under chip + degen (`None` if net <= 0).
    pub slam_recovery_time_s: Option<f64>,
    /// Exact consecutive slams survived (`0..=10`; `0` = instant 1-shot on Slam #1).
    pub survivable_slams_in_row: u32,
    pub life_before_slam2_pct: f64,
    pub es_before_slam2_pct: f64,
    pub ward_before_slam2_pct: f64,
    pub es_recharge_interrupted_by_boss: bool,
}

/// Evaluate Profile 4: Pinnacle Boss Cycle (deterministic per-pool recovery between Red-Flash slams).
// @spec CAP-08#6.11
pub fn evaluate_pinnacle_boss_cycle(
    inp: &SurvivalInputs,
    cfg: &SurvivalConfig,
) -> PinnacleBossCycleReport {
    let t_slam = cfg.slam_interval_s.max(0.5);
    let full = PoolSnapshot::full(inp);

    // Pick worst non-immune hit type for the Red-Flash slam (Phys or worst Ele)
    let slam_raw = cfg
        .slam_raw_override
        .unwrap_or(inp.monster_damage_base * cfg.slam_damage_mult);
    let slam_dmg_idx = {
        let candidates = [PHYS, FIRE, COLD, LIGHTNING];
        candidates
            .into_iter()
            .max_by(|&a, &b| {
                mitigate_hit_raw(a, slam_raw, inp, true, false)
                    .total_cmp(&mitigate_hit_raw(b, slam_raw, inp, true, false))
            })
            .unwrap_or(PHYS)
    };
    let slam_post = mitigate_hit_raw(slam_dmg_idx, slam_raw, inp, true, false);

    // Chip stream (evadable, blockable, deflectable)
    let h_ev = if inp.evasion > 0.0 {
        (1.0 - (0.95 * inp.evasion) / (inp.evasion + 4.0 * inp.monster_accuracy_base)).clamp(0.05, 1.0)
    } else {
        1.0
    };
    let lambda_chip = cfg.boss_chip_hits_per_sec * h_ev;
    let b = inp.block_chance;
    let b_full = if inp.damage_taken_on_block <= 1e-9 { b } else { 0.0 };
    let m_block = (1.0 - b) + b * inp.damage_taken_on_block;
    let m_defl = 1.0 - inp.deflect_chance * inp.deflect_effect;
    let chip_raw = inp.monster_damage_base * cfg.boss_chip_scale;
    let chip_mit = mitigate_hit_raw(PHYS, chip_raw * 0.5, inp, true, false)
        + mitigate_hit_raw(FIRE, chip_raw * 0.5, inp, true, false);
    let chip_dps = lambda_chip * m_block * m_defl * chip_mit;

    // Arena degen (Ele)
    let worst_ele_dot = inp.dot_taken_mult[FIRE]
        .max(inp.dot_taken_mult[COLD])
        .max(inp.dot_taken_mult[LIGHTNING]);
    let degen_dps = cfg.boss_degen_raw_dps * worst_ele_dot;
    let ongoing_dps = chip_dps + degen_dps;

    let lambda_chip_dmg = lambda_chip * (1.0 - b_full);
    let dt_chip_dmg = if lambda_chip_dmg > 1e-9 { 1.0 / lambda_chip_dmg } else { f64::INFINITY };
    let es_interrupted = !inp.es_recharge_uninterruptible
        && (dt_chip_dmg < inp.es_recharge_delay_s || degen_dps > 0.0);

    // Effective ES recharge over [0, t_slam]
    let es_recharge_window = if inp.es_recharge_rate <= 0.0 || es_interrupted {
        0.0
    } else if inp.es_recharge_uninterruptible {
        inp.es_recharge_rate * t_slam
    } else {
        inp.es_recharge_rate * (t_slam - inp.es_recharge_delay_s).max(0.0)
    };

    // Recover pools across `t_slam` seconds while absorbing ongoing chip + degen in PoE2 stack order
    let recover_step = |mut p: PoolSnapshot| -> PoolSnapshot {
        // Apply recovery per pool
        let es_gain = (inp.es_regen + inp.es_leech + inp.es_recoup_frac * chip_dps) * t_slam
            + es_recharge_window;
        let mana_gain = inp.mana_regen * t_slam;
        let life_gain = (inp.life_regen
            + inp.life_leech
            + inp.life_recoup_frac * chip_dps
            + lambda_chip * b * inp.life_on_block
            + cfg.boss_flask_recovery_per_sec)
            * t_slam;
        let ward_gain = (inp.ward_regen + lambda_chip * b * inp.ward_on_block) * t_slam;

        p.es = (p.es + es_gain).min(full.es);
        p.mana = (p.mana + mana_gain).min(full.mana);
        p.life = (p.life + life_gain).min(full.life);
        p.ward = (p.ward + ward_gain).min(full.ward);
        // Apply ongoing chip + degen damage over `t_slam` through the exact 0.5 stack
        deplete_hit_pools(p, FIRE, ongoing_dps * t_slam, inp)
    };

    // Slam #1
    let p1 = deplete_hit_pools(full, slam_dmg_idx, slam_post, inp);
    if p1.life <= 0.0 || p1.overkill > 0.0 {
        return PinnacleBossCycleReport {
            slam_interval_s: t_slam,
            slam_raw_damage: slam_raw,
            boss_cycle_stable: false,
            slam_recovery_time_s: None,
            survivable_slams_in_row: 0,
            life_before_slam2_pct: 0.0,
            es_before_slam2_pct: 0.0,
            ward_before_slam2_pct: 0.0,
            es_recharge_interrupted_by_boss: es_interrupted,
        };
    }

    // Recovery window before Slam #2
    let p2 = recover_step(p1);
    let life_pct = if full.life > 0.0 { (p2.life / full.life * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    let es_pct = if full.es > 0.0 { (p2.es / full.es * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    let ward_pct = if full.ward > 0.0 { (p2.ward / full.ward * 100.0).clamp(0.0, 100.0) } else { 0.0 };

    // Total missing pool after Slam #1 vs net active recovery rate
    let missing_total = (full.es - p1.es) + (full.mana - p1.mana) + (full.life - p1.life) + (full.ward - p1.ward);
    let total_rec_rate = inp.es_regen
        + inp.es_leech
        + (es_recharge_window / t_slam)
        + inp.life_regen
        + inp.life_leech
        + inp.ward_regen
        + (inp.life_recoup_frac + inp.es_recoup_frac) * chip_dps
        + lambda_chip * b * (inp.life_on_block + inp.ward_on_block)
        + cfg.boss_flask_recovery_per_sec
        + if inp.mom_share > 0.0 { inp.mana_regen } else { 0.0 };
    let net_rate = total_rec_rate - ongoing_dps;
    let recovery_time = if missing_total <= 1e-9 {
        Some(0.0)
    } else if net_rate > 1e-6 {
        Some(missing_total / net_rate)
    } else {
        None
    };

    // Count exact survivable slams in a row (capped at 10)
    let mut slams_survived = 1u32;
    let mut cur = p2;
    let mut survived_slam2 = false;
    for step in 2..=10u32 {
        if cur.life <= 0.0 || cur.overkill > 0.0 {
            break;
        }
        let after = deplete_hit_pools(cur, slam_dmg_idx, slam_post, inp);
        if after.life <= 0.0 || after.overkill > 0.0 {
            break;
        }
        slams_survived = step;
        if step == 2 {
            survived_slam2 = true;
        }
        cur = recover_step(after);
    }

    let stable = survived_slam2 && recovery_time.is_some_and(|t| t <= t_slam);

    PinnacleBossCycleReport {
        slam_interval_s: t_slam,
        slam_raw_damage: slam_raw,
        boss_cycle_stable: stable,
        slam_recovery_time_s: recovery_time,
        survivable_slams_in_row: slams_survived,
        life_before_slam2_pct: life_pct,
        es_before_slam2_pct: es_pct,
        ward_before_slam2_pct: ward_pct,
        es_recharge_interrupted_by_boss: es_interrupted,
    }
}

/// Complete 4-Profile PoE2 Survival Matrix output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurvivalMatrix {
    pub red_flash_slam: RedFlashSlamReport,
    pub pack_swarm: PackSwarmReport,
    pub sustained_dot: SustainedDoTReport,
    pub pinnacle_boss_cycle: PinnacleBossCycleReport,
}

/// Evaluate all 4 deterministic PoE2 survival profiles (`< 0.5 ms`, zero RNG).
// @spec CAP-08#6.11
pub fn evaluate_survival_matrix(inp: &SurvivalInputs, cfg: &SurvivalConfig) -> SurvivalMatrix {
    SurvivalMatrix {
        red_flash_slam: evaluate_red_flash_slam(inp, cfg),
        pack_swarm: evaluate_pack_swarm(inp, cfg),
        sustained_dot: evaluate_sustained_dot(inp, cfg),
        pinnacle_boss_cycle: evaluate_pinnacle_boss_cycle(inp, cfg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.11
    fn base_inputs() -> SurvivalInputs {
        SurvivalInputs {
            life: 2000.0,
            es: 0.0,
            mana_unreserved: 500.0,
            runic_ward: 0.0,
            shared_aegis: 0.0,
            ele_aegis: 0.0,
            guard_absorb: 0.0,
            guard_rate: 0.0,
            mom_share: 0.0,
            chaos_inoculation: false,
            chaos_not_double_es: false,
            dot_cannot_bypass_es: false,
            es_recharge_uninterruptible: false,
            armour: 10000.0,
            armour_applies_to_ele_frac: 0.0,
            evasion: 0.0,
            block_chance: 0.0,
            damage_taken_on_block: 0.0,
            deflect_chance: 0.0,
            deflect_effect: 0.40,
            resists: [0.0, 0.75, 0.75, 0.75, 0.0],
            hit_taken_mult: [1.0; 5],
            dot_taken_mult: [1.0, 0.25, 0.25, 0.25, 1.0],
            life_regen: 100.0,
            es_regen: 0.0,
            mana_regen: 50.0,
            ward_regen: 0.0,
            life_leech: 0.0,
            es_leech: 0.0,
            es_recharge_rate: 0.0,
            es_recharge_delay_s: 4.0,
            life_recoup_frac: 0.0,
            es_recoup_frac: 0.0,
            life_on_block: 0.0,
            ward_on_block: 0.0,
            monster_damage_base: 1000.0,
            monster_accuracy_base: 1000.0,
            enemy_ele_pen: 0.0,
            enemy_chaos_pen: 0.0,
        }
    }

    // @spec CAP-08#6.11
    #[test]
    fn red_flash_slam_zeroes_evasion_and_block_and_bounds_deflect() {
        let mut inp = base_inputs();
        inp.evasion = 50000.0;
        inp.block_chance = 0.50;
        inp.deflect_chance = 0.95;
        inp.armour = 0.0;

        let cfg = SurvivalConfig {
            slam_raw_override: Some(2500.0),
            ..Default::default()
        };

        let r = evaluate_red_flash_slam(&inp, &cfg);
        // Evasion & Block forced to 0%: undeflected max phys hit = 2000 (not boosted by evasion/block!)
        assert!((r.guaranteed_max_hit.physical.unwrap() - 2000.0).abs() < 1.0);
        // Deflected (40% DR -> 0.6x taken) max phys hit = 2000 / 0.6 = 3333.33
        assert!((r.deflected_max_hit.physical.unwrap() - 3333.33).abs() < 1.0);
        // 2500 raw slam lies between guaranteed (2000) and deflected (3333) -> 5% one-shot risk (1 - 0.95)!
        assert!((r.one_shot_risk - 0.05).abs() < 1e-9);
    }

    // @spec CAP-08#6.11
    #[test]
    fn binomial_quantile_is_underflow_safe_for_large_n_and_high_p() {
        // q = 0.01 -> q^200 = 1e-400 underflows f64, yet median of Bin(200, 0.99) is 198!
        let q50 = binomial_quantile(200, 0.99, 0.50);
        assert!((197..=199).contains(&q50), "expected median ~198, got {q50}");
        let q99 = binomial_quantile(200, 0.99, 0.99);
        assert!((199..=200).contains(&q99), "expected p99 ~200, got {q99}");
        let q01 = binomial_quantile(200, 0.99, 0.01);
        assert!((193..=196).contains(&q01), "expected p01 ~194-195, got {q01}");
    }

    // @spec CAP-08#6.11
    #[test]
    fn pack_swarm_interrupts_es_recharge_while_runic_ward_persists() {
        let mut es_build = base_inputs();
        es_build.life = 1500.0;
        es_build.es = 4000.0;
        es_build.es_recharge_rate = 1500.0;
        es_build.es_recharge_delay_s = 4.0;
        // Turtle Charm: 75% block with 20% damage taken still interrupts ES recharge!
        es_build.block_chance = 0.75;
        es_build.damage_taken_on_block = 0.20;

        let cfg = SurvivalConfig::default();
        let es_rep = evaluate_pack_swarm(&es_build, &cfg);
        assert!(!es_rep.es_recharge_active_in_swarm);
        assert_eq!(es_rep.es_recharge_effective_per_sec, 0.0);

        let mut ward_build = base_inputs();
        ward_build.life = 1500.0;
        ward_build.runic_ward = 2000.0;
        ward_build.ward_regen = 2000.0 * 0.05; // 100/s uninterruptible!
        let ward_rep = evaluate_pack_swarm(&ward_build, &cfg);
        assert_eq!(ward_rep.ward_recovery_per_sec, 100.0);
    }

    // @spec CAP-08#6.11
    #[test]
    fn sustained_dot_splits_chaos_2x_es_and_poison_bypass_and_ci_immunity() {
        let mut es_build = base_inputs();
        es_build.life = 1200.0;
        es_build.es = 4000.0;
        es_build.es_regen = 200.0;
        es_build.life_regen = 50.0;
        es_build.dot_taken_mult[CHAOS] = 1.0;

        let cfg = SurvivalConfig::default();
        let rep = evaluate_sustained_dot(&es_build, &cfg);
        // Ele ground sees 1x ES: 4000 + 1200 = 5200
        assert!((rep.ele_ground.effective_pool.unwrap() - 5200.0).abs() < 1e-6);
        // Non-poison Chaos sees 2x ES: 4000/2 + 1200 = 3200
        assert!((rep.non_poison_chaos.effective_pool.unwrap() - 3200.0).abs() < 1e-6);
        // Poison bypasses ES completely: 1200 Life only!
        assert!((rep.poison.effective_pool.unwrap() - 1200.0).abs() < 1e-6);
        // Aggravated bleed deals 2x player standard bleed
        assert!((rep.bleed_aggravated.taken_multiplier - 2.0 * rep.bleed_standard.taken_multiplier).abs() < 1e-9);

        // Chaos Inoculation grants immunity to Chaos, Poison, and Bleed (`None` effective_pool)
        es_build.chaos_inoculation = true;
        let ci_rep = evaluate_sustained_dot(&es_build, &cfg);
        assert!(ci_rep.non_poison_chaos.effective_pool.is_none());
        assert!(ci_rep.poison.effective_pool.is_none());
        assert!(ci_rep.poison.time_to_die_s.is_none());
        assert!(ci_rep.bleed_aggravated.effective_pool.is_none());
        assert!(ci_rep.bleed_aggravated.time_to_die_s.is_none());
    }

    // @spec CAP-08#6.11
    #[test]
    fn pinnacle_boss_cycle_tracks_recovery_stability_and_slams_in_row() {
        let mut tank = base_inputs();
        tank.life = 4000.0;
        tank.armour = 20000.0;
        tank.life_regen = 800.0;
        tank.runic_ward = 1000.0;
        tank.ward_regen = 50.0;

        let cfg = SurvivalConfig {
            slam_raw_override: Some(3000.0),
            slam_interval_s: 4.0,
            boss_degen_raw_dps: 200.0,
            ..Default::default()
        };

        let rep = evaluate_pinnacle_boss_cycle(&tank, &cfg);
        assert!(rep.boss_cycle_stable);
        assert_eq!(rep.survivable_slams_in_row, 10);
        assert!(rep.slam_recovery_time_s.unwrap() <= 4.0);

        // Glass cannon dies immediately on Slam #1
        let mut glass = base_inputs();
        glass.life = 1500.0;
        glass.armour = 0.0;
        let glass_rep = evaluate_pinnacle_boss_cycle(&glass, &cfg);
        assert!(!glass_rep.boss_cycle_stable);
        assert_eq!(glass_rep.survivable_slams_in_row, 0);
    }
}
