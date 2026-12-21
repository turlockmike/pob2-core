//! Parry and Offerings (PoE2 0.5.5, CAP-06 §6.5).
//!
//! - **Parry**: PoB2 already applies Parry's debuff in full. `base_parry_buff_damage_taken_+%_final_to_apply`
//!   (`SkillStatMap.lua`) maps to enemy `DamageTaken` MORE (Attack) as a `GlobalEffect` Debuff
//!   gated on `ParryActive` ("Enemy has Parry Debuff" config) and stores skill data
//!   `parryDebuffBaseMagnitude`. Nothing to add here; `tests/phase11_mechanics.rs` pins that the
//!   config raises Attack DPS by the 50% magnitude, and `conditions.rs` aliases
//!   `Condition:EnemyParried` to the same state.
//! - **Bone Offering**: "Minions take 30% reduced damage from Hits while shielded". PoB2 leaves
//!   `bone_offering_damage_taken_+%_final` unmapped; Rust maps it to a `MinionModifier`
//!   `DamageTakenWhenHit` MORE Buff (the stat is `_final`) (the shield is assumed up while the Offering is active, like
//!   PoB2's other Offering buffs).

use pob2_mods::{Mod, ModFlags, ModKind, Tag, TagKind};
#[cfg(test)]
use pob2_mods::{ListPayload, ModValue};

use super::supports::{acknowledged, NativeStat};

/// PoB2 skill data key the Parry stat map stores its base magnitude in.
pub const PARRY_MAGNITUDE_KEY: &str = "parryDebuffBaseMagnitude";

/// A minion modifier granted as a Buff by the skill.
pub fn minion_buff(inner: Mod) -> Mod {
    super::supports::minion_modifier(inner)
        .tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff"))
}

/// Parry (PoE2 1.0 `base_skill_applies_parry`) and Offering stats.
pub const STATS: &[NativeStat] = &[
    // PoE2 1.0 Parry / Arcane Parry: replaced 0.5.5's `base_parry_buff_damage_taken_+%_final_to_apply`
    // with `base_skill_applies_parry`. Naming the Debuff "Parry Debuff" lets `buffs.rs` scale the
    // 50% base Attack damage taken automatically by `ParryDebuffMagnitude` (tree + Legacy of Dunkelhalt).
    NativeStat {
        stat: "base_skill_applies_parry",
        gems: &["Parry", "Arcane Parry"],
        map: |_| {
            vec![
                Mod::num("DamageTaken", ModKind::More, 50.0)
                    .with_flags(ModFlags::ATTACK)
                    .tag(
                        Tag::new(TagKind::GlobalEffect)
                            .with("effectType", "Debuff")
                            .with("effectName", "Parry Debuff")
                            .with("effectCond", "ParryActive"),
                    ),
            ]
        },
    },
    NativeStat {
        stat: "bone_offering_damage_taken_+%_final",
        gems: &["Bone Offering"],
        map: |v| vec![minion_buff(Mod::num("DamageTakenWhenHit", ModKind::More, v))],
    },
    // "Absorbs the first Hit dealing over 25% of the Minion's maximum Life": a one-off absorb, not
    // a sustained modifier.
    NativeStat { stat: "bone_offering_hit_threshold_%_of_maximum_life", gems: &["Bone Offering"], map: acknowledged },
    NativeStat { stat: "base_number_of_bone_offerings_allowed", gems: &["Bone Offering"], map: acknowledged },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bone_offering_is_a_minion_damage_taken_buff() {
        let m = &(STATS[1].map)(-30.0)[0];
        assert_eq!(&*m.name, "MinionModifier");
        let ModValue::List(ListPayload::Wrapped { inner, .. }) = &m.value else { panic!("not wrapped") };
        assert_eq!(&*inner.name, "DamageTakenWhenHit");
        assert_eq!(inner.number(), Some(-30.0));
    }

    #[test]
    fn poe2_1_0_parry_debuff_uses_parry_debuff_name_for_magnitude_scaling() {
        let m = &(STATS[0].map)(1.0)[0];
        assert_eq!(&*m.name, "DamageTaken");
        assert_eq!(m.number(), Some(50.0));
        assert!(m.tags.iter().any(|t| t.str("effectName") == Some("Parry Debuff")));
    }
}
