//! Phase 11 batch 4 support gems (PoE2 0.5.5, CAP-06 §6.5): 19 of the 20 batch 4 supports (Daresso's Passion is in `banners_glory`) whose stats PoB2 leaves
//! unmapped (they did nothing in PoB2) and whose 0.5.5 description maps one-to-one onto an existing
//! calculator modifier. Each entry quotes the `gem_stat_descriptions` text and the stat id.
//!
//! Every effect lives on the support's stat, so it only exists when the support is socketed with
//! (and accepted by) a skill. Effects that depend on runtime state are gated on PoB2's own config
//! (enemy Frozen / Unique / Heavy Stunned / Fully Armour Broken, Channelling, Power Charges, Combo,
//! Summoned Totems)
//! or on a PoE2-native config var below that defaults off, so a build is never credited with a
//! state it did not configure:
//!
//! | config var | sets | used by |
//! |---|---|---|
//! | `conditionMinionRevivedRecently` | `Condition:MinionRevivedRecently` | Crazed Minions |
//! | `conditionMinionLifeReducedToZero` | `Condition:MinionLifeReducedToZero` | Tecrod's Revenge |
//! | `multiplierDifferentCommandSkillsUsed` | `Multiplier:DifferentCommandSkillsUsed` | Varashta's Blessing |
//! | `conditionCulledShockedEnemyRecently` | `Condition:CulledShockedEnemyRecently` | Thrill of the Kill I / II |
//! | `multiplierGroundSurfaceAgeSeconds` | `Multiplier:GroundSurfaceAgeSeconds` | Encroaching Ground |
//!
//! Registered as `beyond_pob.batch4_support_stats` in `docs/divergences.json`.

use pob2_mods::{KeywordFlags, Mod, ModFlags, ModKind, Tag, TagKind};

use super::supports::{acknowledged, minion_modifier, NativeStat};
use crate::config::ConfigContext;

/// Config var: "Have your Minions Revived Recently?" (Crazed Minions).
pub const CFG_REVIVED: &str = "conditionMinionRevivedRecently";
/// Config var: "Is your Minions' Life reduced to 0 (fighting on)?" (Tecrod's Revenge).
pub const CFG_UNDYING: &str = "conditionMinionLifeReducedToZero";
/// Config var: "# of different Command Skills used in the last 15 seconds" (Varashta's Blessing).
pub const CFG_COMMANDS: &str = "multiplierDifferentCommandSkillsUsed";
/// Config var: "Seconds the Ground Surface has existed" (Encroaching Ground).
pub const CFG_SURFACE_AGE: &str = "multiplierGroundSurfaceAgeSeconds";
/// Config var: "Culled a Shocked enemy in the last 8 seconds?" (Thrill of the Kill).
pub const CFG_CULLED: &str = "conditionCulledShockedEnemyRecently";
/// The config vars this module reads.
pub const CONFIG_VARS: &[&str] = &[CFG_REVIVED, CFG_UNDYING, CFG_COMMANDS, CFG_CULLED, CFG_SURFACE_AGE];

/// Multiplier holding Encroaching Ground's maximum increased Area (its own max stat).
pub const ENCROACHING_MAX: &str = "EncroachingGroundMaxAreaPct";
/// Cirel's Cultivation's totem cap at 0.5.5
/// (`support_greatwood_maximum_number_of_active_totems_in_radius_for_effects`).
/// Debuff name of Uruk's Smelting's Physical damage taken.
pub const URUK_DEBUFF: &str = "Uruk's Smelting";
pub const CIREL_MAX_TOTEMS: f64 = 5.0;
/// Buff name of Thrill of the Kill's Attack buff.
pub const THRILL_BUFF: &str = "Thrill of the Kill";
/// Buff name of Practical Magic's Spell damage buff.
pub const PRACTICAL_MAGIC_BUFF: &str = "Practical Magic";

fn self_buff(m: Mod, name: &str) -> Mod {
    m.tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", name))
}

/// Minion-side gate on a player (`parent`) config condition: the wrapped minion mod is evaluated
/// in the minion's env, where the player's config conditions live on `actor.parent`.
fn parent_condition(var: &str) -> Tag {
    Tag::new(TagKind::ActorCondition).with("actor", "parent").with("var", var)
}

fn enemy(var: &str) -> Tag {
    Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", var)
}

/// The elemental ailments PoB2 counts for "per different Elemental Ailment" (its own
/// `minion_damage_+%_final_per_different_elemental_ailment_on_target` pattern).
pub const ELEMENTAL_AILMENTS: [&str; 5] = ["Electrocuted", "Frozen", "Chilled", "Ignited", "Shocked"];

/// Batch 4 support stats.
pub const STATS: &[NativeStat] = &[
    // Gambleshot 0.5.5: "Projectiles from Supported Skills deal 15% less Damage"
    // (`support_gambleshot_projectile_damage_+%_final` = -15).
    NativeStat {
        stat: "support_gambleshot_projectile_damage_+%_final",
        gems: &["Gambleshot"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::PROJECTILE)],
    },
    // Elemental Armament III 0.5.5: "Supported Skills deal 12% more Attack Damage for each
    // Elemental Ailment on Enemies they Hit"
    // (`support_elemental_armament_attack_damage_+%_final_per_elemental_ailment_on_target`).
    NativeStat {
        stat: "support_elemental_armament_attack_damage_+%_final_per_elemental_ailment_on_target",
        gems: &["Elemental Armament III"],
        map: |v| ELEMENTAL_AILMENTS.iter().map(|a| Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::ATTACK).tag(enemy(a))).collect(),
    },
    // Frostfire 0.5.5: "25% more Magnitude of Ignite inflicted on Frozen Unique enemies with
    // Supported Skills" (`support_frostfire_ignite_effect_+%_final_vs_frozen_unique_enemies`).
    // PoB2's sibling `ignite_effect_+%_final_against_frozen_enemies` pattern plus enemy Unique.
    NativeStat {
        stat: "support_frostfire_ignite_effect_+%_final_vs_frozen_unique_enemies",
        gems: &["Frostfire"],
        map: |v| vec![Mod::num("AilmentMagnitude", ModKind::More, v).with_keywords(KeywordFlags::IGNITE).tag(enemy("Frozen")).tag(enemy("Unique"))],
    },
    // Frostfire 1.0: "25% more Magnitude of Ignite inflicted on enemies with Supported Skills
    // per Freeze consumption" (`support_frostfire_ignite_effect_+%_final_per_freeze_consumption`)
    // and `consume_all_freeze_on_ignite`. Base Freeze consumptions in PoE2 1.0 are 1 (Normal/Magic),
    // 2 (Rare), and 3 (Unique). Combined additively with the pack's base `25% more` against
    // Frozen enemies (`1.25 * (1 + extra) = 1 + (25 + v * n) / 100` -> 1.50x / 1.75x / 2.00x).
    NativeStat {
        stat: "support_frostfire_ignite_effect_+%_final_per_freeze_consumption",
        gems: &["Frostfire"],
        map: |v| {
            let extra_more = |n: f64| ((100.0 + 25.0 + v * n) / 125.0 - 1.0) * 100.0;
            let enemy_neg = |var: &str| Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", var).with("neg", true);
            vec![
                // Normal / Magic (1 Freeze consumption)
                Mod::num("AilmentMagnitude", ModKind::More, extra_more(1.0))
                    .with_keywords(KeywordFlags::IGNITE)
                    .tag(enemy("Frozen"))
                    .tag(enemy_neg("RareOrUnique")),
                // Rare (2 Freeze consumptions)
                Mod::num("AilmentMagnitude", ModKind::More, extra_more(2.0))
                    .with_keywords(KeywordFlags::IGNITE)
                    .tag(enemy("Frozen"))
                    .tag(enemy("RareOrUnique"))
                    .tag(enemy_neg("Unique")),
                // Unique / Boss (3 Freeze consumptions)
                Mod::num("AilmentMagnitude", ModKind::More, extra_more(3.0))
                    .with_keywords(KeywordFlags::IGNITE)
                    .tag(enemy("Frozen"))
                    .tag(enemy("Unique")),
            ]
        },
    },
    NativeStat { stat: "consume_all_freeze_on_ignite", gems: &["Frostfire"], map: acknowledged },
    // Varashta's Blessing 0.5.5: "Supported Skills deal 10% more Damage for each different Command
    // Skill you have used in the last 15 seconds"
    // (`support_djinn_lineage_damage_+%_final_per_different_command_in_last_8_seconds`; the stat id
    // says 8 s, the 0.5.5 text says 15 s; the count comes from config either way).
    NativeStat {
        stat: "support_djinn_lineage_damage_+%_final_per_different_command_in_last_8_seconds",
        gems: &["Varashta's Blessing"],
        map: |v| vec![Mod::num("Damage", ModKind::More, v).tag(Tag::new(TagKind::Multiplier).with("var", "DifferentCommandSkillsUsed"))],
    },
    // Crazed Minions 0.5.5: "Supported Minions deal 30% more Damage if they have Revived Recently"
    // (`support_crazed_minions_minion_damage_+%_final_if_revived_recently`).
    NativeStat {
        stat: "support_crazed_minions_minion_damage_+%_final_if_revived_recently",
        gems: &["Crazed Minions"],
        map: |v| vec![minion_modifier(Mod::num("Damage", ModKind::More, v).tag(parent_condition("MinionRevivedRecently")))],
    },
    // Tecrod's Revenge 0.5.5: "Minions from Supported Skills gain 40% increased Attack and Cast
    // Speed when their Life is reduced to 0" (`support_last_gasp_attack_and_cast_speed_+%_while_undying`).
    NativeStat {
        stat: "support_last_gasp_attack_and_cast_speed_+%_while_undying",
        gems: &["Tecrod's Revenge"],
        map: |v| vec![minion_modifier(Mod::num("Speed", ModKind::Inc, v).tag(parent_condition("MinionLifeReducedToZero")))],
    },
    NativeStat { stat: "support_last_gasp_duration_ms", gems: &["Tecrod's Revenge", "Last Gasp"], map: acknowledged },
    // Practical Magic I / II 0.5.5: "Gain 30% / 40% increased Spell damage for 8 seconds on Heavy
    // Stunning an enemy with Supported Skills"
    // (`support_stunning_magic_grant_spell_damage_+%_buff_on_heavy_stunning`). Gated on PoB2's "Is
    // the enemy Heavy Stunned?" (enemy `Condition:HeavyStunned`), PoB2's own Heavy Stun state.
    NativeStat {
        stat: "support_stunning_magic_grant_spell_damage_+%_buff_on_heavy_stunning",
        gems: &["Practical Magic I", "Practical Magic II"],
        map: |v| vec![self_buff(Mod::num("Damage", ModKind::Inc, v).with_flags(ModFlags::SPELL).tag(enemy("HeavyStunned")), PRACTICAL_MAGIC_BUFF)],
    },
    NativeStat { stat: "support_stunning_magic_buff_duration_ms", gems: &["Practical Magic I", "Practical Magic II"], map: acknowledged },
    // Steadfast I / II 0.5.5: "You have 50% more Stun Threshold while Channelling Supported Skills"
    // (`support_steadfast_stun_threshold_+%_final_while_channelling`) and (II) "You have 100% more
    // Ailment Threshold while Channelling Supported Skills"
    // (`support_steadfast_ailment_threshold_+%_final_while_channelling`). PoB2 `Condition:Channelling`
    // (set when the main skill channels, or by "Are you Channelling?").
    NativeStat {
        stat: "support_steadfast_stun_threshold_+%_final_while_channelling",
        gems: &["Steadfast I", "Steadfast II"],
        map: |v| vec![self_buff(Mod::num("StunThreshold", ModKind::More, v).tag(Tag::condition("Channelling")), "Steadfast")],
    },
    NativeStat {
        stat: "support_steadfast_ailment_threshold_+%_final_while_channelling",
        gems: &["Steadfast II"],
        map: |v| vec![self_buff(Mod::num("AilmentThreshold", ModKind::More, v).tag(Tag::condition("Channelling")), "Steadfast")],
    },
    // Brittle Armour 0.5.5: "Hits against targets Frozen by Supported Skills Break Armour equal to
    // 100% of Physical damage dealt" (`freeze_applies_%_physical_damage_taken_as_armour_break`).
    // PoB2's `crushed_target_%_physical_damage_taken_as_armour_break` pattern with enemy Frozen.
    NativeStat {
        stat: "freeze_applies_%_physical_damage_taken_as_armour_break",
        gems: &["Brittle Armour"],
        map: |_| vec![Mod::flag("Condition:CanArmourBreak").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "ArmourBreak")).tag(enemy("Frozen"))],
    },
    // Rending Apex 0.5.5: "Final Strikes of Supported Skills Break Armour equal to 75% of Attack
    // Damage dealt" (`final_strike_attack_damage_%_dealt_as_armour_break`). PoB2's
    // `armour_break_physical_damage_%_dealt_as_armour_break` pattern.
    NativeStat {
        stat: "final_strike_attack_damage_%_dealt_as_armour_break",
        gems: &["Rending Apex"],
        map: |_| vec![Mod::flag("Condition:CanArmourBreak").tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Buff").with("effectName", "ArmourBreak"))],
    },
    // Uruk's Smelting 0.5.5: "Fully Breaking Armour with Supported Skills causes affected targets to
    // permanently take 5% increased Physical Damage, up to 20%"
    // (`support_demolisher_physical_damage_taken_+%_on_fully_armour_breaking_up_to_20%`). Gated on
    // PoB2's enemy `Condition:ArmourFullyBroken`; one Full Break (5%) is credited, not the 20% cap.
    // A skill Debuff (PoB2's `GlobalEffect` Debuff pattern), so it lands in the enemy's modDB.
    NativeStat {
        stat: "support_demolisher_physical_damage_taken_+%_on_fully_armour_breaking_up_to_20%",
        gems: &["Uruk's Smelting"],
        map: |v| {
            vec![Mod::num("PhysicalDamageTaken", ModKind::Inc, v)
                .tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Debuff").with("effectName", URUK_DEBUFF).with("effectEnemyCond", "ArmourFullyBroken"))]
        },
    },
    // Abiding Hex 0.5.5: "Supported Skills consume a Power Charge on use. Supported Skills have 80%
    // more duration when consuming a Power Charge"
    // (`support_consume_power_charge_to_gain_curse_duration_+%_final`). Gated on having a Power
    // Charge (`Multiplier:PowerCharge` ≥ 1, from PoB2's charge config).
    NativeStat {
        stat: "support_consume_power_charge_to_gain_curse_duration_+%_final",
        gems: &["Abiding Hex"],
        map: |v| vec![Mod::num("Duration", ModKind::More, v).tag(Tag::new(TagKind::MultiplierThreshold).with("var", "PowerCharge").with("threshold", 1.0))],
    },
    // Thrill of the Kill I / II 0.5.5: "Attacks Gain 25% of Damage as Lightning Damage for 8
    // seconds on Culling an enemy with Supported Skills"
    // (`support_thrill_of_the_kill_buff_grant_%_added_lightning_attack_damage`), II: "Thrill of the
    // Kill Buff also grants 40% increased Shock chance" (`support_thrill_of_the_kill_buff_shock_chance_+%`).
    NativeStat {
        stat: "support_thrill_of_the_kill_buff_grant_%_added_lightning_attack_damage",
        gems: &["Thrill of the Kill I", "Thrill of the Kill II"],
        map: |v| vec![self_buff(Mod::num("DamageGainAsLightning", ModKind::Base, v).with_flags(ModFlags::ATTACK).tag(Tag::condition("CulledShockedEnemyRecently")), THRILL_BUFF)],
    },
    NativeStat {
        stat: "support_thrill_of_the_kill_buff_shock_chance_+%",
        gems: &["Thrill of the Kill II"],
        map: |v| vec![self_buff(Mod::num("EnemyShockChance", ModKind::Inc, v).tag(Tag::condition("CulledShockedEnemyRecently")), THRILL_BUFF)],
    },
    NativeStat { stat: "support_thrill_of_the_kill_buff_base_duration_ms", gems: &["Thrill of the Kill I", "Thrill of the Kill II"], map: acknowledged },
    // Cirel's Cultivation 0.5.5: "Supported Skills have 5% increased Area of Effect per Totem in
    // range, up to 5" (`area_of_effect_+%_per_totem_in_radius_from_support_greatwood`). Same
    // pattern as its damage stat (batch 1, `supports.rs`): per `TotemsSummoned` ("# of Summoned
    // Totems" config), limit 5 = `support_greatwood_maximum_number_of_active_totems_in_radius_for_effects`.
    NativeStat {
        stat: "area_of_effect_+%_per_totem_in_radius_from_support_greatwood",
        gems: &["Cirel's Cultivation"],
        map: |v| vec![Mod::num("AreaOfEffect", ModKind::Inc, v).tag(Tag::new(TagKind::PerStat).with("stat", "TotemsSummoned").with("limit", CIREL_MAX_TOTEMS))],
    },
    NativeStat { stat: "support_greatwood_maximum_number_of_active_totems_in_radius_for_effects", gems: &["Cirel's Cultivation"], map: acknowledged },
    // Encroaching Ground 0.5.5: "Ground Surfaces created by Supported Skills gain 20% increased Area
    // of Effect per second, up to a maximum of 100%"
    // (`support_ground_effect_area_of_effect_+%_final_per_second` /
    // `..._per_second_max`; the text says "increased", which is what is implemented). Seconds from
    // the `multiplierGroundSurfaceAgeSeconds` config, total capped by the gem's own max stat.
    NativeStat {
        stat: "support_ground_effect_area_of_effect_+%_final_per_second",
        gems: &["Encroaching Ground"],
        map: |v| {
            vec![Mod::num("AreaOfEffect", ModKind::Inc, v)
                .tag(Tag::new(TagKind::Multiplier).with("var", "GroundSurfaceAgeSeconds").with("limitVar", ENCROACHING_MAX).with("limitTotal", true))]
        },
    },
    NativeStat {
        stat: "support_ground_effect_area_of_effect_+%_final_per_second_max",
        gems: &["Encroaching Ground"],
        map: |v| vec![Mod::num(&format!("Multiplier:{ENCROACHING_MAX}"), ModKind::Base, v)],
    },
    // Vruun's Inevitability 0.5.5: "Supported Skills have 6% increased area of effect per Combo
    // expended" (`area_of_effect_+%_per_combo_stack`). PoB2's Culmination pattern: per
    // `Multiplier:ComboStacks` (the "Combo:" config).
    NativeStat {
        stat: "area_of_effect_+%_per_combo_stack",
        gems: &["Vruun's Inevitability"],
        map: |v| vec![Mod::num("AreaOfEffect", ModKind::Inc, v).tag(Tag::new(TagKind::Multiplier).with("var", "ComboStacks"))],
    },
    // ---- PoE2 1.0 stateful support gem stats ----
    // Practical Magic I / II 1.0: changed from `increased` to `15% / 40% more Spell Damage` buff
    // on Heavy Stunning an enemy (`support_stunning_magic_grant_spell_damage_+%_final_buff_on_heavy_stunning`).
    NativeStat {
        stat: "support_stunning_magic_grant_spell_damage_+%_final_buff_on_heavy_stunning",
        gems: &["Practical Magic I", "Practical Magic II"],
        map: |v| vec![self_buff(Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::SPELL).tag(enemy("HeavyStunned")), PRACTICAL_MAGIC_BUFF)],
    },
    // Thrill of the Kill I / II 1.0: dropped `_attack_` so the 25% Gain as Lightning buff applies
    // to all skills on culling a Shocked enemy.
    NativeStat {
        stat: "support_thrill_of_the_kill_buff_grant_%_added_lightning_damage",
        gems: &["Thrill of the Kill I", "Thrill of the Kill II"],
        map: |v| vec![self_buff(Mod::num("DamageGainAsLightning", ModKind::Base, v).tag(Tag::condition("CulledShockedEnemyRecently")), THRILL_BUFF)],
    },
    // From the Icy Brink 1.0 (Crazed Minions II): "Minions convert 100% of Physical to Cold and
    // Gain 40% of Damage as Extra Cold Damage if Revived Recently."
    NativeStat {
        stat: "support_crazed_minions_minion_non_skill_base_physical_damage_%_to_convert_to_cold_if_revived_recently",
        gems: &["From the Icy Brink"],
        map: |v| vec![minion_modifier(Mod::num("PhysicalDamageConvertToCold", ModKind::Base, v).tag(parent_condition("MinionRevivedRecently")))],
    },
    NativeStat {
        stat: "support_crazed_minions_non_skill_base_all_damage_%_to_gain_as_cold_if_revived_recently",
        gems: &["From the Icy Brink"],
        map: |v| vec![minion_modifier(Mod::num("DamageGainAsCold", ModKind::Base, v).tag(parent_condition("MinionRevivedRecently")))],
    },
    // Open Wound / Open Wound II 1.0: "Enemies Bleeding from Supported Skills take 15% increased
    // Physical Damage."
    NativeStat {
        stat: "support_physical_damage_taken_while_bleeding_+%",
        gems: &["Open Wound", "Open Wound II"],
        map: |v| {
            vec![Mod::num("PhysicalDamageTaken", ModKind::Inc, v)
                .tag(Tag::new(TagKind::GlobalEffect).with("effectType", "Debuff").with("effectName", "Open Wound").with("effectEnemyCond", "Bleeding"))]
        },
    },
    // Excoriate 1.0: "Supported Melee Skills deal 10% more Damage per Elemental Ailment on target."
    NativeStat {
        stat: "support_elemental_assault_melee_damage_+%_final_per_elemental_ailment_on_target",
        gems: &["Excoriate"],
        map: |v| ELEMENTAL_AILMENTS.iter().map(|a| Mod::num("Damage", ModKind::More, v).with_flags(ModFlags::MELEE).tag(enemy(a))).collect(),
    },
];

/// Config-derived conditions and multipliers (all default off).
pub fn config_mods(config: &ConfigContext) -> Vec<Mod> {
    let mut out = Vec::new();
    for (var, cond) in [(CFG_REVIVED, "MinionRevivedRecently"), (CFG_UNDYING, "MinionLifeReducedToZero"), (CFG_CULLED, "CulledShockedEnemyRecently")] {
        if config.flag(var) {
            out.push(Mod::flag(&format!("Condition:{cond}")));
        }
    }
    for (var, name) in [(CFG_COMMANDS, "DifferentCommandSkillsUsed"), (CFG_SURFACE_AGE, "GroundSurfaceAgeSeconds")] {
        let v = config.number(var).unwrap_or(0.0);
        if v > 0.0 {
            out.push(Mod::num(&format!("Multiplier:{name}"), ModKind::Base, v));
        }
    }
    out.into_iter().map(|m| crate::perform::sourced(m, "PoE2 0.5.5 support state")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_gated_supports_are_off_by_default() {
        assert!(config_mods(&ConfigContext::default()).is_empty());
        let mut cx = ConfigContext::default();
        cx.input.insert(CFG_COMMANDS.into(), pob2_model::ConfigValue::Number(3.0));
        cx.input.insert(CFG_REVIVED.into(), pob2_model::ConfigValue::Bool(true));
        let m = config_mods(&cx);
        assert!(m.iter().any(|m| &*m.name == "Condition:MinionRevivedRecently"));
        assert!(m.iter().any(|m| &*m.name == "Multiplier:DifferentCommandSkillsUsed" && m.number() == Some(3.0)));
    }

    #[test]
    fn elemental_armament_counts_the_five_pob2_elemental_ailments() {
        let n = STATS.iter().find(|n| n.stat.starts_with("support_elemental_armament")).expect("present");
        assert_eq!((n.map)(12.0).len(), 5);
    }
}
