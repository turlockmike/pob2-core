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
const SHIELD: &str = "Rarity: NORMAL\nPlank Kite Shield";
const MACE: &str = "Rarity: RARE\nTest Mace\nWooden Club\nAdds 100 to 200 Physical Damage";

// @spec CAP-08#6.3
fn dump(tag: &str, e: &Phase2Evaluation, keys: &[&str]) {
    let v: Vec<String> = keys.iter().map(|k| format!("{k}={:?}", e.output(k))).collect();
    eprintln!("{tag}: {}", v.join(" "));
}

// @spec CAP-08#6.3
#[test]
fn probe() {
    let ks = ["AverageDamage", "FireMin", "FireMax", "PhysicalMin", "TotalDPS", "ChainMax", "ChainRemaining", "AreaOfEffectRadius", "ChannelTime"];
    for (st, ss) in [(1, 1), (4, 1), (1, 2), (4, 2)] {
        let g = group(&[gem("Metadata/Items/Gems/SkillGemDetonatingArrow", "DetonatingArrowPlayer", "Detonating Arrow", &format!(r#"skillStageCount="{st}" statSetIndex="{ss}""#))]);
        let e = eval("Ranger", &[g], &[(BOW, "Weapon 1")], "", ConfigOverrides::default());
        dump(&format!("DA st{st} ss{ss}"), &e, &ks);
    }
    let g = group(&[gem("Metadata/Items/Gems/SkillGemShieldCharge", "ShieldChargePlayer", "Shield Charge", "")]);
    let e = eval("Warrior", &[g], &[(MACE, "Weapon 1"), (SHIELD, "Weapon 2")], "", ConfigOverrides::default());
    dump("SC", &e, &ks);
    for d in &e.diagnostics { eprintln!("SCdiag {} {} {}", d.code, d.subject, d.message); }
    let g = group(&[gem("Metadata/Items/Gems/SkillGemDetonatingArrow", "DetonatingArrowPlayer", "Detonating Arrow", r#"skillStageCount="4" statSetIndex="2""#)]);
    let e = eval("Ranger", &[g], &[(BOW, "Weapon 1")], "", ConfigOverrides::default());
    let mut keys: Vec<_> = e.offence.output.iter().map(|(k, v)| format!("{k}={v:?}")).collect();
    keys.retain(|k| k.contains("Fire") || k.contains("Phys") || k.contains("Gain") || k.contains("Average"));
    eprintln!("DAkeys {}", keys.join(" "));
    let g = group(&[gem("Metadata/Items/Gems/SkillGemArc", "ArcPlayer", "Arc", "")]);
    let e = eval("Sorceress", &[g], &[], "", ConfigOverrides::default());
    dump("Arc", &e, &ks);
}
