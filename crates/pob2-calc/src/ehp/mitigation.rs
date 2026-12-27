//! Armour reduction, enemy damage/penetration/crit placeholders, defence prerequisites, and hit mitigation.

use pob2_mods::round::round0;
use pob2_mods::{KeywordFlags, ModDB, ModFlags, ModKind, QueryConfig};

use super::max_hit::TakenCtx;
use super::{is_ele, out_bool, tonum, Misc, PHYSICAL};
use crate::config::ConfigContext;
use crate::perform::Env;
use crate::stat_keys::{with_concat, DMG_DAMAGE, DMG_MAX, DMG_MIN, DMG_MOD_NAMES, DMG_RESIST, DMG_RESIST_OVER_TIME};

const RECOUP_RATE_MOD: [&str; 3] = ["LifeRecoveryRateMod", "ManaRecoveryRateMod", "EnergyShieldRecoveryRateMod"];
const RECOUP_ALL: [[&str; 6]; 3] = [
    ["LifeRecoup", "PhysicalLifeRecoup", "LightningLifeRecoup", "ColdLifeRecoup", "FireLifeRecoup", "ChaosLifeRecoup"],
    ["ManaRecoup", "PhysicalManaRecoup", "LightningManaRecoup", "ColdManaRecoup", "FireManaRecoup", "ChaosManaRecoup"],
    ["EnergyShieldRecoup", "PhysicalEnergyShieldRecoup", "LightningEnergyShieldRecoup", "ColdEnergyShieldRecoup", "FireEnergyShieldRecoup", "ChaosEnergyShieldRecoup"],
];
const RECOUP_NO_REGEN: [&str; 3] = ["NoLifeRegen", "NoManaRegen", "NoEnergyShieldRegen"];
const RECOUP_CANNOT_GAIN: [&str; 3] = ["CannotGainLife", "CannotGainMana", "CannotGainEnergyShield"];
const RECOUP_PSEUDO: [&str; 3] = ["PhysicalDamageMitigatedLifePseudoRecoup", "PhysicalDamageMitigatedManaPseudoRecoup", "PhysicalDamageMitigatedEnergyShieldPseudoRecoup"];
const RECOUP_PSEUDO_DUR: [&str; 3] = ["PhysicalDamageMitigatedLifePseudoRecoupDuration", "PhysicalDamageMitigatedManaPseudoRecoupDuration", "PhysicalDamageMitigatedEnergyShieldPseudoRecoupDuration"];
const RECOUP_REGEN: [&str; 3] = ["LifeRegen", "ManaRegen", "EnergyShieldRegen"];

const DMG_DR_MAX: [&str; 5] = ["PhysicalDamageReductionMax", "LightningDamageReductionMax", "ColdDamageReductionMax", "FireDamageReductionMax", "ChaosDamageReductionMax"];
const DMG_BASE_DR: [&str; 5] = ["BasePhysicalDamageReduction", "BaseLightningDamageReduction", "BaseColdDamageReduction", "BaseFireDamageReduction", "BaseChaosDamageReduction"];
const DMG_BASE_DR_WH: [&str; 5] = ["BasePhysicalDamageReductionWhenHit", "BaseLightningDamageReductionWhenHit", "BaseColdDamageReductionWhenHit", "BaseFireDamageReductionWhenHit", "BaseChaosDamageReductionWhenHit"];
const DMG_DR_NAMES: [&[&str]; 5] = [
    &["PhysicalDamageReduction"],
    &["LightningDamageReduction", "ElementalDamageReduction"],
    &["ColdDamageReduction", "ElementalDamageReduction"],
    &["FireDamageReduction", "ElementalDamageReduction"],
    &["ChaosDamageReduction"],
];
const DMG_DR_WH: [&str; 5] = ["PhysicalDamageReductionWhenHit", "LightningDamageReductionWhenHit", "ColdDamageReductionWhenHit", "FireDamageReductionWhenHit", "ChaosDamageReductionWhenHit"];
const DMG_DR: [&str; 5] = ["PhysicalDamageReduction", "LightningDamageReduction", "ColdDamageReduction", "FireDamageReduction", "ChaosDamageReduction"];
const DMG_AVOID: [&str; 5] = ["AvoidPhysicalDamageChance", "AvoidLightningDamageChance", "AvoidColdDamageChance", "AvoidFireDamageChance", "AvoidChaosDamageChance"];
const ENEMY_DMG_VAR: [&str; 5] = ["enemyPhysicalDamage", "enemyLightningDamage", "enemyColdDamage", "enemyFireDamage", "enemyChaosDamage"];
const ENEMY_PEN_VAR: [&str; 5] = ["enemyPhysicalPen", "enemyLightningPen", "enemyColdPen", "enemyFirePen", "enemyChaosPen"];
const ENEMY_OVW_VAR: [&str; 5] = ["enemyPhysicalOverwhelm", "enemyLightningOverwhelm", "enemyColdOverwhelm", "enemyFireOverwhelm", "enemyChaosOverwhelm"];
const ENEMY_OVW_PH: [&str; 5] = ["enemyPhysicalenemyOverwhelm", "enemyLightningenemyOverwhelm", "enemyColdenemyOverwhelm", "enemyFireenemyOverwhelm", "enemyChaosenemyOverwhelm"];
const PHYS_SKILL_CONV_TO: [&str; 5] = ["PhysicalDamageSkillConvertToPhysical", "PhysicalDamageSkillConvertToLightning", "PhysicalDamageSkillConvertToCold", "PhysicalDamageSkillConvertToFire", "PhysicalDamageSkillConvertToChaos"];
const PHYS_CONV_TO: [&str; 5] = ["PhysicalDamageConvertToPhysical", "PhysicalDamageConvertToLightning", "PhysicalDamageConvertToCold", "PhysicalDamageConvertToFire", "PhysicalDamageConvertToChaos"];
const PHYS_GAIN_PAIR: [&[&str]; 5] = [
    &["PhysicalDamageGainAsPhysical", "DamageGainAsPhysical"],
    &["PhysicalDamageGainAsLightning", "DamageGainAsLightning"],
    &["PhysicalDamageGainAsCold", "DamageGainAsCold"],
    &["PhysicalDamageGainAsFire", "DamageGainAsFire"],
    &["PhysicalDamageGainAsChaos", "DamageGainAsChaos"],
];
const DMG_ENEMY_PEN: [&str; 5] = ["PhysicalEnemyPen", "LightningEnemyPen", "ColdEnemyPen", "FireEnemyPen", "ChaosEnemyPen"];
const DMG_ENEMY_MULT: [&str; 5] = ["PhysicalEnemyDamageMult", "LightningEnemyDamageMult", "ColdEnemyDamageMult", "FireEnemyDamageMult", "ChaosEnemyDamageMult"];
const DMG_ENEMY_OVW: [&str; 5] = ["PhysicalEnemyOverwhelm", "LightningEnemyOverwhelm", "ColdEnemyOverwhelm", "FireEnemyOverwhelm", "ChaosEnemyOverwhelm"];
const DMG_ENEMY_DMG: [&str; 5] = ["PhysicalEnemyDamage", "LightningEnemyDamage", "ColdEnemyDamage", "FireEnemyDamage", "ChaosEnemyDamage"];
const DMG_TAKEN_DAMAGE: [&str; 5] = ["PhysicalTakenDamage", "LightningTakenDamage", "ColdTakenDamage", "FireTakenDamage", "ChaosTakenDamage"];
const DMG_TAKEN_AS: [[&[&str]; 5]; 5] = [
    [&["PhysicalDamageTakenAsPhysical"], &["PhysicalDamageTakenAsLightning"], &["PhysicalDamageTakenAsCold"], &["PhysicalDamageTakenAsFire"], &["PhysicalDamageTakenAsChaos"]],
    [&["LightningDamageTakenAsPhysical", "ElementalDamageTakenAsPhysical"], &["LightningDamageTakenAsLightning", "ElementalDamageTakenAsLightning"], &["LightningDamageTakenAsCold", "ElementalDamageTakenAsCold"], &["LightningDamageTakenAsFire", "ElementalDamageTakenAsFire"], &["LightningDamageTakenAsChaos", "ElementalDamageTakenAsChaos"]],
    [&["ColdDamageTakenAsPhysical", "ElementalDamageTakenAsPhysical"], &["ColdDamageTakenAsLightning", "ElementalDamageTakenAsLightning"], &["ColdDamageTakenAsCold", "ElementalDamageTakenAsCold"], &["ColdDamageTakenAsFire", "ElementalDamageTakenAsFire"], &["ColdDamageTakenAsChaos", "ElementalDamageTakenAsChaos"]],
    [&["FireDamageTakenAsPhysical", "ElementalDamageTakenAsPhysical"], &["FireDamageTakenAsLightning", "ElementalDamageTakenAsLightning"], &["FireDamageTakenAsCold", "ElementalDamageTakenAsCold"], &["FireDamageTakenAsFire", "ElementalDamageTakenAsFire"], &["FireDamageTakenAsChaos", "ElementalDamageTakenAsChaos"]],
    [&["ChaosDamageTakenAsPhysical"], &["ChaosDamageTakenAsLightning"], &["ChaosDamageTakenAsCold"], &["ChaosDamageTakenAsFire"], &["ChaosDamageTakenAsChaos"]],
];
const DMG_FROM_HITS_TAKEN_AS: [[&[&str]; 5]; 5] = [
    [&["PhysicalDamageFromHitsTakenAsPhysical"], &["PhysicalDamageFromHitsTakenAsLightning"], &["PhysicalDamageFromHitsTakenAsCold"], &["PhysicalDamageFromHitsTakenAsFire"], &["PhysicalDamageFromHitsTakenAsChaos"]],
    [&["LightningDamageFromHitsTakenAsPhysical", "ElementalDamageFromHitsTakenAsPhysical"], &["LightningDamageFromHitsTakenAsLightning", "ElementalDamageFromHitsTakenAsLightning"], &["LightningDamageFromHitsTakenAsCold", "ElementalDamageFromHitsTakenAsCold"], &["LightningDamageFromHitsTakenAsFire", "ElementalDamageFromHitsTakenAsFire"], &["LightningDamageFromHitsTakenAsChaos", "ElementalDamageFromHitsTakenAsChaos"]],
    [&["ColdDamageFromHitsTakenAsPhysical", "ElementalDamageFromHitsTakenAsPhysical"], &["ColdDamageFromHitsTakenAsLightning", "ElementalDamageFromHitsTakenAsLightning"], &["ColdDamageFromHitsTakenAsCold", "ElementalDamageFromHitsTakenAsCold"], &["ColdDamageFromHitsTakenAsFire", "ElementalDamageFromHitsTakenAsFire"], &["ColdDamageFromHitsTakenAsChaos", "ElementalDamageFromHitsTakenAsChaos"]],
    [&["FireDamageFromHitsTakenAsPhysical", "ElementalDamageFromHitsTakenAsPhysical"], &["FireDamageFromHitsTakenAsLightning", "ElementalDamageFromHitsTakenAsLightning"], &["FireDamageFromHitsTakenAsCold", "ElementalDamageFromHitsTakenAsCold"], &["FireDamageFromHitsTakenAsFire", "ElementalDamageFromHitsTakenAsFire"], &["FireDamageFromHitsTakenAsChaos", "ElementalDamageFromHitsTakenAsChaos"]],
    [&["ChaosDamageFromHitsTakenAsPhysical"], &["ChaosDamageFromHitsTakenAsLightning"], &["ChaosDamageFromHitsTakenAsCold"], &["ChaosDamageFromHitsTakenAsFire"], &["ChaosDamageFromHitsTakenAsChaos"]],
];
const DMG_TAKEN_PAIR: [&[&str]; 5] = [
    &["DamageTaken", "PhysicalDamageTaken"],
    &["DamageTaken", "LightningDamageTaken"],
    &["DamageTaken", "ColdDamageTaken"],
    &["DamageTaken", "FireDamageTaken"],
    &["DamageTaken", "ChaosDamageTaken"],
];
const DMG_TAKEN_WH_PAIR: [&[&str]; 5] = [
    &["DamageTakenWhenHit", "PhysicalDamageTakenWhenHit"],
    &["DamageTakenWhenHit", "LightningDamageTakenWhenHit"],
    &["DamageTakenWhenHit", "ColdDamageTakenWhenHit"],
    &["DamageTakenWhenHit", "FireDamageTakenWhenHit"],
    &["DamageTakenWhenHit", "ChaosDamageTakenWhenHit"],
];
const DMG_REFLECT_PAIR: [&[&str]; 5] = [
    &["ReflectedDamageTaken", "PhysicalReflectedDamageTaken"],
    &["ReflectedDamageTaken", "LightningReflectedDamageTaken"],
    &["ReflectedDamageTaken", "ColdReflectedDamageTaken"],
    &["ReflectedDamageTaken", "FireReflectedDamageTaken"],
    &["ReflectedDamageTaken", "ChaosReflectedDamageTaken"],
];
const DMG_OT_PAIR: [&[&str]; 5] = [
    &["DamageTakenOverTime", "PhysicalDamageTakenOverTime"],
    &["DamageTakenOverTime", "LightningDamageTakenOverTime"],
    &["DamageTakenOverTime", "ColdDamageTakenOverTime"],
    &["DamageTakenOverTime", "FireDamageTakenOverTime"],
    &["DamageTakenOverTime", "ChaosDamageTakenOverTime"],
];
const DMG_TAKEN_FLAT_QUAD: [&[&str]; 5] = [
    &["DamageTaken", "PhysicalDamageTaken", "DamageTakenWhenHit", "PhysicalDamageTakenWhenHit"],
    &["DamageTaken", "LightningDamageTaken", "DamageTakenWhenHit", "LightningDamageTakenWhenHit"],
    &["DamageTaken", "ColdDamageTaken", "DamageTakenWhenHit", "ColdDamageTakenWhenHit"],
    &["DamageTaken", "FireDamageTaken", "DamageTakenWhenHit", "FireDamageTakenWhenHit"],
    &["DamageTaken", "ChaosDamageTaken", "DamageTakenWhenHit", "ChaosDamageTakenWhenHit"],
];
const DMG_TAKEN_HIT_MULT: [&str; 5] = ["PhysicalTakenHitMult", "LightningTakenHitMult", "ColdTakenHitMult", "FireTakenHitMult", "ChaosTakenHitMult"];
const DMG_ATK_TAKEN_HIT_MULT: [&str; 5] = ["PhysicalAttackTakenHitMult", "LightningAttackTakenHitMult", "ColdAttackTakenHitMult", "FireAttackTakenHitMult", "ChaosAttackTakenHitMult"];
const DMG_SPL_TAKEN_HIT_MULT: [&str; 5] = ["PhysicalSpellTakenHitMult", "LightningSpellTakenHitMult", "ColdSpellTakenHitMult", "FireSpellTakenHitMult", "ChaosSpellTakenHitMult"];
const DMG_TAKEN_REFLECT: [&str; 5] = ["PhysicalTakenReflect", "LightningTakenReflect", "ColdTakenReflect", "FireTakenReflect", "ChaosTakenReflect"];
const DMG_TAKEN_DOT_MULT: [&str; 5] = ["PhysicalTakenDotMult", "LightningTakenDotMult", "ColdTakenDotMult", "FireTakenDotMult", "ChaosTakenDotMult"];
const DMG_SELF_IGN_RES: [&str; 5] = ["SelfIgnorePhysicalResistance", "SelfIgnoreLightningResistance", "SelfIgnoreColdResistance", "SelfIgnoreFireResistance", "SelfIgnoreChaosResistance"];
const DMG_SELF_IGN_BASE_DR: [&str; 5] = ["SelfIgnoreBasePhysicalDamageReduction", "SelfIgnoreBaseLightningDamageReduction", "SelfIgnoreBaseColdDamageReduction", "SelfIgnoreBaseFireDamageReduction", "SelfIgnoreBaseChaosDamageReduction"];
const DMG_SELF_IGN_DR: [&str; 5] = ["SelfIgnorePhysicalDamageReduction", "SelfIgnoreLightningDamageReduction", "SelfIgnoreColdDamageReduction", "SelfIgnoreFireDamageReduction", "SelfIgnoreChaosDamageReduction"];
const DMG_PEN_IGNORE_PAIR: [&[&str]; 5] = [
    &["SelfIgnorePhysicalResistance", "EnemyCannotPenPhysicalResistance"],
    &["SelfIgnoreLightningResistance", "EnemyCannotPenLightningResistance"],
    &["SelfIgnoreColdResistance", "EnemyCannotPenColdResistance"],
    &["SelfIgnoreFireResistance", "EnemyCannotPenFireResistance"],
    &["SelfIgnoreChaosResistance", "EnemyCannotPenChaosResistance"],
];
const DMG_RES_WHEN_HIT: [&str; 5] = ["PhysicalResistWhenHit", "LightningResistWhenHit", "ColdResistWhenHit", "FireResistWhenHit", "ChaosResistWhenHit"];
const DMG_ARMOUR_NO: [&str; 5] = ["ArmourDoesNotApplyToPhysicalDamageTaken", "ArmourDoesNotApplyToLightningDamageTaken", "ArmourDoesNotApplyToColdDamageTaken", "ArmourDoesNotApplyToFireDamageTaken", "ArmourDoesNotApplyToChaosDamageTaken"];
const DMG_ARMOUR_YES: [&str; 5] = ["ArmourAppliesToPhysicalDamageTaken", "ArmourAppliesToLightningDamageTaken", "ArmourAppliesToColdDamageTaken", "ArmourAppliesToFireDamageTaken", "ArmourAppliesToChaosDamageTaken"];
const DMG_EV_NO: [&str; 5] = ["EvasionDoesNotApplyToPhysicalDamageTaken", "EvasionDoesNotApplyToLightningDamageTaken", "EvasionDoesNotApplyToColdDamageTaken", "EvasionDoesNotApplyToFireDamageTaken", "EvasionDoesNotApplyToChaosDamageTaken"];
const DMG_EV_YES: [&str; 5] = ["EvasionAppliesToPhysicalDamageTaken", "EvasionAppliesToLightningDamageTaken", "EvasionAppliesToColdDamageTaken", "EvasionAppliesToFireDamageTaken", "EvasionAppliesToChaosDamageTaken"];
const DMG_ES_NO: [&str; 5] = ["EnergyShieldDoesNotApplyToPhysicalDamageTaken", "EnergyShieldDoesNotApplyToLightningDamageTaken", "EnergyShieldDoesNotApplyToColdDamageTaken", "EnergyShieldDoesNotApplyToFireDamageTaken", "EnergyShieldDoesNotApplyToChaosDamageTaken"];
const DMG_ES_YES: [&str; 5] = ["EnergyShieldAppliesToPhysicalDamageTaken", "EnergyShieldAppliesToLightningDamageTaken", "EnergyShieldAppliesToColdDamageTaken", "EnergyShieldAppliesToFireDamageTaken", "EnergyShieldAppliesToChaosDamageTaken"];
const DMG_FROM_ATK_PAIR: [&[&str]; 5] = [
    &["DamageTakenFromAttacks", "PhysicalDamageTakenFromAttacks"],
    &["DamageTakenFromAttacks", "LightningDamageTakenFromAttacks"],
    &["DamageTakenFromAttacks", "ColdDamageTakenFromAttacks"],
    &["DamageTakenFromAttacks", "FireDamageTakenFromAttacks"],
    &["DamageTakenFromAttacks", "ChaosDamageTakenFromAttacks"],
];
const DMG_FROM_MELEE_TRIPLE: [&[&str]; 5] = [
    &["DamageTakenFromAttacks", "PhysicalDamageTakenFromAttacks", "PhysicalDamageTakenFromMeleeAttacks"],
    &["DamageTakenFromAttacks", "LightningDamageTakenFromAttacks", "LightningDamageTakenFromMeleeAttacks"],
    &["DamageTakenFromAttacks", "ColdDamageTakenFromAttacks", "ColdDamageTakenFromMeleeAttacks"],
    &["DamageTakenFromAttacks", "FireDamageTakenFromAttacks", "FireDamageTakenFromMeleeAttacks"],
    &["DamageTakenFromAttacks", "ChaosDamageTakenFromAttacks", "ChaosDamageTakenFromMeleeAttacks"],
];
const DMG_FROM_PROJ_TRIPLE: [&[&str]; 5] = [
    &["DamageTakenFromAttacks", "PhysicalDamageTakenFromAttacks", "PhysicalDamageTakenFromProjectileAttacks"],
    &["DamageTakenFromAttacks", "LightningDamageTakenFromAttacks", "LightningDamageTakenFromProjectileAttacks"],
    &["DamageTakenFromAttacks", "ColdDamageTakenFromAttacks", "ColdDamageTakenFromProjectileAttacks"],
    &["DamageTakenFromAttacks", "FireDamageTakenFromAttacks", "FireDamageTakenFromProjectileAttacks"],
    &["DamageTakenFromAttacks", "ChaosDamageTakenFromAttacks", "ChaosDamageTakenFromProjectileAttacks"],
];
const DMG_FROM_PROJ_ATK: [&str; 5] = ["PhysicalDamageTakenFromProjectileAttacks", "LightningDamageTakenFromProjectileAttacks", "ColdDamageTakenFromProjectileAttacks", "FireDamageTakenFromProjectileAttacks", "ChaosDamageTakenFromProjectileAttacks"];
const DMG_FROM_SPL_PAIR: [&[&str]; 5] = [
    &["DamageTakenFromSpells", "PhysicalDamageTakenFromSpells"],
    &["DamageTakenFromSpells", "LightningDamageTakenFromSpells"],
    &["DamageTakenFromSpells", "ColdDamageTakenFromSpells"],
    &["DamageTakenFromSpells", "FireDamageTakenFromSpells"],
    &["DamageTakenFromSpells", "ChaosDamageTakenFromSpells"],
];
const DMG_FROM_SPL_TRIPLE: [&[&str]; 5] = [
    &["DamageTakenFromSpells", "PhysicalDamageTakenFromSpells", "PhysicalDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpells", "LightningDamageTakenFromSpells", "LightningDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpells", "ColdDamageTakenFromSpells", "ColdDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpells", "FireDamageTakenFromSpells", "FireDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpells", "ChaosDamageTakenFromSpells", "ChaosDamageTakenFromSpellProjectiles"],
];
const DMG_FROM_SPL_PROJ_PAIR: [&[&str]; 5] = [
    &["DamageTakenFromSpellProjectiles", "PhysicalDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpellProjectiles", "LightningDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpellProjectiles", "ColdDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpellProjectiles", "FireDamageTakenFromSpellProjectiles"],
    &["DamageTakenFromSpellProjectiles", "ChaosDamageTakenFromSpellProjectiles"],
];
const DMG_TAKEN_FLAT: [&str; 5] = ["PhysicaltakenFlat", "LightningtakenFlat", "ColdtakenFlat", "FiretakenFlat", "ChaostakenFlat"];
const DMG_EFF_APPLIED_ARMOUR: [&str; 5] = ["PhysicalEffectiveAppliedArmour", "LightningEffectiveAppliedArmour", "ColdEffectiveAppliedArmour", "FireEffectiveAppliedArmour", "ChaosEffectiveAppliedArmour"];
const DMG_RESIST_TAKEN_MULT: [&str; 5] = ["PhysicalResistTakenHitMulti", "LightningResistTakenHitMulti", "ColdResistTakenHitMulti", "FireResistTakenHitMulti", "ChaosResistTakenHitMulti"];
const DMG_AFTER_REDUCT_MULT: [&str; 5] = ["PhysicalAfterReductionTakenHitMulti", "LightningAfterReductionTakenHitMulti", "ColdAfterReductionTakenHitMulti", "FireAfterReductionTakenHitMulti", "ChaosAfterReductionTakenHitMulti"];
const DMG_BASE_TAKEN_MULT: [&str; 5] = ["PhysicalBaseTakenHitMult", "LightningBaseTakenHitMult", "ColdBaseTakenHitMult", "FireBaseTakenHitMult", "ChaosBaseTakenHitMult"];
const DMG_TAKEN_HIT: [&str; 5] = ["PhysicalTakenHit", "LightningTakenHit", "ColdTakenHit", "FireTakenHit", "ChaosTakenHit"];

/// `calcs.armourReductionF(armour, raw)`.
pub fn armour_reduction_f(armour: f64, raw: f64, ratio: f64) -> f64 {
    if armour == 0.0 && raw == 0.0 {
        0.0
    } else if armour < 0.0 {
        let a = -armour;
        -(a / (a + raw * ratio) * 100.0)
    } else {
        armour / (armour + raw * ratio) * 100.0
    }
}

/// `calcs.armourReduction(armour, raw)` (rounded).
pub fn armour_reduction(armour: f64, raw: f64, ratio: f64) -> f64 {
    round0(armour_reduction_f(armour, raw, ratio))
}

/// `calcs.actionSpeedMod(actor)` over any actor's ModDB.
pub(super) fn action_speed_of(db: &ModDB<'_>, q: &QueryConfig<'_>, chains_cap: f64) -> f64 {
    let minimum = db.max_val(q, &["MinimumActionSpeed"]).unwrap_or(0.0);
    let max_reduction = db.max_val(q, &["MaximumActionSpeedReduction"]);
    let positive = |name: &str| db.tabulate(Some(ModKind::Inc), q, &[name]).iter().filter_map(|r| r.value.as_f64()).filter(|v| *v > 0.0).sum::<f64>();
    let (action, chains) = if db.flag(q, &["UnaffectedBySlows"]) {
        (positive("ActionSpeed"), positive("TemporalChainsActionSpeed"))
    } else {
        (db.sum(ModKind::Inc, q, &["ActionSpeed"]), db.sum(ModKind::Inc, q, &["TemporalChainsActionSpeed"]))
    };
    let mut m = 1.0 + (f64::max(-chains_cap, chains) + action) / 100.0;
    m = f64::max(minimum / 100.0, m);
    if let Some(r) = max_reduction {
        m = f64::min((100.0 - r) / 100.0, m);
    }
    m
}

/// Enemy damage / pen / crit / speed placeholders the `enemyIsBoss` closure sets
/// (`ConfigOptions.lua`): `round(monsterDamageTable[level] × 1.5 × <preset>DPSMult)` per
/// non-chaos type, chaos `round(damage / 2.5)` (`/ 4` for Uber), elemental pen
/// `pinnacleBossPen` / `uberBossPen`, crit 5 / `base_critical_hit_damage_bonus`, speed 700.
pub fn enemy_damage_placeholder(env: &Env<'_>, config: &ConfigContext, var: &str) -> Option<f64> {
    let misc = |k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let boss = config.boss.as_str();
    match var {
        "enemySpeed" => return Some(700.0),
        "enemyCritChance" => return Some(5.0),
        "enemyCritDamage" => return Some(env.game.minion.monster_constants.get("base_critical_hit_damage_bonus").copied().unwrap_or(30.0)),
        _ => {}
    }
    let level = match boss {
        "Pinnacle" | "Uber" => f64::max(config.enemy_level, 82.0),
        _ => config.enemy_level,
    };
    let table = &env.game.minion.monster_damage;
    let base = crate::constants::CombatData::at(table, level);
    let mult = match boss {
        "Boss" => misc("stdBossDPSMult", 4.0 / 4.40),
        "Pinnacle" => misc("pinnacleBossDPSMult", 8.0 / 4.40),
        "Uber" => misc("uberBossDPSMult", 10.0 / 4.25),
        _ => misc("normalEnemyDPSMult", 1.0 / 4.40),
    };
    let damage = round0(base * 1.5 * mult);
    let pen = match boss {
        "Pinnacle" => Some(misc("pinnacleBossPen", 15.0 / 5.0)),
        "Uber" => Some(misc("uberBossPen", 40.0 / 5.0)),
        _ => None,
    };
    match var {
        "enemyPhysicalDamage" | "enemyLightningDamage" | "enemyColdDamage" | "enemyFireDamage" => Some(damage),
        "enemyChaosDamage" => Some(round0(damage / if boss == "Uber" { 4.0 } else { 2.5 })),
        "enemyLightningPen" | "enemyColdPen" | "enemyFirePen" => pen,
        "enemyPhysicalOverwhelm" => None,
        _ => tonum(config.placeholder.get(var)),
    }
}

/// `env.configInput[var] or env.configPlaceholder[var]` for the enemy options, the placeholder
/// coming from the boss preset.
pub(super) fn enemy_input(env: &Env<'_>, config: &ConfigContext, var: &str) -> Option<f64> {
    tonum(config.input.get(var)).or_else(|| enemy_damage_placeholder(env, config, var))
}

/// Outputs of the tail of `calcs.defence` the estimation reads and the Phase 1 port has not
/// produced yet (spell suppression, dodge, recoup, damage reduction caps, recovery on block /
/// suppress, avoidances, crit damage reduction). Keys already present are kept.
pub(super) fn defence_prerequisites(env: &mut Env<'_>) -> bool {
    let misc = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let set_missing = |env: &mut Env<'_>, k: &'static str, v: f64| {
        if env.output.get(k).is_none() {
            env.out(k, v);
        }
    };
    let qe = env.qe();
    let enemy_cannot_suppress = env.enemy.flag(&qe, &["CannotBeSuppressed"]);
    let enemy_cannot_dodge = env.enemy.flag(&qe, &["CannotBeDodged"]);
    let enemy_reduce_dodge = env.enemy.sum(ModKind::Base, &qe, &["reduceEnemyDodge"]);

    // Spell suppression.
    let supp = env.override_num(&["SpellSuppressionChance"]).unwrap_or_else(|| env.sum(ModKind::Base, &["SpellSuppressionChance"]));
    let supp_cap = misc(env, "SuppressionChanceCap", 100.0);
    set_missing(env, "SpellSuppressionChance", f64::min(supp, supp_cap));
    let supp_effect = f64::max(misc(env, "SuppressionEffect", 40.0) + env.sum(ModKind::Base, &["SpellSuppressionEffect"]), 0.0);
    set_missing(env, "SpellSuppressionEffect", supp_effect);
    if env.output.get("EffectiveSpellSuppressionChance").is_none() {
        let mut eff = if enemy_cannot_suppress { 0.0 } else { env.output.num("SpellSuppressionChance") };
        let mut luck = 1.0;
        if env.mode_effective {
            luck = luck * (if env.flag(&["SpellSuppressionChanceIsLucky"]) { 2.0 } else { 1.0 }) / (if env.flag(&["SpellSuppressionChanceIsUnlucky"]) { 2.0 } else { 1.0 });
        }
        luck /= env.unlucky_worst_of;
        let mut guard = 0;
        while luck != 1.0 && guard < 64 {
            guard += 1;
            if luck > 1.0 {
                luck /= 2.0;
                eff = (1.0 - (1.0 - eff / 100.0).powi(2)) * 100.0;
            } else {
                luck *= 2.0;
                eff = eff / 100.0 * eff;
            }
        }
        env.out("EffectiveSpellSuppressionChance", eff);
    }

    // Dodge.
    if env.output.get("EffectiveAttackDodgeChance").is_none() {
        let attack = env.sum(ModKind::Base, &["AttackDodgeChance"]);
        let spell = env.sum(ModKind::Base, &["SpellDodgeChance"]);
        let attack_max = misc(env, "DodgeChanceCap", 75.0);
        let spell_max = env.override_num(&["SpellDodgeChanceMax"]).unwrap_or_else(|| env.sum(ModKind::Base, &["SpellDodgeChanceMax"]));
        env.out("AttackDodgeChance", f64::min(attack, attack_max));
        let mut ea = if enemy_cannot_dodge { 0.0 } else { f64::min(f64::max(attack - enemy_reduce_dodge, 0.0), attack_max) };
        env.out("SpellDodgeChance", f64::min(spell, spell_max));
        let mut es = if enemy_cannot_dodge { 0.0 } else { f64::min(f64::max(spell - enemy_reduce_dodge, 0.0), spell_max) };
        if env.mode_effective && env.flag(&["DodgeChanceIsUnlucky"]) {
            ea = ea / 100.0 * ea;
            es = es / 100.0 * es;
        }
        env.out("EffectiveAttackDodgeChance", ea);
        env.out("EffectiveSpellDodgeChance", es);
    }

    // Recoup.
    if env.output.get("anyRecoup").is_none() {
        let mut any = 0.0;
        for ri in 0..3 {
            let rate = env.output.get(RECOUP_RATE_MOD[ri]).unwrap_or(1.0);
            for key in RECOUP_ALL[ri] {
                let recoup = env.sum(ModKind::Base, &[key]);
                let v = recoup * rate;
                env.out(key, v);
                any += v;
            }
        }
        for ri in 0..3 {
            if env.flag(&[RECOUP_NO_REGEN[ri]]) || env.flag(&[RECOUP_CANNOT_GAIN[ri]]) {
                continue;
            }
            let base = env.sum(ModKind::Base, &[RECOUP_PSEUDO[ri]]);
            if base > 0.0 {
                let mut dur = env.sum(ModKind::Base, &[RECOUP_PSEUDO_DUR[ri]]);
                if dur == 0.0 {
                    dur = 4.0;
                }
                env.out(RECOUP_PSEUDO_DUR[ri], dur);
                let regen = RECOUP_REGEN[ri];
                let v = base * (1.0 + env.sum(ModKind::Inc, &[regen]) / 100.0) * env.more(&[regen]) * env.output.get(RECOUP_RATE_MOD[ri]).unwrap_or(1.0);
                env.out(RECOUP_PSEUDO[ri], v);
                any += v;
            }
        }
        env.out("anyRecoup", any);
    }

    // Damage reduction caps and base reductions.
    let cap = misc(env, "DamageReductionCap", 90.0);
    let global_max = env.max(&["DamageReductionMax"]).unwrap_or(cap);
    set_missing(env, "DamageReductionMax", global_max);
    for i in 0..5 {
        let key_max = DMG_DR_MAX[i];
        if env.output.get(key_max).is_none() {
            let type_max = f64::min(env.max(&[key_max]).unwrap_or(cap), global_max);
            env.out(key_max, type_max);
        }
        let type_max = env.output.num(key_max);
        let key_base = DMG_BASE_DR[i];
        if env.output.get(key_base).is_none() {
            let base = env.sum(ModKind::Base, DMG_DR_NAMES[i]);
            let g = f64::min(f64::min(f64::max(0.0, base), type_max), type_max);
            env.out(key_base, g);
            let when_hit = g + env.sum(ModKind::Base, &[DMG_DR_WH[i]]);
            env.out(DMG_BASE_DR_WH[i], f64::min(f64::min(when_hit, type_max), type_max));
        }
    }

    // Recovery on block / suppress.
    if env.output.get("LifeOnBlock").is_none() {
        let cannot = env.flag(&["CannotRecoverLifeOutsideLeech"]);
        let lob = if cannot { 0.0 } else { env.sum(ModKind::Base, &["LifeOnBlock"]) };
        let los = if cannot { 0.0 } else { env.sum(ModKind::Base, &["LifeOnSuppress"]) };
        env.out("LifeOnBlock", lob);
        env.out("LifeOnSuppress", los);
        for k in ["ManaOnBlock", "WardOnBlock", "EnergyShieldOnBlock", "EnergyShieldOnSpellBlock", "EnergyShieldOnSuppress"] {
            let mut v = env.sum(ModKind::Base, &[k]);
            if k == "EnergyShieldOnBlock" {
                let armour_pct = env.sum(ModKind::Base, &["ArmourAsEnergyShieldOnBlockPercent"]);
                if armour_pct > 0.0 {
                    v += env.output.num("Armour") * (armour_pct / 100.0);
                }
            }
            env.out(k, v);
        }
    }

    // Avoidances.
    let avoid_cap = misc(env, "AvoidChanceCap", 75.0);
    let mut specific = false;
    for k in DMG_AVOID {
        if env.output.get(k).is_none() {
            let v = f64::min(env.sum(ModKind::Base, &[k]), avoid_cap);
            env.out(k, v);
        }
        if env.output.num(k) > 0.0 {
            specific = true;
        }
    }
    if env.output.get("AvoidProjectilesChance").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["AvoidProjectilesChance"]), avoid_cap);
        env.out("AvoidProjectilesChance", v);
    }
    if env.output.get("AvoidAllDamageFromHitsChance").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["AvoidAllDamageFromHitsChance"]), avoid_cap);
        env.out("AvoidAllDamageFromHitsChance", v);
    }
    if env.output.get("ImpaleAvoidChance").is_none() {
        let v = if env.flag(&["ImpaleImmune"]) { 100.0 } else { f64::min(env.sum(ModKind::Base, &["AvoidImpale"]), 100.0) };
        env.out("ImpaleAvoidChance", v);
    }
    if env.output.get("CritExtraDamageReduction").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["ReduceCritExtraDamage"]), 100.0);
        env.out("CritExtraDamageReduction", v);
    }
    specific
}

/// Intermediate hit-mitigation outputs handed to the pool, EHP, max-hit and degen stages.
pub(super) struct HitMitigationState {
    pub(super) tc: TakenCtx,
    pub(super) shift: [[f64; 5]; 5],
    pub(super) dot_shift: [[f64; 5]; 5],
    pub(super) taken_dot_mult: [f64; 5],
    pub(super) taken_hit: [f64; 5],
    pub(super) enemy_damage_mult: [f64; 5],
    pub(super) total_enemy_damage_in: f64,
}

/// Chance-not-hit, enemy damage/crit, damage-taken-as shifts, taken multipliers, hit mitigation
/// per type, and stun threshold / chance (CalcDefence.lua).
#[allow(clippy::manual_clamp)]
pub(super) fn compute_hit_mitigation(
    env: &mut Env<'_>,
    config: &ConfigContext,
    misc: &Misc,
    cat: &str,
    dot: bool,
    specific_avoid: bool,
) -> HitMitigationState {
    let gm = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let o = |env: &Env<'_>, k: &str| env.output.num(k);

    // Chance to not be hit.
    if !dot {
        let worst_of = env.unlucky_worst_of;
        let avoid_all = 1.0 - o(env, "AvoidAllDamageFromHitsChance") / 100.0;
        let avoid_proj = 1.0 - (if specific_avoid { 0.0 } else { o(env, "AvoidProjectilesChance") }) / 100.0;
        let attack_dodge = 1.0 - o(env, "EffectiveAttackDodgeChance") / 100.0;
        let spell_dodge = 1.0 - o(env, "EffectiveSpellDodgeChance") / 100.0;
        let melee = 100.0 - (1.0 - o(env, "MeleeEvadeChance") / 100.0) * attack_dodge * avoid_all * 100.0;
        let proj = 100.0 - (1.0 - o(env, "ProjectileEvadeChance") / 100.0) * attack_dodge * avoid_all * avoid_proj * 100.0;
        let spell = 100.0 - (1.0 - o(env, "SpellEvadeChance") / 100.0) * spell_dodge * avoid_all * 100.0;
        let spell_proj = 100.0 - (1.0 - o(env, "SpellProjectileEvadeChance") / 100.0) * spell_dodge * avoid_all * avoid_proj * 100.0;
        let untyped = 100.0 - avoid_all * 100.0;
        env.out("MeleeNotHitChance", melee);
        env.out("ProjectileNotHitChance", proj);
        env.out("SpellNotHitChance", spell);
        env.out("SpellProjectileNotHitChance", spell_proj);
        env.out("UntypedNotHitChance", untyped);
        env.out("AverageNotHitChance", (melee + proj + spell + spell_proj) / 4.0);
        let avg_evade = (o(env, "MeleeEvadeChance") + o(env, "ProjectileEvadeChance") + spell + spell_proj) / 4.0;
        env.out("AverageEvadeChance", avg_evade);
        let mut not_hit = with_concat(&[cat, "NotHitChance"], |k| o(env, k));
        let mut evade = with_concat(&[cat, "EvadeChance"], |k| env.output.get(k)).unwrap_or(0.0);
        if worst_of > 1.0 {
            not_hit = not_hit / 100.0 * not_hit;
            evade = evade / 100.0 * evade;
            if worst_of == 4.0 {
                not_hit = not_hit / 100.0 * not_hit;
                evade = evade / 100.0 * evade;
            }
        }
        env.out("ConfiguredNotHitChance", not_hit);
        env.out("ConfiguredEvadeChance", evade);
    }

    // Enemy damage input and modifications.
    let q = env.q();
    let qe = env.qe();
    let enemy_mod = |names: &[&str]| -> f64 { (1.0 + env.enemy.sum(ModKind::Inc, &qe, names) / 100.0) * env.enemy.more(&qe, names) };
    let mut enemy_damage = [0.0f64; 5];
    let mut enemy_pen = [0.0f64; 5];
    let mut enemy_overwhelm = [0.0f64; 5];
    let mut enemy_damage_mult = [0.0f64; 5];
    let mut total_enemy_damage = 0.0;
    let mut total_enemy_damage_in = 0.0;
    let mut crit_chance_out = None;
    let mut crit_effect_out = None;
    if dot {
        for i in 0..5 {
            enemy_damage_mult[i] = enemy_mod(DMG_MOD_NAMES[i]);
        }
    } else {
        let never = env.enemy.flag(&qe, &["NeverCrit"]);
        let always = env.enemy.flag(&qe, &["AlwaysCrit"]);
        let mut crit = if never {
            0.0
        } else if always {
            100.0
        } else {
            let base = env.player.override_val(&q, &["enemyCritChance"]).and_then(|v| v.as_f64()).or_else(|| enemy_input(env, config, "enemyCritChance")).unwrap_or(0.0);
            let inc = 1.0 + env.player.sum(ModKind::Inc, &q, &["EnemyCritChance"]) / 100.0 + env.enemy.sum(ModKind::Inc, &qe, &["CritChance"]) / 100.0;
            f64::max(f64::min(base * inc * (1.0 - env.output.num("ConfiguredEvadeChance") / 100.0), 100.0), 0.0)
        };
        if env.player.flag(&q, &["EnemyUnluckyCrit"]) {
            crit = crit / 100.0 * crit;
        }
        let crit_base = enemy_input(env, config, "enemyCritDamage").unwrap_or(0.0);
        let hit_q = QueryConfig { flags: ModFlags::HIT, ..qe };
        let crit_damage = f64::max((crit_base + env.enemy.sum(ModKind::Base, &qe, &["CritMultiplier"])) * (1.0 + env.enemy.sum(ModKind::Inc, &hit_q, &["CritMultiplier"]) / 100.0) * env.enemy.more(&hit_q, &["CritMultiplier"]), 0.0);
        let crit_effect = 1.0 + crit / 100.0 * (crit_damage / 100.0) * (1.0 - env.output.num("CritExtraDamageReduction") / 100.0);
        crit_chance_out = Some(crit);
        crit_effect_out = Some(crit_effect);
        let enemy_cfg = QueryConfig { keyword_flags: KeywordFlags(!KeywordFlags::MATCH_ALL.0), ..qe };
        let mut conversion: [[Option<f64>; 5]; 5] = [[None; 5]; 5]; // [to][from]
        for i in 0..5 {
            let mult = enemy_mod(DMG_MOD_NAMES[i]);
            let var_d = ENEMY_DMG_VAR[i];
            let var_p = ENEMY_PEN_VAR[i];
            let var_o = ENEMY_OVW_VAR[i];
            let mut damage = tonum(config.input.get(var_d)).or_else(|| enemy_damage_placeholder(env, config, var_d)).unwrap_or(0.0);
            let pen = tonum(config.input.get(var_p)).or_else(|| enemy_damage_placeholder(env, config, var_p)).unwrap_or(0.0);
            // PoB reads the placeholder under the misspelt key `enemy<Type>enemyOverwhelm`.
            let mut overwhelm = tonum(config.input.get(var_o)).or_else(|| tonum(config.placeholder.get(ENEMY_OVW_PH[i]))).unwrap_or(0.0);
            damage += (env.enemy.sum(ModKind::Base, &enemy_cfg, &[DMG_MIN[i]]) + env.enemy.sum(ModKind::Base, &enemy_cfg, &[DMG_MAX[i]])) / 2.0;
            let mut conversion_total = 0.0;
            if i == PHYSICAL {
                let mut skill = [0.0f64; 5];
                let mut conv = [0.0f64; 5];
                let (mut total, mut total_skill) = (0.0, 0.0);
                for j in 0..5 {
                    skill[j] = env.enemy.sum(ModKind::Base, &enemy_cfg, &[PHYS_SKILL_CONV_TO[j]]);
                    conv[j] = env.enemy.sum(ModKind::Base, &enemy_cfg, &[PHYS_CONV_TO[j]]);
                    total_skill += skill[j];
                    total += conv[j];
                }
                if total_skill > 100.0 {
                    let m = 100.0 / total_skill;
                    total_skill *= m;
                    total = 0.0;
                    for j in 0..5 {
                        skill[j] *= m;
                        conv[j] = 0.0;
                    }
                } else if total + total_skill > 100.0 {
                    let m = (100.0 - total_skill) / total;
                    total *= m;
                    for c in conv.iter_mut() {
                        *c *= m;
                    }
                }
                conversion_total = total + total_skill;
                for j in 0..5 {
                    let gain = (env.enemy.sum(ModKind::Base, &enemy_cfg, PHYS_GAIN_PAIR[j]) + skill[j] + conv[j]) / 100.0;
                    if gain > 0.0 {
                        conversion[j][i] = Some(damage * gain);
                    }
                }
            }
            overwhelm += env.enemy.sum(ModKind::Base, &qe, &["PhysicalOverwhelm"]) + env.player.sum(ModKind::Base, &q, &["EnemyPhysicalOverwhelm"]);
            enemy_pen[i] = pen;
            enemy_damage_mult[i] = mult;
            enemy_overwhelm[i] = overwhelm;
            total_enemy_damage_in += damage;
            let mut out = damage * (1.0 - conversion_total / 100.0) * mult * crit_effect;
            for (from, d) in conversion[i].iter().enumerate() {
                if let Some(d) = d {
                    let mut buf = ["Damage", DMG_DAMAGE[i], DMG_DAMAGE[from], "ElementalDamage", "ElementalDamage"];
                    let mut len = 3;
                    if is_ele(i) {
                        buf[len] = "ElementalDamage";
                        len += 1;
                    }
                    if is_ele(from) {
                        buf[len] = "ElementalDamage";
                        len += 1;
                    }
                    out += d * enemy_mod(&buf[..len]) * crit_effect;
                }
            }
            enemy_damage[i] = out;
            total_enemy_damage += out;
        }
    }
    if let (Some(c), Some(e)) = (crit_chance_out, crit_effect_out) {
        env.out("EnemyCritChance", c);
        env.out("EnemyCritEffect", e);
    }
    for i in 0..5 {
        env.out(DMG_ENEMY_PEN[i], enemy_pen[i]);
        env.out(DMG_ENEMY_MULT[i], enemy_damage_mult[i]);
        env.out(DMG_ENEMY_OVW[i], enemy_overwhelm[i]);
        env.out(DMG_ENEMY_DMG[i], enemy_damage[i]);
    }
    env.out("totalEnemyDamage", total_enemy_damage);
    env.out("totalEnemyDamageIn", total_enemy_damage_in);

    // Damage taken as.
    let mut shift = [[0.0f64; 5]; 5];
    let mut dot_shift = [[0.0f64; 5]; 5];
    for i in 0..5 {
        let (mut dest_total, mut dot_total) = (0.0, 0.0);
        for j in 0..5 {
            if j == i {
                continue;
            }
            let d = env.sum(ModKind::Base, DMG_TAKEN_AS[i][j]);
            dot_shift[i][j] = d;
            dot_total += d;
            let h = env.sum(ModKind::Base, DMG_FROM_HITS_TAKEN_AS[i][j]);
            shift[i][j] = d + h;
            dest_total += shift[i][j];
        }
        dot_shift[i][i] = f64::max(100.0 - dot_total, 0.0);
        shift[i][i] = f64::max(100.0 - dest_total, 0.0);
    }
    let mut taken_damage = [0.0f64; 5];
    for i in 0..5 {
        taken_damage[i] = enemy_damage[i] * shift[i][i] / 100.0;
    }
    for i in 0..5 {
        for j in 0..5 {
            if i != j {
                taken_damage[j] += enemy_damage[i] * shift[i][j] / 100.0;
            }
        }
    }
    let mut total_taken = 0.0;
    for (i, td) in taken_damage.iter().enumerate() {
        env.out(DMG_TAKEN_DAMAGE[i], *td);
        total_taken += *td;
    }
    env.out("totalTakenDamage", total_taken);

    // Taken multipliers (hit, per hit source, reflect, DoT). PoB pins `AnyTakenReflect` to
    // false ("needs a rework").
    out_bool(env, "AnyTakenReflect", false);
    let mut taken_reflect = [0.0f64; 5];
    let mut taken_dot_mult = [0.0f64; 5];
    for i in 0..5 {
        let mut base_inc = env.sum(ModKind::Inc, DMG_TAKEN_PAIR[i]);
        let mut base_more = env.more(DMG_TAKEN_PAIR[i]);
        if is_ele(i) {
            base_inc += env.sum(ModKind::Inc, &["ElementalDamageTaken"]);
            base_more *= env.more(&["ElementalDamageTaken"]);
        }
        {
            let mut inc = base_inc + env.sum(ModKind::Inc, DMG_TAKEN_WH_PAIR[i]);
            let mut more = base_more * env.more(DMG_TAKEN_WH_PAIR[i]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalDamageTakenWhenHit"]);
                more *= env.more(&["ElementalDamageTakenWhenHit"]);
            }
            env.out(DMG_TAKEN_HIT_MULT[i], f64::max((1.0 + inc / 100.0) * more, 0.0));
            for (k, out_hit, out_dt) in [
                ("AttackDamageTaken", "AttackTakenHitMult", DMG_ATK_TAKEN_HIT_MULT[i]),
                ("SpellDamageTaken", "SpellTakenHitMult", DMG_SPL_TAKEN_HIT_MULT[i]),
            ] {
                let ti = inc + env.sum(ModKind::Inc, &[k]);
                let tm = more * env.more(&[k]);
                let v = f64::max((1.0 + ti / 100.0) * tm, 0.0);
                env.out(out_hit, v);
                env.out(out_dt, v);
            }
            inc += env.sum(ModKind::Inc, DMG_REFLECT_PAIR[i]);
            more *= env.more(DMG_REFLECT_PAIR[i]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalReflectedDamageTaken"]);
                more *= env.more(&["ElementalReflectedDamageTaken"]);
            }
            taken_reflect[i] = f64::max((1.0 + inc / 100.0) * more, 0.0);
            env.out(DMG_TAKEN_REFLECT[i], taken_reflect[i]);
        }
        {
            let mut inc = base_inc + env.sum(ModKind::Inc, DMG_OT_PAIR[i]);
            let mut more = base_more * env.more(DMG_OT_PAIR[i]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalDamageTakenOverTime"]);
                more *= env.more(&["ElementalDamageTakenOverTime"]);
            }
            let resist = if env.flag(&[DMG_SELF_IGN_RES[i]]) { 0.0 } else { env.output.get(DMG_RESIST_OVER_TIME[i]).unwrap_or_else(|| env.output.num(DMG_RESIST[i])) };
            let reduction = if env.flag(&[DMG_SELF_IGN_BASE_DR[i]]) { 0.0 } else { env.output.num(DMG_BASE_DR[i]) };
            taken_dot_mult[i] = f64::max((1.0 - resist / 100.0) * (1.0 - reduction / 100.0) * (1.0 + inc / 100.0) * more, 0.0);
            env.out(DMG_TAKEN_DOT_MULT[i], taken_dot_mult[i]);
        }
    }

    // Hit mitigation per type.
    let enemy_impale_chance = {
        let qe = env.qe();
        let flags = if matches!(cat, "Melee" | "Projectile" | "Average") { ModFlags::ATTACK } else { ModFlags::NONE };
        let qi = QueryConfig { flags, keyword_flags: KeywordFlags::NONE, ..qe };
        env.enemy.sum(ModKind::Base, &qi, &["ImpaleChance"]) * (if cat == "Average" { 0.5 } else { 1.0 }) * (1.0 - env.output.num("ImpaleAvoidChance"))
    };
    let mut tc = TakenCtx { shift, armour_ratio: misc.armour_ratio, ..Default::default() };
    let mut total_taken_hit = 0.0;
    let mut taken_hit = [0.0f64; 5];
    let armour = o(env, "Armour");
    let armour_defense = o(env, "ArmourDefense");
    let evasion = o(env, "Evasion");
    let energy_shield = o(env, "EnergyShield");
    for i in 0..5 {
        let resist = if env.flag(&[DMG_SELF_IGN_RES[i]]) { 0.0 } else { env.output.get(DMG_RES_WHEN_HIT[i]).unwrap_or_else(|| env.output.num(DMG_RESIST[i])) };
        let reduction = if env.flag(&[DMG_SELF_IGN_BASE_DR[i]]) {
            0.0
        } else {
            env.output.get(DMG_BASE_DR_WH[i]).unwrap_or_else(|| env.output.num(DMG_BASE_DR[i]))
        };
        let pen = if env.flag(DMG_PEN_IGNORE_PAIR[i]) { 0.0 } else { enemy_pen[i] };
        let overwhelm = if env.flag(&[DMG_SELF_IGN_DR[i]]) { 0.0 } else { enemy_overwhelm[i] };
        let damage = taken_damage[i];
        let mut impale = if enemy_impale_chance > 0.0 && i == PHYSICAL { damage * gm(env, "ImpaleStoredDamageBase", 0.1) } else { 0.0 };
        let mut armour_reduct = 0.0;
        let mut impale_armour_reduct = 0.0;
        let mut pct_armour = 0.0;
        if !env.flag(&[DMG_ARMOUR_NO[i]]) {
            // `calcs.defence` adds `ArmourAppliesToPhysicalDamageTaken BASE 100`.
            pct_armour = env.sum(ModKind::Base, &[DMG_ARMOUR_YES[i]]) + if i == PHYSICAL { 100.0 } else { 0.0 };
        }
        if is_ele(i) && !env.flag(&["ArmourDoesNotApplyToElementalDamageTaken"]) {
            pct_armour += env.sum(ModKind::Base, &["ArmourAppliesToElementalDamageTaken"]);
        }
        let mut applied = (armour * pct_armour / 100.0) * (1.0 + armour_defense);
        let pct_evasion = if !env.flag(&[DMG_EV_NO[i]]) { env.sum(ModKind::Base, &[DMG_EV_YES[i]]) } else { 0.0 };
        let pct_es = if !env.flag(&[DMG_ES_NO[i]]) { env.sum(ModKind::Base, &[DMG_ES_YES[i]]) } else { 0.0 };
        if pct_evasion > 0.0 {
            applied += f64::max(evasion * pct_evasion / 100.0, 0.0);
        }
        if pct_es > 0.0 {
            applied += f64::max(energy_shield * pct_es / 100.0, 0.0);
        }
        let res_mult = 1.0 - (if resist > 0.0 { f64::max(resist - pen, 0.0) } else { resist }) / 100.0;
        let mut flat = env.sum(ModKind::Base, DMG_TAKEN_FLAT_QUAD[i]);
        match cat {
            "Melee" => flat += env.sum(ModKind::Base, DMG_FROM_MELEE_TRIPLE[i]),
            "Projectile" => flat += env.sum(ModKind::Base, DMG_FROM_PROJ_TRIPLE[i]),
            "Spell" | "SpellProjectile" => flat += env.sum(ModKind::Base, DMG_FROM_SPL_TRIPLE[i]),
            "Average" => {
                flat += env.sum(ModKind::Base, DMG_FROM_ATK_PAIR[i]) / 2.0
                    + env.sum(ModKind::Base, &[DMG_FROM_PROJ_ATK[i]]) / 4.0
                    + env.sum(ModKind::Base, DMG_FROM_SPL_PAIR[i]) / 2.0
                    + env.sum(ModKind::Base, DMG_FROM_SPL_PROJ_PAIR[i]) / 4.0
            }
            _ => {}
        }
        env.out(DMG_TAKEN_FLAT[i], flat);
        let dr_max = o(env, DMG_DR_MAX[i]);
        if applied > 0.0 {
            armour_reduct = f64::min(dr_max, armour_reduction(applied, damage, misc.armour_ratio));
            if impale > 0.0 {
                impale_armour_reduct = f64::min(dr_max, armour_reduction(applied, impale, misc.armour_ratio));
            }
        }
        let total_reduct = f64::min(dr_max, armour_reduct + reduction);
        let reduct_mult = 1.0 - f64::max(f64::min(dr_max, total_reduct - overwhelm), 0.0) / 100.0;
        env.out(DMG_DR[i], 100.0 - reduct_mult * 100.0);
        if impale > 0.0 {
            impale = impale * res_mult * (1.0 - f64::max(f64::min(dr_max, f64::min(dr_max, impale_armour_reduct + reduction) - overwhelm), 0.0) / 100.0);
            impale = impale * enemy_impale_chance / 100.0 * 5.0 * taken_reflect[i];
        }
        let supp_chance = o(env, "EffectiveSpellSuppressionChance");
        let supp_effect = o(env, "SpellSuppressionEffect");
        let (taken_mult, supp_mult) = match cat {
            "Melee" | "Projectile" => (o(env, DMG_ATK_TAKEN_HIT_MULT[i]), 1.0),
            "Spell" | "SpellProjectile" => (o(env, DMG_SPL_TAKEN_HIT_MULT[i]), if supp_chance == 100.0 { 1.0 - supp_effect / 100.0 } else { 1.0 }),
            "Average" => ((o(env, DMG_SPL_TAKEN_HIT_MULT[i]) + o(env, DMG_ATK_TAKEN_HIT_MULT[i])) / 2.0, if supp_chance == 100.0 { 1.0 - supp_effect / 100.0 / 2.0 } else { 1.0 }),
            _ => (o(env, DMG_TAKEN_HIT_MULT[i]), 1.0),
        };
        let deflect_multi = if o(env, "DeflectChance") == 100.0 { 1.0 - o(env, "DeflectEffect") / 100.0 } else { 1.0 };
        env.out(DMG_EFF_APPLIED_ARMOUR[i], applied);
        env.out(DMG_RESIST_TAKEN_MULT[i], res_mult);
        let after = taken_mult * supp_mult * deflect_multi;
        env.out(DMG_AFTER_REDUCT_MULT[i], after);
        let base_mult = res_mult * reduct_mult;
        env.out(DMG_BASE_TAKEN_MULT[i], base_mult * after);
        taken_hit[i] = f64::max(damage * base_mult + flat, 0.0) * after + impale;
        env.out(DMG_TAKEN_HIT[i], taken_hit[i]);
        env.out(DMG_TAKEN_HIT_MULT[i], if damage > 0.0 { taken_hit[i] / damage } else { 0.0 });
        total_taken_hit += taken_hit[i];
        tc.taken_flat[i] = flat;
        tc.effective_applied_armour[i] = applied;
        tc.flat_dr[i] = reduction;
        tc.overwhelm[i] = overwhelm;
        tc.dr_max[i] = dr_max;
        tc.resist_mult[i] = res_mult;
        tc.after_reduction[i] = after;
    }
    env.out("totalTakenHit", total_taken_hit);

    // Stun.
    {
        let base = if env.flag(&["StunThresholdBasedOnEnergyShieldInsteadOfLife"]) {
            o(env, "EnergyShield") * env.sum(ModKind::Base, &["StunThresholdEnergyShieldPercent"]) / 100.0
        } else if env.flag(&["StunThresholdBasedOnManaInsteadOfLife"]) {
            o(env, "Mana") * env.sum(ModKind::Base, &["StunThresholdManaPercent"]) / 100.0
        } else if env.flag(&["ChaosInoculation"]) {
            o(env, "LifeBeforeChaosInoculation")
        } else {
            o(env, "Life")
        };
        let from_pool = threshold_from_energy_shield(env, "StunThresholdFromEnergyShield");
        let inc = 1.0 + env.sum(ModKind::Inc, &["StunThreshold"]) / 100.0;
        let more = env.more(&["StunThreshold"]);
        let threshold = (base + env.sum(ModKind::Base, &["StunThreshold"]) + from_pool) * inc * more;
        env.out("StunThreshold", threshold);
        let mut not_avoid = if env.flag(&["StunImmune"]) { 0.0 } else { 100.0 - f64::min(env.sum(ModKind::Base, &["AvoidStun"]), 100.0) };
        if o(env, "EnergyShield") > total_taken_hit && !env.flag(&["EnergyShieldProtectsMana"]) {
            not_avoid *= 0.5;
        }
        env.out("StunAvoidChance", 100.0 - not_avoid);
        if 100.0 - not_avoid >= 100.0 {
            env.out("StunDuration", 0.0);
            env.out("BlockDuration", 0.0);
        } else {
            let dur = 1.0 + env.sum(ModKind::Inc, &["StunDuration"]) / 100.0;
            let base_dur = gm(env, "StunBaseDuration", 0.35);
            let rec = 1.0 + env.sum(ModKind::Inc, &["StunRecovery"]) / 100.0;
            let rec_block = 1.0 + env.sum(ModKind::Inc, &["StunRecovery", "BlockRecovery"]) / 100.0;
            let tick = gm(env, "ServerTickRate", 1.0 / 0.033);
            env.out("StunDuration", libm::ceil(base_dur * dur / rec * tick) / tick);
            env.out("BlockDuration", libm::ceil(base_dur * dur / rec_block * tick) / tick);
        }
        let v = f64::min(env.sum(ModKind::Base, &["AvoidInterruptStun"]), 100.0);
        env.out("InterruptStunAvoidChance", v);
        let mut eff = total_taken_hit + taken_hit[PHYSICAL] * 0.25;
        if cat != "Average" {
            eff = eff * gm(env, "PhysicalStunMult", 1.0) * (1.0 + gm(env, "MeleeStunMult", 0.0) * 3.0) / 4.0;
        } else if cat != "Melee" {
            eff *= gm(env, "PhysicalStunMult", 1.0);
        }
        let base_chance = f64::min(gm(env, "StunBaseMult", 1.0) * eff / threshold, 100.0);
        let min_needed = gm(env, "MinStunChanceNeeded", 0.0);
        env.out("SelfStunChance", (if base_chance >= min_needed { base_chance } else { 0.0 }) * not_avoid / 100.0);
    }

    HitMitigationState {
        tc,
        shift,
        dot_shift,
        taken_dot_mult,
        taken_hit,
        enemy_damage_mult,
        total_enemy_damage_in,
    }
}

/// "Add X% of maximum Energy Shield to your Stun / Ailment Threshold", taken from Mana instead with
/// Indomitable Will.
pub(crate) fn threshold_from_energy_shield(env: &Env<'_>, stat: &str) -> f64 {
    let pool = if env.flag(&["IndomitableWill"]) { "Mana" } else { "EnergyShield" };
    libm::floor(env.output.num(pool) * env.sum(ModKind::Base, &[stat]) / 100.0)
}
