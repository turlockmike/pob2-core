//! Natively ported skill behavior hooks (docs/specs/CAP-06 §4.1, §8; CAP-08 §6.3): the Lua
//! closures a granted effect carries (`preDamageFunc`, …) re-implemented in Rust and registered
//! by pack hook id. [`crate::gem::SkillCatalog::hook_implemented`] consults [`is_native`], so a
//! registered hook raises neither `skill.unsupported_hook` nor `calc.unsupported_hook`;
//! [`crate::offence`] runs it at the same point of `calcs.offence` as `runSkillFunc(kind)`.
//!
//! Modules: [`channeling`] (stage-scaled channelled skills), [`explode`] (explosions) and
//! [`combat`] (melee mobility). Every hook carries its PoE2 0.5.5 gem description.

pub mod channeling;
pub mod combat;
pub mod explode;

pub use channeling::*;
pub use combat::*;
pub use explode::*;

use crate::offence::Off;

/// A ported hook: `grantedEffect[kind](activeSkill, output)` over the offence state.
pub type HookFn = for<'r, 'a> fn(&mut Off<'r, 'a>);

/// Pack hook id → native implementation (all `preDamageFunc` hooks of the pack).
const NATIVE_HOOKS: &[(&str, HookFn)] = &[
    ("skills:skills.BonestormPlayer.preDamageFunc", bonestorm_pre_damage),
    (DARK_CONSEQUENCES_HOOK, dark_consequences_pre_damage),
    ("skills:skills.DetonatingArrowPlayer.preDamageFunc", detonating_arrow_pre_damage),
    ("skills:skills.EnemyExplode.preDamageFunc", enemy_explode_pre_damage),
    ("skills:skills.ArcticCyclonePlayer.preDamageFunc", cyclone_pre_damage),
    ("skills:skills.CyclonePlayer.preDamageFunc", cyclone_pre_damage),
    ("skills:skills.EvisceratePlayer.preDamageFunc", eviscerate_pre_damage),
    ("skills:skills.InfernalStepPlayer.preDamageFunc", infernal_step_pre_damage),
    ("skills:skills.PerforatePlayer.preDamageFunc", perforate_pre_damage),
    ("skills:skills.FlameblastPlayer.preDamageFunc", flameblast_pre_damage),
    ("skills:skills.FlickerStrikePlayer.preDamageFunc", flicker_strike_pre_damage),
    ("skills:skills.GatheringStormPlayer.preDamageFunc", channel_percent_of_attack_time_pre_damage),
    ("skills:skills.IncineratePlayer.preDamageFunc", incinerate_pre_damage),
    ("skills:skills.MinionInstability.preDamageFunc", minion_instability_pre_damage),
    ("skills:skills.PerfectStrikePlayer.preDamageFunc", channel_percent_of_attack_time_pre_damage),
    ("skills:skills.PlasmaBlastPlayer.preDamageFunc", plasma_blast_pre_damage),
    ("skills:skills.ShieldChargePlayer.preDamageFunc", shield_charge_pre_damage),
    ("skills:skills.SnipePlayer.preDamageFunc", channel_percent_of_attack_time_pre_damage),
    ("skills:skills.SuperchargedSlamPlayer.preDamageFunc", supercharged_slam_pre_damage),
    ("skills:skills.TemperWeaponPlayer.preDamageFunc", temper_weapon_pre_damage),
];

/// The native implementation registered for a pack hook id.
pub fn native(hook: &str) -> Option<HookFn> {
    NATIVE_HOOKS.iter().find(|(id, _)| *id == hook).map(|(_, f)| *f)
}

/// `true` when the engine implements `hook` natively.
pub fn is_native(hook: &str) -> bool {
    native(hook).is_some()
}

/// The Lua function kind of a pack hook id (`….preDamageFunc` → `preDamageFunc`).
pub fn kind(hook: &str) -> &str {
    hook.rsplit('.').next().unwrap_or(hook)
}
