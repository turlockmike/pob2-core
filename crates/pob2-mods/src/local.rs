//! Local vs global item mods (CAP-03 §6.4), mirroring PoB2 `Classes/Item.lua` `calcLocal`: a mod
//! is local when its `(name, type, flags)` is one the item's category consumes, its keyword
//! flags are 0 and it has no tag other than `InSlot`. Local mods feed CAP-05 item math (weapon
//! damage/speed/crit, armour/evasion/ES/block, flask/charm stats, sceptre Spirit, quality,
//! requirements) and are never added to the global ModDB.

use crate::flags::ModFlags;
use crate::model::{Mod, ModKind, TagKind};
use crate::parser::{ItemKind, LineContext};

/// `(name, kind, flags)` triples consumed by `calcLocal` on every item (`baseList` calls).
const ALL_ITEMS: &[(&str, &str, u64)] = &[
    ("Quality", "BASE", 0),
    ("SocketedIdolsUseBondedModifiers", "FLAG", 0),
    ("SocketedSoulCoreEffect", "INC", 0),
    ("SocketedRuneEffect", "INC", 0),
    ("SocketedAugmentItemEffect", "INC", 0),
    ("SocketedJewelEffect", "INC", 0),
    ("CanSocketJewelBaseDiamond", "FLAG", 0),
    ("CanSocketJewelBaseSapphire", "FLAG", 0),
    ("CanSocketJewelBaseEmerald", "FLAG", 0),
    ("CanSocketJewelBaseRuby", "FLAG", 0),
    ("NoAttributeRequirements", "FLAG", 0),
    ("AttributeRequirementsConverted", "FLAG", 0),
    ("AttributeRequirementsConvertedToStrength", "BASE", 0),
    ("AttributeRequirementsConvertedToDexterity", "BASE", 0),
    ("AttributeRequirementsConvertedToIntelligence", "BASE", 0),
    ("StrRequirement", "BASE", 0),
    ("StrRequirement", "INC", 0),
    ("DexRequirement", "BASE", 0),
    ("DexRequirement", "INC", 0),
    ("IntRequirement", "BASE", 0),
    ("IntRequirement", "INC", 0),
];

const WEAPON: &[(&str, &str, u64)] = &[
    ("Speed", "INC", ModFlags::ATTACK.0),
    ("ReloadSpeed", "INC", ModFlags::ATTACK.0),
    ("AlternateQualityLocalAttackSpeedPer8Quality", "INC", 0),
    ("WeaponRange", "BASE", 0),
    ("WeaponRangeMetre", "BASE", 0),
    ("AlternateQualityLocalWeaponRangePer10Quality", "BASE", 0),
    ("LocalElementalDamage", "INC", 0),
    ("PhysicalDamage", "INC", 0),
    ("LocalFireDamage", "INC", 0),
    ("LocalColdDamage", "INC", 0),
    ("LocalLightningDamage", "INC", 0),
    ("AlternateQualityWeapon", "BASE", 0),
    ("CritChance", "BASE", 0),
    ("CritChance", "INC", 0),
    ("AlternateQualityLocalCritChancePer4Quality", "INC", 0),
    ("PhysicalMin", "BASE", 0),
    ("PhysicalMax", "BASE", 0),
    ("LightningMin", "BASE", 0),
    ("LightningMax", "BASE", 0),
    ("ColdMin", "BASE", 0),
    ("ColdMax", "BASE", 0),
    ("FireMin", "BASE", 0),
    ("FireMax", "BASE", 0),
    ("ChaosMin", "BASE", 0),
    ("ChaosMax", "BASE", 0),
];

const ARMOUR: &[(&str, &str, u64)] = &[
    ("Armour", "BASE", 0),
    ("Armour", "INC", 0),
    ("ArmourAndEvasion", "BASE", 0),
    ("ArmourAndEvasion", "INC", 0),
    ("Evasion", "BASE", 0),
    ("Evasion", "INC", 0),
    ("EvasionAndEnergyShield", "BASE", 0),
    ("EvasionAndEnergyShield", "INC", 0),
    ("EnergyShield", "BASE", 0),
    ("EnergyShield", "INC", 0),
    ("ArmourAndEnergyShield", "BASE", 0),
    ("ArmourAndEnergyShield", "INC", 0),
    ("Ward", "BASE", 0),
    ("Ward", "INC", 0),
    ("EvasionPerLevel", "BASE", 0),
    ("EnergyShieldPerLevel", "BASE", 0),
    ("WardPerLevel", "BASE", 0),
    ("Defences", "INC", 0),
    ("AlternateQualityArmour", "BASE", 0),
];

const BLOCK: &[(&str, &str, u64)] = &[("BlockChance", "BASE", 0), ("BlockChance", "INC", 0)];

const FLASK_CHARM: &[(&str, &str, u64)] = &[
    ("FlaskCharges", "BASE", 0),
    ("FlaskCharges", "INC", 0),
    ("FlaskChargesUsed", "INC", 0),
    ("FlaskChargesGenerated", "BASE", 0),
    ("FlaskChargesGained", "INC", 0),
    ("FlaskChargeRecovery", "INC", 0),
    ("LocalEffect", "INC", 0),
    ("Duration", "INC", 0),
    ("Duration", "MORE", 0),
];

const FLASK: &[(&str, &str, u64)] = &[
    ("FlaskInstantRecovery", "BASE", 0),
    ("FlaskAdditionalLifeRecovery", "BASE", 0),
    ("LifeFlaskEffectNotRemoved", "FLAG", 0),
    ("ManaFlaskEffectNotRemoved", "FLAG", 0),
    ("FlaskEffect", "INC", 0),
    ("FlaskRecovery", "INC", 0),
    ("FlaskRecoveryRate", "INC", 0),
];

const CHARM: &[(&str, &str, u64)] = &[("CharmEffect", "INC", 0)];
const SPIRIT: &[(&str, &str, u64)] = &[("Spirit", "BASE", 0), ("Spirit", "INC", 0)];
const BELT: &[(&str, &str, u64)] = &[("CharmLimit", "BASE", 0)];

/// `true` when `calcLocal` on an item of this kind would consume the mod (CAP-03 §6.4).
// @spec CAP-03#6.4
pub fn is_local(m: &Mod, cx: LineContext) -> bool {
    if m.keyword_flags.0 != 0 {
        return false;
    }
    if m.tags.first().is_some_and(|t| t.kind != Some(TagKind::InSlot)) {
        return false;
    }
    if m.name == "WeaponData" && m.kind == ModKind::List {
        return cx.item == ItemKind::Weapon;
    }
    let mut tables: Vec<&[(&str, &str, u64)]> = vec![ALL_ITEMS];
    match cx.item {
        ItemKind::Weapon => tables.push(WEAPON),
        ItemKind::Armour => {
            tables.push(ARMOUR);
            if cx.has_block {
                tables.push(BLOCK);
            }
        }
        ItemKind::Flask => {
            tables.push(FLASK_CHARM);
            tables.push(FLASK);
        }
        ItemKind::Charm => {
            tables.push(FLASK_CHARM);
            tables.push(CHARM);
        }
        ItemKind::Sceptre => tables.push(SPIRIT),
        ItemKind::Belt => tables.push(BELT),
        ItemKind::Jewel | ItemKind::Other => {}
    }
    let kind = m.kind.as_str();
    tables.iter().any(|t| t.iter().any(|&(n, k, f)| n == m.name && k == kind && f == m.flags.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tag;

    // @spec CAP-03#6.4
    #[test]
    fn local_classification_follows_calc_local() {
        let w = LineContext { item: ItemKind::Weapon, has_block: false };
        let a = LineContext { item: ItemKind::Armour, has_block: true };
        let s = LineContext { item: ItemKind::Sceptre, has_block: false };
        // weapon: added damage, local phys %, attack speed, crit are local
        assert!(is_local(&Mod::num("PhysicalMin", ModKind::Base, 5.0), w));
        assert!(is_local(&Mod::num("PhysicalDamage", ModKind::Inc, 40.0), w));
        assert!(is_local(&Mod::num("Speed", ModKind::Inc, 10.0).with_flags(ModFlags::ATTACK), w));
        assert!(is_local(&Mod::num("CritChance", ModKind::Inc, 20.0), w));
        assert!(is_local(&Mod::new("WeaponData", ModKind::List, crate::model::ModValue::Nil), w));
        // global variants: keyword-scoped damage, spell-flagged, tagged
        assert!(!is_local(&Mod::num("FireMin", ModKind::Base, 5.0).with_keywords(crate::flags::KeywordFlags::ATTACK), w));
        assert!(!is_local(&Mod::num("PhysicalDamage", ModKind::Inc, 40.0).with_flags(ModFlags::SPELL), w));
        assert!(!is_local(&Mod::num("Speed", ModKind::Inc, 10.0).tag(Tag::condition("X")), w));
        assert!(is_local(&Mod::num("Speed", ModKind::Inc, 10.0).with_flags(ModFlags::ATTACK).tag(Tag::new(TagKind::InSlot)), w));
        // armour / shield block / sceptre spirit / quality on anything
        assert!(is_local(&Mod::num("Armour", ModKind::Inc, 30.0), a));
        assert!(is_local(&Mod::num("BlockChance", ModKind::Inc, 30.0), a));
        assert!(!is_local(&Mod::num("Armour", ModKind::Inc, 30.0), w));
        assert!(is_local(&Mod::num("Spirit", ModKind::Inc, 36.0), s));
        assert!(!is_local(&Mod::num("Spirit", ModKind::Inc, 36.0), a));
        assert!(is_local(&Mod::num("Quality", ModKind::Base, 20.0), LineContext { item: ItemKind::Other, has_block: false }));
        // flask / charm / belt
        assert!(is_local(&Mod::num("FlaskEffect", ModKind::Inc, 10.0), LineContext { item: ItemKind::Flask, has_block: false }));
        assert!(is_local(&Mod::num("CharmEffect", ModKind::Inc, 10.0), LineContext { item: ItemKind::Charm, has_block: false }));
        assert!(is_local(&Mod::num("CharmLimit", ModKind::Base, 1.0), LineContext { item: ItemKind::Belt, has_block: false }));
        assert!(!is_local(&Mod::num("Life", ModKind::Base, 10.0), LineContext { item: ItemKind::Jewel, has_block: false }));
    }
}
