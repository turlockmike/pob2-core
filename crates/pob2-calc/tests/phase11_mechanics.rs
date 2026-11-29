//! Phase 11 Track 2 (CAP-08 §6.3, CAP-06 §4.1): zero-trust PoE2 0.5.5 skill and stat mechanics on
//! hand-built PoB XML builds against the real 0.5 Data Pack.

mod common;

use std::sync::OnceLock;

use pob2_calc::gem::SkillCatalog;
use pob2_calc::{evaluate_build_phase2, BuildOptions, ConfigOverrides, Phase2Evaluation, Phase2Options};
use pob2_model::{import, BuildDoc, ImportOptions};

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
    evaluate_build_phase2(common::pack(), common::game(), common::parser(), common::tree_data(), skill_catalog(), &doc, &opts)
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
