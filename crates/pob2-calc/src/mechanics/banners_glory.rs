//! Banners and Glory (PoE2 0.5.5, CAP-06 §6.5). PoB2 maps War Banner's Attack damage / Accuracy
//! and Dread Banner's flask charges / stun threshold as Banner Auras (`Condition:BannerPlanted`,
//! `GlobalEffect` Aura) but leaves three of their Aura stats unmapped; this module maps them the
//! same way, so they apply exactly when the "Banner planted" config is on. It also reads
//! `active_skill_requires_X_glory` (12 Glory skills) as skill data `gloryRequired`, published as
//! the output `GloryRequired` when such a skill is the main skill.

use pob2_mods::{Mod, ModFlags, ModKind, Tag, TagKind};

use super::supports::{acknowledged, skill_data, NativeStat};
use crate::offence::Off;

/// Skill data key carrying the Glory cost.
pub const GLORY_KEY: &str = "gloryRequired";
/// Skill data key carrying Daresso's Passion's "% more Glory required" (negative = less).
pub const GLORY_MORE_KEY: &str = "gloryRequiredMorePct";

/// A Banner Aura mod (PoB2's War / Dread Banner `statMap` pattern).
pub fn banner_aura(m: Mod) -> Mod {
    m.tag(Tag::condition("BannerPlanted")).tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Aura"))
}

/// Banner and Glory stats.
pub const STATS: &[NativeStat] = &[
    // War Banner 0.5.5: "Aura grants 15% increased Attack Speed".
    NativeStat {
        stat: "base_skill_buff_banner_attack_speed_+%_to_apply",
        gems: &["War Banner"],
        map: |v| vec![banner_aura(Mod::num("Speed", ModKind::Inc, v).with_flags(ModFlags::ATTACK))],
    },
    // Dread Banner 0.5.5: "Aura grants +N% to all Maximum Elemental Resistances" (N = 4 at every level).
    NativeStat {
        stat: "base_skill_buff_additional_maximum_all_elemental_resistances_%_to_apply",
        gems: &["Dread Banner"],
        map: |v| vec![banner_aura(Mod::num("ElementalResistMax", ModKind::Base, v))],
    },
    // Dread Banner 0.5.5: "Aura grants N% more Elemental Ailment Threshold" (N = 60 at every level).
    NativeStat {
        stat: "base_skill_buff_ailment_threshold_+%_final_to_apply",
        gems: &["Dread Banner"],
        map: |v| vec![banner_aura(Mod::num("AilmentThreshold", ModKind::More, v))],
    },
    // Defiance Banner 1.0: "Aura grants N% more Armour and Evasion" & "N% increased Movement Speed".
    NativeStat {
        stat: "base_skill_buff_armour_evasion_+%_final_to_apply",
        gems: &["Defiance Banner"],
        map: |v| vec![banner_aura(Mod::num("ArmourAndEvasion", ModKind::More, v))],
    },
    NativeStat {
        stat: "base_skill_buff_movement_speed_+%_to_apply",
        gems: &["Defiance Banner"],
        map: |v| vec![banner_aura(Mod::num("MovementSpeed", ModKind::Inc, v))],
    },
    // Enduring Legacy 1.0 (The Fallen Formation): socketed Banner skills stay active as permanent Auras.
    NativeStat {
        stat: "enduring_legacy_base_spirit_reservation_per_socketed_banner",
        gems: &["Enduring Legacy"],
        map: |_| {
            vec![
                Mod::flag("EnduringLegacy").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "Enduring Legacy")),
                Mod::flag("Condition:BannerPlanted").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "Enduring Legacy")),
            ]
        },
    },
    // Enduring Legacy 1.0: level-scaled Aura Effect MORE multiplier (e.g. -56% at Level 14 -> 0.44x)
    // applied when Enduring Legacy activates socketed Banner auras.
    NativeStat {
        stat: "enduring_legacy_aura_effect_+%_final",
        gems: &["Enduring Legacy"],
        map: |v| vec![Mod::num("EnduringLegacyAuraEffect", ModKind::More, v)],
    },
    // The 12 Glory skills 0.5.5: "Requires N Glory".
    NativeStat {
        stat: "active_skill_requires_X_glory",
        gems: &[
            "Spear of Solaris", "Ancestral Cry", "Defiance Banner", "Dread Banner", "Hammer of the Gods", "Walking Calamity", "War Banner",
            "Apocalypse", "Archon of Chayula", "Skyfall", "Starborn Onslaught", "Zerphi's Infamy",
        ],
        map: |v| vec![skill_data(GLORY_KEY, v)],
    },
    // Daresso's Passion 0.5.5 (support): "Supported Skills require 50% less Glory to use"
    // (`support_glory_required_+%_final` = -50). Scales `GloryRequired` of the supported skill.
    NativeStat { stat: "support_glory_required_+%_final", gems: &["Daresso's Passion"], map: |v| vec![skill_data(GLORY_MORE_KEY, v)] },
    // Glory generation itself ("Attack Hits generate 1 Glory") is runtime state.
    NativeStat { stat: "active_skill_generates_mp_%_glory_per_attack_hit", gems: &["War Banner", "Dread Banner", "Defiance Banner"], map: acknowledged },
    NativeStat {
        stat: "active_skill_can_generate_glory_even_if_an_instance_of_this_skill_is_active",
        gems: &["War Banner", "Dread Banner", "Defiance Banner"],
        map: acknowledged,
    },
];

/// `GloryRequired` when the main skill is a Glory skill (× Daresso's Passion's more / less).
pub fn outputs(off: &mut Off<'_, '_>) {
    if let Some(g) = off.sd(GLORY_KEY) {
        let more = 1.0 + off.sd(GLORY_MORE_KEY).unwrap_or(0.0) / 100.0;
        off.o[0].set("GloryRequired", glory_required(g, more));
    }
}

/// Glory cost after a MORE multiplier (never negative).
pub fn glory_required(base: f64, more: f64) -> f64 {
    (base * more).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_aura_stats_are_gated_on_the_planted_banner() {
        assert_eq!(glory_required(20.0, 0.5), 10.0, "Daresso's Passion halves the Glory cost");
        for n in &STATS[..3] {
            let m = &(n.map)(10.0)[0];
            assert_eq!(m.tags[0].str("var"), Some("BannerPlanted"), "{}", n.stat);
            assert_eq!(m.tags[1].kind, Some(TagKind::GlobalEffect));
        }
    }
}
