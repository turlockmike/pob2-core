use std::path::Path;

use pob2_calc::config::ConfigOverrides;
use pob2_calc::gem::SkillCatalog;
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::{BuildOptions, FullDpsSelection, GameData, Phase2Options, TreeData};
use pob2_data::Pack;
use pob2_mods::ModParser;

fn open_pack() -> Option<Pack> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack");
    Pack::open(&p).ok()
}

/// Regression (PoE2 1.0.1):
/// 1. Flat-reservation supports socketed into `Enduring Legacy` (e.g. `Refraction II` +10 Spirit,
///    `Vitality II` +40 Spirit) add their flat reservation ONCE to `Enduring Legacy`, NOT once
///    per socketed Banner (verified live against `moons_knight`, `COW_Xuxu`, and `Sidekick_Schmoopy`).
/// 2. `Enduring Legacy`'s socketed `War Banner` (reduced magnitude) and a separate physically
///    placed standalone `War Banner` (`bannerPlanted=true`) have distinct aura sources and STACK
///    on both player and minions, while EL-only banners (`Defiance`/`Dread`) stay at EL magnitude.
#[test]
fn enduring_legacy_flat_support_charged_once_and_standalone_war_banner_stacks() {
    let Some(pack) = open_pack() else {
        return;
    };
    let rules = pack.embedded_parser_rules().unwrap().unwrap();
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().unwrap().unwrap();
    let game = GameData::from_pack(&pack).unwrap().with_config_rules_bytes(cfg_rules).unwrap();
    let tree = TreeData::new(&pack, "1_0", &parser).unwrap();
    let cat = SkillCatalog::from_pack(&pack).unwrap();

    let mk_xml = |with_refraction: bool, with_standalone_wb: bool| {
        let ref_gem = if with_refraction {
            r#"<Gem enabled="true" gemId="Metadata/Items/Gem/SupportGemRefractionTwo" skillId="SupportRefractionPlayerTwo" nameSpec="Refraction II" level="1" quality="0"/>"#
        } else {
            ""
        };
        let wb_grp = if with_standalone_wb {
            r#"<Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
                <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="18" quality="20"/>
              </Skill>"#
        } else {
            ""
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="95" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
The Fallen Formation
Lamellar Mail
Implicits: 0
Grants Skill: Level 14 Enduring Legacy
+60 to Spirit</Item>
    <Item id="2">Rarity: RARE
Test Sceptre
Omen Sceptre
Implicits: 0
+180 to Spirit
+200 to all Attributes</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Weapon 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSkeletonMelee" skillId="SummonSkeletonMeleePlayer" nameSpec="Skeletal Reaver" level="18" quality="0"/>
    </Skill>
    <Skill enabled="true" slot="Body Armour" source="Item:1:The Fallen Formation, Lamellar Mail" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemEnduringLegacyReservation" skillId="EnduringLegacyReservationPlayer" nameSpec="Enduring Legacy" level="14" quality="0"/>
      <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDefianceBanner" skillId="DefianceBannerReservationPlayer" nameSpec="Defiance Banner" level="18" quality="20"/>
      <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDreadBanner" skillId="DreadBannerReservationPlayer" nameSpec="Dread Banner" level="18" quality="20"/>
      <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="18" quality="20"/>
      {ref_gem}
    </Skill>
    {wb_grp}
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let run = |with_ref: bool, with_wb: bool, planted: bool| {
        let doc = pob2_model::import(&mk_xml(with_ref, with_wb), Some(&pack), &Default::default()).unwrap();
        let mut ov = ConfigOverrides::default();
        if planted {
            ov = ov.set("bannerPlanted", pob2_model::ConfigValue::Bool(true));
        }
        let opts = Phase2Options {
            build: BuildOptions { overrides: ov, ..Default::default() },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    // 1. Refraction II (+10 Spirit) inside Enduring Legacy adds +10 ONCE (194 -> 204 incl. 30 Sp Reaver), not +30!
    let no_ref = run(false, false, false);
    let with_ref = run(true, false, false);
    let sp_no_ref = no_ref.base_eval.player.get("SpiritReserved").unwrap();
    let sp_with_ref = with_ref.base_eval.player.get("SpiritReserved").unwrap();
    assert_eq!(sp_with_ref - sp_no_ref, 10.0, "Refraction II must add +10 Spirit once, not 3x: {sp_no_ref} -> {sp_with_ref}");

    // 2. Enduring Legacy-only banners stay at EL magnitude even when bannerPlanted=true (no standalone copy).
    let el_only_unplanted = run(false, false, false);
    let el_only_planted = run(false, false, true);
    assert_eq!(
        el_only_unplanted.base_eval.player.get("FireResist"),
        el_only_planted.base_eval.player.get("FireResist"),
        "EL-only Dread Banner must NOT jump to full planted strength without a standalone copy"
    );
    let m_el_only = el_only_unplanted.base_eval.minion.as_ref().unwrap().get("CombinedDPS").unwrap();
    let m_el_only_planted = el_only_planted.base_eval.minion.as_ref().unwrap().get("CombinedDPS").unwrap();
    assert!(
        (m_el_only - m_el_only_planted).abs() < 1e-3,
        "EL-only War Banner DPS must stay at EL magnitude when bannerPlanted=true without a standalone copy"
    );

    // 3. Standalone War Banner + Enduring Legacy War Banner STACK when bannerPlanted=true!
    let dual_unplanted = run(false, true, false);
    let dual_planted = run(false, true, true);
    let m_dual_unplanted = dual_unplanted.base_eval.minion.as_ref().unwrap().get("CombinedDPS").unwrap();
    let m_dual_planted = dual_planted.base_eval.minion.as_ref().unwrap().get("CombinedDPS").unwrap();
    assert!(
        (m_dual_unplanted - m_el_only).abs() < 1e-3,
        "Unplanted standalone War Banner must not add DPS before planting"
    );
    assert!(
        m_dual_planted > m_el_only * 1.15,
        "Planted standalone War Banner must STACK on top of EL War Banner: el_only={m_el_only}, dual_planted={m_dual_planted}"
    );
}
