//! Natively ported skill behavior hooks (docs/specs/CAP-06 §4.1, §8; CAP-08 §6.3): the Lua
//! closures a granted effect carries (`preDamageFunc`, …) re-implemented in Rust and registered
//! by pack hook id. [`crate::gem::SkillCatalog::hook_implemented`] consults [`is_native`], so a
//! registered hook raises neither `skill.unsupported_hook` nor `calc.unsupported_hook`;
//! [`crate::offence`] runs it at the same point of `calcs.offence` as `runSkillFunc(kind)`.

use pob2_mods::ModKind;

use crate::offence::Off;

/// A ported hook: `grantedEffect[kind](activeSkill, output)` over the offence state.
pub type HookFn = for<'r, 'a> fn(&mut Off<'r, 'a>);

/// Pack hook id → native implementation.
const NATIVE_HOOKS: &[(&str, HookFn)] = &[("skills:skills.BonestormPlayer.preDamageFunc", bonestorm_pre_damage), (crate::infernal_legion::PRE_DAMAGE_HOOK, crate::infernal_legion::pre_damage)];

/// The native implementation registered for a pack hook id.
// @spec CAP-06#4.1, CAP-06#8
pub fn native(hook: &str) -> Option<HookFn> {
    NATIVE_HOOKS.iter().find(|(id, _)| *id == hook).map(|(_, f)| *f)
}

/// `true` when the engine implements `hook` natively.
// @spec CAP-06#4.1, CAP-06#8
pub fn is_native(hook: &str) -> bool {
    native(hook).is_some()
}

/// The Lua function kind of a pack hook id (`…​.preDamageFunc` → `preDamageFunc`).
// @spec CAP-06#4.1
pub fn kind(hook: &str) -> &str {
    hook.rsplit('.').next().unwrap_or(hook)
}

/// `BonestormPlayer.preDamageFunc`: with `stage = Σ BASE Multiplier:BonestormStage`,
/// `skillData.hitTimeMultiplier = skillData.channelTimeMultiplier = ceil(stage /
/// output.ProjectileCount)` and `skillData.dpsMultiplier = stage`. (Lua's `/ … or 1` binds to
/// the quotient, which is never nil, so the fallback is dead; a missing count reads as 1.)
// @spec CAP-08#6.3, CAP-06#4.1
pub fn bonestorm_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:BonestormStage"]);
    let proj = off.o[0].get("ProjectileCount").unwrap_or(1.0);
    let mult = libm::ceil(stage / proj);
    off.data.insert("hitTimeMultiplier".into(), mult);
    off.data.insert("channelTimeMultiplier".into(), mult);
    off.data.insert("dpsMultiplier".into(), stage);
}
