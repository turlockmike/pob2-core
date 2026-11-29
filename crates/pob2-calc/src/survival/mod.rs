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

mod math;
mod profiles;
#[cfg(test)]
mod tests;

pub use math::{deplete_hit_pools, mitigate_hit_raw, PerTypeMaxHit, PoolSnapshot};
pub use profiles::{
    evaluate_pack_swarm, evaluate_pinnacle_boss_cycle, evaluate_red_flash_slam,
    evaluate_sustained_dot, DotChannelReport, PackSwarmReport, PinnacleBossCycleReport,
    RedFlashSlamReport, SustainedDoTReport,
};

use serde::{Deserialize, Serialize};

use crate::constants::{CombatData, GameData};
use crate::ehp::DMG_TYPES;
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
