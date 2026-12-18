//! Regression tests for PoE2 1.0 (`packs/poe2-1_0.pack`) mechanics & SkillType alignment.

use pob2_calc::gem::SkillCatalog;
use pob2_calc::overlay::{whatif, OverlayEdit, WhatifOptions};
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::{BuildOptions, Engine, FullDpsSelection, GameData, PerformOptions, Phase2Options, TreeData};
use pob2_data::Pack;
use pob2_mods::ModParser;
use std::path::Path;

fn open_1_0_pack() -> Option<Pack> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack");
    if !p.exists() {
        return None;
    }
    Some(Pack::open(&p).expect("open packs/poe2-1_0.pack"))
}

#[test]
fn pack_1_0_skill_types_match_parser_rules_canonical_ids() {
    let Some(pack) = open_1_0_pack() else { return };
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");
    // These numeric IDs are baked into parser-rules-0.5.5h.p2pr.deflate and pob2-calc constants.
    assert_eq!(cat.skill_types.id("Attack"), Some(1));
    assert_eq!(cat.skill_types.id("Spell"), Some(2));
    assert_eq!(cat.skill_types.id("Minion"), Some(6));
    assert_eq!(cat.skill_types.id("Cold"), Some(29));
    assert_eq!(cat.skill_types.id("Aura"), Some(39));
    assert_eq!(cat.skill_types.id("Chaos"), Some(42));
    assert_eq!(cat.skill_types.id("AppliesCurse"), Some(69));
    assert_eq!(cat.skill_types.id("OR"), Some(73));
    assert_eq!(cat.skill_types.id("AND"), Some(74));
    assert_eq!(cat.skill_types.id("NOT"), Some(75));
    assert_eq!(cat.skill_types.id("CreatesMinion"), Some(77));
    assert_eq!(cat.skill_types.id("SkillGrantedBySupport"), Some(115));
    assert_eq!(cat.skill_types.id("CreatesUndeadMinion"), Some(127));
}

#[test]
fn bones_of_ullr_reduces_undead_spectre_spirit_reservation_in_1_0() {
    let Some(pack) = open_1_0_pack() else { return };
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = GameData::from_pack(&pack).expect("game data");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1">
    <Spectre id="Metadata/Monsters/LeagueIncursionNew/CommanderNew/VaalGuardSpearIncursion"/>
  </Build>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
Enfolding Dawn
Pilgrim Vestments
Implicits: 0
+200 to Spirit
Gain no inherent bonus from Intelligence</Item>
    <Item id="2">Rarity: RARE
Plain Boots
Bound Sandals
Implicits: 0
+30 to maximum Life</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Boots" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1">
    <SkillSet id="1">
      <Skill enabled="true" includeInFullDPS="true" set1="true" set2="true" mainActiveSkill="1">
        <Gem nameSpec="Spectre: Vaal Guard" skillId="SummonSpectrePlayer" gemId="Metadata/Items/Gems/SkillGemSummonSpectre" variantId="SummonSpectre" level="16" quality="0" enabled="true" enableGlobal1="true" enableGlobal2="true" count="5" skillMinion="Metadata/Monsters/LeagueIncursionNew/CommanderNew/VaalGuardSpearIncursion"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/>
  </Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import build");
    let opts = Phase2Options {
        build: BuildOptions {
            perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: None,
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    let eng = Engine { pack: &pack, game: &game, parser: &parser, tree: &tree, cat: &cat };

    let bones = "\u{FEFF}Rarity: UNIQUE\nBones of Ullr\nLattice Sandals\nImplicits: 0\n15% increased Movement Speed\n+30 to maximum Life\n28% increased Reservation Efficiency of Skills which create Undead Minions\n";
    let res = whatif(
        &eng,
        &snap,
        &[OverlayEdit::ReplaceItem { slot: "Boots".into(), raw: bones.into() }],
        &WhatifOptions {
            stats: vec!["SpiritReserved".into(), "SpiritUnreserved".into()],
            fulldps: false,
            ehp: None,
            scorecard: false,
            debug_verify: false,
        },
    )
    .expect("whatif Bones of Ullr");

    let before_res = res.before.get("SpiritReserved").copied().flatten().unwrap_or(0.0);
    let after_res = res.after.get("SpiritReserved").copied().flatten().unwrap_or(0.0);
    assert!(before_res >= 150.0, "expected 5 Vaal Guards to reserve >=150 Spirit, got {before_res}");
    assert!(
        after_res < before_res - 25.0,
        "Bones of Ullr (+28% Undead Reservation Efficiency) must cut SpiritReserved significantly: before={before_res}, after={after_res}"
    );
}

#[test]
fn pack_1_0_support_pool_excludes_removed_legacy_gems() {
    let Some(pack) = open_1_0_pack() else { return };
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = GameData::from_pack(&pack).expect("game data");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    // Removed/legacy gems (empty CraftingTypes, non-Lineage) must be tagged legacy.
    for retired in ["Fire Penetration II", "Bleed I", "Bleed II", "Bleed III", "Bleed IV"] {
        let g = cat.gem_by_name(retired).unwrap_or_else(|| panic!("expected {retired} in pack for Standard import"));
        assert!(g.has_tag("legacy"), "{retired} must be tagged legacy");
        let e = cat.effect(&g.granted_effect_id).expect("effect");
        assert!(e.legacy, "{retired} effect must be marked legacy");
    }
    // Live consolidated Elemental Penetration must resolve to the live gem, not legacy Cold/Fire/Lightning copies.
    let ep = cat.gem_for_display_name("Elemental Penetration").expect("Elemental Penetration");
    assert_eq!(ep.id, "Metadata/Items/Gems/SupportGemElementalPenetration");
    assert!(!ep.has_tag("legacy"), "live Elemental Penetration must not be legacy");

    // Verify support_pool excludes retired gems and duplicates while keeping live craftable + Lineage supports.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1">
    <Spectre id="Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving"/>
  </Build>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem nameSpec="Spectre: Vaal Guard" skillId="SummonSpectrePlayer" gemId="Metadata/Items/Gems/SkillGemSummonSpectre" variantId="SummonSpectre" level="18" quality="0" enabled="true" count="1" skillMinion="Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/></Tree>
</PathOfBuilding2>"#;
    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let opts = Phase2Options {
        build: BuildOptions {
            perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: None,
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    let eng = Engine { pack: &pack, game: &game, parser: &parser, tree: &tree, cat: &cat };
    let pool = pob2_calc::sweep::support_pool(&eng, &snap, 1, None).expect("support_pool");
    for banned in [
        "Fire Penetration II",
        "Bleed I",
        "Bleed II",
        "Bleed III",
        "Bleed IV",
        "Font of Rage",
        "Brutus' Brain",
        "Catha's Brilliance",
        "Hyrri's Draw",
        "Sevira's Devotion",
    ] {
        assert!(!pool.names.iter().any(|n| n == banned), "support_pool must exclude retired/ineligible 1.0 gem {banned}");
    }
    let ep_count = pool.names.iter().filter(|n| n.as_str() == "Elemental Penetration").count();
    assert_eq!(ep_count, 1, "Elemental Penetration must appear exactly once in support_pool (got {ep_count})");
    for live in ["Concentrated Area", "Impale", "Muster", "Elemental Penetration", "Uul-Netol's Embrace", "Dialla's Desire"] {
        assert!(pool.names.iter().any(|n| n == live), "support_pool must include live 1.0 gem {live}");
    }
}

#[test]
fn all_slot_robust_rune_and_warstaff_dps_work_in_1_0() {
    let Some(pack) = open_1_0_pack() else { return };
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = GameData::from_pack(&pack).expect("game data");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Staff
Anima Quarterstaff
Quality: 20
Implicits: 0
150% increased Physical Damage
</Item>
    <Item id="2">Rarity: RARE
Test Helm
Lavish Crown
Sockets: S S
Rune: Perfect Robust Rune
Rune: Perfect Robust Rune
Implicits: 0
</Item>
    <Item id="3">Rarity: RARE
Attr Amulet
Amber Amulet
Implicits: 0
+200 to all Attributes
</Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Helmet" itemId="2"/>
      <Slot name="Amulet" itemId="3"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Whirling Assault" skillId="WhirlingAssaultPlayer" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" variantId="WhirlingAssault" level="20" quality="0" enabled="true" enableGlobal1="true" count="1"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes=""/></Tree>
</PathOfBuilding2>"#;
    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let opts = Phase2Options {
        build: BuildOptions {
            perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: None,
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    let str_val = snap.base_eval.player.get("Str").unwrap_or(0.0);
    // Base Duelist 11 + 200 Amulet + 30 (2x Perfect Robust Rune "all" slot) = 241 Str.
    assert!(str_val >= 240.0, "expected Perfect Robust Rune 'all' slot +30 Str (got Str={str_val})");
    let dps = snap.base_eval.offence.output.get("TotalDPS").or_else(|| snap.base_eval.player.get("TotalDPS")).unwrap_or(0.0);
    assert!(dps > 0.0, "expected non-zero Whirling Assault DPS on Warstaff (Anima Quarterstaff), got {dps}");
}

#[test]
fn empty_base_flags_attack_skills_and_raging_spirits_auto_count_work_in_1_0() {
    let Some(pack) = open_1_0_pack() else { return };
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = GameData::from_pack(&pack).expect("game data");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    // 1. Eviscerate (2H Sword) and Whirling Blades (Dagger) have empty base_flags in 1.0 pack;
    //    active.rs must derive `attack` from skill_types so weapon damage & crit evaluate cleanly.
    let melee_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Duelist" ascendClassName="Master at Arms" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Greatsword
Greatsword
Quality: 20
Implicits: 0
150% increased Physical Damage
Adds 40 to 80 Physical Damage
</Item>
    <Item id="2">Rarity: RARE
Test Dagger
Hexed Blade
Quality: 20
Implicits: 0
150% increased Physical Damage
Adds 20 to 40 Physical Damage
</Item>
    <Item id="3">Rarity: RARE
Attr Amulet
Amber Amulet
Implicits: 0
+250 to all Attributes
</Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 1 Swap" itemId="2"/>
      <Slot name="Amulet" itemId="3"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="true" set2="false">
      <Gem nameSpec="Eviscerate" skillId="EvisceratePlayer" gemId="Metadata/Items/Gems/SkillGemEviscerate" variantId="Eviscerate" level="20" quality="20" enabled="true" enableGlobal1="true" count="1"/>
    </Skill>
    <Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="false" set2="true">
      <Gem nameSpec="Whirling Blades" skillId="WhirlingBladesPlayer" gemId="Metadata/Items/Gems/SkillGemWhirlingBlades" variantId="WhirlingBlades" level="20" quality="20" enabled="true" enableGlobal1="true" count="1"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="1" nodes=""/></Tree>
</PathOfBuilding2>"#;
    let doc = pob2_model::import(melee_xml, Some(&pack), &Default::default()).expect("import melee");
    let opts1 = Phase2Options {
        build: BuildOptions {
            perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: None,
    };
    let snap1 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts1, FullDpsSelection::None);
    let evis_dps = snap1.base_eval.offence.output.get("TotalDPS").unwrap_or(0.0);
    let evis_crit = snap1.base_eval.offence.output.get("CritChance").unwrap_or(0.0);
    assert!(evis_dps > 2000.0, "expected real weapon DPS for Eviscerate (empty base_flags fix), got {evis_dps}");
    assert!(evis_crit > 0.0, "expected non-zero CritChance for Eviscerate, got {evis_crit}");

    let opts2 = Phase2Options {
        build: BuildOptions {
            weapon_set: Some(2),
            perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
            ..Default::default()
        },
        main_socket_group: Some(2),
        main_active_skill: None,
    };
    let snap2 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts2, FullDpsSelection::None);
    let wb_dps = snap2.base_eval.offence.output.get("TotalDPS").unwrap_or(0.0);
    let wb_crit = snap2.base_eval.offence.output.get("CritChance").unwrap_or(0.0);
    assert!(wb_dps > 200.0, "expected real weapon DPS for Whirling Blades (empty base_flags fix), got {wb_dps}");
    assert!(wb_crit > 5.0, "expected weapon CritChance (>5%) for Whirling Blades, got {wb_crit}");

    // 2. Raging Spirits auto-count (>=10 when XML leaves count=1) and Demon Magus socketed spells
    //    not double-counted as player skills in FullDPS.
    let minion_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1"/>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Raging Spirits" skillId="RagingSpiritsPlayer" gemId="Metadata/Items/Gem/SkillGemRagingSpirits" variantId="RagingSpirits" level="19" quality="20" enabled="true" enableGlobal1="true" count="1"/>
    </Skill>
    <Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Summon Demon Magus" skillId="DemonMagusPlayer" gemId="Metadata/Items/Gems/SkillGemDemonMagus" variantId="DemonMagus" level="20" quality="0" enabled="true" enableGlobal1="true" count="1"/>
      <Gem nameSpec="Detonate Dead" skillId="DetonateDeadPlayer" gemId="Metadata/Items/Gems/SkillGemDetonateDead" variantId="DetonateDead" level="18" quality="0" enabled="true" enableGlobal1="true" count="1"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/></Tree>
</PathOfBuilding2>"#;
    let mdoc = pob2_model::import(minion_xml, Some(&pack), &Default::default()).expect("import minion");
    let mopts = Phase2Options {
        build: BuildOptions {
            perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: None,
    };
    let msnap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &mdoc, &mopts, FullDpsSelection::All);
    let fd = msnap.fulldps.as_ref().expect("fulldps present");
    let srs = fd.skills.iter().find(|r| r.effect_id == "RagingSpiritsPlayer").expect("Raging Spirits skill");
    assert!(srs.count >= 10.0, "expected Raging Spirits auto-count >= 10 when XML has count=1, got {}", srs.count);
    let dd = fd.skills.iter().find(|r| r.effect_id == "DetonateDeadPlayer");
    assert!(
        dd.is_none_or(|r| !r.enabled),
        "Detonate Dead socketed inside Summon Demon Magus must not be enabled as a player FullDPS skill"
    );
}
