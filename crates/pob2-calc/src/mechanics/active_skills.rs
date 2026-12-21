//! Flagship active-skill stats PoB2 leaves unmapped (PoE2 0.5.5, CAP-06 §6.5). Every entry quotes
//! the 0.5.5 gem text. Effects that depend on runtime state the calculator does not simulate are
//! gated on existing PoB2 config (enemy boss type, "# of times Skill has Pierced / Chained",
//! Warcry Power) or on a PoE2-native config var that defaults off, so a build is never credited
//! with a state it did not configure:
//!
//! | config var | sets | used by |
//! |---|---|---|
//! | `conditionConsumedCrossbowHeat` | `Condition:ConsumedCrossbowHeat` | Cluster Grenade |
//! | `conditionSkillEmpowered` | `Condition:SkillEmpowered` | Flame Breath (Power Charge Empower) |
//! | `volcanoStages` | `Multiplier:VolcanoStageAfterFirst` = stages − 1 | Volcano |
//! | `multiplierSpellTotemPowerChargesConsumed` | `Multiplier:SpellTotemPowerChargeConsumed` | Spell Totem |
//! | `multiplierStoredPoisonPercent` | `Multiplier:StoredPoisonPercent` (0..100 % of max) | Toxic Growth / Toxic Domain |
//!
//! Registered as `beyond_pob.infusion_and_skill_stats` in `docs/divergences.json`.

use pob2_mods::{KeywordFlags, Mod, ModFlags, ModKind, Tag, TagKind};

use super::supports::{skill_data, NativeStat};
use crate::config::ConfigContext;
use crate::offence::{OCfg, Off};

/// Config var: "Consumed Crossbow Heat?".
pub const CFG_HEAT: &str = "conditionConsumedCrossbowHeat";
/// Config var: "Is the skill Empowered?" (Flame Breath consumed a Power Charge).
pub const CFG_EMPOWERED: &str = "conditionSkillEmpowered";
/// Config var: "# of Volcano Stages" (1..max).
pub const CFG_VOLCANO_STAGES: &str = "volcanoStages";
/// Config var: "# of Power Charges consumed by Spell Totem".
pub const CFG_TOTEM_POWER: &str = "multiplierSpellTotemPowerChargesConsumed";
/// Config var: "Stored Poison (% of maximum)".
pub const CFG_STORED_POISON: &str = "multiplierStoredPoisonPercent";
/// The config vars this module reads.
pub const CONFIG_VARS: &[&str] = &[CFG_HEAT, CFG_EMPOWERED, CFG_VOLCANO_STAGES, CFG_TOTEM_POWER, CFG_STORED_POISON];

/// Spell Totem consumes 3 charges at 0.5.5 (`active_skill_requires_X_power_or_endurance_charges`).
pub const SPELL_TOTEM_CHARGES: f64 = 3.0;
/// Multiplier holding Volcano's Stages past the first, capped by [`VOLCANO_STAGE_CAP`].
pub const VOLCANO_STAGES: &str = "VolcanoStageAfterFirst";
/// Multiplier read as the cap: `volcano_maximum_number_of_stages` − 1, from the gem itself.
pub const VOLCANO_STAGE_CAP: &str = "VolcanoStageAfterFirstMax";
/// Arctic Howl 0.5.5 `warcry_empowers_per_X_monster_power_mp_cap` (Warcry Power counted up to 50)
/// and `warcry_empowers_per_X_monster_power` (per 5): the "up to cap" of its buff stats. PoB2 maps
/// the cap stat to `WarcryPowerCap` BASE (its own `statMap` wins), so the buff tag carries the
/// resulting block cap 50 / 5 = 10.
pub const ARCTIC_HOWL_POWER_CAP: f64 = 50.0;
/// Warcry Power per block of Arctic Howl's buff.
pub const ARCTIC_HOWL_POWER_PER: f64 = 5.0;
/// Buff name of Arctic Howl's ally buff (separate from the skill's own buffs so `applyNotPlayer`
/// only affects it).
pub const ARCTIC_HOWL_ALLY_BUFF: &str = "Arctic Howl Ally Buff";
/// Skill data key for Blood Hunt's explosion.
pub const BLOOD_HUNT_KEY: &str = "bloodHuntLifeLossPctOfBloodLoss";

fn multiplier(var: &str, limit: f64) -> Tag {
    Tag::new(TagKind::Multiplier).with("var", var).with("limit", limit)
}

/// Arctic Howl's ally buff: added Cold damage to Attacks per 5 of the player's (`parent`)
/// Warcry Power up to the cap, while the enemy is Frozen, granted to Allies (minions) only:
/// `applyNotPlayer` keeps it off the player, `applyMinions` sends it to the minions.
fn arctic_howl(name: &str, v: f64) -> Vec<Mod> {
    vec![Mod::num(name, ModKind::Base, v)
        .with_keywords(KeywordFlags::ATTACK)
        .tag(
            Tag::new(TagKind::Multiplier)
                .with("actor", "parent")
                .with("var", "WarcryPower")
                .with("div", ARCTIC_HOWL_POWER_PER)
                .with("limit", ARCTIC_HOWL_POWER_CAP / ARCTIC_HOWL_POWER_PER),
        )
        .tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Frozen"))
        .tag(
            Tag::new(TagKind::GlobalEffect)
                .with("effectType", "Buff")
                .with("effectName", ARCTIC_HOWL_ALLY_BUFF)
                .with("applyNotPlayer", true)
                .with("applyMinions", true),
        )]
}

/// Holyflame Link 1.0 (`HolyflameLinkPlayer`): linked-minion buff (`applyNotPlayer` + `applyMinions`).
fn holyflame_link_buff(m: Mod) -> Mod {
    m.tag(
        Tag::new(TagKind::GlobalEffect)
            .with("effectType", "Buff")
            .with("effectName", "Holyflame Link")
            .with("applyNotPlayer", true)
            .with("applyMinions", true),
    )
}

/// PoB2 `SkillType.Attack` (Data/Global.lua; pinned by a phase11 test against the catalog).
pub const SKILL_TYPE_ATTACK: f64 = 1.0;
/// PoB2 `SkillType.SkillGrantedBySupport` (Data/Global.lua; pinned by a phase11 test).
pub const SKILL_TYPE_GRANTED_BY_SUPPORT: f64 = 115.0;

/// `SkillType` tag matching any of `types` (keeps a stat off minion skills that share it).
fn player_skill_types(types: &[f64]) -> Tag {
    let mut list = pob2_mods::LitTable::new();
    list.seq = types.iter().map(|&t| pob2_mods::Lit::Num(t)).collect();
    Tag::new(TagKind::SkillType).with("skillTypeList", list)
}

/// Active-skill stats.
pub const STATS: &[NativeStat] = &[
    // High Velocity Rounds / Battershout 0.5.5: "N% more damage against Unique enemies".
    // The minion skill CorpseBeetleExplode also carries this stat (40); PoB2 leaves it unmapped
    // there, so the mod is gated to the two player skills' types (HVR: Attack; Battershout's
    // explosion: SkillGrantedBySupport) to keep the minion template sweep exact.
    NativeStat {
        stat: "active_skill_damage_+%_final_vs_unique_enemies",
        gems: &["High Velocity Rounds", "Battershout"],
        map: |v| {
            vec![Mod::num("Damage", ModKind::More, v)
                .tag(Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Unique"))
                .tag(player_skill_types(&[SKILL_TYPE_ATTACK, SKILL_TYPE_GRANTED_BY_SUPPORT]))]
        },
    },
    // High Velocity Rounds / Frostbolt 0.5.5: "N% more Projectile Damage after Piercing an Enemy".
    // PoB2's pattern for "after piercing" stats (SkillStatMap: StatThreshold PiercedCount >= 1,
    // from the "# of times Skill has Pierced" config).
    NativeStat {
        stat: "active_skill_projectile_damage_+%_final_if_pierced_enemy",
        gems: &["High Velocity Rounds", "Frostbolt"],
        map: |v| {
            vec![Mod::num("Damage", ModKind::More, v)
                .with_flags(ModFlags::PROJECTILE)
                .tag(Tag::new(TagKind::StatThreshold).with("stat", "PiercedCount").with("threshold", 1.0))]
        },
    },
    // Cluster Grenade 0.5.5: "Gains 50% of damage as Fire damage if Heat is Consumed".
    NativeStat {
        stat: "active_skill_all_damage_%_as_fire_if_heat_is_consumed",
        gems: &["Cluster Grenade"],
        map: |v| vec![Mod::num("DamageGainAsFire", ModKind::Base, v).tag(Tag::condition("ConsumedCrossbowHeat"))],
    },
    // Rolling Magma 0.5.5: "N% more Damage with Hits for each time this Skill has Chained" (per
    // chain from the "# of times Skill has Chained" config, PoB2's `PerStat Chain` pattern).
    NativeStat {
        stat: "active_skill_damage_+%_final_per_time_chained",
        gems: &["Rolling Magma"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(Tag::new(TagKind::PerStat).with("stat", "Chain"))],
    },
    // Volcano 0.5.5: "150% more Eruption damage per additional Stage", "Channelling ends when
    // reaching 4 Stages". The initial Eruption is the skill's hit; stages past the first come from
    // the `volcanoStages` config, capped by the gem's own `volcano_maximum_number_of_stages` − 1
    // (`limitVar`, read from the skill, not hardcoded).
    NativeStat {
        stat: "volcano_initial_explosion_damage_+%_final_per_additional_stage",
        gems: &["Volcano"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(Tag::new(TagKind::Multiplier).with("var", VOLCANO_STAGES).with("limitVar", VOLCANO_STAGE_CAP))],
    },
    NativeStat {
        stat: "volcano_maximum_number_of_stages",
        gems: &["Volcano"],
        map: |v| vec![skill_data("volcanoMaxStages", v), Mod::num(&format!("Multiplier:{VOLCANO_STAGE_CAP}"), ModKind::Base, (v - 1.0).max(0.0))],
    },
    // Spell Totem 0.5.5: "Socketed Skills deal 10% more damage per Power Charge Consumed".
    // KNOWN GAP: the 0.5 pack puts this stat on the totem skill (`SummonMetaTotemSpellTotemPlayer`),
    // not on its support half, so the mod lands on a skill that deals no damage and does not yet
    // reach the socketed Spells (no numeric effect today; needs cross-skill propagation).
    NativeStat {
        stat: "spell_totem_damage_+%_final_per_power_charge_consumed",
        gems: &["Spell Totem"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(multiplier("SpellTotemPowerChargeConsumed", SPELL_TOTEM_CHARGES))],
    },
    // Flame Breath 0.5.5: "Empowered Flame Breath Gains 50% of damage as Lightning damage".
    NativeStat {
        stat: "wyvern_devour_empowered_flame_breath_base_all_damage_%_to_gain_as_lightning",
        gems: &["Flame Breath"],
        map: |v| vec![Mod::num("DamageGainAsLightning", ModKind::Base, v).tag(Tag::condition("SkillEmpowered"))],
    },
    // Arctic Howl 0.5.5: "Buff grants Allies (min) to (max) added Cold damage to Attacks" per 5
    // Warcry Power up to the cap, while the enemy is Frozen (the buff's trigger). Allies only.
    NativeStat { stat: "wolf_warcry_buff_cold_damage_min_per_5_power_up_to_cap", gems: &["Arctic Howl"], map: |v| arctic_howl("ColdMin", v) },
    NativeStat { stat: "wolf_warcry_buff_cold_damage_max_per_5_power_up_to_cap", gems: &["Arctic Howl"], map: |v| arctic_howl("ColdMax", v) },
    // Toxic Growth / Toxic Domain 0.5.5: Pustule bursts deal up to 300% more damage from stored
    // Poison (linear in the stored fraction).
    NativeStat {
        stat: "toxic_pustule_max_burst_damage_+%_final_from_stored_poison",
        gems: &["Toxic Growth", "Toxic Domain"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v / 100.0).tag(multiplier("StoredPoisonPercent", 100.0))],
    },
    // Blood Hunt 0.5.5: "Enemies lose Life equal to 25% of Consumed Blood Loss". Blood Loss is not
    // simulated; the ratio is published as `BloodHuntExplosionPctBloodLoss`.
    NativeStat { stat: "blood_hunt_explosion_%_blood_loss_to_deal_as_life_loss", gems: &["Blood Hunt"], map: |v| vec![skill_data(BLOOD_HUNT_KEY, v)] },
    // Holyflame Link 1.0 (`HolyflameLinkPlayer`): linked Minions/Companions take less damage and
    // gain flat Fire damage + 2% of Player maximum Life as extra flat Fire damage (resolved against
    // the parent player's post-defence `Life`, so 0 on CI 1 Life and +60 on 3,000 Life).
    NativeStat {
        stat: "flame_link_minimum_fire_attack_damage",
        gems: &["Holyflame Link"],
        map: |v| vec![holyflame_link_buff(Mod::num("FireMin", ModKind::Base, v))],
    },
    NativeStat {
        stat: "flame_link_maximum_fire_attack_damage",
        gems: &["Holyflame Link"],
        map: |v| vec![holyflame_link_buff(Mod::num("FireMax", ModKind::Base, v))],
    },
    NativeStat {
        stat: "flame_link_minions_take_damage_+%_final",
        gems: &["Holyflame Link"],
        map: |v| vec![holyflame_link_buff(Mod::num("DamageTaken", ModKind::More, v))],
    },
    NativeStat {
        stat: "flame_link_added_fire_attack_damage_from_life_%",
        gems: &["Holyflame Link"],
        map: |v| {
            let pct = || {
                Tag::new(TagKind::PercentStat)
                    .with("actor", "parent")
                    .with("stat", "Life")
                    .with("percent", v)
                    .with("floor", true)
                    .with("unscalable", true)
            };
            vec![
                holyflame_link_buff(Mod::num("FireMin", ModKind::Base, 1.0).tag(pct())),
                holyflame_link_buff(Mod::num("FireMax", ModKind::Base, 1.0).tag(pct())),
            ]
        },
    },
    NativeStat { stat: "link_skills_can_target_minions", gems: &["Holyflame Link"], map: super::supports::acknowledged },
    NativeStat { stat: "link_grace_period_ms_override", gems: &["Holyflame Link"], map: super::supports::acknowledged },
];

/// Config-derived conditions and multipliers.
pub fn config_mods(config: &ConfigContext) -> Vec<Mod> {
    let mut out = Vec::new();
    for (var, cond) in [(CFG_HEAT, "ConsumedCrossbowHeat"), (CFG_EMPOWERED, "SkillEmpowered")] {
        if config.flag(var) {
            out.push(Mod::flag(&format!("Condition:{cond}")));
        }
    }
    for (name, v) in [
        (VOLCANO_STAGES, config.number(CFG_VOLCANO_STAGES).map_or(0.0, |s| s - 1.0)),
        ("SpellTotemPowerChargeConsumed", config.number(CFG_TOTEM_POWER).unwrap_or(0.0)),
        ("StoredPoisonPercent", config.number(CFG_STORED_POISON).unwrap_or(0.0).min(100.0)),
    ] {
        if v > 0.0 {
            out.push(Mod::num(&format!("Multiplier:{name}"), ModKind::Base, v));
        }
    }
    out.into_iter().map(|m| crate::perform::sourced(m, "PoE2 0.5.5 skill state")).collect()
}

/// Pre-damage: `PiercedCount` actor stat (PoB2 `output.PiercedCount`) from the "# of times Skill
/// has Pierced" config, and `Chain` (PoB2 `output.Chain`) for `PerStat` tags; Blood Hunt output.
/// Only set when non-zero / present, so other builds are unchanged.
pub fn pre_damage(off: &mut Off<'_, '_>, scfg: &OCfg) {
    // PoB2 CalcOffence: `PiercedCount = min(PierceCount, Sum PiercedCount)`, 0 if CannotPierce.
    let pierce_count = if off.flag_q(scfg, &["CannotPierce"]) {
        0.0
    } else if off.flag_q(scfg, &["PierceAllTargets"]) {
        100.0
    } else {
        off.sum(ModKind::Base, scfg, &["PierceCount"]) + off.sum(ModKind::Base, scfg, &["PierceChance"]) / 100.0
    };
    let pierced = off.sum(ModKind::Base, scfg, &["PiercedCount"]).min(pierce_count);
    if pierced > 0.0 {
        off.o[0].set("PiercedCount", pierced);
        off.skill.skill_mod_db.set_stat("PiercedCount", pierced);
    }
    let chain = off.o[0].num("Chain");
    if chain > 0.0 {
        off.skill.skill_mod_db.set_stat("Chain", chain);
    }
    if let Some(v) = off.sd(BLOOD_HUNT_KEY) {
        off.o[0].set("BloodHuntExplosionPctBloodLoss", v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_dependent_skill_stats_are_off_by_default() {
        assert!(config_mods(&ConfigContext::default()).is_empty());
        let mut cx = ConfigContext::default();
        cx.input.insert(CFG_VOLCANO_STAGES.into(), pob2_model::ConfigValue::Number(4.0));
        cx.input.insert(CFG_HEAT.into(), pob2_model::ConfigValue::Bool(true));
        let m = config_mods(&cx);
        assert!(m.iter().any(|m| &*m.name == "Condition:ConsumedCrossbowHeat"));
        assert!(m.iter().any(|m| &*m.name == "Multiplier:VolcanoStageAfterFirst" && m.number() == Some(3.0)));
    }
}
