//! Infernal Legion (docs/specs/CAP-07 §4.4, CAP-06 §4.1): the native port of
//! `Data/Skills/minion.lua` `skills["InfernalLegion"].preDamageFunc`, the burning pseudo-hit a
//! minion emits when its summoning skill is supported by Infernal Legion.
//!
//! ```lua
//! preDamageFunc = function(activeSkill, output)
//!     local skillData = activeSkill.skillData
//!     local sml = activeSkill.skillModList
//!     local cfg = activeSkill.skillCfg
//!     local base = output.Life * skillData.selfFireExplosionLifeMultiplier
//!     skillData.FireBonusMin = base
//!     skillData.FireBonusMax = base
//!     sml:NewMod("CritChance", "INC", -0.5 * sml:Sum("INC", cfg, "CritChance"), "Infernal Legion")
//!     sml:NewMod("CritMultiplier", "INC", -0.5 * sml:Sum("INC", cfg, "CritMultiplier"), "Infernal Legion")
//! end
//! ```
//!
//! `output` is the minion's output table (its Life comes from the minion's `calcs.defence`), so
//! the hook reads `Life` from the minion env's output; `selfFireExplosionLifeMultiplier` is the
//! skill data `0.01 × Multiplier:InfernalLegionBaseDamage` re-read at offence time over the final
//! minion ModDB.

use pob2_mods::{Mod, ModKind};

use crate::offence::Off;

/// Pack hook id of the ported `preDamageFunc`.
pub const PRE_DAMAGE_HOOK: &str = "skills:skills.InfernalLegion.preDamageFunc";

/// Granted-effect id of the Infernal Legion minion skill.
pub const SKILL_ID: &str = "InfernalLegion";

/// `InfernalLegion.preDamageFunc`: `skillData.FireBonusMin = FireBonusMax = output.Life ×
/// skillData.selfFireExplosionLifeMultiplier`, then the minion's increased critical hit chance
/// and damage bonus are half-effective (`INC = -0.5 × Sum(INC)` for each, in that order).
// @spec CAP-07#4.4, CAP-06#4.1, CAP-08#6.3
pub fn pre_damage(off: &mut Off<'_, '_>) {
    let life = off.env.output.num("Life");
    let mult = off.sd("selfFireExplosionLifeMultiplier").unwrap_or(0.0);
    let base = life * mult;
    off.data.insert("FireBonusMin".into(), base);
    off.data.insert("FireBonusMax".into(), base);
    let cfg = off.skill_cfg();
    let crit = off.sum(ModKind::Inc, &cfg, &["CritChance"]);
    off.new_mod(Mod::num("CritChance", ModKind::Inc, -0.5 * crit), "Infernal Legion");
    let crit_mult = off.sum(ModKind::Inc, &cfg, &["CritMultiplier"]);
    off.new_mod(Mod::num("CritMultiplier", ModKind::Inc, -0.5 * crit_mult), "Infernal Legion");
}
