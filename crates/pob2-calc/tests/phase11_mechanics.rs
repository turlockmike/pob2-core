//! Phase 11 Track 2 (CAP-08 §6.3, CAP-06 §4.1): zero-trust PoE2 0.5.5 skill and stat mechanics on
//! hand-built PoB XML builds against the real 0.5 Data Pack.

mod common;

use std::sync::OnceLock;

use pob2_calc::gem::SkillCatalog;
use pob2_calc::{evaluate_build_phase2, BuildOptions, ConfigOverrides, Phase2Evaluation, Phase2Options};
use pob2_model::{import, BuildDoc, ImportOptions};

/// The rule parser with the PoE2 0.5.5 extensions (`pob2_mods::poe2_ext*`) enabled, as the
/// product surfaces use it.
// @spec CAP-03#4.2
fn parser() -> &'static pob2_mods::ModParser {
    static P: OnceLock<pob2_mods::ModParser> = OnceLock::new();
    P.get_or_init(|| pob2_mods::ModParser::from_rules_json(&common::bytes("packs/parser-rules.json")).expect("parser rules load").with_poe2_extensions(true))
}

// @spec CAP-06#4.1
fn skill_catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(common::pack()).expect("skill catalog"))
}

/// One `<Gem>` with optional extra attributes (`skillStageCount="4"`, `statSetIndex="2"`).
// @spec CAP-02#5, CAP-06#5
fn gem(game_id: &str, skill_id: &str, name: &str, extra: &str) -> String {
    format!(r#"<Gem enabled="true" enableGlobal1="true" enableGlobal2="true" count="1" gemId="{game_id}" skillId="{skill_id}" nameSpec="{name}" level="20" quality="0" corrupted="false" corruptLevel="0" {extra}/>"#)
}

// @spec CAP-02#5, CAP-06#5
fn group(gems: &[String]) -> String {
    format!(r#"<Skill enabled="true" label="" mainActiveSkill="1" includeInFullDPS="false" set1="true" set2="true">{}</Skill>"#, gems.concat())
}

// @spec CAP-02#5, CAP-12#4
fn eval(class: &str, groups: &[String], items: &[(&str, &str)], custom: &str, overrides: ConfigOverrides) -> Phase2Evaluation {
    let mut item_xml = String::new();
    let mut slots = String::new();
    for (i, (text, slot)) in items.iter().enumerate() {
        item_xml.push_str(&format!("<Item id=\"{}\">\n{text}\n</Item>", i + 1));
        slots.push_str(&format!(r#"<Slot name="{slot}" itemId="{}"/>"#, i + 1));
    }
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
<Build level="90" className="{class}" ascendClassName="None" mainSocketGroup="1" targetVersion="0_1"/>
<Skills activeSkillSet="1" defaultGemLevel="normalMaximum" defaultGemQuality="0"><SkillSet id="1">{}</SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="0_5" classId="1" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false">{item_xml}<ItemSet id="1" useSecondWeaponSet="false">{slots}</ItemSet></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"><CustomModifierBlock enabled="true" title="Default">{custom}</CustomModifierBlock></ConfigSet></Config>
</PathOfBuilding2>"#,
        groups.concat()
    );
    let doc: BuildDoc = import(&xml, Some(common::pack()), &ImportOptions::default()).expect("hand-built XML imports");
    let opts = Phase2Options { build: BuildOptions { overrides, ..Default::default() }, main_socket_group: Some(1), main_active_skill: None };
    evaluate_build_phase2(common::pack(), common::game(), parser(), common::tree_data(), skill_catalog(), &doc, &opts)
}

const BOW: &str = "Rarity: RARE\nTest Bow\nShortbow\nAdds 100 to 200 Physical Damage";
const SHIELD: &str = "Rarity: NORMAL\nSplintered Tower Shield";
const MACE: &str = "Rarity: RARE\nTest Mace\nWooden Club\nAdds 100 to 200 Physical Damage";

const ARC: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemArc", "ArcPlayer", "Arc");
const DA: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemDetonatingArrow", "DetonatingArrowPlayer", "Detonating Arrow");
const SC: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemShieldCharge", "ShieldChargePlayer", "Shield Charge");
const BONESHATTER: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemBoneshatter", "BoneshatterPlayer", "Boneshatter");
const ARMOUR_BREAKER: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemArmourBreaker", "ArmourBreakerPlayer", "Armour Breaker");
const URUK: (&str, &str, &str) = ("Metadata/Items/Gems/SupportGemUruksSmelting", "SupportUruksSmeltingPlayer", "Uruk's Smelting");
const COMBO_FINISHER: (&str, &str, &str) = ("Metadata/Items/Gems/SupportGemComboFinisher", "SupportComboFinisherPlayer", "Combo Finisher I");
const CADENCE: (&str, &str, &str) = ("Metadata/Items/Gem/SupportGemCadence", "SupportCadencePlayer", "Cadence");
const MFD1: (&str, &str, &str) = ("Metadata/Items/Gem/SupportGemSingleOut", "SupportMarkForDeathPlayer", "Mark for Death");
const MFD2: (&str, &str, &str) = ("Metadata/Items/Gem/SupportGemSingleOutTwo", "SupportMarkForDeathPlayerTwo", "Mark for Death II");

/// One socket group of `active` plus optional supports.
// @spec CAP-02#5
fn skill(active: (&str, &str, &str), sups: &[(&str, &str, &str)], extra: &str) -> String {
    let mut g = vec![gem(active.0, active.1, active.2, extra)];
    g.extend(sups.iter().map(|s| gem(s.0, s.1, s.2, "")));
    group(&g)
}

/// A Warrior with a mace (and optional shield) and enough Strength for level 20 gems.
// @spec CAP-02#5
fn warrior(group: String, shield: bool, custom: &str) -> Phase2Evaluation {
    let mut items = vec![(MACE, "Weapon 1")];
    if shield {
        items.push((SHIELD, "Weapon 2"));
    }
    eval("Warrior", &[group], &items, &format!("+300 to Strength\n{custom}"), ConfigOverrides::default())
}

// @spec CAP-08#6.3
fn out(e: &Phase2Evaluation, k: &str) -> f64 {
    e.output(k).unwrap_or_else(|| panic!("output {k} missing"))
}

// @spec CAP-08#6.3
#[test]
fn arc_publishes_chain_max_and_remaining_chains_that_scale_with_chain_mods() {
    let base = eval("Sorceress", &[skill(ARC, &[], "")], &[], "", ConfigOverrides::default());
    assert_eq!(out(&base, "ChainMax"), 9.0, "Arc level 20 chains 9 times");
    assert_eq!(out(&base, "Chain"), 0.0);
    assert_eq!(out(&base, "ChainRemaining"), 9.0);
    let more = eval("Sorceress", &[skill(ARC, &[], "")], &[], "Skills Chain +2 times", ConfigOverrides::default());
    assert_eq!(out(&more, "ChainMax"), 11.0);
    assert_eq!(out(&more, "ChainRemaining"), 11.0);
    // Non-chaining skills publish no chain outputs.
    assert!(warrior(skill(BONESHATTER, &[], ""), false, "").output("ChainMax").is_none());
}

// @spec CAP-08#6.3, CAP-08#6.11
#[test]
fn area_of_effect_radius_scales_with_increased_area() {
    let base = warrior(skill(SC, &[], ""), true, "");
    assert_eq!(out(&base, "AreaOfEffectRadius"), 24.0);
    assert_eq!(out(&base, "AreaOfEffectRadiusMetres"), 2.4);
    let big = warrior(skill(SC, &[], ""), true, "100% increased Area of Effect");
    assert_eq!(out(&big, "AreaOfEffectMod"), 2.0);
    assert_eq!(out(&big, "AreaOfEffectRadius"), 33.0, "+100% area → ×√2 radius");
    let huge = warrior(skill(SC, &[], ""), true, "300% increased Area of Effect");
    assert_eq!(out(&huge, "AreaOfEffectRadius"), 48.0, "+300% area doubles the radius");
}

// @spec CAP-08#6.3, CAP-06#4.1
#[test]
fn detonating_arrow_gains_480_percent_fire_at_four_stages() {
    let e = eval("Ranger", &[skill(DA, &[], r#"skillStageCount="4""#)], &[(BOW, "Weapon 1")], "", ConfigOverrides::default());
    let ratio = out(&e, "FireStoredCombinedAvg") / out(&e, "PhysicalStoredCombinedAvg");
    assert!((ratio - 4.8).abs() < 0.01, "4 stages × 120% gain = 480% of damage as Fire, got {ratio}");
    let e1 = eval("Ranger", &[skill(DA, &[], r#"skillStageCount="1""#)], &[(BOW, "Weapon 1")], "", ConfigOverrides::default());
    let r1 = out(&e1, "FireStoredCombinedAvg") / out(&e1, "PhysicalStoredCombinedAvg");
    assert!((r1 - 1.2).abs() < 0.01, "1 stage = 120%, got {r1}");
}

// @spec CAP-06#6.5
#[test]
fn shield_charge_distance_bonus_is_100_percent_more_damage() {
    use pob2_calc::gem::{build_instance_stats, translate_stats, InstanceInput, MergeOptions};
    let cat = skill_catalog();
    let eff = cat.effect("ShieldChargePlayer").expect("Shield Charge effect");
    let set = &eff.stat_sets[0];
    let stats = build_instance_stats(cat, eff, set, InstanceInput { level: 20, quality: 0.0, actor_level: None, include_alt_quality: false });
    assert_eq!(stats.get("base_additional_damage_from_distance_+%_final"), Some(100.0));
    let db = pob2_mods::ModDB::new();
    let mut sel = std::collections::BTreeSet::new();
    let tr = translate_stats(cat, set, &stats, &db, MergeOptions { only_globals: false, not_minion_eligible: false, all_sets: &eff.stat_sets }, &mut sel);
    assert!(!tr.unmapped.iter().any(|s| s == "base_additional_damage_from_distance_+%_final"));
    assert!(tr.mods.iter().any(|m| &*m.name == "Damage" && m.kind == pob2_mods::ModKind::More && m.number() == Some(100.0)));
    assert!(out(&warrior(skill(SC, &[], ""), true, ""), "AverageDamage") > 0.0);
}

// @spec CAP-06#6.5, CAP-08#6.3
#[test]
fn mark_for_death_two_at_least_matches_tier_one() {
    let unmapped = |e: &Phase2Evaluation| e.diagnostics.iter().filter(|d| d.code == "skill.unmapped_stat").map(|d| d.message.clone()).collect::<Vec<_>>();
    let mark = ("Metadata/Items/Gems/SkillGemSnipersMark", "SnipersMarkPlayer", "Sniper's Mark");
    let t1 = eval("Ranger", &[skill(mark, &[MFD1], "")], &[(BOW, "Weapon 1")], "+300 to Dexterity", ConfigOverrides::default());
    let t2 = eval("Ranger", &[skill(mark, &[MFD2], "")], &[(BOW, "Weapon 1")], "+300 to Dexterity", ConfigOverrides::default());
    assert_eq!(unmapped(&t1), unmapped(&t2), "Mark for Death II maps its armour-break stat like tier I");
}

// @spec CAP-06#6.5
#[test]
fn uruks_smelting_breaks_70_percent_more_armour() {
    let base = out(&warrior(skill(ARMOUR_BREAKER, &[], ""), false, ""), "ArmourBreakPerHit");
    let uruk = out(&warrior(skill(ARMOUR_BREAKER, &[URUK], ""), false, ""), "ArmourBreakPerHit");
    assert!(base > 0.0, "Armour Breaker breaks armour");
    assert!((uruk / base - 1.7).abs() < 0.01, "Uruk's Smelting: 70% more armour break, {base} → {uruk}");
}

// @spec CAP-06#6.5
#[test]
fn combo_finisher_and_cadence_have_a_nonzero_effect() {
    let base = warrior(skill(BONESHATTER, &[], ""), false, "");
    let combo = warrior(skill(BONESHATTER, &[COMBO_FINISHER], ""), false, "");
    assert!(out(&combo, "AverageDamage") > out(&base, "AverageDamage") * 1.2, "Combo Finisher I: 25% more damage");
    let cad = warrior(skill(BONESHATTER, &[CADENCE], ""), false, "");
    assert!((out(&cad, "Speed") / out(&base, "Speed") - 1.48).abs() < 0.01, "Cadence: 8% more speed × 6 stacks");
}

// ---- Batch 2: conditions, PoE2 stats, sibling skills, multi-instance supports ----

const SPARK: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemSpark", "SparkPlayer", "Spark");
const ROLLING_SLAM: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemRollingSlam", "RollingSlamPlayer", "Rolling Slam");
const TECTONIC: (&str, &str, &str) = ("Metadata/Items/Gems/SupportGemSlamAftershocks", "SupportSlamAftershocksPlayer", "Tectonic Slams");
const MALADY: (&str, &str, &str) = ("Metadata/Items/Gem/SupportGemMalady", "SupportMaladyPlayer", "Malady");

// @spec CAP-10#6.7
fn cfg(pairs: &[(&str, pob2_model::ConfigValue)]) -> ConfigOverrides {
    pairs.iter().fold(ConfigOverrides::default(), |o, (k, v)| o.set(k, v.clone()))
}

// @spec CAP-08#6.1
fn yes() -> pob2_model::ConfigValue {
    pob2_model::ConfigValue::Bool(true)
}

// @spec CAP-08#6.1
fn num(v: f64) -> pob2_model::ConfigValue {
    pob2_model::ConfigValue::Number(v)
}

/// A Warrior with a mace, custom lines and config overrides.
// @spec CAP-02#5
fn warrior_cfg(group: String, custom: &str, ov: ConfigOverrides) -> Phase2Evaluation {
    eval("Warrior", &[group], &[(MACE, "Weapon 1")], &format!("+300 to Strength\n{custom}"), ov)
}

// @spec CAP-08#6.1
#[test]
fn archon_buff_condition_is_wired_from_config() {
    let line = "Archon Buffs also grant +20% to all Elemental Resistances";
    let off = warrior_cfg(skill(BONESHATTER, &[], ""), line, ConfigOverrides::default());
    let on = warrior_cfg(skill(BONESHATTER, &[], ""), line, cfg(&[("conditionArchonBuff", yes())]));
    assert_eq!(out(&on, "FireResist") - out(&off, "FireResist"), 20.0);
    assert!(!on.diagnostics.iter().any(|d| d.code == "config.unknown_option" && d.message.contains("conditionArchonBuff")));
}

// @spec CAP-08#6.1
#[test]
fn invocation_spell_condition_is_wired_from_config() {
    let line = "Invocation Spells have 100% increased Critical Damage Bonus";
    let e = |ov| eval("Sorceress", &[skill(SPARK, &[], "")], &[], line, ov);
    let (off, on) = (e(ConfigOverrides::default()), e(cfg(&[("conditionInvocationSpell", yes())])));
    assert!(out(&on, "CritMultiplier") > out(&off, "CritMultiplier"), "{} -> {}", out(&off, "CritMultiplier"), out(&on, "CritMultiplier"));
}

// @spec CAP-08#6.1
#[test]
fn banner_active_and_parrying_alias_pob2_config_state() {
    let banner = "Banners also grant 2% of life regenerated per second to affected targets";
    let off = warrior_cfg(skill(BONESHATTER, &[], ""), banner, ConfigOverrides::default());
    let on = warrior_cfg(skill(BONESHATTER, &[], ""), banner, cfg(&[("bannerPlanted", yes())]));
    assert!(out(&on, "LifeRegen") > out(&off, "LifeRegen"), "BannerActive <= BannerPlanted");
    let parry = "50% increased Stun Threshold while Parrying";
    let off = warrior_cfg(skill(BONESHATTER, &[], ""), parry, ConfigOverrides::default());
    let on = warrior_cfg(skill(BONESHATTER, &[], ""), parry, cfg(&[("conditionParriedRecently", yes())]));
    assert!(out(&on, "StunThreshold") > out(&off, "StunThreshold"), "Parrying <= ParriedRecently");
}

// @spec CAP-08#6.1
#[test]
fn undead_minion_and_missing_life_multipliers_are_wired() {
    let gain = "Gain 10% of Damage as Chaos Damage per Undead Minion";
    let off = warrior_cfg(skill(BONESHATTER, &[], ""), gain, ConfigOverrides::default());
    let on = warrior_cfg(skill(BONESHATTER, &[], ""), gain, cfg(&[("multiplierUndeadMinion", num(3.0))]));
    assert!(out(&on, "AverageDamage") > out(&off, "AverageDamage") * 1.2, "3 Undead Minions: +30% of damage as Chaos");
    let rate = "10% increased Life Recovery Rate per 10% Missing Unreserved Life";
    let full = warrior_cfg(skill(BONESHATTER, &[], ""), rate, ConfigOverrides::default());
    let low = warrior_cfg(skill(BONESHATTER, &[], ""), rate, cfg(&[("conditionLowLife", yes())]));
    assert_eq!(out(&full, "LifeRecoveryRateMod"), 1.0);
    assert!((out(&low, "LifeRecoveryRateMod") - 1.6).abs() < 1e-9, "Low Life = 65% missing -> floor(65/10) x 10%");
}

// @spec CAP-08#6.5, CAP-08#6.11
#[test]
fn poe2_resource_stats_publish_outputs_only_when_present() {
    let base = warrior_cfg(skill(BONESHATTER, &[], ""), "", ConfigOverrides::default());
    for k in ["RecoupSpeedMod", "RemnantEffectMod", "AdditionalRemnantChance", "ManaOverflowCap", "MetaEnergyGainMod"] {
        assert!(base.output(k).is_none(), "{k} only when the stat is present");
    }
    let lines = "50% increased speed of Recoup Effects\nRemnants you create have 30% increased effect\n10% chance to create an additional Remnant\nCan Overflow maximum Mana up to 200%\nMeta Skills gain 20% increased Energy";
    let e = warrior_cfg(skill(BONESHATTER, &[], ""), lines, ConfigOverrides::default());
    assert_eq!(out(&e, "RecoupSpeedMod"), 1.5);
    assert!((out(&e, "RemnantEffectMod") - 1.3).abs() < 1e-9);
    assert_eq!(out(&e, "AdditionalRemnantChance"), 10.0);
    assert_eq!(out(&e, "ManaOverflowCap"), 200.0);
    assert!((out(&e, "MetaEnergyGainMod") - 1.2).abs() < 1e-9);
}

// @spec CAP-08#6.3
#[test]
fn slam_aftershock_chance_and_tectonic_slams_raise_slam_dps() {
    let base = warrior(skill(ROLLING_SLAM, &[], ""), false, "");
    assert!(base.output("AftershockHitMultiplier").is_none());
    let chance = warrior(skill(ROLLING_SLAM, &[], ""), false, "40% chance for Slam Skills you use yourself to cause an additional Aftershock");
    assert!((out(&chance, "AftershockHitMultiplier") - 1.4).abs() < 1e-9);
    assert!((out(&chance, "TotalDPS") / out(&base, "TotalDPS") - 1.4).abs() < 0.01);
    let tect = warrior(skill(ROLLING_SLAM, &[TECTONIC], ""), false, "");
    assert!((out(&tect, "AftershockHitMultiplier") - 1.55).abs() < 1e-9, "one Aftershock at 45% less damage");
    let speed = out(&tect, "Speed") / out(&base, "Speed");
    assert!(speed < 1.0, "Tectonic Slams: less attack speed");
    let ratio = out(&tect, "TotalDPS") / out(&base, "TotalDPS");
    assert!((ratio - speed * 1.55).abs() < 0.01, "speed x{speed} x 1.55 hits = {ratio}");
    assert!(ratio > 1.0, "net DPS gain");
    assert!(!tect.diagnostics.iter().any(|d| d.code == "skill.unmapped_stat" && d.message.contains("aftershock")));
}

// @spec CAP-08#6.3
#[test]
fn lucky_spell_crit_damage_and_bleed_aggravation_have_nonzero_effect() {
    let crit = "+50% to Critical Hit Chance";
    let base = eval("Sorceress", &[skill(SPARK, &[], "")], &[], crit, ConfigOverrides::default());
    let lucky = eval("Sorceress", &[skill(SPARK, &[], "")], &[], &format!("{crit}\n100% chance for Spell Damage with Critical Hits to be Lucky"), ConfigOverrides::default());
    assert!(out(&lucky, "AverageDamage") > out(&base, "AverageDamage"), "lucky crits");
    let bleed = "100% chance to cause Bleeding on Hit";
    let b = warrior(skill(BONESHATTER, &[], ""), false, bleed);
    let agg = warrior(skill(BONESHATTER, &[], ""), false, &format!("{bleed}\n100% chance to Aggravate Bleeding on targets you Hit with Attacks"));
    assert!((out(&agg, "BleedDPS") / out(&b, "BleedDPS") - 2.0).abs() < 0.01, "{} -> {}", out(&b, "BleedDPS"), out(&agg, "BleedDPS"));
}

// @spec CAP-06#6.5
#[test]
fn malady_swaps_base_bleed_and_poison_chance() {
    let line = "40% chance to Poison on Hit";
    let base = warrior(skill(BONESHATTER, &[], ""), false, line);
    let mal = warrior(skill(BONESHATTER, &[MALADY], ""), false, line);
    assert_eq!(out(&base, "PoisonChance"), 40.0);
    assert_eq!(base.output("BleedChance").unwrap_or(0.0), 0.0);
    assert_eq!(mal.output("PoisonChance").unwrap_or(0.0), 0.0, "Malady moves the base Poison chance ...");
    assert_eq!(out(&mal, "BleedChance"), 40.0, "... to Bleeding");
    assert!(out(&mal, "BleedDPS") > 0.0);
}

/// Translates every stat set of `effect` at level 20 and returns (mods, unmapped stats).
// @spec CAP-06#6.5
fn translate_effect(effect: &str) -> (Vec<pob2_mods::Mod>, Vec<String>) {
    use pob2_calc::gem::{build_instance_stats, translate_stats, InstanceInput, MergeOptions};
    let cat = skill_catalog();
    let eff = cat.effect(effect).unwrap_or_else(|| panic!("effect {effect}"));
    let db = pob2_mods::ModDB::new();
    let (mut mods, mut unmapped) = (Vec::new(), Vec::new());
    for set in &eff.stat_sets {
        let stats = build_instance_stats(cat, eff, set, InstanceInput { level: 20, quality: 0.0, actor_level: None, include_alt_quality: false });
        let mut sel = std::collections::BTreeSet::new();
        let tr = translate_stats(cat, set, &stats, &db, MergeOptions { only_globals: false, not_minion_eligible: false, all_sets: &eff.stat_sets }, &mut sel);
        mods.extend(tr.mods);
        unmapped.extend(tr.unmapped);
    }
    (mods, unmapped)
}

// @spec CAP-06#6.5
fn more_product(mods: &[pob2_mods::Mod], name: &str) -> f64 {
    mods.iter().filter(|m| &*m.name == name && m.kind == pob2_mods::ModKind::More && m.tags.is_empty()).map(|m| 1.0 + m.number().unwrap_or(0.0) / 100.0).product()
}

// @spec CAP-06#6.5
fn skill_data_value(mods: &[pob2_mods::Mod], key: &str) -> Option<f64> {
    mods.iter().find_map(|m| match &m.value {
        pob2_mods::ModValue::List(pob2_mods::ListPayload::Custom(t)) if &*m.name == "SkillData" && t.get("key").and_then(pob2_mods::Lit::as_str) == Some(key) => t.get("value").and_then(pob2_mods::Lit::as_f64),
        _ => None,
    })
}

// @spec CAP-06#6.5
#[test]
fn sibling_skill_stats_are_mapped_like_their_pob2_siblings() {
    for eff in ["WeaponGrantedChaosboltPlayer", "WitherPlayer"] {
        let (mods, unmapped) = translate_effect(eff);
        assert!(!unmapped.iter().any(|s| s == "active_skill_withered_base_duration_ms"), "{eff}");
        assert!(mods.iter().any(|m| &*m.name == "Condition:CanWither"), "{eff} Withers");
    }
    let (mods, unmapped) = translate_effect("HailstormRoundsPlayer");
    assert!(!unmapped.iter().any(|s| s == "rain_hit_delay_ms"));
    assert_eq!(skill_data_value(&mods, "maxHitRatePerEnemy"), Some(0.2));
    let (mods, unmapped) = translate_effect("StampedePlayer");
    assert!(!unmapped.iter().any(|s| s == "skill_jagged_ground_base_duration_ms"));
    assert_eq!(skill_data_value(&mods, "duration"), Some(6.0));
    let (mods, _) = translate_effect("WhirlingSlashPlayer");
    assert!(mods.iter().any(|m| &*m.name == "AreaOfEffect" && m.kind == pob2_mods::ModKind::Base && m.number() == Some(3.0) && !m.tags.is_empty()), "per-stage nova radius");
    let (mods, _) = translate_effect("WhirlwindLancePlayer");
    assert!(mods.iter().any(|m| &*m.name == "AreaOfEffect" && m.kind == pob2_mods::ModKind::Base && m.number() == Some(3.0)), "nova radius");
}

// @spec CAP-06#6.5
#[test]
fn whirling_slash_nova_radius_follows_whirlwind_stages() {
    // The 0.5 pack gives Whirling Slash no base `radius`, so no AreaOfEffectRadius output exists
    // to move; check the mapped mod against the stage multiplier PoB2's config sets instead.
    let (mods, _) = translate_effect("WhirlingSlashPlayer");
    let nova: Vec<_> = mods.into_iter().filter(|m| &*m.name == "AreaOfEffect" && m.kind == pob2_mods::ModKind::Base).collect();
    let at = |stages: f64| {
        let mut db = pob2_mods::ModDB::new();
        db.add_list(nova.clone());
        db.add_mod(pob2_mods::Mod::num("Multiplier:WhirlwindStageAfterFirst", pob2_mods::ModKind::Base, stages));
        db.sum(pob2_mods::ModKind::Base, &pob2_mods::QueryConfig::new(), &["AreaOfEffect"])
    };
    assert_eq!(at(0.0), 0.0);
    assert_eq!(at(1.0), 3.0);
    assert_eq!(at(5.0), 6.0, "limited to 2 stages after the first");
}

// @spec CAP-06#6.5
#[test]
fn multi_instance_supports_are_never_falsely_penalised() {
    let cases: &[(&str, f64)] = &[
        ("SupportSplinteringTotemPlayer", 1.0 + 0.72 + 0.72 * 0.72),
        ("SupportSplinteringTotemPlayerTwo", 1.0 + 0.85 * 0.93 + (0.85 * 0.93f64).powi(2)),
        ("SupportBranchingFissuresPlayer", 1.0 + 2.0 * 0.6),
        ("SupportBranchingFissuresPlayerTwo", 1.0 + 2.0 * 0.7),
        ("SupportEchoingCryPlayer", 3.0 * 0.6),
        ("SupportFlukePlayer", 1.1),
        ("SupportFlukePlayerTwo", 1.1),
        ("SupportSpectralVolleyPlayer", 0.4 + 1.2),
    ];
    for (eff, want) in cases {
        let (mods, unmapped) = translate_effect(eff);
        let total = more_product(&mods, "DPS") * more_product(&mods, "Damage");
        assert!((total - want).abs() < 1e-6, "{eff}: expected x{want}, got x{total}");
        assert!(total > 1.0, "{eff} must not be a bare penalty");
        assert!(unmapped.iter().all(|s| !s.contains("splinter") && !s.contains("branching") && !s.contains("echo") && !s.contains("randomise") && !s.contains("spectral")), "{eff}: {unmapped:?}");
        assert!(mods.iter().all(|m| !m.name.starts_with("NativePart:")));
    }
    let (ix, _) = translate_effect("SupportFlukePlayerTwo");
    assert!((more_product(&ix, "AreaOfEffect") - 1.05).abs() < 1e-9 && (more_product(&ix, "ProjectileSpeed") - 1.05).abs() < 1e-9);
    let (mal, unmapped) = translate_effect("SupportMaladyPlayer");
    assert!(unmapped.is_empty(), "{unmapped:?}");
    assert_eq!(mal.iter().filter(|m| m.name.starts_with("Base") && m.name.ends_with("Chance")).count(), 2);
}

// @spec CAP-06#6.5
#[test]
fn spectral_volley_never_lowers_hit_or_ailment_damage() {
    let la = ("Metadata/Items/Gems/SkillGemLightningArrow", "LightningArrowPlayer", "Lightning Arrow");
    let sv = ("Metadata/Items/Gem/SupportGemSpectralVolley", "SupportSpectralVolleyPlayer", "Spectral Volley");
    let lines = "+300 to Dexterity\n100% chance to cause Bleeding on Hit";
    let b = eval("Ranger", &[skill(la, &[], "")], &[(BOW, "Weapon 1")], lines, ConfigOverrides::default());
    let v = eval("Ranger", &[skill(la, &[sv], "")], &[(BOW, "Weapon 1")], lines, ConfigOverrides::default());
    let hit = out(&v, "TotalDPS") / out(&b, "TotalDPS");
    assert!((hit - 1.6).abs() < 0.01, "initial 40% + Spectral 120% = x1.6 hit DPS, got {hit}");
    let bleed = out(&v, "BleedDPS") / out(&b, "BleedDPS");
    assert!(bleed >= 1.2 - 0.01, "the Spectral hit (20% more) carries the strongest Bleed, got x{bleed}");
}

// @spec CAP-06#6.5
#[test]
fn hailstorm_rounds_hits_each_target_every_0_2_seconds() {
    let xbow = "Rarity: RARE\nTest Crossbow\nMakeshift Crossbow\nAdds 100 to 200 Physical Damage";
    let hail = ("Metadata/Items/Gem/SkillGemHailstormRounds", "HailstormRoundsAmmoPlayer", "Hailstorm Rounds");
    let h = eval("Mercenary", &[skill(hail, &[], "")], &[(xbow, "Weapon 1")], "+300 to Dexterity\n+300 to Strength", ConfigOverrides::default());
    assert_eq!(h.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("HailstormRoundsPlayer"));
    assert_eq!(out(&h, "HitTime"), 0.2, "rain_hit_delay_ms 200 -> maxHitRatePerEnemy");
    assert!(out(&h, "TotalDPS") > 0.0);
}

// @spec CAP-06#6.5
#[test]
fn wither_now_withers_the_enemy() {
    let wither = ("Metadata/Items/Gems/SkillGemWither", "WitherPlayer", "Wither");
    let lines = "+300 to Intelligence\nGain 50% of Damage as Extra Chaos Damage";
    let ov = || cfg(&[("multiplierWitheredStackCount", num(10.0))]);
    let alone = eval("Sorceress", &[skill(SPARK, &[], "")], &[], lines, ov());
    let with = eval("Sorceress", &[skill(SPARK, &[], ""), skill(wither, &[], "")], &[], lines, ov());
    assert!(out(&with, "TotalDPS") > out(&alone, "TotalDPS"), "10 Withered stacks raise Chaos damage taken: {} -> {}", out(&alone, "TotalDPS"), out(&with, "TotalDPS"));
}

// ---- Phase 11 batch 3: infusions, banners / Glory, Parry / Offerings, Meta Energy, active skills ----

const FIRESTORM: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemFirestorm", "FirestormPlayer", "Firestorm");
const VOLCANO: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemVolcano", "VolcanoPlayer", "Volcano");
const ROLLING_MAGMA: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemRollingMagma", "RollingMagmaPlayer", "Rolling Magma");
const FROSTBOLT: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemFrostbolt", "FrostboltPlayer", "Frostbolt");
const WAR_BANNER: (&str, &str, &str) = ("Metadata/Items/Gem/SkillGemWarBanner", "WarBannerReservationPlayer", "War Banner");
const DREAD_BANNER: (&str, &str, &str) = ("Metadata/Items/Gem/SkillGemDreadBanner", "DreadBannerReservationPlayer", "Dread Banner");
const PARRY: (&str, &str, &str) = ("Metadata/Items/Gem/SkillGemParry", "ParryPlayer", "Parry");
const CAST_ON_CRIT: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemCastOnCritical", "MetaCastOnCritPlayer", "Cast on Critical");
const FLAME_BREATH: (&str, &str, &str) = ("Metadata/Items/Gem/SkillGemWyvernFlameBreath", "WyvernFlameBreathPlayer", "Flame Breath");
const TOXIC_GROWTH: (&str, &str, &str) = ("Metadata/Items/Gem/SkillGemToxicGrowth", "ToxicGrowthPlayer", "Toxic Growth");
const BLOOD_HUNT: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemBloodHunt", "BloodHuntPlayer", "Blood Hunt");
const HAMMER_OF_THE_GODS: (&str, &str, &str) = ("Metadata/Items/Gem/SkillGemHammerOfTheGods", "HammerOfTheGodsPlayer", "Hammer of the Gods");
const TALISMAN: &str = "Rarity: RARE
Test Talisman
Fang Talisman
Adds 100 to 200 Physical Damage";
const SPEAR: &str = "Rarity: RARE\nTest Spear\nHunting Spear\nAdds 100 to 200 Physical Damage";
const BUCKLER: &str = "Rarity: NORMAL\nWooden Buckler";
const INT: &str = "+300 to Intelligence";
const DRUID: &str = "+300 to Strength\n+300 to Intelligence";
const STR: &str = "+300 to Strength\n+300 to Dexterity";

/// `group` with its `n`-th active skill as the main one.
// @spec CAP-02#5
fn main_active(group: String, n: u32) -> String {
    group.replacen(r#"mainActiveSkill="1""#, &format!(r#"mainActiveSkill="{n}""#), 1)
}

// @spec CAP-08#6.3
fn ratio(a: &Phase2Evaluation, b: &Phase2Evaluation, k: &str) -> f64 {
    out(a, k) / out(b, k)
}

// @spec CAP-02#5
fn warrior_cfg_groups(groups: &[String], ov: ConfigOverrides) -> Phase2Evaluation {
    eval("Warrior", groups, &[(MACE, "Weapon 1")], STR, ov)
}

// @spec CAP-06#6.5
#[test]
fn firestorm_fire_infusion_doubles_damage_and_bolt_frequency() {
    let base = eval("Sorceress", &[skill(FIRESTORM, &[], "")], &[], INT, ConfigOverrides::default());
    let inf = eval("Sorceress", &[skill(FIRESTORM, &[], "")], &[], INT, cfg(&[("conditionConsumedFireInfusion", yes())]));
    let r = ratio(&inf, &base, "TotalDPS");
    println!("firestorm infused x{r}");
    assert!((r - 4.0).abs() < 0.01, "100% increased damage x 100% more bolts = x4, got x{r}");
    let cold = eval("Sorceress", &[skill(FIRESTORM, &[], "")], &[], INT, cfg(&[("conditionConsumedColdInfusion", yes())]));
    assert_eq!(out(&cold, "TotalDPS"), out(&base, "TotalDPS"), "only the Fire Infusion carries these stats");
}

// @spec CAP-06#6.5
#[test]
fn war_banner_grants_attack_speed_and_dread_banner_max_resistances_when_planted() {
    let groups = |b: (&str, &str, &str)| vec![skill(ROLLING_SLAM, &[], ""), skill(b, &[], "")];
    let off = warrior_cfg_groups(&groups(WAR_BANNER), ConfigOverrides::default());
    let on = warrior_cfg_groups(&groups(WAR_BANNER), cfg(&[("bannerPlanted", yes())]));
    println!("war banner speed {} -> {}", out(&off, "Speed"), out(&on, "Speed"));
    assert!(out(&on, "Speed") > out(&off, "Speed"), "War Banner Aura grants increased Attack Speed");
    // Over-capped resistances show the maximum directly.
    let capped = format!("{STR}
+200% to all Elemental Resistances");
    let dread = |ov| eval("Warrior", &groups(DREAD_BANNER), &[(MACE, "Weapon 1")], &capped, ov);
    let (d_off, d_on) = (dread(ConfigOverrides::default()), dread(cfg(&[("bannerPlanted", yes())])));
    println!("dread banner fire {} -> {}", out(&d_off, "FireResist"), out(&d_on, "FireResist"));
    for r in ["FireResist", "ColdResist", "LightningResist"] {
        assert!(out(&d_on, r) > out(&d_off, r), "Dread Banner Aura raises the maximum ({r})");
    }
}

// @spec CAP-06#6.5
#[test]
fn glory_skills_publish_glory_required() {
    let e = warrior_cfg_groups(&[skill(HAMMER_OF_THE_GODS, &[], "")], ConfigOverrides::default());
    assert_eq!(e.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("HammerOfTheGodsPlayer"));
    println!("hammer glory {:?}", e.output("GloryRequired"));
    assert!(out(&e, "GloryRequired") > 0.0, "Hammer of the Gods: Requires N Glory");
    let slam = warrior_cfg_groups(&[skill(ROLLING_SLAM, &[], "")], ConfigOverrides::default());
    assert!(slam.output("GloryRequired").is_none(), "only Glory skills publish it");
}

// @spec CAP-06#6.5
#[test]
fn parry_debuff_raises_attack_damage_taken_by_its_magnitude() {
    let groups = vec![skill(ROLLING_SLAM, &[], ""), skill(PARRY, &[], "")];
    let items = [(MACE, "Weapon 1"), (BUCKLER, "Weapon 2")];
    let off = eval("Warrior", &groups, &items, STR, ConfigOverrides::default());
    let on = eval("Warrior", &groups, &items, STR, cfg(&[("parryActive", yes())]));
    let r = ratio(&on, &off, "TotalDPS");
    println!("parry x{r}");
    assert!((r - 1.5).abs() < 0.01, "Parried enemies take 50% more Attack damage, got x{r}");
}

// @spec CAP-06#6.5
#[test]
fn cast_on_critical_publishes_meta_energy_for_the_socketed_spell() {
    let g = main_active(skill(CAST_ON_CRIT, &[SPARK], ""), 2);
    let e = eval("Sorceress", &[g], &[], INT, ConfigOverrides::default());
    println!("main {:?} max {:?} gain {:?}", e.main_skill.as_ref().map(|m| m.effect_id.clone()), e.output("MetaEnergyMax"), e.output("MetaEnergyGainPct"));
    assert_eq!(e.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("SparkPlayer"));
    assert!(out(&e, "MetaEnergyMax") > 0.0, "10 Energy per 0.1 s of the base cast time");
    assert!(e.output("MetaEnergyGainPct").is_some());
    let alone = eval("Sorceress", &[skill(SPARK, &[], "")], &[], INT, ConfigOverrides::default());
    assert!(alone.output("MetaEnergyMax").is_none());
}

// @spec CAP-06#6.5
#[test]
fn volcano_eruption_scales_with_channelled_stages() {
    let one = warrior_cfg_groups(&[skill(VOLCANO, &[], "")], ConfigOverrides::default());
    let four = warrior_cfg_groups(&[skill(VOLCANO, &[], "")], cfg(&[("volcanoStages", num(4.0))]));
    let nine = warrior_cfg_groups(&[skill(VOLCANO, &[], "")], cfg(&[("volcanoStages", num(9.0))]));
    let r = ratio(&four, &one, "AverageHit");
    println!("volcano x{r}");
    assert!((r - 5.5).abs() < 0.01, "150% more per stage past the first, 3 stages = x5.5, got x{r}");
    assert_eq!(out(&nine, "AverageHit"), out(&four, "AverageHit"), "capped at 4 Stages");
}

// @spec CAP-06#6.5
#[test]
fn rolling_magma_and_frostbolt_scale_with_chains_and_pierces() {
    let rm = |n: f64| eval("Druid", &[skill(ROLLING_MAGMA, &[], "").replacen(r#"quality="0""#, r#"quality="20""#, 1)], &[(TALISMAN, "Weapon 1")], DRUID, cfg(&[("skillChainCount", num(n))]));
    let r = ratio(&rm(2.0), &rm(0.0), "AverageDamage");
    // Quality stat (0.5% per quality): 10% more per chain at quality 20, 2 chains = x1.2.
    println!("rolling magma 2 chains x{r}");
    assert!((r - 1.2).abs() < 0.01, "10% more damage per time chained, got x{r}");
    // Frostbolt carries the stat as a quality stat (1% per quality): 20% more at quality 20.
    let fb = |n: f64| eval("Sorceress", &[skill(FROSTBOLT, &[], "").replacen(r#"quality="0""#, r#"quality="20""#, 1)], &[], INT, cfg(&[("skillPierceCount", num(n))]));
    let p = ratio(&fb(1.0), &fb(0.0), "AverageHit");
    println!("frostbolt pierced x{p}");
    assert!((p - 1.2).abs() < 0.01, "20% more Projectile damage after Piercing, got x{p}");
}

// @spec CAP-06#6.5
#[test]
fn empowered_flame_breath_gains_lightning_and_toxic_growth_scales_with_stored_poison() {
    let fb = |ov| eval("Druid", &[skill(FLAME_BREATH, &[], "")], &[(TALISMAN, "Weapon 1")], DRUID, ov);
    let r = ratio(&fb(cfg(&[("conditionSkillEmpowered", yes())])), &fb(ConfigOverrides::default()), "AverageDamage");
    println!("flame breath empowered x{r}");
    assert!(r > 1.4, "Gains 50% of damage as Lightning, got x{r}");
    let tg = |ov| eval("Ranger", &[skill(TOXIC_GROWTH, &[], "")], &[(BOW, "Weapon 1")], STR, ov);
    let t = ratio(&tg(cfg(&[("multiplierStoredPoisonPercent", num(100.0))])), &tg(ConfigOverrides::default()), "AverageDamage");
    println!("toxic growth full x{t}");
    let ctl = eval("Ranger", &[skill(TOXIC_GROWTH, &[], "")], &[(BOW, "Weapon 1")], &format!("{STR}
300% more Damage"), ConfigOverrides::default());
    let c = ratio(&ctl, &tg(ConfigOverrides::default()), "AverageDamage");
    println!("toxic growth control (custom 300% more) x{c}");
    // Control: the same skill with a custom "300% more Damage" line gives the identical ratio, so
    // the stored-Poison mapping applies exactly 300% more once; the ratio is above x4 because
    // Toxic Growth's AverageDamage is not linear in a generic Damage MORE (same for the control).
    assert!((t - c).abs() < 1e-9, "100% stored Poison == custom 300% more, got x{t} vs x{c}");
    let half = ratio(&tg(cfg(&[("multiplierStoredPoisonPercent", num(50.0))])), &tg(ConfigOverrides::default()), "AverageDamage");
    assert!(half >= 2.5 - 1e-9 && half < t, "monotonic in stored Poison, got x{half}");
}

// @spec CAP-06#6.5
#[test]
fn blood_hunt_publishes_its_blood_loss_explosion_ratio() {
    // The Explosion stat set (PoB `<StatSetIndex grantedEffect index>` child of the gem).
    let g = skill(BLOOD_HUNT, &[], "").replacen("/>", r#"><StatSetIndex grantedEffect="BloodHuntPlayer" index="2"/></Gem>"#, 1);
    let e = eval("Huntress", &[g], &[(SPEAR, "Weapon 1")], STR, ConfigOverrides::default());
    assert_eq!(out(&e, "BloodHuntExplosionPctBloodLoss"), 25.0);
}

// @spec CAP-06#6.5
#[test]
fn batch3_state_stats_translate_without_unmapped_leftovers() {
    for (eff, stat) in [
        ("HighVelocityRoundsPlayer", "active_skill_damage_+%_final_vs_unique_enemies"),
        ("ClusterGrenadePlayer", "active_skill_all_damage_%_as_fire_if_heat_is_consumed"),
        ("SummonMetaTotemSpellTotemPlayer", "spell_totem_damage_+%_final_per_power_charge_consumed"),
        ("WolfArcticHowlPlayer", "wolf_warcry_buff_cold_damage_min_per_5_power_up_to_cap"),
        ("BoneOfferingPlayer", "bone_offering_damage_taken_+%_final"),
        ("FrostBombPlayer", "active_skill_all_elemental_exposure_compounding_magnitude"),
        ("WarBannerPlayer", "base_skill_buff_banner_attack_speed_+%_to_apply"),
        ("DreadBannerPlayer", "base_skill_buff_ailment_threshold_+%_final_to_apply"),
    ] {
        let (_, unmapped) = translate_effect(eff);
        assert!(!unmapped.iter().any(|s| s == stat), "{eff}: {stat} still unmapped");
    }
    let (mods, _) = translate_effect("ClusterGrenadePlayer");
    assert!(mods.iter().any(|m| &*m.name == "DamageGainAsFire" && m.tags.iter().any(|t| t.str("var") == Some("ConsumedCrossbowHeat"))));
}

/// Layer-C regression floor: the number of PoE2 stats / vars the native mechanics consume can only
/// grow. Raise the floor when adding entries; never lower it.
// @spec CAP-06#6.5, CAP-08#6.1
#[test]
fn native_stat_consumption_never_drops() {
    use pob2_calc::mechanics;
    let stats = mechanics::native_stat_count();
    let aliases = mechanics::conditions::CONDITION_ALIASES.len();
    let vars = mechanics::conditions::NATIVE_CONFIG_VARS.len() + mechanics::infusions::CONFIG_VARS.len() + mechanics::active_skills::CONFIG_VARS.len();
    println!("native stats {stats}, aliases {aliases}, config vars {vars}");
    assert!(stats >= NATIVE_STAT_FLOOR, "native stat consumption dropped: {stats} < {NATIVE_STAT_FLOOR}");
    assert!(aliases >= 10 && vars >= 13);
}

const NATIVE_STAT_FLOOR: usize = 88;



// ---- batch 4 exploration (temporary) ----
const ZOMBIE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemRaiseZombie", "RaiseZombiePlayer", "Raise Zombie");
const ARCTIC_HOWL: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemWolfArcticHowl", "WolfArcticHowlPlayer", "Arctic Howl");
const BONE_OFFERING: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemBoneOffering", "BoneOfferingPlayer", "Bone Offering");
const INCINERATE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemIncinerate", "IncineratePlayer", "Incinerate");
fn sup(id: &str, eff: &str, name: &str) -> (String, String, String) { (format!("Metadata/Items/Gems/{id}"), eff.to_string(), name.to_string()) }
fn mo(e: &Phase2Evaluation, k: &str) -> Option<f64> { e.minion.as_ref().and_then(|m| m.output.get(k)) }

#[test]
fn zz_explore_batch4() {
    let z = |groups: Vec<String>, ov| eval("Druid", &groups, &[(TALISMAN, "Weapon 1")], DRUID, ov);
    let base = z(vec![skill(ZOMBIE, &[], "")], ConfigOverrides::default());
    let m = base.minion.as_ref().expect("minion");
    let mut keys: Vec<_> = m.output.iter().map(|(k, v)| format!("{k}={v}")).collect(); keys.sort();
    println!("MINION KEYS: {}", keys.join(" "));
    for (lbl, groups, ov) in [
        ("howl frozen p20", vec![skill(ZOMBIE, &[], ""), skill(ARCTIC_HOWL, &[], "")], cfg(&[("conditionEnemyFrozen", yes()), ("multiplierWarcryPower", num(20.0))])),
        ("howl frozen p50", vec![skill(ZOMBIE, &[], ""), skill(ARCTIC_HOWL, &[], "")], cfg(&[("conditionEnemyFrozen", yes()), ("multiplierWarcryPower", num(50.0))])),
        ("howl frozen p100", vec![skill(ZOMBIE, &[], ""), skill(ARCTIC_HOWL, &[], "")], cfg(&[("conditionEnemyFrozen", yes()), ("multiplierWarcryPower", num(100.0))])),
        ("howl notfrozen", vec![skill(ZOMBIE, &[], ""), skill(ARCTIC_HOWL, &[], "")], cfg(&[("multiplierWarcryPower", num(50.0))])),
        ("bone offering", vec![skill(ZOMBIE, &[], ""), skill(BONE_OFFERING, &[], "")], ConfigOverrides::default()),
    ] {
        let e = z(groups, ov);
        println!("{lbl}: main {:?} minion AverageHit {:?} TotalDPS {:?} TotalEHP {:?} PhysicalMaximumHitTaken {:?}", e.main_skill.as_ref().map(|m| m.effect_id.clone()), mo(&e,"AverageHit"), mo(&e,"TotalDPS"), mo(&e,"TotalEHP"), mo(&e,"PhysicalMaximumHitTaken"));
    }
    let e = z(vec![skill(ZOMBIE, &[], ""), skill(ARCTIC_HOWL, &[], "")], cfg(&[("conditionEnemyFrozen", yes()), ("multiplierWarcryPower", num(50.0))]));
    let m = e.minion.as_ref().unwrap();
    for n in ["ColdMin", "ColdMax", "DamageTakenWhenHit", "DamageTaken"] { println!("MINIONDB {n}: {:?}", m.mod_db.mods(n)); }
    for d in &e.diagnostics { let t=format!("{d:?}"); if !t.contains("config.") { println!("DIAG {}", &t[..t.len().min(300)]); } }
    let e = z(vec![skill(ZOMBIE, &[], ""), skill(BONE_OFFERING, &[], "")], ConfigOverrides::default());
    let m = e.minion.as_ref().unwrap();
    for n in ["DamageTakenWhenHit", "DamageTaken"] { println!("BONEDB {n}: {:?}", m.mod_db.mods(n)); }
    // Dread banner ailment threshold
    let groups = vec![skill(ROLLING_SLAM, &[], ""), skill(DREAD_BANNER, &[], "")];
    let d0 = eval("Warrior", &groups, &[(MACE, "Weapon 1")], STR, ConfigOverrides::default());
    let d1 = eval("Warrior", &groups, &[(MACE, "Weapon 1")], STR, cfg(&[("bannerPlanted", yes())]));
    println!("dread AilmentThreshold {:?} -> {:?}; StunThreshold {:?} -> {:?}", d0.output("AilmentThreshold"), d1.output("AilmentThreshold"), d0.output("StunThreshold"), d1.output("StunThreshold"));
}
