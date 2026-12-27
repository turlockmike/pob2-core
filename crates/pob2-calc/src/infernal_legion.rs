//! Infernal Legion (docs/specs/CAP-07 §4.4): the burning aura a minion emits when its summoning
//! skill is supported by Infernal Legion. The skill never hits (`fakeHit`); its stat set overrides
//! the Fire damage its Ignite is based on with `Multiplier:InfernalLegionBaseDamage`, so the
//! generic ailment section of [`crate::offence`] evaluates it without a hook.

/// Granted-effect id of the Infernal Legion minion skill.
pub const SKILL_ID: &str = "InfernalLegion";
