//! Precomputed static stat-name lookup tables for hot calculation queries (Phase 12 P2c).
//!
//! Eliminates `format!()` and `vec![]` heap allocations in `defence`, `perform`, `offence`,
//! `ehp`, `ailments`, `recovery`, `skills`, and `gem`. Every table is a compile-time `const`
//! array of `&'static str` or `&'static [&'static str]` indexed by fixed domain enums/indices.

/// Standard 3 resource pools (`Life`, `Mana`, `Spirit`).
pub const POOLS: [&str; 3] = ["Life", "Mana", "Spirit"];

/// Build a prefixed/concatenated key on the stack (falling back to heap only if > 160 bytes)
/// and pass `&str` to `f`. Zero heap allocation for all normal PoB stat/condition/multiplier names.
#[inline]
pub fn with_concat<R>(parts: &[&str], f: impl FnOnce(&str) -> R) -> R {
    let total: usize = parts.iter().map(|s| s.len()).sum();
    if total <= 160 {
        let mut buf = [0u8; 160];
        let mut pos = 0;
        for p in parts {
            let b = p.as_bytes();
            buf[pos..pos + b.len()].copy_from_slice(b);
            pos += b.len();
        }
        // SAFETY-free: every part is valid UTF-8, so concatenation is valid UTF-8.
        if let Ok(s) = std::str::from_utf8(&buf[..pos]) {
            return f(s);
        }
    }
    let mut owned = String::with_capacity(total);
    for p in parts {
        owned.push_str(p);
    }
    f(&owned)
}

/// Map a damage type name to its index in `["Physical", "Lightning", "Cold", "Fire", "Chaos"]` (`0..5`).
#[inline]
pub fn dmg_type_index(name: &str) -> Option<usize> {
    match name {
        "Physical" => Some(0),
        "Lightning" => Some(1),
        "Cold" => Some(2),
        "Fire" => Some(3),
        "Chaos" => Some(4),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Per-damage-type keys (indexed 0..5 = Physical, Lightning, Cold, Fire, Chaos)
// ---------------------------------------------------------------------------

pub const DMG_DAMAGE: [&str; 5] = [
    "PhysicalDamage", "LightningDamage", "ColdDamage", "FireDamage", "ChaosDamage",
];
pub const DMG_MIN: [&str; 5] = [
    "PhysicalMin", "LightningMin", "ColdMin", "FireMin", "ChaosMin",
];
pub const DMG_EFF_MULT: [&str; 5] = ["PhysicalEffMult", "LightningEffMult", "ColdEffMult", "FireEffMult", "ChaosEffMult"];
pub const DMG_MAX: [&str; 5] = [
    "PhysicalMax", "LightningMax", "ColdMax", "FireMax", "ChaosMax",
];
pub const DMG_SELF_MIN: [&str; 5] = [
    "SelfPhysicalMin", "SelfLightningMin", "SelfColdMin", "SelfFireMin", "SelfChaosMin",
];
pub const DMG_SELF_MAX: [&str; 5] = [
    "SelfPhysicalMax", "SelfLightningMax", "SelfColdMax", "SelfFireMax", "SelfChaosMax",
];
pub const DMG_BONUS_MIN: [&str; 5] = [
    "PhysicalBonusMin", "LightningBonusMin", "ColdBonusMin", "FireBonusMin", "ChaosBonusMin",
];
pub const DMG_BONUS_MAX: [&str; 5] = [
    "PhysicalBonusMax", "LightningBonusMax", "ColdBonusMax", "FireBonusMax", "ChaosBonusMax",
];
pub const DMG_MIN_BASE: [&str; 5] = [
    "PhysicalMinBase", "LightningMinBase", "ColdMinBase", "FireMinBase", "ChaosMinBase",
];
pub const DMG_MAX_BASE: [&str; 5] = [
    "PhysicalMaxBase", "LightningMaxBase", "ColdMaxBase", "FireMaxBase", "ChaosMaxBase",
];
pub const DMG_SUMMED_MIN_BASE: [&str; 5] = [
    "PhysicalSummedMinBase", "LightningSummedMinBase", "ColdSummedMinBase", "FireSummedMinBase", "ChaosSummedMinBase",
];
pub const DMG_SUMMED_MAX_BASE: [&str; 5] = [
    "PhysicalSummedMaxBase", "LightningSummedMaxBase", "ColdSummedMaxBase", "FireSummedMaxBase", "ChaosSummedMaxBase",
];
pub const DMG_STORED_COMBINED_AVG: [&str; 5] = [
    "PhysicalStoredCombinedAvg", "LightningStoredCombinedAvg", "ColdStoredCombinedAvg", "FireStoredCombinedAvg", "ChaosStoredCombinedAvg",
];
pub const DMG_MORE_MIN: [&str; 5] = [
    "MinPhysicalDamage", "MinLightningDamage", "MinColdDamage", "MinFireDamage", "MinChaosDamage",
];
pub const DMG_MORE_MAX: [&str; 5] = [
    "MaxPhysicalDamage", "MaxLightningDamage", "MaxColdDamage", "MaxFireDamage", "MaxChaosDamage",
];
pub const DMG_MOD_NAMES: [&[&str]; 5] = [
    &["Damage", "PhysicalDamage"],
    &["Damage", "LightningDamage", "ElementalDamage"],
    &["Damage", "ColdDamage", "ElementalDamage"],
    &["Damage", "FireDamage", "ElementalDamage"],
    &["Damage", "ChaosDamage"],
];
pub const DMG_ADDED_NAMES: [&[&str]; 5] = [
    &["AddedPhysicalDamage", "AddedDamage"],
    &["AddedLightningDamage", "AddedDamage"],
    &["AddedColdDamage", "AddedDamage"],
    &["AddedFireDamage", "AddedDamage"],
    &["AddedChaosDamage", "AddedDamage"],
];
pub const DMG_TAKEN_DOT_NAMES: [&[&str]; 5] = [
    &["DamageTaken", "DamageTakenOverTime", "PhysicalDamageTaken", "PhysicalDamageTakenOverTime"],
    &["DamageTaken", "DamageTakenOverTime", "LightningDamageTaken", "LightningDamageTakenOverTime"],
    &["DamageTaken", "DamageTakenOverTime", "ColdDamageTaken", "ColdDamageTakenOverTime"],
    &["DamageTaken", "DamageTakenOverTime", "FireDamageTaken", "FireDamageTakenOverTime"],
    &["DamageTaken", "DamageTakenOverTime", "ChaosDamageTaken", "ChaosDamageTakenOverTime"],
];
pub const DMG_RESIST: [&str; 5] = [
    "PhysicalResist", "LightningResist", "ColdResist", "FireResist", "ChaosResist",
];
pub const DMG_RESIST_OVER_TIME: [&str; 5] = [
    "PhysicalResistOverTime", "LightningResistOverTime", "ColdResistOverTime", "FireResistOverTime", "ChaosResistOverTime",
];
pub const DMG_DOT: [&str; 5] = [
    "PhysicalDot", "LightningDot", "ColdDot", "FireDot", "ChaosDot",
];
pub const DMG_DOT_EFF_MULT: [&str; 5] = [
    "PhysicalDotEffMult", "LightningDotEffMult", "ColdDotEffMult", "FireDotEffMult", "ChaosDotEffMult",
];
pub const DMG_DOT_MULT: [&str; 5] = [
    "PhysicalDotMultiplier", "LightningDotMultiplier", "ColdDotMultiplier", "FireDotMultiplier", "ChaosDotMultiplier",
];
pub const DMG_EFFECTIVE_EXPLODE_PCT: [&str; 5] = [
    "PhysicalEffectiveExplodePercentage",
    "LightningEffectiveExplodePercentage",
    "ColdEffectiveExplodePercentage",
    "FireEffectiveExplodePercentage",
    "ChaosEffectiveExplodePercentage",
];
pub const DMG_GAIN_NAMES: [[&[&str]; 5]; 5] = [
    [
        &["DamageAsPhysical", "DamageGainAsPhysical", "PhysicalDamageAsPhysical", "PhysicalDamageGainAsPhysical", "NonChaosDamageAsPhysical", "NonChaosDamageGainAsPhysical"],
        &["DamageAsLightning", "DamageGainAsLightning", "PhysicalDamageAsLightning", "PhysicalDamageGainAsLightning", "NonChaosDamageAsLightning", "NonChaosDamageGainAsLightning"],
        &["DamageAsCold", "DamageGainAsCold", "PhysicalDamageAsCold", "PhysicalDamageGainAsCold", "NonChaosDamageAsCold", "NonChaosDamageGainAsCold"],
        &["DamageAsFire", "DamageGainAsFire", "PhysicalDamageAsFire", "PhysicalDamageGainAsFire", "NonChaosDamageAsFire", "NonChaosDamageGainAsFire"],
        &["DamageAsChaos", "DamageGainAsChaos", "PhysicalDamageAsChaos", "PhysicalDamageGainAsChaos", "NonChaosDamageAsChaos", "NonChaosDamageGainAsChaos"],
    ],
    [
        &["DamageAsPhysical", "DamageGainAsPhysical", "LightningDamageAsPhysical", "LightningDamageGainAsPhysical", "ElementalDamageAsPhysical", "ElementalDamageGainAsPhysical", "NonChaosDamageAsPhysical", "NonChaosDamageGainAsPhysical"],
        &["DamageAsLightning", "DamageGainAsLightning", "LightningDamageAsLightning", "LightningDamageGainAsLightning", "ElementalDamageAsLightning", "ElementalDamageGainAsLightning", "NonChaosDamageAsLightning", "NonChaosDamageGainAsLightning"],
        &["DamageAsCold", "DamageGainAsCold", "LightningDamageAsCold", "LightningDamageGainAsCold", "ElementalDamageAsCold", "ElementalDamageGainAsCold", "NonChaosDamageAsCold", "NonChaosDamageGainAsCold"],
        &["DamageAsFire", "DamageGainAsFire", "LightningDamageAsFire", "LightningDamageGainAsFire", "ElementalDamageAsFire", "ElementalDamageGainAsFire", "NonChaosDamageAsFire", "NonChaosDamageGainAsFire"],
        &["DamageAsChaos", "DamageGainAsChaos", "LightningDamageAsChaos", "LightningDamageGainAsChaos", "ElementalDamageAsChaos", "ElementalDamageGainAsChaos", "NonChaosDamageAsChaos", "NonChaosDamageGainAsChaos"],
    ],
    [
        &["DamageAsPhysical", "DamageGainAsPhysical", "ColdDamageAsPhysical", "ColdDamageGainAsPhysical", "ElementalDamageAsPhysical", "ElementalDamageGainAsPhysical", "NonChaosDamageAsPhysical", "NonChaosDamageGainAsPhysical"],
        &["DamageAsLightning", "DamageGainAsLightning", "ColdDamageAsLightning", "ColdDamageGainAsLightning", "ElementalDamageAsLightning", "ElementalDamageGainAsLightning", "NonChaosDamageAsLightning", "NonChaosDamageGainAsLightning"],
        &["DamageAsCold", "DamageGainAsCold", "ColdDamageAsCold", "ColdDamageGainAsCold", "ElementalDamageAsCold", "ElementalDamageGainAsCold", "NonChaosDamageAsCold", "NonChaosDamageGainAsCold"],
        &["DamageAsFire", "DamageGainAsFire", "ColdDamageAsFire", "ColdDamageGainAsFire", "ElementalDamageAsFire", "ElementalDamageGainAsFire", "NonChaosDamageAsFire", "NonChaosDamageGainAsFire"],
        &["DamageAsChaos", "DamageGainAsChaos", "ColdDamageAsChaos", "ColdDamageGainAsChaos", "ElementalDamageAsChaos", "ElementalDamageGainAsChaos", "NonChaosDamageAsChaos", "NonChaosDamageGainAsChaos"],
    ],
    [
        &["DamageAsPhysical", "DamageGainAsPhysical", "FireDamageAsPhysical", "FireDamageGainAsPhysical", "ElementalDamageAsPhysical", "ElementalDamageGainAsPhysical", "NonChaosDamageAsPhysical", "NonChaosDamageGainAsPhysical"],
        &["DamageAsLightning", "DamageGainAsLightning", "FireDamageAsLightning", "FireDamageGainAsLightning", "ElementalDamageAsLightning", "ElementalDamageGainAsLightning", "NonChaosDamageAsLightning", "NonChaosDamageGainAsLightning"],
        &["DamageAsCold", "DamageGainAsCold", "FireDamageAsCold", "FireDamageGainAsCold", "ElementalDamageAsCold", "ElementalDamageGainAsCold", "NonChaosDamageAsCold", "NonChaosDamageGainAsCold"],
        &["DamageAsFire", "DamageGainAsFire", "FireDamageAsFire", "FireDamageGainAsFire", "ElementalDamageAsFire", "ElementalDamageGainAsFire", "NonChaosDamageAsFire", "NonChaosDamageGainAsFire"],
        &["DamageAsChaos", "DamageGainAsChaos", "FireDamageAsChaos", "FireDamageGainAsChaos", "ElementalDamageAsChaos", "ElementalDamageGainAsChaos", "NonChaosDamageAsChaos", "NonChaosDamageGainAsChaos"],
    ],
    [
        &["DamageAsPhysical", "DamageGainAsPhysical", "ChaosDamageAsPhysical", "ChaosDamageGainAsPhysical"],
        &["DamageAsLightning", "DamageGainAsLightning", "ChaosDamageAsLightning", "ChaosDamageGainAsLightning"],
        &["DamageAsCold", "DamageGainAsCold", "ChaosDamageAsCold", "ChaosDamageGainAsCold"],
        &["DamageAsFire", "DamageGainAsFire", "ChaosDamageAsFire", "ChaosDamageGainAsFire"],
        &["DamageAsChaos", "DamageGainAsChaos", "ChaosDamageAsChaos", "ChaosDamageGainAsChaos"],
    ],
];
pub const DMG_SKILL_GAIN_NAMES: [[&[&str]; 5]; 5] = [
    [
        &["SkillDamageGainAsPhysical", "SkillPhysicalDamageGainAsPhysical", "SkillNonChaosDamageGainAsPhysical"],
        &["SkillDamageGainAsLightning", "SkillPhysicalDamageGainAsLightning", "SkillNonChaosDamageGainAsLightning"],
        &["SkillDamageGainAsCold", "SkillPhysicalDamageGainAsCold", "SkillNonChaosDamageGainAsCold"],
        &["SkillDamageGainAsFire", "SkillPhysicalDamageGainAsFire", "SkillNonChaosDamageGainAsFire"],
        &["SkillDamageGainAsChaos", "SkillPhysicalDamageGainAsChaos", "SkillNonChaosDamageGainAsChaos"],
    ],
    [
        &["SkillDamageGainAsPhysical", "SkillLightningDamageGainAsPhysical", "SkillElementalDamageGainAsPhysical", "SkillNonChaosDamageGainAsPhysical"],
        &["SkillDamageGainAsLightning", "SkillLightningDamageGainAsLightning", "SkillElementalDamageGainAsLightning", "SkillNonChaosDamageGainAsLightning"],
        &["SkillDamageGainAsCold", "SkillLightningDamageGainAsCold", "SkillElementalDamageGainAsCold", "SkillNonChaosDamageGainAsCold"],
        &["SkillDamageGainAsFire", "SkillLightningDamageGainAsFire", "SkillElementalDamageGainAsFire", "SkillNonChaosDamageGainAsFire"],
        &["SkillDamageGainAsChaos", "SkillLightningDamageGainAsChaos", "SkillElementalDamageGainAsChaos", "SkillNonChaosDamageGainAsChaos"],
    ],
    [
        &["SkillDamageGainAsPhysical", "SkillColdDamageGainAsPhysical", "SkillElementalDamageGainAsPhysical", "SkillNonChaosDamageGainAsPhysical"],
        &["SkillDamageGainAsLightning", "SkillColdDamageGainAsLightning", "SkillElementalDamageGainAsLightning", "SkillNonChaosDamageGainAsLightning"],
        &["SkillDamageGainAsCold", "SkillColdDamageGainAsCold", "SkillElementalDamageGainAsCold", "SkillNonChaosDamageGainAsCold"],
        &["SkillDamageGainAsFire", "SkillColdDamageGainAsFire", "SkillElementalDamageGainAsFire", "SkillNonChaosDamageGainAsFire"],
        &["SkillDamageGainAsChaos", "SkillColdDamageGainAsChaos", "SkillElementalDamageGainAsChaos", "SkillNonChaosDamageGainAsChaos"],
    ],
    [
        &["SkillDamageGainAsPhysical", "SkillFireDamageGainAsPhysical", "SkillElementalDamageGainAsPhysical", "SkillNonChaosDamageGainAsPhysical"],
        &["SkillDamageGainAsLightning", "SkillFireDamageGainAsLightning", "SkillElementalDamageGainAsLightning", "SkillNonChaosDamageGainAsLightning"],
        &["SkillDamageGainAsCold", "SkillFireDamageGainAsCold", "SkillElementalDamageGainAsCold", "SkillNonChaosDamageGainAsCold"],
        &["SkillDamageGainAsFire", "SkillFireDamageGainAsFire", "SkillElementalDamageGainAsFire", "SkillNonChaosDamageGainAsFire"],
        &["SkillDamageGainAsChaos", "SkillFireDamageGainAsChaos", "SkillElementalDamageGainAsChaos", "SkillNonChaosDamageGainAsChaos"],
    ],
    [
        &["SkillDamageGainAsPhysical", "SkillChaosDamageGainAsPhysical"],
        &["SkillDamageGainAsLightning", "SkillChaosDamageGainAsLightning"],
        &["SkillDamageGainAsCold", "SkillChaosDamageGainAsCold"],
        &["SkillDamageGainAsFire", "SkillChaosDamageGainAsFire"],
        &["SkillDamageGainAsChaos", "SkillChaosDamageGainAsChaos"],
    ],
];

// ---------------------------------------------------------------------------
// Per-resistance-type keys (indexed 0..4 = Fire, Cold, Lightning, Chaos)
// ---------------------------------------------------------------------------

pub const RES_KEY: [&str; 4] = ["FireResist", "ColdResist", "LightningResist", "ChaosResist"];
pub const RES_MAX_KEY: [&str; 4] = ["FireResistMax", "ColdResistMax", "LightningResistMax", "ChaosResistMax"];
pub const RES_TOTAL_KEY: [&str; 4] = ["FireResistTotal", "ColdResistTotal", "LightningResistTotal", "ChaosResistTotal"];
pub const RES_OVERCAP_KEY: [&str; 4] = ["FireResistOverCap", "ColdResistOverCap", "LightningResistOverCap", "ChaosResistOverCap"];
pub const RES_OVER75_KEY: [&str; 4] = ["FireResistOver75", "ColdResistOver75", "LightningResistOver75", "ChaosResistOver75"];
pub const RES_MISSING_KEY: [&str; 4] = ["MissingFireResist", "MissingColdResist", "MissingLightningResist", "MissingChaosResist"];
pub const RES_OVER_TIME_KEY: [&str; 4] = ["FireResistOverTime", "ColdResistOverTime", "LightningResistOverTime", "ChaosResistOverTime"];
pub const RES_TOTEM_KEY: [&str; 4] = ["TotemFireResist", "TotemColdResist", "TotemLightningResist", "TotemChaosResist"];
pub const RES_TOTEM_MAX_KEY: [&str; 4] = ["TotemFireResistMax", "TotemColdResistMax", "TotemLightningResistMax", "TotemChaosResistMax"];
pub const RES_TOTEM_TOTAL_KEY: [&str; 4] = ["TotemFireResistTotal", "TotemColdResistTotal", "TotemLightningResistTotal", "TotemChaosResistTotal"];
pub const RES_TOTEM_OVERCAP_KEY: [&str; 4] = ["TotemFireResistOverCap", "TotemColdResistOverCap", "TotemLightningResistOverCap", "TotemChaosResistOverCap"];
pub const RES_TOTEM_MISSING_KEY: [&str; 4] = ["MissingTotemFireResist", "MissingTotemColdResist", "MissingTotemLightningResist", "MissingTotemChaosResist"];

pub const RES_NAMES: [&[&str]; 4] = [
    &["FireResist", "ElementalResist"],
    &["ColdResist", "ElementalResist"],
    &["LightningResist", "ElementalResist"],
    &["ChaosResist"],
];
pub const RES_MAX_NAMES: [&[&str]; 4] = [
    &["FireResistMax", "ElementalResistMax"],
    &["ColdResistMax", "ElementalResistMax"],
    &["LightningResistMax", "ElementalResistMax"],
    &["ChaosResistMax"],
];
pub const RES_TOTEM_NAMES: [&[&str]; 4] = [
    &["TotemFireResist", "TotemElementalResist"],
    &["TotemColdResist", "TotemElementalResist"],
    &["TotemLightningResist", "TotemElementalResist"],
    &["TotemChaosResist"],
];
pub const RES_TOTEM_MAX_NAMES: [&[&str]; 4] = [
    &["TotemFireResistMax", "TotemElementalResistMax"],
    &["TotemColdResistMax", "TotemElementalResistMax"],
    &["TotemLightningResistMax", "TotemElementalResistMax"],
    &["TotemChaosResistMax"],
];
pub const RES_MAX_CONVERT_TO: [[&str; 4]; 4] = [
    ["FireMaxResConvertToFire", "FireMaxResConvertToCold", "FireMaxResConvertToLightning", "FireMaxResConvertToChaos"],
    ["ColdMaxResConvertToFire", "ColdMaxResConvertToCold", "ColdMaxResConvertToLightning", "ColdMaxResConvertToChaos"],
    ["LightningMaxResConvertToFire", "LightningMaxResConvertToCold", "LightningMaxResConvertToLightning", "LightningMaxResConvertToChaos"],
    ["ChaosMaxResConvertToFire", "ChaosMaxResConvertToCold", "ChaosMaxResConvertToLightning", "ChaosMaxResConvertToChaos"],
];
pub const RES_CONVERT_TO: [[&str; 4]; 4] = [
    ["FireResConvertToFire", "FireResConvertToCold", "FireResConvertToLightning", "FireResConvertToChaos"],
    ["ColdResConvertToFire", "ColdResConvertToCold", "ColdResConvertToLightning", "ColdResConvertToChaos"],
    ["LightningResConvertToFire", "LightningResConvertToCold", "LightningResConvertToLightning", "LightningResConvertToChaos"],
    ["ChaosResConvertToFire", "ChaosResConvertToCold", "ChaosResConvertToLightning", "ChaosResConvertToChaos"],
];

// ---------------------------------------------------------------------------
// Per-pool keys (indexed 0..3 = Life, Mana, Spirit)
// ---------------------------------------------------------------------------

pub const POOL_EXTRA: [&str; 3] = ["ExtraLife", "ExtraMana", "ExtraSpirit"];
pub const POOL_TOTAL: [&str; 3] = ["LifeTotal", "ManaTotal", "SpiritTotal"];
pub const POOL_HAS_OVERRIDE: [&str; 3] = ["LifeHasOverride", "ManaHasOverride", "SpiritHasOverride"];
pub const POOL_CONV_NAMES: [&[&str]; 3] = [
    &["LifeConvertToEnergyShield", "LifeConvertToArmour", "LifeConvertToEvasion"],
    &["ManaConvertToEnergyShield", "ManaConvertToArmour", "ManaConvertToEvasion"],
    &["SpiritConvertToEnergyShield", "SpiritConvertToArmour", "SpiritConvertToEvasion"],
];

// ---------------------------------------------------------------------------
// Defence conversion matrix (Armour, Evasion, EnergyShield, Life, Mana, Ward)
// ---------------------------------------------------------------------------

pub const DEF_CANNOT_CONVERT: [&str; 6] = [
    "ArmourCannotBeConverted",
    "EvasionCannotBeConverted",
    "EnergyShieldCannotBeConverted",
    "LifeCannotBeConverted",
    "ManaCannotBeConverted",
    "WardCannotBeConverted",
];
pub const DEF_CONVERT_TO: [[&str; 6]; 6] = [
    ["ArmourConvertToArmour", "ArmourConvertToEvasion", "ArmourConvertToEnergyShield", "ArmourConvertToLife", "ArmourConvertToMana", "ArmourConvertToWard"],
    ["EvasionConvertToArmour", "EvasionConvertToEvasion", "EvasionConvertToEnergyShield", "EvasionConvertToLife", "EvasionConvertToMana", "EvasionConvertToWard"],
    ["EnergyShieldConvertToArmour", "EnergyShieldConvertToEvasion", "EnergyShieldConvertToEnergyShield", "EnergyShieldConvertToLife", "EnergyShieldConvertToMana", "EnergyShieldConvertToWard"],
    ["LifeConvertToArmour", "LifeConvertToEvasion", "LifeConvertToEnergyShield", "LifeConvertToLife", "LifeConvertToMana", "LifeConvertToWard"],
    ["ManaConvertToArmour", "ManaConvertToEvasion", "ManaConvertToEnergyShield", "ManaConvertToLife", "ManaConvertToMana", "ManaConvertToWard"],
    ["WardConvertToArmour", "WardConvertToEvasion", "WardConvertToEnergyShield", "WardConvertToLife", "WardConvertToMana", "WardConvertToWard"],
];
pub const DEF_GAIN_AS: [[&str; 6]; 6] = [
    ["ArmourGainAsArmour", "ArmourGainAsEvasion", "ArmourGainAsEnergyShield", "ArmourGainAsLife", "ArmourGainAsMana", "ArmourGainAsWard"],
    ["EvasionGainAsArmour", "EvasionGainAsEvasion", "EvasionGainAsEnergyShield", "EvasionGainAsLife", "EvasionGainAsMana", "EvasionGainAsWard"],
    ["EnergyShieldGainAsArmour", "EnergyShieldGainAsEvasion", "EnergyShieldGainAsEnergyShield", "EnergyShieldGainAsLife", "EnergyShieldGainAsMana", "EnergyShieldGainAsWard"],
    ["LifeGainAsArmour", "LifeGainAsEvasion", "LifeGainAsEnergyShield", "LifeGainAsLife", "LifeGainAsMana", "LifeGainAsWard"],
    ["ManaGainAsArmour", "ManaGainAsEvasion", "ManaGainAsEnergyShield", "ManaGainAsLife", "ManaGainAsMana", "ManaGainAsWard"],
    ["WardGainAsArmour", "WardGainAsEvasion", "WardGainAsEnergyShield", "WardGainAsLife", "WardGainAsMana", "WardGainAsWard"],
];
pub const DEF_EXTRA: [&str; 6] = [
    "ExtraArmour", "ExtraEvasion", "ExtraEnergyShield", "ExtraLife", "ExtraMana", "ExtraWard",
];
pub const DEF_TOTAL: [&str; 6] = [
    "ArmourTotal", "EvasionTotal", "EnergyShieldTotal", "LifeTotal", "ManaTotal", "WardTotal",
];
