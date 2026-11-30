//! CAP-08 §6.5 defence estimations (Phase 5): a port of PoB2 `calcs.buildDefenceEstimations`
//! with its helpers `calcs.reducePoolsByDamage`, `numberOfHitsToDie` and
//! `calcs.takenHitFromDamage` (`Modules/CalcDefence.lua`).
//!
//! Inputs are the player outputs of `calcs.defence` plus the enemy configuration (boss preset
//! placeholders for enemy damage, penetration, crit and speed from `ConfigOptions.lua`
//! `enemyIsBoss`). Outputs: chance to not be hit, enemy damage / crit, damage-taken-as shifts,
//! per-type taken multipliers, stun, life loss prevention, Mind over Matter / ES bypass / guard /
//! aegis / ally pools, `TotalEHP` (number of hits to die × incoming damage), survival time,
//! recoup, `<Type>MaximumHitTaken` with conversion smoothing, `SecondMinimalMaximumHitTaken`,
//! `<Type>DotEHP` and build degens. Breakdown text is not produced (CAP-13 owns breakdowns).
//!
//! A non-finite maximum hit (e.g. Chaos under Chaos Inoculation) is stored as `f64::INFINITY`,
//! PoB's `math.huge`; the oracle serialises it as absent / null.

mod max_hit;
mod mitigation;
mod pools;
mod recovery;
#[cfg(test)]
mod tests;

pub use mitigation::{armour_reduction, armour_reduction_f, enemy_damage_placeholder};
pub use pools::{life_hit_pool_with_loss_prevention, reduce_pools_by_damage, Ally, PoolCtx, Pools};
pub use recovery::{number_of_hits_to_die, DamageIn, GainWhenHit, HitsTracking};

use pob2_model::ConfigValue;

use crate::config::ConfigContext;
use crate::perform::Env;

/// `dmgTypeList` in PoB's order.
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];
const PHYSICAL: usize = 0;
const CHAOS: usize = 4;
const FIRE: usize = 3;

/// `data.misc.ehpCalcSpeedUp`.
pub const EHP_CALC_SPEED_UP: f64 = 8.0;
/// `data.misc.ehpCalcMaxDamage`.
pub const EHP_CALC_MAX_DAMAGE: f64 = 100_000_000.0;
/// `data.misc.ehpCalcMaxIterationsToCalc`.
pub const EHP_CALC_MAX_ITERATIONS: u32 = 50;
/// `data.misc.maxHitSmoothingPasses`.
pub const MAX_HIT_SMOOTHING_PASSES: u32 = 8;

/// `isElemental[dmgTypeList[i]]`.
// @spec CAP-08#6.5
fn is_ele(i: usize) -> bool {
    (1..=3).contains(&i)
}

/// A Lua boolean output (`output.AnyBypass = true`) as 1 / 0, like `ChaosInoculation`.
// @spec CAP-08#6.5
fn out_bool(env: &mut Env<'_>, key: &'static str, v: bool) {
    env.out(key, if v { 1.0 } else { 0.0 });
}

/// `tonumber(v)` of a config value.
// @spec CAP-10#5
fn tonum(v: Option<&ConfigValue>) -> Option<f64> {
    match v? {
        ConfigValue::Number(n) => Some(*n),
        ConfigValue::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `data.misc` magic numbers the estimation reads, with Data.lua defaults when the pack omits
/// them.
#[derive(Debug, Clone, Copy)]
struct Misc {
    armour_ratio: f64,
    speed_up: f64,
    max_damage: f64,
    max_iterations: u32,
    smoothing_passes: u32,
}

impl Misc {
    // @spec CAP-08#6.5
    fn of(env: &Env<'_>) -> Misc {
        let m = |k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
        Misc {
            armour_ratio: m("ArmourRatio", 10.0),
            speed_up: m("ehpCalcSpeedUp", EHP_CALC_SPEED_UP),
            max_damage: m("ehpCalcMaxDamage", EHP_CALC_MAX_DAMAGE),
            max_iterations: m("ehpCalcMaxIterationsToCalc", EHP_CALC_MAX_ITERATIONS as f64) as u32,
            smoothing_passes: m("maxHitSmoothingPasses", MAX_HIT_SMOOTHING_PASSES as f64) as u32,
        }
    }
}

/// Result facts of one estimation beyond the output keys.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EhpResult {
    /// `env.configInput.enemyDamageType or "Average"`.
    pub damage_category: String,
    pub any_bypass: bool,
    pub any_guard: bool,
    pub any_aegis: bool,
    pub only_shared_mind_over_matter: bool,
    pub any_specific_mind_over_matter: bool,
    pub section_any_specific_types: bool,
    pub specific_type_avoidance: bool,
    pub iteration_limit_hit: bool,
}

/// `calcs.buildDefenceEstimations(env, env.player)` (CalcDefence.lua 2222–3990): writes the EHP
/// / maximum hit outputs into `env.output`. Emits `calc.ehp_iteration_limit` when
/// `numberOfHitsToDie` stops at its iteration cap with the actor alive.
// @spec CAP-08#6.5, CAP-08#8
pub fn build_defence_estimations(env: &mut Env<'_>, config: &ConfigContext) -> EhpResult {
    let mut res = EhpResult::default();
    let specific_avoid = mitigation::defence_prerequisites(env);
    res.specific_type_avoidance = specific_avoid;
    let misc = Misc::of(env);
    let cat: String = match config.input.get("enemyDamageType") {
        Some(ConfigValue::String(s)) if !s.is_empty() => s.clone(),
        _ => "Average".into(),
    };
    res.damage_category = cat.clone();
    let cat = cat.as_str();
    let dot = cat == "DamageOverTime";

    let mut hit = mitigation::compute_hit_mitigation(env, config, &misc, cat, dot, specific_avoid);
    let layers = pools::compute_pool_layers(env, &mut res);
    let ctx = PoolCtx::of(env);
    recovery::compute_ehp_and_recoup(env, config, &misc, &ctx, &hit, cat, dot, specific_avoid, &mut res);
    max_hit::compute_max_hit_taken(env, &misc, &ctx, &mut hit, &layers);
    recovery::compute_degens(env, config, &hit, &layers, dot);
    res
}
