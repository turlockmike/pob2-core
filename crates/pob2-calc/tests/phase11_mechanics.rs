//! Phase 11 Track 2 (CAP-08 §6.3, CAP-06 §4.1): zero-trust PoE2 skill and stat mechanics on
//! hand-built PoB XML builds against the real Data Pack.

mod common;

use std::sync::OnceLock;

use pob2_calc::gem::SkillCatalog;
use pob2_calc::{evaluate_build_phase2, BuildOptions, ConfigOverrides, Phase2Evaluation, Phase2Options};
use pob2_model::{import, BuildDoc, ImportOptions};

/// The rule parser with the PoE2 extensions (`pob2_mods::poe2_ext*`) enabled, as the
/// product surfaces use it.
fn parser() -> &'static pob2_mods::ModParser {
    static P: OnceLock<pob2_mods::ModParser> = OnceLock::new();
    P.get_or_init(|| {
        let pk = common::pack();
        let pb = pk.embedded_parser_rules().expect("embedded parser rules").expect("some");
        pob2_mods::ModParser::from_rules_bytes(pb).expect("embedded parser rules load").with_poe2_extensions(true)
    })
}

fn skill_catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(common::pack()).expect("skill catalog"))
}

/// One `<Gem>` with optional extra attributes (`skillStageCount="4"`, `statSetIndex="2"`).
fn gem(game_id: &str, skill_id: &str, name: &str, extra: &str) -> String {
    format!(r#"<Gem enabled="true" enableGlobal1="true" enableGlobal2="true" count="1" gemId="{game_id}" skillId="{skill_id}" nameSpec="{name}" level="20" quality="0" corrupted="false" corruptLevel="0" {extra}/>"#)
}

fn group(gems: &[String]) -> String {
    format!(r#"<Skill enabled="true" label="" mainActiveSkill="1" includeInFullDPS="false" set1="true" set2="true">{}</Skill>"#, gems.concat())
}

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
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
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

/// `gem` with its `index`-th stat set selected (PoB `<StatSetIndex>` child of the gem).
fn with_stat_set(gem: &str, effect: &str, index: u32) -> String {
    gem.replacen("/>", &format!(r#"><StatSetIndex grantedEffect="{effect}" index="{index}"/></Gem>"#), 1)
}

/// One socket group of `active` plus optional supports.
fn skill(active: (&str, &str, &str), sups: &[(&str, &str, &str)], extra: &str) -> String {
    let mut g = vec![gem(active.0, active.1, active.2, extra)];
    if active.1 == ROLLING_SLAM.1 {
        // Its first stat set deals no damage (`base_deal_no_damage`); use "First Slam".
        g[0] = with_stat_set(&g[0], active.1, 2);
    }
    g.extend(sups.iter().map(|s| gem(s.0, s.1, s.2, "")));
    group(&g)
}

/// A Warrior with a mace (and optional shield) and enough Strength for level 20 gems.
fn warrior(group: String, shield: bool, custom: &str) -> Phase2Evaluation {
    let mut items = vec![(MACE, "Weapon 1")];
    if shield {
        items.push((SHIELD, "Weapon 2"));
    }
    eval("Warrior", &[group], &items, &format!("+300 to Strength\n{custom}"), ConfigOverrides::default())
}

fn out(e: &Phase2Evaluation, k: &str) -> f64 {
    e.output(k).unwrap_or_else(|| panic!("output {k} missing"))
}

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

#[test]
fn detonating_arrow_gains_480_percent_fire_at_four_stages() {
    let e = eval("Ranger", &[skill(DA, &[], r#"skillStageCount="4""#)], &[(BOW, "Weapon 1")], "", ConfigOverrides::default());
    let ratio = out(&e, "FireStoredCombinedAvg") / out(&e, "PhysicalStoredCombinedAvg");
    assert!((ratio - 4.8).abs() < 0.01, "4 stages × 120% gain = 480% of damage as Fire, got {ratio}");
    let e1 = eval("Ranger", &[skill(DA, &[], r#"skillStageCount="1""#)], &[(BOW, "Weapon 1")], "", ConfigOverrides::default());
    let r1 = out(&e1, "FireStoredCombinedAvg") / out(&e1, "PhysicalStoredCombinedAvg");
    assert!((r1 - 1.2).abs() < 0.01, "1 stage = 120%, got {r1}");
}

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

#[test]
fn mark_for_death_two_at_least_matches_tier_one() {
    let unmapped = |e: &Phase2Evaluation| e.diagnostics.iter().filter(|d| d.code == "skill.unmapped_stat").map(|d| d.message.clone()).collect::<Vec<_>>();
    let mark = ("Metadata/Items/Gems/SkillGemSnipersMark", "SnipersMarkPlayer", "Sniper's Mark");
    let t1 = eval("Ranger", &[skill(mark, &[MFD1], "")], &[(BOW, "Weapon 1")], "+300 to Dexterity", ConfigOverrides::default());
    let t2 = eval("Ranger", &[skill(mark, &[MFD2], "")], &[(BOW, "Weapon 1")], "+300 to Dexterity", ConfigOverrides::default());
    assert_eq!(unmapped(&t1), unmapped(&t2), "Mark for Death II maps its armour-break stat like tier I");
}

#[test]
fn uruks_smelting_breaks_70_percent_more_armour() {
    let base = out(&warrior(skill(ARMOUR_BREAKER, &[], ""), false, ""), "ArmourBreakPerHit");
    let uruk = out(&warrior(skill(ARMOUR_BREAKER, &[URUK], ""), false, ""), "ArmourBreakPerHit");
    assert!(base > 0.0, "Armour Breaker breaks armour");
    assert!((uruk / base - 1.7).abs() < 0.01, "Uruk's Smelting: 70% more armour break, {base} → {uruk}");
}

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

fn cfg(pairs: &[(&str, pob2_model::ConfigValue)]) -> ConfigOverrides {
    pairs.iter().fold(ConfigOverrides::default(), |o, (k, v)| o.set(k, v.clone()))
}

fn yes() -> pob2_model::ConfigValue {
    pob2_model::ConfigValue::Bool(true)
}

fn num(v: f64) -> pob2_model::ConfigValue {
    pob2_model::ConfigValue::Number(v)
}

/// A Warrior with a mace, custom lines and config overrides.
fn warrior_cfg(group: String, custom: &str, ov: ConfigOverrides) -> Phase2Evaluation {
    eval("Warrior", &[group], &[(MACE, "Weapon 1")], &format!("+300 to Strength\n{custom}"), ov)
}

#[test]
fn archon_buff_condition_is_wired_from_config() {
    let line = "Archon Buffs also grant +20% to all Elemental Resistances";
    let off = warrior_cfg(skill(BONESHATTER, &[], ""), line, ConfigOverrides::default());
    let on = warrior_cfg(skill(BONESHATTER, &[], ""), line, cfg(&[("conditionArchonBuff", yes())]));
    assert_eq!(out(&on, "FireResist") - out(&off, "FireResist"), 20.0);
    assert!(!on.diagnostics.iter().any(|d| d.code == "config.unknown_option" && d.message.contains("conditionArchonBuff")));
}

#[test]
fn invocation_spell_condition_is_wired_from_config() {
    let line = "Invocation Spells have 100% increased Critical Damage Bonus";
    let e = |ov| eval("Sorceress", &[skill(SPARK, &[], "")], &[], line, ov);
    let (off, on) = (e(ConfigOverrides::default()), e(cfg(&[("conditionInvocationSpell", yes())])));
    assert!(out(&on, "CritMultiplier") > out(&off, "CritMultiplier"), "{} -> {}", out(&off, "CritMultiplier"), out(&on, "CritMultiplier"));
}

#[test]
fn banner_active_and_parrying_alias_pob2_config_state() {
    let banner = "Banners also grant 2% of life regenerated per second to affected targets";
    let groups = [skill(BONESHATTER, &[], ""), skill(DREAD_BANNER, &[], "")];
    let with_banner = |ov| eval("Warrior", &groups, &[(MACE, "Weapon 1")], &format!("+300 to Strength\n{banner}"), ov);
    let (off, on) = (with_banner(ConfigOverrides::default()), with_banner(cfg(&[("bannerPlanted", yes())])));
    assert!(out(&on, "LifeRegen") > out(&off, "LifeRegen"), "the planted Banner's Aura regenerates Life");
    let without = warrior_cfg(skill(BONESHATTER, &[], ""), banner, cfg(&[("bannerPlanted", yes())]));
    assert_eq!(out(&without, "LifeRegen"), out(&off, "LifeRegen"), "no Banner skill, nothing to add to");
    let parry = "50% increased Stun Threshold while Parrying";
    let off = warrior_cfg(skill(BONESHATTER, &[], ""), parry, ConfigOverrides::default());
    let on = warrior_cfg(skill(BONESHATTER, &[], ""), parry, cfg(&[("conditionParriedRecently", yes())]));
    assert!(out(&on, "StunThreshold") > out(&off, "StunThreshold"), "Parrying <= ParriedRecently");
}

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

#[test]
fn slam_aftershock_chance_and_tectonic_slams_raise_slam_dps() {
    let base = warrior(skill(ROLLING_SLAM, &[], ""), false, "");
    assert_eq!(out(&base, "AftershockEffect"), 1.0);
    let chance = warrior(skill(ROLLING_SLAM, &[], ""), false, "40% chance for Slam Skills you use yourself to cause an additional Aftershock");
    assert!((out(&chance, "AftershockEffect") - 1.4).abs() < 1e-9);
    assert!((out(&chance, "TotalDPS") / out(&base, "TotalDPS") - 1.4).abs() < 0.01);
    let tect = warrior(skill(ROLLING_SLAM, &[TECTONIC], ""), false, "");
    assert!((out(&tect, "AftershockEffect") - 1.65).abs() < 1e-9, "one Aftershock at 35% less damage");
    let speed = out(&tect, "Speed") / out(&base, "Speed");
    assert!(speed < 1.0, "Tectonic Slams: less attack speed");
    let ratio = out(&tect, "TotalDPS") / out(&base, "TotalDPS");
    assert!((ratio - speed * 1.65).abs() < 0.01, "speed x{speed} x 1.65 hits = {ratio}");
    assert!(ratio > 1.0, "net DPS gain");
    assert!(!tect.diagnostics.iter().any(|d| d.code == "skill.unmapped_stat" && d.message.contains("aftershock")));
}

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

fn more_product(mods: &[pob2_mods::Mod], name: &str) -> f64 {
    mods.iter().filter(|m| &*m.name == name && m.kind == pob2_mods::ModKind::More && m.tags.is_empty()).map(|m| 1.0 + m.number().unwrap_or(0.0) / 100.0).product()
}

fn skill_data_value(mods: &[pob2_mods::Mod], key: &str) -> Option<f64> {
    mods.iter().find_map(|m| match &m.value {
        pob2_mods::ModValue::List(pob2_mods::ListPayload::Custom(t)) if &*m.name == "SkillData" && t.get("key").and_then(pob2_mods::Lit::as_str) == Some(key) => t.get("value").and_then(pob2_mods::Lit::as_f64),
        _ => None,
    })
}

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

#[test]
fn whirling_slash_nova_radius_follows_whirlwind_stages() {
    // The client gives Whirling Slash no base `radius`, so no AreaOfEffectRadius output exists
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

#[test]
fn multi_instance_supports_are_never_falsely_penalised() {
    let cases: &[(&str, f64)] = &[
        ("SupportSplinteringTotemPlayer", 1.0 + 0.8 + 0.8 * 0.8),
        ("SupportSplinteringTotemPlayerTwo", 1.0 + 0.85 + 0.85 * 0.85),
        ("SupportBranchingFissuresPlayer", 1.0 + 2.0 * 0.6),
        ("SupportBranchingFissuresPlayerTwo", 1.0 + 2.0 * 0.7),
        ("SupportEchoingCryPlayer", 3.0 * 0.6),
        ("SupportFlukePlayer", 1.1),
        ("SupportFlukePlayerTwo", 1.1),
        ("SupportSpectralVolleyPlayer", 1.0 + 0.8),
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

#[test]
fn spectral_volley_never_lowers_hit_or_ailment_damage() {
    let la = ("Metadata/Items/Gems/SkillGemLightningArrow", "LightningArrowPlayer", "Lightning Arrow");
    let sv = ("Metadata/Items/Gem/SupportGemSpectralVolley", "SupportSpectralVolleyPlayer", "Spectral Volley");
    let lines = "+300 to Dexterity\n100% chance to cause Bleeding on Hit";
    let b = eval("Ranger", &[skill(la, &[], "")], &[(BOW, "Weapon 1")], lines, ConfigOverrides::default());
    let v = eval("Ranger", &[skill(la, &[sv], "")], &[(BOW, "Weapon 1")], lines, ConfigOverrides::default());
    let hit = out(&v, "TotalDPS") / out(&b, "TotalDPS");
    assert!((hit - 1.8).abs() < 0.01, "initial 100% + Spectral 80% = x1.8 hit DPS, got {hit}");
    let bleed = out(&v, "BleedDPS") / out(&b, "BleedDPS");
    assert!(bleed >= 1.0 - 0.01, "the initial hit carries the strongest Bleed, got x{bleed}");
}

#[test]
fn hailstorm_rounds_hits_each_target_every_0_2_seconds() {
    let xbow = "Rarity: RARE\nTest Crossbow\nMakeshift Crossbow\nAdds 100 to 200 Physical Damage";
    let hail = ("Metadata/Items/Gem/SkillGemHailstormRounds", "HailstormRoundsAmmoPlayer", "Hailstorm Rounds");
    let h = eval("Mercenary", &[skill(hail, &[], "")], &[(xbow, "Weapon 1")], "+300 to Dexterity\n+300 to Strength", ConfigOverrides::default());
    assert_eq!(h.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("HailstormRoundsPlayer"));
    assert_eq!(out(&h, "HitTime"), 0.2, "rain_hit_delay_ms 200 -> maxHitRatePerEnemy");
    assert!(out(&h, "TotalDPS") > 0.0);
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
fn main_active(group: String, n: u32) -> String {
    group.replacen(r#"mainActiveSkill="1""#, &format!(r#"mainActiveSkill="{n}""#), 1)
}

fn ratio(a: &Phase2Evaluation, b: &Phase2Evaluation, k: &str) -> f64 {
    out(a, k) / out(b, k)
}

fn warrior_cfg_groups(groups: &[String], ov: ConfigOverrides) -> Phase2Evaluation {
    eval("Warrior", groups, &[(MACE, "Weapon 1")], STR, ov)
}

#[test]
fn firestorm_fire_infusion_doubles_damage_and_speeds_bolts_up_to_the_hit_limit() {
    let base = eval("Sorceress", &[skill(FIRESTORM, &[], "")], &[], INT, ConfigOverrides::default());
    let inf = eval("Sorceress", &[skill(FIRESTORM, &[], "")], &[], INT, cfg(&[("conditionConsumedFireInfusion", yes())]));
    let r = ratio(&inf, &base, "TotalDPS");
    println!("firestorm infused x{r}");
    // 100% more damage; bolts fall every 0.1 s instead of 0.2 s but hit one enemy at most every
    // 0.15 s (`rain_hit_delay_ms`), so the hit rate rises by 0.2 / 0.15.
    assert!((r - 2.0 * 0.2 / 0.15).abs() < 1e-9, "x2 damage x1.333 hits = x2.667, got x{r}");
    let cold = eval("Sorceress", &[skill(FIRESTORM, &[], "")], &[], INT, cfg(&[("conditionConsumedColdInfusion", yes())]));
    assert_eq!(out(&cold, "TotalDPS"), out(&base, "TotalDPS"), "only the Fire Infusion carries these stats");
}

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

#[test]
fn glory_skills_publish_glory_required() {
    let e = warrior_cfg_groups(&[skill(HAMMER_OF_THE_GODS, &[], "")], ConfigOverrides::default());
    assert_eq!(e.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("HammerOfTheGodsPlayer"));
    println!("hammer glory {:?}", e.output("GloryRequired"));
    assert!(out(&e, "GloryRequired") > 0.0, "Hammer of the Gods: Requires N Glory");
    let slam = warrior_cfg_groups(&[skill(ROLLING_SLAM, &[], "")], ConfigOverrides::default());
    assert!(slam.output("GloryRequired").is_none(), "only Glory skills publish it");
}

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

#[test]
fn cast_on_critical_publishes_meta_energy_for_the_socketed_spell() {
    let g = main_active(skill(CAST_ON_CRIT, &[SPARK], ""), 2);
    let e = eval("Sorceress", &[g], &[], INT, ConfigOverrides::default());
    assert_eq!(e.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("SparkPlayer"));
    let cast = skill_catalog().effect("SparkPlayer").and_then(|s| s.cast_time).expect("Spark cast time");
    assert_eq!(out(&e, "MetaEnergyMax"), 10.0 * cast / 0.1, "10 Energy per 0.1 s of the base cast time");
    let alone = eval("Sorceress", &[skill(SPARK, &[], "")], &[], INT, ConfigOverrides::default());
    assert!(alone.output("MetaEnergyMax").is_none());
}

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

#[test]
fn empowered_flame_breath_gains_lightning_and_toxic_growth_scales_with_pustule_growth() {
    let fb = |ov| eval("Druid", &[skill(FLAME_BREATH, &[], "")], &[(TALISMAN, "Weapon 1")], DRUID, ov);
    let r = ratio(&fb(cfg(&[("conditionSkillEmpowered", yes())])), &fb(ConfigOverrides::default()), "AverageDamage");
    println!("flame breath empowered x{r}");
    assert!(r > 1.4, "Gains 50% of damage as Lightning, got x{r}");
    // The second stat set is the Pustule's Explosion, the one growth applies to.
    let burst = || group(&[with_stat_set(&gem(TOXIC_GROWTH.0, TOXIC_GROWTH.1, TOXIC_GROWTH.2, ""), TOXIC_GROWTH.1, 2)]);
    let tg = |custom: &str, ov| eval("Ranger", &[burst()], &[(BOW, "Weapon 1")], &format!("{STR}\n{custom}"), ov);
    let grown = |pct: f64| ratio(&tg("", cfg(&[("pustuleDamageTaken", num(pct))])), &tg("", ConfigOverrides::default()), "AverageDamage");
    let control = |line: &str| ratio(&tg(line, ConfigOverrides::default()), &tg("", ConfigOverrides::default()), "AverageDamage");
    // Fully grown = "300% more", half grown = "150% more", exactly like the same custom line.
    assert_eq!(grown(100.0), control("300% more Damage"));
    assert_eq!(grown(50.0), control("150% more Damage"));
    assert!(grown(100.0) > grown(50.0) && grown(50.0) > 2.0);
}

#[test]
fn blood_hunt_publishes_its_blood_loss_explosion_ratio() {
    // The Explosion stat set (PoB `<StatSetIndex grantedEffect index>` child of the gem).
    let g = skill(BLOOD_HUNT, &[], "").replacen("/>", r#"><StatSetIndex grantedEffect="BloodHuntPlayer" index="2"/></Gem>"#, 1);
    let e = eval("Huntress", &[g], &[(SPEAR, "Weapon 1")], STR, ConfigOverrides::default());
    assert_eq!(out(&e, "BloodHuntExplosionPctBloodLoss"), 25.0);
}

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

/// Every native stat mapping is live: its stat is still on one of the gems it names, and PoB2's
/// own stat map does not already cover it (a native mapping is only read when PoB2 has none).
/// A renamed stat fails here instead of silently dropping its effect.
#[test]
fn native_stats_are_on_their_gems_and_not_shadowed() {
    let cat = skill_catalog();
    let mut on: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> = Default::default();
    for e in cat.effects.values() {
        let quality = e.quality_stats.iter().chain(&e.alt_quality_stats).map(|(k, _)| k.as_str());
        let sets = e.stat_sets.iter().flat_map(|s| s.stats.iter().map(String::as_str).chain(s.constant_stats.iter().map(|(k, _)| k.as_str())));
        for stat in quality.chain(sets) {
            on.entry(stat).or_default().insert(e.name.as_str());
        }
    }
    let mut wrong = Vec::new();
    for (stat, gems) in pob2_calc::mechanics::native_stats() {
        match on.get(stat) {
            None => wrong.push(format!("{stat}: not in the pack")),
            Some(have) => wrong.extend(gems.iter().filter(|g| !have.contains(**g)).map(|g| format!("{stat}: not on {g} (on {have:?})"))),
        }
        if cat.global_stat_map.contains_key(stat) {
            wrong.push(format!("{stat}: shadowed by PoB2's stat map"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ---- Phase 11 batch 4 ----
const ZOMBIE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemRaiseZombie", "RaiseZombiePlayer", "Raise Zombie");
const ARCTIC_HOWL: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemWolfArcticHowl", "WolfArcticHowlPlayer", "Arctic Howl");
const CROSS_SLASH: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemWolfCrossSlash", "WolfCrossSlashPlayer", "Cross Slash");
const BONE_OFFERING: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemBoneOffering", "BoneOfferingPlayer", "Bone Offering");
const INCINERATE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemIncinerate", "IncineratePlayer", "Incinerate");
const GAMBLESHOT: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemGambleshotSupport", "SupportGambleshotPlayer", "Gambleshot");
const ELEMENTAL_ARMAMENT_III: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemElementalArmamentSupportThree", "SupportElementalArmamentPlayerThree", "Elemental Confluence");
const FROSTFIRE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemFrostfireSupport", "SupportFrostfirePlayer", "Frostfire");
const VARASHTA: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemVarashtasBlessingSupport", "SupportVarashtasBlessingPlayer", "Varashta's Blessing");
const CRAZED_MINIONS: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemCrazedMinionsSupport", "SupportCrazedMinionsPlayer", "Crazed Minions");
const TECROD: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemTecrodsRevengeSupport", "SupportTecrodsRevengePlayer", "Tecrod's Revenge");
const PRACTICAL_MAGIC: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemPracticalMagicSupport", "SupportPracticalMagicPlayer", "Practical Magic I");
const STEADFAST: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemSteadfastSupport", "SupportSteadfastPlayer", "Steadfast I");
const STEADFAST_II: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemSteadfastSupportTwo", "SupportSteadfastPlayerTwo", "Steadfast II");
const SKELETAL_REAVER: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemSkeletalReaver", "SummonSkeletalReaversPlayer", "Skeletal Reaver");
const THRILL_II: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemThrillOfTheKillSupportTwo", "SupportThrillOfTheKillPlayerTwo", "Thrill of the Kill II");

fn minion_out(e: &Phase2Evaluation, k: &str) -> f64 {
    e.minion.as_ref().and_then(|m| m.output.get(k)).unwrap_or_else(|| panic!("minion output {k}"))
}

fn druid(groups: &[String], ov: ConfigOverrides) -> Phase2Evaluation {
    eval("Druid", groups, &[(TALISMAN, "Weapon 1")], DRUID, ov)
}

fn sorc(groups: &[String], ov: ConfigOverrides) -> Phase2Evaluation {
    eval("Sorceress", groups, &[], INT, ov)
}

/// Arctic Howl's ally buff reaches minions, scales per 5 Warcry Power up to 50 and needs a
/// Frozen enemy; the player gets none of it.
#[test]
fn arctic_howl_ally_cold_damage_reaches_minions_up_to_its_power_cap() {
    let groups = [skill(ZOMBIE, &[], ""), skill(ARCTIC_HOWL, &[], "")];
    let howl = |frozen: bool, power: f64| {
        let mut c = vec![("multiplierWarcryPower", num(power))];
        if frozen {
            c.push(("conditionEnemyFrozen", yes()));
        }
        druid(&groups, cfg(&c))
    };
    let alone = druid(&[skill(ZOMBIE, &[], "")], cfg(&[("conditionEnemyFrozen", yes()), ("multiplierWarcryPower", num(50.0))]));
    let (p20, p50, p100, thawed) = (howl(true, 20.0), howl(true, 50.0), howl(true, 100.0), howl(false, 50.0));
    let dps = |e: &Phase2Evaluation| minion_out(e, "TotalDPS");
    println!("arctic howl minion dps: alone {} p20 {} p50 {} p100 {} not frozen {}", dps(&alone), dps(&p20), dps(&p50), dps(&p100), dps(&thawed));
    assert_eq!(p50.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("RaiseZombiePlayer"));
    assert!(dps(&p20) > dps(&alone) * 1.5, "the ally buff adds Cold damage to the minion's attacks");
    assert!(dps(&p50) > dps(&p20), "more Warcry Power, more blocks of 5");
    assert_eq!(dps(&p100), dps(&p50), "Warcry Power is counted only up to 50");
    assert_eq!(dps(&thawed), dps(&alone), "needs a Frozen enemy");
    // Ally-only: the player's own attack never gains the ally buff.
    let slash = |g: &[String]| druid(g, cfg(&[("conditionEnemyFrozen", yes()), ("multiplierWarcryPower", num(50.0))]));
    let (with, without) = (slash(&[skill(CROSS_SLASH, &[], ""), skill(ARCTIC_HOWL, &[], "")]), slash(&[skill(CROSS_SLASH, &[], "")]));
    println!("cross slash dps with howl {} without {}", out(&with, "TotalDPS"), out(&without, "TotalDPS"));
    assert_eq!(with.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("WolfCrossSlashPlayer"));
    assert_eq!(out(&with, "TotalDPS"), out(&without, "TotalDPS"), "the ally buff is applyNotPlayer");
}

/// Bone Offering's "Minions take N% less damage" lands in the minion's own modDB as
/// `DamageTakenWhenHit` MORE. Rust publishes no minion EHP / damage-taken outputs yet, so the
/// minion modDB (what a minion defence pass reads) is the end of the chain tested here.
#[test]
fn bone_offering_reduces_minion_damage_taken() {
    let taken = |groups: &[String]| -> f64 {
        let e = druid(groups, ConfigOverrides::default());
        let m = e.minion.as_ref().expect("minion");
        m.mod_db.mods("DamageTakenWhenHit").iter().filter(|m| m.kind == pob2_mods::ModKind::More).map(|m| 1.0 + m.number().unwrap_or(0.0) / 100.0).product()
    };
    let (without, with) = (taken(&[skill(ZOMBIE, &[], "")]), taken(&[skill(ZOMBIE, &[], ""), skill(BONE_OFFERING, &[], "")]));
    println!("bone offering minion damage taken x{without} -> x{with}");
    assert_eq!(without, 1.0);
    assert!((with - 0.75).abs() < 1e-9, "Bone Offering: minions take 25% less damage when hit, got x{with}");
}

/// Dread Banner's "60% more Elemental Ailment Threshold" Aura moves the player's published
/// `AilmentThreshold` (PoB2 CalcDefence `calcLib.val(modDB, "AilmentThreshold")`).
#[test]
fn dread_banner_raises_the_published_ailment_threshold() {
    let groups = [skill(ROLLING_SLAM, &[], ""), skill(DREAD_BANNER, &[], "")];
    let (off, on) = (warrior_cfg_groups(&groups, ConfigOverrides::default()), warrior_cfg_groups(&groups, cfg(&[("bannerPlanted", yes())])));
    let r = ratio(&on, &off, "AilmentThreshold");
    println!("dread banner ailment threshold {} -> {} (x{r})", out(&off, "AilmentThreshold"), out(&on, "AilmentThreshold"));
    assert!(out(&off, "AilmentThreshold") > 0.0, "base: 50% of maximum Life");
    assert!((r - 1.6).abs() < 1e-9, "60% more while planted, got x{r}");
}

/// Volcano's stage cap is read from the gem (`volcano_maximum_number_of_stages`), not hardcoded.
#[test]
fn volcano_stage_cap_comes_from_the_gem() {
    let (mods, unmapped) = translate_effect("VolcanoPlayer");
    assert!(!unmapped.iter().any(|s| s == "volcano_maximum_number_of_stages"));
    let stages = skill_data_value(&mods, "volcanoMaxStages").expect("volcanoMaxStages");
    let cap: f64 = mods.iter().filter(|m| &*m.name == "Multiplier:VolcanoStageAfterFirstMax").filter_map(|m| m.number()).sum();
    println!("volcano max stages {stages}, stage-after-first cap {cap}");
    assert_eq!(cap, stages - 1.0);
}

#[test]
fn batch4_projectile_and_spell_supports_scale_spark() {
    let spark = |sups: &[(&str, &str, &str)], ov| sorc(&[skill(SPARK, sups, "")], ov);
    let base = spark(&[], ConfigOverrides::default());
    let gamble = spark(&[GAMBLESHOT], ConfigOverrides::default());
    let var0 = spark(&[VARASHTA], ConfigOverrides::default());
    let var3 = spark(&[VARASHTA], cfg(&[("multiplierDifferentCommandSkillsUsed", num(3.0))]));
    let pm0 = spark(&[PRACTICAL_MAGIC], ConfigOverrides::default());
    let pm1 = spark(&[PRACTICAL_MAGIC], cfg(&[("conditionEnemyHeavyStunned", yes())]));
    let r = |e: &Phase2Evaluation| ratio(e, &base, "AverageHit");
    println!("spark: gambleshot x{}, varashta 0 x{} 3 x{}, practical magic off x{} on x{}", r(&gamble), r(&var0), r(&var3), r(&pm0), r(&pm1));
    // Hit damage is rounded per hit, so ratios match the gem values to ~0.1%.
    assert_eq!(r(&gamble), 1.0, "Gambleshot has no damage penalty in 1.0");
    assert_eq!(r(&var0), 1.0, "Varashta's Blessing needs Command skills used");
    assert!((r(&var3) - 1.3).abs() < 0.005, "Varashta's Blessing: 10% more per different Command skill (3)");
    assert_eq!(r(&pm0), 1.0, "Practical Magic needs a Heavy Stun");
    assert!((r(&pm1) - 1.15).abs() < 0.005, "Practical Magic: 15% more Spell damage");
}

#[test]
fn batch4_attack_supports_need_their_enemy_state() {
    let slam = |sups: &[(&str, &str, &str)], ov| warrior_cfg_groups(&[skill(ROLLING_SLAM, sups, "")], ov);
    let base = slam(&[], ConfigOverrides::default());
    let ea0 = slam(&[ELEMENTAL_ARMAMENT_III], ConfigOverrides::default());
    let ea1 = slam(&[ELEMENTAL_ARMAMENT_III], cfg(&[("conditionEnemyFrozen", yes())]));
    let ea2 = slam(&[ELEMENTAL_ARMAMENT_III], cfg(&[("conditionEnemyFrozen", yes()), ("conditionEnemyShocked", yes())]));
    let frozen = slam(&[], cfg(&[("conditionEnemyFrozen", yes())]));
    let th0 = slam(&[THRILL_II], ConfigOverrides::default());
    let th1 = slam(&[THRILL_II], cfg(&[("conditionCulledShockedEnemyRecently", yes())]));
    let ur0 = slam(&[URUK], ConfigOverrides::default());
    let broken = cfg(&[("conditionEnemyArmourBroken", yes())]);
    let ur1 = slam(&[URUK], broken.clone());
    let broken_base = slam(&[], broken);
    let r = |a: &Phase2Evaluation| ratio(a, &base, "TotalDPS");
    println!("rolling slam: armament 0 x{} 1 x{} 2 x{}, thrill off x{} on x{}, uruk off x{} broken x{} (vs broken without uruk)", r(&ea0), r(&ea1), r(&ea2), r(&th0), r(&th1), r(&ur0), ratio(&ur1, &broken_base, "TotalDPS"));
    assert_eq!(r(&ea0), 1.0, "Elemental Confluence: per elemental ailment on the target");
    // Same as the custom line (a bigger hit also loses less to Armour, so the ratio is above 1.05).
    let five = eval("Warrior", &[skill(ROLLING_SLAM, &[], "")], &[(MACE, "Weapon 1")], &format!("{STR}\n5% more Attack Damage"), cfg(&[("conditionEnemyFrozen", yes())]));
    assert_eq!(out(&ea1, "TotalDPS"), out(&five, "TotalDPS"), "Elemental Confluence: 5% more per ailment");
    assert!(out(&ea1, "TotalDPS") > out(&frozen, "TotalDPS"));
    assert!(r(&ea2) > r(&ea1), "a second ailment adds another 5%");
    assert_eq!(r(&th0), 1.0, "Thrill of the Kill: buff after culling a Shocked enemy");
    // Same result as PoB2's own parse of the granted buff's wording.
    let gain = eval("Warrior", &[skill(ROLLING_SLAM, &[], "")], &[(MACE, "Weapon 1")], &format!("{STR}
Gain 25% of Damage as Extra Lightning Damage"), ConfigOverrides::default());
    assert_eq!(out(&th1, "TotalDPS"), out(&gain, "TotalDPS"), "Thrill of the Kill II: 25% of damage as added Lightning");
    assert_eq!(r(&ur0), 1.0, "Uruk's Smelting: nothing extra until Armour is Fully Broken");
    let uruk = ratio(&ur1, &broken_base, "TotalDPS");
    // Added to the 25% increased Physical damage a Fully Broken enemy takes anyway.
    assert!((uruk - 1.30 / 1.25).abs() < 1e-9, "one Full Break: 5% increased Physical damage taken, got x{uruk}");
    assert!(r(&broken_base) > 1.0, "PoB2's Fully Broken config zeroes enemy Armour");
}

#[test]
fn batch4_minion_supports_reach_the_minion() {
    let z = |sups: &[(&str, &str, &str)], ov| druid(&[skill(SKELETAL_REAVER, sups, "")], ov);
    let base = z(&[], ConfigOverrides::default());
    let cz0 = z(&[CRAZED_MINIONS], ConfigOverrides::default());
    let cz1 = z(&[CRAZED_MINIONS], cfg(&[("conditionMinionRevivedRecently", yes())]));
    let tc0 = z(&[TECROD], ConfigOverrides::default());
    let tc1 = z(&[TECROD], cfg(&[("conditionMinionLifeReducedToZero", yes())]));
    let m = |e: &Phase2Evaluation, k: &str| minion_out(e, k) / minion_out(&base, k);
    println!("skeletal reaver: crazed off x{} on x{}, tecrod speed off x{} on x{}", m(&cz0, "AverageDamage"), m(&cz1, "AverageDamage"), m(&tc0, "Speed"), m(&tc1, "Speed"));
    assert_eq!(m(&cz0, "AverageDamage"), 1.0);
    assert!((m(&cz1, "AverageDamage") - 1.4).abs() < 0.005, "Crazed Minions: 40% more damage if Revived Recently");
    assert_eq!(m(&tc0, "Speed"), 1.0);
    assert!((m(&tc1, "Speed") - 1.4).abs() < 1e-9, "Tecrod's Revenge: 40% increased attack and cast speed while undying");
}

#[test]
fn batch4_steadfast_and_frostfire() {
    let inc = |sups: &[(&str, &str, &str)], ov| sorc(&[skill(INCINERATE, sups, "")], ov);
    let base = inc(&[], ConfigOverrides::default());
    let s1 = inc(&[STEADFAST], ConfigOverrides::default());
    let s2 = inc(&[STEADFAST_II], ConfigOverrides::default());
    println!("incinerate: steadfast stun x{} steadfast II stun x{} ailment x{}", ratio(&s1, &base, "StunThreshold"), ratio(&s2, &base, "StunThreshold"), ratio(&s2, &base, "AilmentThreshold"));
    assert!((ratio(&s1, &base, "StunThreshold") - 1.5).abs() < 1e-9, "Steadfast I: 50% more Stun Threshold while Channelling");
    assert!((ratio(&s2, &base, "AilmentThreshold") - 2.0).abs() < 1e-9, "Steadfast II: 100% more Ailment Threshold while Channelling");
    let ff0 = inc(&[FROSTFIRE], ConfigOverrides::default());
    let ff1 = inc(&[FROSTFIRE], cfg(&[("conditionEnemyFrozen", yes())]));
    let frozen = inc(&[], cfg(&[("conditionEnemyFrozen", yes())]));
    let ig = |e: &Phase2Evaluation| e.output("IgniteDPS").unwrap_or(0.0);
    println!("incinerate ignite dps: base {} frostfire {} | frozen base {} frozen frostfire {}", ig(&base), ig(&ff0), ig(&frozen), ig(&ff1));
    assert!(ig(&base) > 0.0);
    assert_eq!(ig(&ff0), ig(&base), "Frostfire needs a Frozen Unique enemy");
    // 25% more against Frozen enemies plus 25% more per Freeze consumption, and a Unique enemy's
    // Freeze is consumed 3 times: 1 + 4 x 25%.
    let ff = ig(&ff1) / ig(&frozen);
    assert!((ff - 2.0).abs() < 0.01, "Frostfire vs a Frozen Unique: x2, got x{ff}");
}

/// Every batch 4 support stat translates (no unmapped leftovers) into the documented mod.
#[test]
fn batch4_support_stats_translate() {
    for (eff, stat, name) in [
        ("SupportElementalArmamentPlayerThree", "support_elemental_armament_attack_damage_+%_final_per_elemental_ailment_on_target", "Damage"),
        ("SupportFrostfirePlayer", "support_frostfire_ignite_effect_+%_final_per_freeze_consumption", "AilmentMagnitude"),
        ("SupportVarashtasBlessingPlayer", "support_djinn_lineage_damage_+%_final_per_different_command_in_last_8_seconds", "Damage"),
        ("SupportCrazedMinionsPlayer", "support_crazed_minions_minion_damage_+%_final_if_revived_recently", "MinionModifier"),
        ("SupportTecrodsRevengePlayer", "support_last_gasp_attack_and_cast_speed_+%_while_undying", "MinionModifier"),
        ("SupportPracticalMagicPlayer", "support_stunning_magic_grant_spell_damage_+%_final_buff_on_heavy_stunning", "Damage"),
        ("SupportSteadfastPlayer", "support_steadfast_stun_threshold_+%_final_while_channelling", "StunThreshold"),
        ("SupportSteadfastPlayerTwo", "support_steadfast_ailment_threshold_+%_final_while_channelling", "AilmentThreshold"),
        ("SupportBrittleArmourPlayer", "freeze_applies_%_physical_damage_taken_as_armour_break", "Condition:CanArmourBreak"),
        ("SupportRendingApexPlayer", "final_strike_apply_X_armour_break_on_hit", "Condition:CanArmourBreak"),
        ("SupportUruksSmeltingPlayer", "support_demolisher_physical_damage_taken_+%_on_fully_armour_breaking_up_to_20%", "PhysicalDamageTaken"),
        ("SupportAbidingHexPlayer", "support_consume_power_charge_to_gain_curse_duration_+%_final", "Duration"),
        ("SupportThrillOfTheKillPlayer", "support_thrill_of_the_kill_buff_grant_%_added_lightning_damage", "DamageGainAsLightning"),
        ("SupportThrillOfTheKillPlayerTwo", "support_thrill_of_the_kill_buff_shock_chance_+%", "EnemyShockChance"),
        ("SupportCirelsCultivationPlayer", "area_of_effect_+%_per_totem_in_radius_from_support_greatwood", "AreaOfEffect"),
        ("SupportEncroachingGroundPlayer", "support_ground_effect_radius_+%_final_per_second", "AreaOfEffect"),
        ("SupportVruunsInevitability", "area_of_effect_+%_per_combo_stack", "AreaOfEffect"),
    ] {
        let (mods, unmapped) = translate_effect(eff);
        assert!(!unmapped.iter().any(|s| s == stat), "{eff}: {stat} still unmapped");
        assert!(mods.iter().any(|m| &*m.name == name), "{eff}: no {name} mod");
    }
    let (mods, _) = translate_effect("SupportDaressosPassionPlayer");
    assert!(skill_data_value(&mods, "gloryRequiredMorePct").is_some_and(|v| v < 0.0), "Daresso's Passion: less Glory required");
}

/// The skill type id the Meta Energy query hardcodes matches the pack's catalog.
#[test]
fn hardcoded_skill_type_ids_match_the_catalog() {
    use pob2_calc::mechanics::poe2_stats::SKILL_TYPE_META;
    assert_eq!(skill_catalog().skill_types.id("Meta"), Some(SKILL_TYPE_META));
}

/// PoB2 PR #2609: ordinary passive block chance and max block chance apply to blockable spell
/// hits, while unblockable enemy hits still zero spell block.
#[test]
fn passive_block_applies_to_blockable_spell_hits_pob2_2609() {
    let spell_cfg = ConfigOverrides::default()
        .set("enemyIsBoss", pob2_model::ConfigValue::String("None".into()))
        .set("enemyDamageType", pob2_model::ConfigValue::String("Spell".into()));
    let avg_cfg = ConfigOverrides::default()
        .set("enemyIsBoss", pob2_model::ConfigValue::String("None".into()))
        .set("enemyDamageType", pob2_model::ConfigValue::String("Average".into()));

    let e_base = eval("Warrior", &[skill(BONESHATTER, &[], "")], &[(MACE, "Weapon 1")], "20% chance to block", spell_cfg.clone());
    assert_eq!(out(&e_base, "EffectiveSpellBlockChance"), 20.0);
    assert_eq!(out(&e_base, "ConfiguredDamageChance"), 80.0);

    let e_both = eval(
        "Warrior",
        &[skill(BONESHATTER, &[], "")],
        &[(MACE, "Weapon 1")],
        "20% chance to block\n+10% chance to block spells",
        spell_cfg.clone(),
    );
    assert_eq!(out(&e_both, "EffectiveSpellBlockChance"), 30.0);
    assert_eq!(out(&e_both, "ConfiguredDamageChance"), 70.0);

    let e_avg = eval(
        "Warrior",
        &[skill(BONESHATTER, &[], "")],
        &[(MACE, "Weapon 1")],
        "20% chance to block\n+10% chance to block spells",
        avg_cfg,
    );
    assert_eq!(out(&e_avg, "EffectiveAverageBlockChance"), 25.0);
    assert_eq!(out(&e_avg, "ConfiguredDamageChance"), 75.0);

    // Ordinary +10% maximum Block chance raises SpellBlockChanceMax to 60 and caps spell block at 60.
    let e_cap = eval(
        "Warrior",
        &[skill(BONESHATTER, &[], "")],
        &[(MACE, "Weapon 1")],
        "+70% to Block chance\n+10% to maximum Block chance",
        spell_cfg.clone(),
    );
    assert_eq!(out(&e_cap, "SpellBlockChanceMax"), 60.0);
    assert_eq!(out(&e_cap, "EffectiveSpellBlockChance"), 60.0);
    assert_eq!(out(&e_cap, "SpellBlockChanceOverCap"), 0.0);
    assert_eq!(out(&e_cap, "ConfiguredDamageChance"), 40.0);

    // Unblockable spells zero EffectiveSpellBlockChance.
    let e_unblock = eval(
        "Warrior",
        &[skill(BONESHATTER, &[], "")],
        &[(MACE, "Weapon 1")],
        "+70% to Block chance\n+10% to maximum Block chance\nCannot Block Spell Damage",
        spell_cfg,
    );
    assert_eq!(out(&e_unblock, "EffectiveSpellBlockChance"), 0.0);
    assert_eq!(out(&e_unblock, "ConfiguredDamageChance"), 100.0);
}

/// PoB2 PR #2607: Drillneck per-pierce projectile mods ("for each time they have Pierced") scale
/// damage and critical hit chance monotonically with `skillPierceCount` / `PiercedCount`.
#[test]
fn drillneck_per_pierce_mods_scale_with_pierced_count_pob2_2607() {
    const DRILLNECK: &str = "Rarity: UNIQUE\nDrillneck\nPenetrating Quiver\nImplicits: 0\n100% chance to Pierce an Enemy\nProjectiles Pierce an additional Target\nProjectiles deal 50% increased Damage with Hits for each time they have Pierced\nProjectiles have 50% increased Critical Hit chance for each time they have Pierced";
    let run_pierce = |count: f64| {
        eval(
            "Ranger",
            &[skill(DA, &[], "")],
            &[(BOW, "Weapon 1"), (DRILLNECK, "Weapon 2")],
            "+300 to Dexterity",
            ConfigOverrides::default().set("skillPierceCount", pob2_model::ConfigValue::Number(count)),
        )
    };
    let p0 = run_pierce(0.0);
    let p1 = run_pierce(1.0);
    let p2 = run_pierce(2.0);
    assert_eq!(p1.output("PiercedCount"), Some(1.0));
    assert_eq!(p2.output("PiercedCount"), Some(2.0));
    assert!(out(&p1, "AverageDamage") > out(&p0, "AverageDamage"), "1 pierce should boost hit damage");
    assert!(out(&p2, "AverageDamage") > out(&p1, "AverageDamage"), "2 pierces should boost hit damage further");
    assert!(out(&p1, "CritChance") > out(&p0, "CritChance"), "1 pierce should boost crit chance");
    assert!(out(&p2, "CritChance") > out(&p1, "CritChance"), "2 pierces should boost crit chance further");
}

/// Real PoE2 1.0.0 keystones from `poe2-skilltree-export`: Embrace the Night, Indomitable Will,
/// and Withering Disintegration.
#[test]
fn poe2_1_0_keystones_match_skilltree_export_mechanics() {

    let eval_1_0 = |class: &str, groups: &[String], items: &[(&str, &str)], custom: &str, overrides: ConfigOverrides| {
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
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false">{item_xml}<ItemSet id="1" useSecondWeaponSet="false">{slots}</ItemSet></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"><CustomModifierBlock enabled="true" title="Default">{custom}</CustomModifierBlock></ConfigSet></Config>
</PathOfBuilding2>"#,
            groups.concat()
        );
        let doc: BuildDoc = import(&xml, Some(common::pack()), &ImportOptions::default()).expect("hand-built XML imports");
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: None,
        };
        evaluate_build_phase2(common::pack(), common::game(), parser(), common::tree_data(), skill_catalog(), &doc, &opts)
    };

    // 1. Embrace the Night (14793): Spirit = 0, Nightguard = 100 + 10 * level (= 1000 at level 90).
    let embrace = eval_1_0(
        "Witch",
        &[skill(SPARK, &[], "")],
        &[],
        "+100 to Spirit\nYou have no Spirit\nBase Maximum Nightguard is 100\n+10 to Maximum Nightguard per Level\nIf you would lose Energy Shield or Life from taking Damage, Reserve that much Nightguard instead if able\nNightguard Reservation lasts for 5 seconds",
        ConfigOverrides::default(),
    );
    assert_eq!(out(&embrace, "Spirit"), 0.0, "Embrace the Night removes Spirit");
    assert_eq!(out(&embrace, "Nightguard"), 1000.0, "100 base + 10 * 90 level = 1000 Nightguard");

    // 2. Indomitable Will (16498): ES->Stun/Ailment threshold uses Mana instead of Energy Shield.
    let threshold_mods = "+500 to maximum Energy Shield\n+2000 to maximum Mana\nAdd 20% of maximum Energy Shield to your Stun Threshold\nAdd 20% of maximum Energy Shield to your Ailment Threshold";
    let base_th = eval_1_0("Sorceress", &[skill(SPARK, &[], "")], &[], threshold_mods, ConfigOverrides::default());
    let indo_th = eval_1_0(
        "Sorceress",
        &[skill(SPARK, &[], "")],
        &[],
        &format!("{threshold_mods}\nModifiers which add a percentage of maximum Energy Shield to your Stun or Ailment Threshold add a percentage of maximum Mana to your Stun or Ailment Threshold instead"),
        ConfigOverrides::default(),
    );
    assert!(
        out(&indo_th, "StunThreshold") > out(&base_th, "StunThreshold") + 200.0,
        "Indomitable Will switches 20% ES->Stun to 20% Mana->Stun ({} -> {})",
        out(&base_th, "StunThreshold"),
        out(&indo_th, "StunThreshold"),
    );
    assert!(
        out(&indo_th, "AilmentThreshold") > out(&base_th, "AilmentThreshold") + 200.0,
        "Indomitable Will switches 20% ES->Ailment to 20% Mana->Ailment ({} -> {})",
        out(&base_th, "AilmentThreshold"),
        out(&indo_th, "AilmentThreshold"),
    );

    // 3. Withering Disintegration (59451): Withered also increases Chaos Hit damage taken while DoT is disabled.
    let wither = ("Metadata/Items/Gems/SkillGemWither", "WitherPlayer", "Wither");
    let chaos_hit_mods = "Gain 100% of Damage as Extra Chaos Damage\n100% chance to Ignite on Hit";
    let withered_cfg = cfg(&[("multiplierWitheredStackCount", num(10.0))]);
    let no_wd = eval_1_0("Sorceress", &[skill(INCINERATE, &[], ""), skill(wither, &[], "")], &[], chaos_hit_mods, withered_cfg.clone());
    let with_wd = eval_1_0(
        "Sorceress",
        &[skill(INCINERATE, &[], ""), skill(wither, &[], "")],
        &[],
        &format!("{chaos_hit_mods}\nWithered you inflict also increases Chaos Hit Damage Taken\nYou deal no Damage over Time"),
        withered_cfg,
    );
    assert!(no_wd.output("IgniteDPS").unwrap_or(0.0) > 0.0);
    assert_eq!(with_wd.output("IgniteDPS").unwrap_or(0.0), 0.0, "Withering Disintegration disables DoT");
    assert!(
        out(&with_wd, "ChaosMax") > out(&no_wd, "ChaosMax") * 1.4,
        "Withering Disintegration makes 10x Withered (+50%) boost Chaos Hit damage ({} -> {})",
        out(&no_wd, "ChaosMax"),
        out(&with_wd, "ChaosMax"),
    );
}

/// PoE2 Impale: `Impale` support (`inflict_impale_X_times_on_hit = 1`) stores 30% of
/// pre-mitigation Physical hit damage per stack, scales with `ImpaleEffect`, produces
/// `ImpaleDPS` / `WithImpaleDPS`, and rolls into `CombinedDPS` on both player and minion attacks.
#[test]
fn impale_support_adds_poe2_30pct_impale_dps_and_combined_dps() {

    let eval_v1 = |class: &str, groups: &[String], items: &[(&str, &str)]| {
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
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false">{item_xml}<ItemSet id="1" useSecondWeaponSet="false">{slots}</ItemSet></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"/></Config>
</PathOfBuilding2>"#,
            groups.concat()
        );
        let doc: BuildDoc = import(&xml, Some(common::pack()), &ImportOptions::default()).expect("hand-built XML imports");
        let opts = Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: None,
        };
        evaluate_build_phase2(common::pack(), common::game(), parser(), common::tree_data(), skill_catalog(), &doc, &opts)
    };

    let impale = ("Metadata/Items/Gems/SupportGemImpale", "SupportImpalePlayer", "Impale");
    let mace_strike = ("Metadata/Items/Gems/SkillGemMaceStrike", "Melee", "Mace Strike");
    let weapon = "Rarity: NORMAL\nSpiked Club\n--------\nOne Handed Mace\nPhysical Damage: 50-100\nCritical Hit Chance: 5.00%\nAttacks per Second: 1.20\n";

    let base = eval_v1("Warrior", &[skill(mace_strike, &[], "")], &[(weapon, "Weapon 1")]);
    let with_impale = eval_v1("Warrior", &[skill(mace_strike, &[impale], "")], &[(weapon, "Weapon 1")]);

    let base_dps = out(&base, "CombinedDPS");
    let imp_dps = out(&with_impale, "ImpaleDPS");
    let combined = out(&with_impale, "CombinedDPS");
    assert_eq!(out(&with_impale, "ImpaleChance"), 100.0, "Impale support grants 100% Impale chance");
    assert!(imp_dps > 0.0, "Impale must produce positive ImpaleDPS");
    // Pure physical attack: Impale stores 30% of pre-mitigation physical hit -> ~30% more CombinedDPS.
    let ratio = combined / base_dps;
    assert!((ratio - 1.30).abs() < 0.02, "Impale on pure phys attack must add ~30% CombinedDPS (got ratio {ratio:.4}, base={base_dps:.2}, impale={imp_dps:.2}, combined={combined:.2})");

    // Minion attack (Skeletal Reaver): Impale must also boost minion CombinedDPS by ~30%.
    let m_base = eval_v1("Witch", &[skill(SKELETAL_REAVER, &[], "")], &[]);
    let m_imp = eval_v1("Witch", &[skill(SKELETAL_REAVER, &[impale], "")], &[]);
    let mb = minion_out(&m_base, "CombinedDPS");
    let mi = minion_out(&m_imp, "CombinedDPS");
    let m_imp_dps = minion_out(&m_imp, "ImpaleDPS");
    assert!(m_imp_dps > 0.0, "Impale on Skeletal Reaver must produce positive minion ImpaleDPS");
    let m_ratio = mi / mb;
    assert!((m_ratio - 1.30).abs() < 0.02, "Impale on Skeletal Reaver must add ~30% CombinedDPS (got ratio {m_ratio:.4})");
}

/// PoE2 1.0 redesigned & renamed supports: Brutality I/II (`non_skill_base_all_damage_%_to_gain_as_physical`
/// and `support_steel_infusion_elemental_damage_+%_final`), Culling Strike I/II
/// (`culling_strike_vs_rare_or_unique_enemy`), and Impale on the real `packs/poe2-1_0.pack`.
#[test]
fn poe2_1_0_redesigned_supports_brutality_culling_impale_work() {
    use pob2_calc::gem::SkillCatalog;
    use pob2_calc::GameData;
    use pob2_data::Pack;

    let pack_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack");
    let pack = Pack::open(&pack_path).expect("open poe2-1_0.pack");
    let game = {
        let g = GameData::from_pack(&pack).expect("game data 1.0");
        let cb = pack.embedded_config_rules().expect("embedded config rules").expect("some");
        g.with_config_rules_bytes(cb).expect("config rules 1.0")
    };
    let tree = common::tree_data();
    let cat = SkillCatalog::from_pack(&pack).expect("skill catalog 1.0");

    let brutality1 = ("Metadata/Items/Gems/SupportGemBrutality", "SupportBrutalityPlayer", "Brutality I");
    let brutality2 = ("Metadata/Items/Gems/SupportGemBrutalityTwo", "SupportBrutalityPlayerTwo", "Brutality II");
    let impale = ("Metadata/Items/Gems/SupportGemImpale", "SupportImpalePlayer", "Impale");
    let cull2 = ("Metadata/Items/Gems/SupportGemCullingStrikeTwo", "SupportCullingStrikePlayerTwo", "Culling Strike II");

    let eval_10 = |groups: &[String], overrides: ConfigOverrides| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
<Build level="80" className="Witch" ascendClassName="None" mainSocketGroup="1" targetVersion="0_1"><Spectre id="Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving"/></Build>
<Skills activeSkillSet="1" defaultGemLevel="normalMaximum" defaultGemQuality="0"><SkillSet id="1">{}</SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false"><ItemSet id="1" useSecondWeaponSet="false"/></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"/></Config>
</PathOfBuilding2>"#,
            groups.concat()
        );
        let doc: BuildDoc = import(&xml, Some(&pack), &ImportOptions::default()).expect("import XML");
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: None,
        };
        evaluate_build_phase2(&pack, &game, parser(), tree, &cat, &doc, &opts)
    };

    // 1. Brutality I (+25% Gain as Phys) & Brutality II (+30% Gain as Phys) on Skeletal Reaver.
    let base = eval_10(&[skill(SKELETAL_REAVER, &[], "")], ConfigOverrides::default());
    let b1 = eval_10(&[skill(SKELETAL_REAVER, &[brutality1], "")], ConfigOverrides::default());
    let b2 = eval_10(&[skill(SKELETAL_REAVER, &[brutality2], "")], ConfigOverrides::default());
    let b_dps = minion_out(&base, "CombinedDPS");
    let b1_dps = minion_out(&b1, "CombinedDPS");
    let b2_dps = minion_out(&b2, "CombinedDPS");
    assert!((b1_dps / b_dps - 1.25).abs() < 0.03, "Brutality I must add ~25% gain-as-phys DPS (ratio={:.4})", b1_dps / b_dps);
    assert!((b2_dps / b_dps - 1.30).abs() < 0.03, "Brutality II must add ~30% gain-as-phys DPS (ratio={:.4})", b2_dps / b_dps);

    // 2. Brutality II + Impale stack cleanly (1.30 * 1.30 = ~1.69x).
    let b2_imp = eval_10(&[skill(SKELETAL_REAVER, &[brutality2, impale], "")], ConfigOverrides::default());
    let b2_imp_dps = minion_out(&b2_imp, "CombinedDPS");
    assert!((b2_imp_dps / b_dps - 1.69).abs() < 0.05, "Brutality II + Impale must compound (~1.69x, got {:.4})", b2_imp_dps / b_dps);

    // 3. Culling Strike II against a Unique Boss (`enemyIsBoss = "Pinnacle"` -> 5% Unique cull -> 100/95 = 1.0526x).
    let boss_cfg = cfg(&[("enemyIsBoss", pob2_model::ConfigValue::String("Pinnacle".into()))]);
    let boss_base = eval_10(&[skill(SKELETAL_REAVER, &[], "")], boss_cfg.clone());
    let boss_cull = eval_10(&[skill(SKELETAL_REAVER, &[cull2], "")], boss_cfg);
    assert!((minion_out(&boss_cull, "CullMultiplier") - (100.0 / 95.0)).abs() < 1e-6, "Culling Strike II must apply 5% Unique cull multiplier");
    assert!(minion_out(&boss_cull, "CombinedDPS") > minion_out(&boss_base, "CombinedDPS") * 1.05, "Culling Strike II must boost boss CombinedDPS");

    // 4. Rage III on a melee minion without innate Rage (Skeletal Warrior): Rage comes from the
    // "Minion Rage" config (none by default, at most 30 -> 30% more Attack Damage).
    let warrior = ("Metadata/Items/Gems/SkillGemSkeletalWarriorWeaponSkill", "SummonSkeletalWarriorsPlayer", "Skeletal Warrior Minion");
    let rage3 = ("Metadata/Items/Gems/SupportGemRageThree", "SupportRagePlayerThree", "Rage III");
    let w_base = eval_10(&[skill(warrior, &[], "")], ConfigOverrides::default());
    let w_dps = minion_out(&w_base, "CombinedDPS");
    let r_default = eval_10(&[skill(warrior, &[rage3], "")], ConfigOverrides::default());
    let r_max = eval_10(&[skill(warrior, &[rage3], "")], cfg(&[("multiplierMinionRage", num(99.0))]));
    let r_15 = eval_10(&[skill(warrior, &[rage3], "")], cfg(&[("multiplierMinionRage", num(15.0))]));
    let r_0 = eval_10(&[skill(warrior, &[rage3], "")], cfg(&[("multiplierMinionRage", num(0.0))]));
    assert_eq!(minion_out(&r_default, "Rage"), 0.0, "no Rage is assumed");
    assert_eq!(minion_out(&r_max, "Rage"), 30.0, "capped at maximum Rage");
    assert!((minion_out(&r_max, "CombinedDPS") / w_dps - 1.30).abs() < 0.03, "Rage III at 30 Rage must give ~+30% DPS (got {:.4})", minion_out(&r_max, "CombinedDPS") / w_dps);
    assert_eq!(minion_out(&r_15, "Rage"), 15.0, "explicit multiplierMinionRage=15 must override Rage to 15");
    assert_eq!(minion_out(&r_0, "Rage"), 0.0, "explicit multiplierMinionRage=0 must override Rage to 0");
    assert!(minion_out(&r_15, "CombinedDPS") > minion_out(&r_0, "CombinedDPS") * 1.14, "15 Rage must beat 0 Rage by ~15%");

    // 5. Vaal Guard spectre defaults to Explosive Grenade in 1.0 and Multishot II scales grenade
    // overlap positively (3 grenades * 0.75 dmg = ~2.25x DPS instead of -40%).
    let spectre = ("Metadata/Items/Gems/SkillGemSummonSpectre", "SummonSpectrePlayer", "Spectre: Vaal Guard");
    let multishot2 = ("Metadata/Items/Gems/SupportGemScattershotTwo", "SupportMultishotPlayerTwo", "Multishot II");
    let vg_extra = r#"variantId="SummonSpectre" skillMinion="Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving""#;
    let vg_base = eval_10(&[skill(spectre, &[], vg_extra)], ConfigOverrides::default());
    let vg_multi = eval_10(&[skill(spectre, &[multishot2], vg_extra)], ConfigOverrides::default());
    assert_eq!(minion_out(&vg_multi, "ProjectileCount"), 3.0, "Vaal Guard + Multishot II must fire 3 grenade projectiles");
    let vg_ratio = minion_out(&vg_multi, "CombinedDPS") / minion_out(&vg_base, "CombinedDPS");
    assert!(vg_ratio > 2.0, "Multishot II on Vaal Guard Explosive Grenade must scale DPS up via AoE overlap (got {vg_ratio:.4}x)");

    // 6. Muster counts Skeletal Warrior even when Last Gasp adds `Duration` to the socket group.
    let muster = ("Metadata/Items/Gem/SupportGemMuster", "SupportMusterPlayer", "Muster");
    let last_gasp = ("Metadata/Items/Gem/SupportGemLastGasp", "SupportLastGaspPlayer", "Last Gasp");
    let cleric = ("Metadata/Items/Gems/SkillGemSkeletalCleric", "SummonSkeletalClericsPlayer", "Skeletal Cleric Minion");
    let m_without = eval_10(&[skill(spectre, &[muster], vg_extra), skill(cleric, &[], "")], ConfigOverrides::default());
    let m_with = eval_10(&[skill(spectre, &[muster], vg_extra), skill(cleric, &[], ""), skill(warrior, &[last_gasp], "")], ConfigOverrides::default());
    assert!(
        minion_out(&m_with, "CombinedDPS") > minion_out(&m_without, "CombinedDPS") * 1.05,
        "Muster must count Skeletal Warrior + Last Gasp as a distinct reviving undead minion"
    );

    // 7. PoE2 1.0 Inherent Rage loss constants: 4s delay, 5 Rage/s loss.
    assert_eq!(minion_out(&r_default, "InherentRageLossDelay"), 4.0, "1.0 Inherent Rage loss delay must be 4s");
    assert_eq!(minion_out(&r_default, "InherentRageLoss"), 5.0, "1.0 Inherent Rage loss per second must be 5");

    // 8. PoE2 1.0 Bound Spectres have an innate 20%/s Life Regeneration (non-spectre minions do not).
    let vg_life = minion_out(&vg_base, "Life");
    let vg_regen = minion_out(&vg_base, "LifeRegenRecovery");
    assert!(
        (vg_regen - vg_life * 0.20).abs() < 1.0,
        "Vaal Guard Spectre must have 20%/s innate Life regen (life={vg_life}, regen={vg_regen})"
    );
    assert_eq!(minion_out(&w_base, "LifeRegenRecovery"), 0.0, "Non-spectre Skeletal Warrior must not get Spectre 20%/s regen");

    // 9. PoE2 1.0 Vaal Guard Oil Grenade applies -10% Elemental Exposure to the enemy when enabled.
    let spark_alone = eval_10(&[skill(SPARK, &[], "")], ConfigOverrides::default());
    let spark_with_vg = eval_10(&[skill(SPARK, &[], ""), skill(spectre, &[], vg_extra)], ConfigOverrides::default());
    let disabled_vg = skill(spectre, &[], vg_extra).replacen(r#"enabled="true""#, r#"enabled="false""#, 1);
    let spark_disabled_vg = eval_10(&[skill(SPARK, &[], ""), disabled_vg], ConfigOverrides::default());
    let exp_ratio = out(&spark_with_vg, "TotalDPS") / out(&spark_alone, "TotalDPS");
    assert!(
        exp_ratio > 1.09 && exp_ratio < 1.15,
        "Vaal Guard Oil Grenade must apply -10% Elemental Exposure (expected ~1.10x vs 0% res, got {exp_ratio:.4}x)"
    );
    assert_eq!(
        out(&spark_disabled_vg, "TotalDPS"),
        out(&spark_alone, "TotalDPS"),
        "Disabled Vaal Guard must not apply Oil Grenade Exposure"
    );

    // 10. PoE2 1.0 Summon Demon Magus casts socketed active spells and gains +15% more Damage per socketed skill.
    let dm_group = |extra_gems: &str| {
        format!(
            r#"<Skill enabled="true" slot="" mainActiveSkill="1" mainActiveSkillCalcs="1">
<Gem nameSpec="Summon Demon Magus" gemId="Metadata/Items/Gems/SkillGemDemonMagus" skillId="DemonMagusPlayer" level="20" quality="0" enabled="true" count="1"/>
{extra_gems}</Skill>"#
        )
    };
    let lw_gem = r#"<Gem nameSpec="Lightning Warp" gemId="Metadata/Items/Gems/SkillGemLightningWarp" skillId="LightningWarpPlayer" level="18" quality="0" enabled="true" count="1"/>"#;
    let bl_gem = r#"<Gem nameSpec="Ball Lightning" gemId="Metadata/Items/Gems/SkillGemBallLightning" skillId="BallLightningPlayer" level="18" quality="0" enabled="true" count="1"/>"#;
    let dm1 = eval_10(&[dm_group(lw_gem)], ConfigOverrides::default());
    let dm2 = eval_10(&[dm_group(&format!("{lw_gem}\n{bl_gem}"))], ConfigOverrides::default());
    let dm1_skill = dm1.minion.as_ref().and_then(|m| m.main_skill_id.as_deref());
    let dm2_skill = dm2.minion.as_ref().and_then(|m| m.main_skill_id.as_deref());
    assert_eq!(dm1_skill, Some("LightningWarpPlayer"), "Demon Magus must default to first socketed spell");
    assert_eq!(dm2_skill, Some("LightningWarpPlayer"), "Demon Magus with 2 spells still defaults to first socketed spell");
    let dm1_dps = minion_out(&dm1, "CombinedDPS");
    let dm2_dps = minion_out(&dm2, "CombinedDPS");
    assert!(dm1_dps > 0.0, "Demon Magus casting Lightning Warp must deal positive DPS");
    let dm_ratio = dm2_dps / dm1_dps;
    assert!(
        (dm_ratio - (1.30 / 1.15)).abs() < 0.02,
        "Second socketed spell must scale Demon Magus damage from +15% to +30% more (expected {:.4}x, got {dm_ratio:.4}x)",
        1.30 / 1.15
    );
}
/// Every config option PoB2 applies has a rule, except the listed ones: Path of Exile 1's Glorious
/// Madness, settings of the config tab itself, and the boss skill damage presets.
#[test]
fn config_options_without_a_rule_are_the_known_ones() {
    assert_eq!(common::game().config.options_without_rules(), ["touchedDebuffsCount", "enemySizePreset", "multiplierArmourBreak", "enemyIsBoss", "presetBossSkills"]);
}

#[test]
fn affinity_bonuses_need_enough_items_with_the_tag() {
    let item = |base: &str, line: &str| format!("Rarity: RARE\nTest\n{base}\nImplicits: 0\n{line}");
    let run = |tag: &str, count: usize, custom: &str| {
        let line = format!("{tag}10% increased Cold Damage");
        let worn: Vec<(String, &str)> = [("Tattered Robe", "Body Armour"), ("Twig Circlet", "Helmet"), ("Torn Gloves", "Gloves"), ("Straw Sandals", "Boots")]
            .iter()
            .take(count)
            .map(|(b, s)| (item(b, &line), *s))
            .collect();
        let items: Vec<(&str, &str)> = worn.iter().map(|(t, s)| (t.as_str(), *s)).collect();
        eval("Sorceress", &[skill(ARC, &[], "")], &items, &format!("+200% to Cold Resistance\n{custom}"), ConfigOverrides::default())
    };
    // Total and capped Cold Resistance; the cap shows the maximum.
    let cold = |e: &Phase2Evaluation| (out(e, "ColdResistTotal"), out(e, "ColdResist"));
    let none = cold(&run("{tags:cold}", 3, ""));
    let gained = |tag: &str, n: usize| {
        let (total, capped) = cold(&run(tag, n, "Grants Greater Glacial Affinity"));
        (total - none.0, capped - none.1)
    };
    // 1 item: +20% Cold Resistance. 3 items: also +1% to maximum Cold Resistance.
    assert_eq!(gained("{tags:cold}", 0), (0.0, 0.0));
    assert_eq!(gained("{tags:cold}", 1), (20.0, 0.0));
    assert_eq!(gained("{tags:cold}", 2), (20.0, 0.0));
    assert_eq!(gained("{tags:cold}", 3), (20.0, 1.0));
    assert_eq!(gained("{tags:fire}", 3), (0.0, 0.0), "the item's own tags count, not its wording");
    // Text copied from the game has no tags: they are read from the wording and reported.
    assert_eq!(gained("", 3), (20.0, 1.0));
    let estimated = |tag: &str| {
        let ring = item("Sapphire Ring", &format!("{tag}10% increased Cold Damage\nGrants Greater Glacial Affinity"));
        let e = eval("Sorceress", &[skill(ARC, &[], "")], &[(&ring, "Ring 1")], "", ConfigOverrides::default());
        e.diagnostics.iter().any(|d| d.code == "item.modifier_tags_inferred")
    };
    assert!(estimated(""));
    assert!(!estimated("{tags:cold}"));
}

#[test]
fn grenades_of_a_volley_overlap_only_as_a_reported_estimate() {
    const GRENADE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemExplosiveGrenade", "ExplosiveGrenadePlayer", "Explosive Grenade");
    const MULTISHOT: (&str, &str, &str) = ("Metadata/Items/Gems/SupportGemScattershotTwo", "SupportMultishotPlayerTwo", "Multishot II");
    const XBOW: &str = "Rarity: RARE\nTest Crossbow\nMakeshift Crossbow\nAdds 100 to 200 Physical Damage";
    let run = |sups: &[(&str, &str, &str)]| eval("Mercenary", &[skill(GRENADE, sups, "")], &[(XBOW, "Weapon 1")], "+300 to Strength\n+300 to Dexterity", ConfigOverrides::default());
    let estimate = |e: &Phase2Evaluation| e.diagnostics.iter().find(|d| d.code == "calc.grenade_overlap_estimate").map(|d| d.message.clone());
    let one = run(&[]);
    assert_eq!((out(&one, "ProjectileCount"), estimate(&one)), (1.0, None), "one grenade needs no estimate");
    let volley = run(&[MULTISHOT]);
    assert_eq!(out(&volley, "ProjectileCount"), 3.0);
    let hits = |e: &Phase2Evaluation| out(e, "TotalDPS") / (out(e, "AverageDamage") * out(e, "Speed"));
    let radius = out(&volley, "AreaOfEffectRadiusMetres");
    let expected = 1.0 + 2.0 * pob2_calc::geometry::overlap_chance(radius, pob2_calc::geometry::TARGET_RADIUS_M, pob2_calc::geometry::EXPLOSION_SCATTER_M);
    assert!((hits(&volley) / hits(&one) - expected).abs() < 1e-9, "{} vs {expected}", hits(&volley) / hits(&one));
    assert!(estimate(&volley).unwrap().contains("estimate"));
}

#[test]
fn perforate_says_that_its_drill_time_is_an_estimate() {
    const PERFORATE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemPerforate", "PerforatePlayer", "Perforate");
    const SWORD: &str = "Rarity: RARE\nTest Sword\nBroadsword\nAdds 100 to 200 Physical Damage";
    // The second stat set is "Drill"; the first is the opening strike, which the estimate does not touch.
    let note = |stat_set| {
        let g = group(&[with_stat_set(&gem(PERFORATE.0, PERFORATE.1, PERFORATE.2, ""), PERFORATE.1, stat_set)]);
        let e = eval("Warrior", &[g], &[(SWORD, "Weapon 1")], "+300 to Strength\n+300 to Dexterity", ConfigOverrides::default());
        assert!(out(&e, "TotalDPS") > 0.0);
        e.diagnostics.iter().find(|d| d.code == "calc.perforate_duration_estimate").map(|d| d.message.clone())
    };
    let msg = note(2).expect("the drill reports its estimate");
    assert!(msg.contains("estimate") && msg.contains("0.8 s"), "{msg}");
    assert_eq!(note(1), None);
}

/// "# of Broken Armour": the entered amount comes off the enemy's Armour; without one the Armour is
/// fully broken, to its negative with "You can Break Enemy Armour to below 0".
#[test]
fn broken_armour_amount_lowers_the_enemys_armour() {
    let num = |v: f64| pob2_model::ConfigValue::Number(v);
    let hit = |armour: f64, broken: Option<f64>, custom: &str| {
        let mut o = ConfigOverrides::default().set("enemyArmour", num(armour));
        if let Some(n) = broken {
            o = o.set("conditionEnemyArmourBroken", yes());
            if n > 0.0 {
                o = o.set("multiplierArmourBreak", num(n));
            }
        }
        out(&warrior_cfg(skill(BONESHATTER, &[], ""), custom, o), "AverageDamage")
    };
    let below = "You can Break Enemy Armour to below 0";
    assert!(hit(2000.0, None, "") < hit(1500.0, None, ""), "Armour mitigates");
    assert_eq!(hit(2000.0, Some(500.0), ""), hit(1500.0, None, ""));
    let none = hit(0.0, None, "");
    assert_eq!(hit(2000.0, Some(9000.0), ""), none, "never below 0 by default");
    assert!(hit(2000.0, Some(0.0), "") > none, "fully broken: Armour 0 and more Physical Damage taken");
    assert!(hit(2000.0, Some(9000.0), below) > none);
    assert_eq!(hit(2000.0, Some(9000.0), below), hit(2000.0, Some(4000.0), below), "the floor is the negated Armour");
    assert!(hit(2000.0, Some(0.0), below) > hit(2000.0, Some(0.0), ""), "no amount entered: broken to the floor");
}

/// "Grants Skill: Raise Shield" states no level: the shield bash is used at the highest level the
/// character's level allows (20 at level 90), not at level 1.
#[test]
fn default_attacks_of_items_grow_with_the_character() {
    const TARGE: &str = "Rarity: NORMAL\nSplintered Tower Shield\nImplicits: 1\nGrants Skill: Raise Shield";
    let saved = gem("Metadata/Items/Gem/SkillGemShieldBlock", "ShieldBlockPlayer", "Raise Shield", "").replace(r#"level="20""#, r#"level="1""#);
    let group = group(&[saved]).replace("<Skill ", r#"<Skill slot="Weapon 2" "#);
    let e = eval("Warrior", &[group], &[(MACE, "Weapon 1"), (TARGE, "Weapon 2")], STR, ConfigOverrides::default());
    let main = e.main_skill.expect("Raise Shield is the main skill");
    assert_eq!((main.effect_id.as_str(), main.level), ("ShieldBlockPlayer", 20));
}

/// The client calls the gem "Spectre: {0} ", with a space at the end; the level line has none.
#[test]
fn summon_spectre_levels_reach_the_spectre_gem() {
    const SPECTRE: (&str, &str, &str) = ("Metadata/Items/Gems/SkillGemSummonSpectre", "SummonSpectrePlayer", "Spectre: Nettle Ant");
    let level = |custom: &str| {
        let group = skill(SPECTRE, &[], r#"skillMinion="Metadata/Monsters/NettleAnt/NettleAnt__""#);
        eval("Witch", &[group], &[], custom, ConfigOverrides::default()).main_skill.expect("the Spectre is the main skill").level
    };
    assert_eq!(level("+2 to Level of all Summon Spectre Skills"), level("") + 2);
}
