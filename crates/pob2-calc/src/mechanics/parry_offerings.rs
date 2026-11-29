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

use std::collections::BTreeMap;

use pob2_mods::{ListPayload, Mod, ModKind, ModValue, Tag, TagKind};

use super::supports::{acknowledged, NativeStat};

/// PoB2 skill data key the Parry stat map stores its base magnitude in.
pub const PARRY_MAGNITUDE_KEY: &str = "parryDebuffBaseMagnitude";

/// A minion modifier granted as a Buff by the skill.
// @spec CAP-06#6.5
pub fn minion_buff(inner: Mod) -> Mod {
    Mod::new("MinionModifier", ModKind::List, ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields: BTreeMap::new() }))
        .tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff"))
}

/// Offering stats.
pub const STATS: &[NativeStat] = &[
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

    // @spec CAP-06#6.5
    #[test]
    fn bone_offering_is_a_minion_damage_taken_buff() {
        let m = &(STATS[0].map)(-30.0)[0];
        assert_eq!(&*m.name, "MinionModifier");
        let ModValue::List(ListPayload::Wrapped { inner, .. }) = &m.value else { panic!("not wrapped") };
        assert_eq!(&*inner.name, "DamageTakenWhenHit");
        assert_eq!(inner.number(), Some(-30.0));
    }
}
