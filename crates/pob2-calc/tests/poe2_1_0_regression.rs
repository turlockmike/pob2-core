//! Regression tests for PoE2 1.0 (`packs/poe2-1_0.pack`) mechanics & SkillType alignment.

use pob2_calc::gem::SkillCatalog;
use pob2_calc::overlay::{whatif, OverlayEdit, WhatifOptions};
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::{BuildOptions, Engine, FullDpsSelection, GameData, Phase2Options, TreeData};
use pob2_data::Pack;
use pob2_mods::ModParser;
use std::path::Path;

/// The pack's game data with its embedded config rules (without them config options do nothing).
fn game_data(pack: &Pack) -> GameData {
    let rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    GameData::from_pack(pack).expect("game data").with_config_rules_bytes(rules).expect("config rules")
}

/// An enemy without Armour, Evasion or Resistances, so a test reads the skill's own damage.
fn undefended_enemy() -> pob2_calc::config::ConfigOverrides {
    ["enemyArmour", "enemyEvasion", "enemyPhysicalReduction", "enemyFireResist", "enemyColdResist", "enemyLightningResist", "enemyChaosResist"]
        .into_iter()
        .fold(pob2_calc::config::ConfigOverrides::default(), |o, key| o.set(key, pob2_model::ConfigValue::Number(0.0)))
}

fn open_1_0_pack() -> Pack {
    Pack::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack")).expect("open packs/poe2-1_0.pack")
}

#[test]
fn pack_1_0_skill_types_match_parser_rules_canonical_ids() {
    let pack = open_1_0_pack();
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");
    // These numeric IDs are baked into the parser rules.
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
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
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
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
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
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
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
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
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
            overrides: undefended_enemy(),
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: None,
    };
    let snap1 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts1, FullDpsSelection::None);
    let evis_dps = snap1.base_eval.offence.output.get("TotalDPS").unwrap_or(0.0);
    let evis_crit = snap1.base_eval.offence.output.get("CritChance").unwrap_or(0.0);
    // By hand: (81+40 .. 190+80) Physical x2.5 x1.2 quality, at 265% weapon damage and 7.5% crit for
    // 100% extra, once per second at 140% attack speed; no Frenzy Charge means no extra strike.
    let by_hand = (121.0 + 270.0) / 2.0 * 2.5 * 1.2 * 2.65 * 1.075 * 1.4;
    assert!((evis_dps / by_hand - 1.0).abs() < 0.005, "Eviscerate at the greatsword's damage (within rounding of {by_hand}), got {evis_dps}");
    assert!(evis_crit > 0.0, "expected non-zero CritChance for Eviscerate, got {evis_crit}");

    let opts2 = Phase2Options {
        build: BuildOptions {
            weapon_set: Some(2),
            overrides: undefended_enemy(),
            ..Default::default()
        },
        main_socket_group: Some(2),
        main_active_skill: None,
    };
    let snap2 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts2, FullDpsSelection::None);
    let wb_dps = snap2.base_eval.offence.output.get("TotalDPS").unwrap_or(0.0);
    let wb_crit = snap2.base_eval.offence.output.get("CritChance").unwrap_or(0.0);
    // By hand: (20+20 .. 42+40) Physical x2.5 x1.2 quality + (6 .. 14) Cold, at 87% weapon damage and
    // 17.5% crit for 100% extra; 1 / (1 / 1.8 + 0.6) attacks per second.
    let by_hand = (61.0 * 2.5 * 1.2 + 10.0) * 0.87 * 1.175 / (1.0 / 1.8 + 0.6);
    assert!((wb_dps / by_hand - 1.0).abs() < 0.005, "Whirling Blades at the dagger's damage (within rounding of {by_hand}), got {wb_dps}");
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

#[test]
fn frostfire_1_0_scales_ignite_by_freeze_consumptions() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let mk_xml = |with_ff: bool| {
        let ff = if with_ff {
            r#"<Gem nameSpec="Frostfire" skillId="SupportFrostfirePlayer" gemId="Metadata/Items/Gems/SupportGemFrostfire" variantId="FrostfireSupport" level="1" quality="0" enabled="true" enableGlobal1="true"/>"#
        } else {
            ""
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Attr Amulet
Amber Amulet
Implicits: 0
+200 to Intelligence</Item>
    <ItemSet id="1"><Slot name="Amulet" itemId="1"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Fireball" skillId="FireballPlayer" gemId="Metadata/Items/Gems/SkillGemFireball" variantId="Fireball" level="18" quality="0" enabled="true" enableGlobal1="true"/>
      {ff}
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let run = |with_ff: bool, boss: &str, frozen: bool| -> (f64, Vec<String>) {
        let doc = pob2_model::import(&mk_xml(with_ff), Some(&pack), &Default::default()).expect("import");
        let mut overrides = pob2_calc::config::ConfigOverrides::default();
        overrides.values.insert("enemyIsBoss".into(), Some(pob2_model::ConfigValue::String(boss.into())));
        if frozen {
            overrides.values.insert("conditionEnemyFrozen".into(), Some(pob2_model::ConfigValue::Bool(true)));
        }
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: None,
        };
        let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
        let ig = snap.base_eval.offence.output.get("IgniteDPS").unwrap_or(0.0);
        let msgs: Vec<String> = snap.base_eval.diagnostics.iter().map(|d| format!("{:?}", d)).collect();
        (ig, msgs)
    };

    let (u_base, _) = run(false, "Pinnacle", true);
    let (u_ff, u_diags) = run(true, "Pinnacle", true);
    let (m_base, _) = run(false, "None", true);
    let (m_ff, _) = run(true, "None", true);
    let (uf_ff, _) = run(true, "Pinnacle", false);

    assert!(u_base > 0.0 && m_base > 0.0);
    assert!(
        (u_ff / u_base - 2.0).abs() < 0.01,
        "Frostfire 1.0 vs Frozen Unique (3 consumptions) must be 2.00x, got {} (u_base={u_base}, u_ff={u_ff}, m_base={m_base}, m_ff={m_ff}, diags={u_diags:?})",
        u_ff / u_base
    );
    assert!((m_ff / m_base - 1.5).abs() < 0.01, "Frostfire 1.0 vs Frozen Normal/Magic (1 consumption) must be 1.50x, got {}", m_ff / m_base);
    assert!((uf_ff / u_base - 1.0).abs() < 0.01, "Frostfire 1.0 vs unfrozen enemy must be 1.00x, got {}", uf_ff / u_base);
    assert!(
        !u_diags.iter().any(|m| m.contains("per_freeze_consumption") || m.contains("consume_all_freeze_on_ignite")),
        "Frostfire 1.0 stats must not appear as unmapped diagnostics: {u_diags:?}"
    );
}

#[test]
fn distinct_1_0_runes_sharing_stat_order_do_not_collide() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Monk" ascendClassName="Acolyte of Chayula" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
Cospri's Will
Assassin Garb
Sockets: S S S S
Rune: Greater Glacial Rune
Rune: Greater Storm Rune
Rune: Rune of Foundations
Rune: Craiceann's Rune of Warding
Implicits: 0
190% increased Evasion and Energy Shield
+25% to Chaos Resistance</Item>
    <Item id="2">Rarity: RARE
Plain Tiara
Ancestral Tiara
Sockets: S S
Rune: Greater Body Rune
Rune: Greater Glacial Rune
Implicits: 0
+40 to maximum Energy Shield</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Helmet" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="0" ascendClassId="1" nodes="54447"/></Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: None,
        main_active_skill: None,
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    let cold = snap.base_eval.player.get("ColdResist").unwrap_or(-999.0);
    let light = snap.base_eval.player.get("LightningResist").unwrap_or(-999.0);
    // Base -60: two Greater Glacial Runes (+36 Cold), one Greater Storm Rune (+18 Lightning).
    assert!((cold - (-24.0)).abs() < 0.01, "expected ColdResist -24 (not collapsed rune sum), got {cold}");
    assert!((light - (-42.0)).abs() < 0.01, "expected LightningResist -42 (Storm Rune must not merge into Glacial), got {light}");
}

/// Regression: PoB2 `{range:X}(min-max)` lines on crafted/unique items resolve to their rolled
/// values before mod parsing, while raw unrolled `(min-max)` templates without `{range:...}`
/// still report `parse.unresolved_range`.
#[test]
fn poe2_1_0_range_prefixes_resolve_on_items() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="1" targetVersion="0_1" className="Ranger" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
Sable Edge
Covetous Blade
Quality: 20
Implicits: 0
{tags:damage,physical,attack}{range:0.85}(250-350)% increased Physical Damage
{tags:attribute}{range:1}+(20-30) to Strength and Dexterity</Item>
    <Item id="2">Rarity: UNIQUE
Treefingers
Riveted Mitts
Implicits: 0
{tags:damage,physical,attack}{range:0.75}Adds (6-10) to (12-16) Physical Damage to Attacks
{tags:attribute}{range:0}+(15-20) to Strength</Item>
    <Item id="3">Rarity: RARE
Unrolled Ring
Gold Ring
Implicits: 0
+(10-20) to Strength</Item>
    <ItemSet id="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Gloves" itemId="2"/>
      <Slot name="Ring 1" itemId="3"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="2" ascendClassId="0" nodes="50459"/></Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: None,
        main_active_skill: None,
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    // Ranger base Str=7, Dex=15 -> +30 Str/Dex (Sable Edge range:1) + 15 Str (Treefingers range:0) = Str 52, Dex 45.
    let str_val = snap.base_eval.player.get("Str").unwrap_or(0.0);
    let dex_val = snap.base_eval.player.get("Dex").unwrap_or(0.0);
    assert!((str_val - 52.0).abs() < 0.01, "expected Str 52 from resolved ranges, got {str_val}");
    assert!((dex_val - 45.0).abs() < 0.01, "expected Dex 45 from resolved ranges, got {dex_val}");
    let unresolved: Vec<_> = snap.base_eval.diagnostics.iter().filter(|d| d.code == "parse.unresolved_range").collect();
    assert_eq!(unresolved.len(), 1, "only item:3 without {{range:...}} should emit unresolved_range: {unresolved:?}");
    assert_eq!(unresolved[0].subject, "item:3");
}

/// Regression: PoE2 1.0 Buckler augments (`Legacy of Dunkelhalt` under `"buckler"`,
/// `Ancient Rune of Dueling` under `"buckler or targe"`) resolve on `Spiked Buckler`, and
/// PoE2 1.0 `Parry` (`base_skill_applies_parry`) applies 50% base Attack Damage taken scaled
/// by `ParryDebuffMagnitude` (80% from Legacy of Dunkelhalt -> 90% more Attack Damage taken).
#[test]
fn poe2_1_0_buckler_runes_and_parry_debuff_magnitude_scale_attack_dps() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Duelist" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Sword
Sanctuary Sword
Implicits: 0
Adds 40 to 60 Physical Damage</Item>
    <Item id="2">Rarity: UNIQUE
Silverthorne
Spiked Buckler
Sockets: S S
Rune: Legacy of Dunkelhalt
Rune: Ancient Rune of Dueling
Implicits: 0
Grants Skill: Parry
77% increased Evasion Rating</Item>
    <Item id="3">Rarity: RARE
Attr Ring
Gold Ring
Implicits: 0
+150 to all Attributes</Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Weapon 2" itemId="2"/>
      <Slot name="Ring 1" itemId="3"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1">
    <SkillSet id="1">
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" enableGlobal1="true" count="1" gemId="Metadata/Items/Gems/SkillGemEngage" skillId="EngagePlayer" variantId="Engage" nameSpec="Engage" level="16" quality="0"/>
      </Skill>
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true" slot="Weapon 2" source="Default Attack">
        <Gem enabled="true" enableGlobal1="true" count="1" gemId="Metadata/Items/Gem/SkillGemParry" skillId="ParryPlayer" nameSpec="Parry" level="20" quality="0"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="4" ascendClassId="0" nodes="50986"/></Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let run = |parry_active: bool| {
        let overrides = pob2_calc::config::ConfigOverrides::default()
            .set("parryActive", pob2_model::ConfigValue::Bool(parry_active));
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };
    let off = run(false);
    let on = run(true);
    let unknown_runes: Vec<_> = on.base_eval.diagnostics.iter().filter(|d| d.code == "item.unknown_rune_for_slot").collect();
    assert!(unknown_runes.is_empty(), "Spiked Buckler runes must resolve without warning: {unknown_runes:?}");
    let d0 = off.base_eval.offence.output.get("AverageDamage").unwrap_or(0.0);
    let d1 = on.base_eval.offence.output.get("AverageDamage").unwrap_or(0.0);
    let ratio = d1 / d0;
    // 50% base * (1 + 0.80 Legacy of Dunkelhalt) = 90% more Attack damage taken -> 1.90x.
    assert!((ratio - 1.90).abs() < 0.02, "expected 1.90x Parry debuff with Legacy of Dunkelhalt, got x{ratio:.4} ({d0:.2} -> {d1:.2})");
}

/// Regression: War Banner Aura (`Condition:BannerPlanted` + `Multiplier:BannerValour`) propagates
/// to minions so planted Banners boost minion attack damage and attack speed.
#[test]
fn poe2_1_0_war_banner_aura_applies_to_minions() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Duelist" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Attr Ring
Gold Ring
Implicits: 0
+150 to all Attributes</Item>
    <ItemSet id="1"><Slot name="Ring 1" itemId="1"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1">
    <SkillSet id="1">
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSkeletonMelee" skillId="SummonSkeletonMeleePlayer" nameSpec="Skeletal Reaver" level="19" quality="0"/>
      </Skill>
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="16" quality="20"/>
      </Skill>
    </SkillSet>
  </Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="4" ascendClassId="0" nodes="50986"/></Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let run = |planted: bool| {
        let overrides = pob2_calc::config::ConfigOverrides::default()
            .set("bannerPlanted", pob2_model::ConfigValue::Bool(planted))
            .set("bannerValour", pob2_model::ConfigValue::Number(50.0));
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };
    let off = run(false);
    let on = run(true);
    let m0 = off.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    let m1 = on.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    assert!(m1 > m0 * 1.25, "expected War Banner Aura to raise Skeletal Reaver DPS by >25%, got {m0:.1} -> {m1:.1}");
}

/// Regression: `The Hallowed Monarch` (linked-minion Headhunter line) and `Cadigan's Epiphany`
/// (socket-to-jewel conversion line) parse cleanly with zero `parse.unparsed_line` diagnostics.
#[test]
fn poe2_1_0_hallowed_monarch_and_cadigans_epiphany_parse_cleanly() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
The Hallowed Monarch
Lavish Crown
Implicits: 0
Grants Skill: Level 18 Holyflame Link
180% increased Armour and Energy Shield
+15 to all Attributes
+10% to all Elemental Resistances
On Killing a Rare monster, a random Linked Minion gains its Modifiers for 60 seconds</Item>
    <Item id="2">Rarity: RARE
Test Gloves
Sirenscale Gloves
Sockets: S
Rune: Cadigan's Epiphany
Implicits: 1
{rune}Destroys all Augment Sockets on the item to create a Jewel Socket
+50 to maximum Energy Shield</Item>
    <ItemSet id="1">
      <Slot name="Helmet" itemId="1"/>
      <Slot name="Gloves" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: None,
        main_active_skill: None,
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    let unparsed: Vec<_> = snap.base_eval.diagnostics.iter().filter(|d| d.code == "parse.unparsed_line").collect();
    assert!(unparsed.is_empty(), "expected zero unparsed_line diagnostics on Hallowed Monarch + Cadigan's Epiphany, got {unparsed:?}");
}

/// Regression: `Idol of the Sycophant` (`Companions in your Presence Gain 20% of Damage as Extra
/// Damage of a random Element`, `-20% to all Elemental Resistances`, `-20% to Chaos Resistance`)
/// propagates to Companion minions (boosting hit DPS and lowering Companion resists by -20%).
#[test]
fn poe2_1_0_idol_of_the_sycophant_applies_to_companions() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_idol: bool| {
        let sceptre = if with_idol {
            r#"Rarity: RARE
Test Sceptre
Omen Sceptre
Sockets: S
Rune: Idol of the Sycophant
Implicits: 3
{rune}Companions in your Presence Gain 20% of Damage as Extra Damage of a random Element
{rune}Companions in your Presence have -20% to all Elemental Resistances
{rune}Companions in your Presence have -20% to Chaos Resistance"#
        } else {
            r#"Rarity: RARE
Test Sceptre
Omen Sceptre
Implicits: 0"#
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">{sceptre}</Item>
    <Item id="2">Rarity: RARE
Attr Ring
Gold Ring
Implicits: 0
+200 to all Attributes</Item>
    <ItemSet id="1">
      <Slot name="Weapon 2" itemId="1"/>
      <Slot name="Ring 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonBeast" skillId="SummonBeastPlayer" variantId="SummonBeast" nameSpec="Companion: Vaal Guard" level="18" quality="0" count="1" skillMinion="Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#
        )
    };
    let eval = |with_idol: bool| {
        let mut doc = pob2_model::import(&make_xml(with_idol), Some(&pack), &Default::default()).expect("import");
        doc.beasts = vec!["Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving".to_string()];
        let opts = Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };
    let base = eval(false);
    let idol = eval(true);
    let m0 = base.base_eval.minion.as_ref().expect("base companion minion");
    let m1 = idol.base_eval.minion.as_ref().expect("idol companion minion");
    let dps0 = m0.get("TotalDPS").unwrap_or(0.0);
    let dps1 = m1.get("TotalDPS").unwrap_or(0.0);
    assert!(dps1 > dps0 * 1.10, "Idol of the Sycophant +20% extra random ele must boost Companion DPS: {dps0:.1} -> {dps1:.1}");
    // Unbonded Idol of the Sycophant reduces Companion Fire/Cold/Lightning Res by -20% (Chaos Res is Bonded-only).
    for res_key in ["FireResist", "ColdResist", "LightningResist"] {
        let r0 = m0.get(res_key).unwrap_or(0.0);
        let r1 = m1.get(res_key).unwrap_or(0.0);
        assert!((r1 - (r0 - 20.0)).abs() < 0.01, "expected {res_key} delta -20, got {r0} -> {r1}");
    }
    // Bonded line ("Companions in your Presence have -20% to Chaos Resistance") stays inactive without CanUseBonded,
    // and applies when an explicit non-bonded Companion Chaos Res modifier is present.
    let c0 = m0.get("ChaosResist").unwrap_or(0.0);
    let c1 = m1.get("ChaosResist").unwrap_or(0.0);
    assert!((c1 - c0).abs() < 0.01, "Bonded Companion Chaos Res must stay inactive without Wisdom of the Maji: {c0} -> {c1}");
    let chaos_doc = {
        let mut d = pob2_model::import(
            &make_xml(false).replacen("Implicits: 0", "Implicits: 0\nCompanions in your Presence have -20% to Chaos Resistance", 1),
            Some(&pack),
            &Default::default(),
        )
        .expect("import");
        d.beasts = vec!["Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving".to_string()];
        d
    };
    let chaos_snap = BaseSnapshot::build(
        &pack,
        &game,
        &parser,
        &tree,
        &cat,
        &chaos_doc,
        &Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        },
        FullDpsSelection::None,
    );
    let c2 = chaos_snap.base_eval.minion.as_ref().expect("chaos companion").get("ChaosResist").unwrap_or(0.0);
    assert!((c2 - (c0 - 20.0)).abs() < 0.01, "expected explicit Companion ChaosResist delta -20, got {c0} -> {c2}");
}

/// Regression: `Heroic Tragedy` (`by the line of Vorana`) in a socket whose Very Large radius
/// covers a keystone (`Wildsurge Incantation` 49363 from socket 344) natively transforms it into
/// `Circular Teachings` (suppressing inherent Strength->Life and granting +1% inc ES per 2 Str).
#[test]
fn poe2_1_0_heroic_tragedy_vorana_circular_teachings_replaces_keystone() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let nodes = "344,1433,3041,7554,10156,13855,15782,19240,23039,30979,32964,34617,40377,44733,46318,46358,46628,49363,53396,59795,61525,64370,64770";
    let make_xml = |with_vorana: bool| {
        let socket_xml = if with_vorana { r#"<Socket nodeId="344" itemId="1"/>"# } else { "" };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Templar" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
Heroic Tragedy
Timeless Jewel
Radius: Very Large
Implicits: 0
Remembrancing 1202 songworthy deeds by the line of Vorana
Passives in radius are Conquered by the Kalguur
Historic</Item>
    <Item id="2">Rarity: RARE
Test Amulet
Amber Amulet
Implicits: 0
+400 to Strength</Item>
    <Item id="3">Rarity: RARE
Test Chest
Vile Robe
Implicits: 0
+500 to maximum Energy Shield</Item>
    <ItemSet id="1">
      <Slot name="Amulet" itemId="2"/>
      <Slot name="Body Armour" itemId="3"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="5" ascendClassId="0" nodes="{nodes}"><Sockets>{socket_xml}</Sockets></Spec></Tree>
</PathOfBuilding2>"#
        )
    };
    let eval = |with_vorana: bool| {
        let doc = pob2_model::import(&make_xml(with_vorana), Some(&pack), &Default::default()).expect("import");
        let opts = Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: None,
            main_active_skill: None,
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };
    let off = eval(false);
    let on = eval(true);
    let str_val = on.base_eval.player.get("Str").unwrap_or(0.0);
    let life0 = off.base_eval.player.get("Life").unwrap_or(0.0);
    let life1 = on.base_eval.player.get("Life").unwrap_or(0.0);
    let es0 = off.base_eval.player.get("EnergyShield").unwrap_or(0.0);
    let es1 = on.base_eval.player.get("EnergyShield").unwrap_or(0.0);
    assert!(str_val >= 400.0, "expected Str >= 400, got {str_val}");
    // Circular Teachings removes inherent +2 Life per Str (~800+ Life drop) and adds +1% inc ES per 2 Str (~+200% inc ES).
    assert!(life0 - life1 >= 750.0, "Circular Teachings must suppress inherent Strength->Life: {life0} -> {life1}");
    assert!(es1 > es0 * 2.2, "Circular Teachings must add +1% inc ES per 2 Str: {es0} -> {es1}");
}

/// Regression: `Irongrasp` (`Iron Will` removes Str->Life + grants +1% Spell Dmg per 2 Str, which
/// applies to Attacks via `Crown of Eyes`), and `Vorana's Siege` scales Hit DPS on Isolated enemies.
#[test]
fn poe2_1_0_irongrasp_crown_of_eyes_and_voranas_siege_isolated() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
Irongrasp
Vagabond Armour
Implicits: 0
+200 to Strength
Iron Grip
Iron Will</Item>
    <Item id="2">Rarity: UNIQUE
Crown of Eyes
Vermeil Circlet
Implicits: 0
Increases and Reductions to Spell Damage also apply to Attacks</Item>
    <Item id="3">Rarity: RARE
Test Staff
Warding Quarterstaff
Quality: 20
Implicits: 0
150% increased Physical Damage</Item>
    <Item id="4">Rarity: RARE
Attr Ring
Gold Ring
Implicits: 0
+200 to all Attributes</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Helmet" itemId="2"/>
      <Slot name="Weapon 1" itemId="3"/>
      <Slot name="Ring 1" itemId="4"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Whirling Assault" skillId="WhirlingAssaultPlayer" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" variantId="WhirlingAssault" level="20" quality="0" enabled="true" count="1"/>
      <Gem nameSpec="Vorana's Siege" skillId="SupportVoranasSiege" gemId="Metadata/Items/Gem/SupportGemVoranasSiege" variantId="VoranasSiegeSupport" level="1" quality="0" enabled="true" count="1"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#;

    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let eval = |isolated: bool| {
        let overrides = pob2_calc::config::ConfigOverrides::default()
            .set("conditionEnemyIsolated", pob2_model::ConfigValue::Bool(isolated));
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };
    let s0 = eval(false);
    let s1 = eval(true);
    // Irongrasp Iron Will suppresses inherent Str->Life (level 90 base Life = 16 + 12*90 = 1096).
    let life = s0.base_eval.player.get("Life").unwrap_or(0.0);
    assert!((life - 1096.0).abs() < 1.0, "Irongrasp Iron Will must suppress Str->Life (expected 1096, got {life})");
    // Vorana's Siege boosts Hit DPS on Isolated targets.
    let d0 = s0.base_eval.offence.output.get("TotalDPS").unwrap_or(0.0);
    let d1 = s1.base_eval.offence.output.get("TotalDPS").unwrap_or(0.0);
    assert!(d1 > d0 * 1.24, "Vorana's Siege must boost Isolated Hit DPS: {d0:.1} -> {d1:.1}");
}

/// Regression (Knight 1.0 #1): `Inspiring Leader` (`4661`: "Banners also grant +25% to all
/// Elemental Resistances for affected targets") + `The Fallen Formation` (`Grants Skill: Level 15
/// Enduring Legacy`) auto-activates permanent Banner Auras and scales `+25%` per active Banner
/// (`+25%` for 1 Banner, `+75%` for 3 Banners) for BOTH Player and Minions/Companions.
#[test]
fn poe2_1_0_inspiring_leader_and_fallen_formation_permanent_three_banners() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_fallen: bool, with_inspiring: bool, banner_count: usize| {
        let chest = if with_fallen {
            r#"Rarity: UNIQUE
The Fallen Formation
Lamellar Mail
Implicits: 1
18% increased Cooldown Recovery Rate
Grants Skill: Level 15 Enduring Legacy
120% increased Armour and Evasion
+60 to Spirit
+15 to Strength and Dexterity
10 Life Regeneration per second
Allies in your Presence Regenerate Life equal to 3% of your maximum Life per second
Allies in your Presence Regenerate Mana equal to 2% of your maximum Mana per second
Allies in your Presence gain 25% of the total Armour on your equipped Armour Items
Allies in your Presence gain 25% of the total Evasion on your equipped Armour Items"#
        } else {
            r#"Rarity: RARE
Plain Armour
Lamellar Mail
Implicits: 0
+60 to Spirit"#
        };
        let mut skills = String::from(
            r#"<Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSkeletonMelee" skillId="SummonSkeletonMeleePlayer" nameSpec="Skeletal Reaver" level="18" quality="0"/>
      </Skill>"#,
        );
        if banner_count >= 1 {
            skills.push_str(
                r#"
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="18" quality="0"/>
      </Skill>"#,
            );
        }
        if banner_count >= 2 {
            skills.push_str(
                r#"
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDefianceBanner" skillId="DefianceBannerReservationPlayer" nameSpec="Defiance Banner" level="18" quality="0"/>
      </Skill>"#,
            );
        }
        if banner_count >= 3 {
            skills.push_str(
                r#"
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDreadBanner" skillId="DreadBannerReservationPlayer" nameSpec="Dread Banner" level="18" quality="0"/>
      </Skill>"#,
            );
        }
        // Real connected Duelist path to Inspiring Leader (4661); toggle ONLY 4661 between base & test.
        let nodes = if with_inspiring {
            "50986,59779,42350,61438,28510,45969,25374,53589,48670,51299,35265,31903,37258,28304,21762,28175,48026,20842,4661"
        } else {
            "50986,59779,42350,61438,28510,45969,25374,53589,48670,51299,35265,31903,37258,28304,21762,28175,48026,20842"
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">{chest}</Item>
    <Item id="2">Rarity: RARE
Attr Ring
Gold Ring
Implicits: 0
+200 to all Attributes</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Ring 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">{skills}</SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="{nodes}"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let eval = |with_fallen: bool, with_inspiring: bool, banner_count: usize, banner_planted: bool| {
        let doc = pob2_model::import(&make_xml(with_fallen, with_inspiring, banner_count), Some(&pack), &Default::default()).expect("import");
        let mut overrides = pob2_calc::config::ConfigOverrides::default();
        if banner_planted {
            overrides = overrides.set("bannerPlanted", pob2_model::ConfigValue::Bool(true));
        }
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    // Baseline: no Fallen Formation, no Inspiring Leader, no bannerPlanted config.
    let base = eval(false, false, 3, false);
    // Fallen Formation + Inspiring Leader + 3 Banners WITHOUT bannerPlanted config: auto-active!
    let ff3 = eval(true, true, 3, false);
    // Single Banner + Inspiring Leader + bannerPlanted config -> +25% Ele Res.
    let one = eval(false, true, 1, true);

    let unparsed: Vec<_> = ff3.base_eval.diagnostics.iter().filter(|d| d.code == "parse.unparsed_line").collect();
    assert!(unparsed.is_empty(), "The Fallen Formation + Inspiring Leader must parse with 0 unparsed_line: {unparsed:?}");

    for res in ["FireResist", "ColdResist", "LightningResist"] {
        let p0 = base.base_eval.player.get(res).unwrap_or(-999.0);
        let p1 = one.base_eval.player.get(res).unwrap_or(-999.0);
        let p3 = ff3.base_eval.player.get(res).unwrap_or(-999.0);
        assert!((p1 - (p0 + 25.0)).abs() < 0.01, "1 Banner + Inspiring Leader must grant +25% player {res}: {p0} -> {p1}");
        assert!((p3 - (p0 + 75.0)).abs() < 0.01, "3 Banners + Fallen Formation + Inspiring Leader must grant +75% player {res}: {p0} -> {p3}");

        let m0 = base.base_eval.minion.as_ref().and_then(|m| m.get(res)).unwrap_or(-999.0);
        let m1 = one.base_eval.minion.as_ref().and_then(|m| m.get(res)).unwrap_or(-999.0);
        let m3 = ff3.base_eval.minion.as_ref().and_then(|m| m.get(res)).unwrap_or(-999.0);
        assert!((m1 - (m0 + 25.0)).abs() < 0.01, "1 Banner + Inspiring Leader must grant +25% minion {res}: {m0} -> {m1}");
        assert!((m3 - (m0 + 75.0)).abs() < 0.01, "3 Banners + Fallen Formation + Inspiring Leader must grant +75% minion {res}: {m0} -> {m3}");
    }
    // Dread Banner +4% Max Ele Res (max = FireResist + MissingFireResist: 75 -> 79), Defiance Banner
    // +30% Movement Speed, and War Banner DPS aura all auto-apply with Fallen Formation (no bannerPlanted config).
    let max_fire_0 = base.base_eval.player.get("FireResist").unwrap_or(0.0) + base.base_eval.player.get("MissingFireResist").unwrap_or(0.0);
    let max_fire_3 = ff3.base_eval.player.get("FireResist").unwrap_or(0.0) + ff3.base_eval.player.get("MissingFireResist").unwrap_or(0.0);
    assert!((max_fire_3 - (max_fire_0 + 4.0)).abs() < 0.01, "Fallen Formation must auto-activate Dread Banner +4% Max Res: {max_fire_0} -> {max_fire_3}");
    let ms0 = base.base_eval.player.get("EffectiveMovementSpeedMod").unwrap_or(0.0);
    let ms3 = ff3.base_eval.player.get("EffectiveMovementSpeedMod").unwrap_or(0.0);
    assert!(ms3 >= ms0 + 0.25, "Fallen Formation must auto-activate Defiance Banner +30% Movement Speed: {ms0:.3} -> {ms3:.3}");
    let mdps0 = base.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    let mdps3 = ff3.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    assert!(mdps3 > mdps0 * 1.25, "Fallen Formation must auto-activate War Banner Aura on minions: {mdps0:.1} -> {mdps3:.1}");
}

/// Regression (Knight 1.0 — Enduring Legacy Aura Magnitude penalty + Inspiring Leader scaling):
/// Banners socketed inside `The Fallen Formation`'s `Enduring Legacy` inherit `Enduring Legacy`'s
/// level-scaled `enduring_legacy_aura_effect_+%_final` (`-56% MORE AuraEffect` at Level 14 = `0.44x`),
/// which scales BOTH the banners' own auras AND `Inspiring Leader`'s `+25%` All Ele Res per banner:
/// at Level 14 (`0.44x`) + `+40%` increased Aura Magnitude (`1.40x`), each banner grants
/// `floor(25 * 1.40 * 0.44) = 15%` All Ele Res -> `3 * 15% = +45%` total (verified 1:1 against live
/// PoE2 1.0 client!). A standalone unplanted `War Banner` outside `Enduring Legacy` must NOT
/// auto-activate or override the `Enduring Legacy` `War Banner` when `bannerPlanted` is off.
#[test]
fn poe2_1_0_enduring_legacy_scales_inspiring_leader_and_ignores_unplanted_standalone_banner() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_inspiring: bool, with_standalone_wb: bool| {
        let standalone = if with_standalone_wb {
            r#"
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="15" quality="20"/>
      </Skill>"#
        } else {
            ""
        };
        let nodes = if with_inspiring {
            "50986,59779,42350,61438,28510,45969,25374,53589,48670,51299,35265,31903,37258,28304,21762,28175,48026,20842,4661"
        } else {
            "50986,59779,42350,61438,28510,45969,25374,53589,48670,51299,35265,31903,37258,28304,21762,28175,48026,20842"
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="79" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
The Fallen Formation
Lamellar Mail
Implicits: 1
16% increased Cooldown Recovery Rate
Grants Skill: Level 14 Enduring Legacy
123% increased Armour and Evasion
+60 to Spirit</Item>
    <Item id="2">Rarity: RARE
Aura Sceptre
Omen Sceptre
Implicits: 0
+200 to all Attributes
Aura Skills have 40% increased Magnitudes</Item>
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
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDefianceBanner" skillId="DefianceBannerReservationPlayer" nameSpec="Defiance Banner" level="16" quality="0"/>
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDreadBanner" skillId="DreadBannerReservationPlayer" nameSpec="Dread Banner" level="16" quality="0"/>
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="13" quality="0"/>
      </Skill>{standalone}
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="{nodes}"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let eval = |with_inspiring: bool, with_standalone_wb: bool| {
        let doc = pob2_model::import(&make_xml(with_inspiring, with_standalone_wb), Some(&pack), &Default::default()).expect("import");
        let opts = Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let base = eval(false, false);
    let el3 = eval(true, false);
    let el3_plus_standalone = eval(true, true);

    for res in ["FireResist", "ColdResist", "LightningResist"] {
        let p0 = base.base_eval.player.get(res).unwrap_or(-999.0);
        let p1 = el3.base_eval.player.get(res).unwrap_or(-999.0);
        let p2 = el3_plus_standalone.base_eval.player.get(res).unwrap_or(-999.0);
        assert!(
            (p1 - (p0 + 45.0)).abs() < 0.01,
            "L14 Enduring Legacy (0.44x) + 40% Aura Mag (1.40x) * 3 Banners must grant +45% player {res}: {p0} -> {p1}"
        );
        assert!(
            (p2 - p1).abs() < 0.01,
            "Unplanted standalone War Banner must NOT inflate player {res}: {p1} -> {p2}"
        );
        let m0 = base.base_eval.minion.as_ref().and_then(|m| m.get(res)).unwrap_or(-999.0);
        let m1 = el3.base_eval.minion.as_ref().and_then(|m| m.get(res)).unwrap_or(-999.0);
        assert!(
            (m1 - (m0 + 45.0)).abs() < 0.01,
            "L14 Enduring Legacy + 40% Aura Mag * 3 Banners must grant +45% minion {res}: {m0} -> {m1}"
        );
    }
    // Dread Banner L16 (+4% Max Ele Res) scaled by 1.40 * 0.44 = 0.616 -> floor(2.464) = +2% Max Res (77%).
    let max_fire = el3.base_eval.player.get("FireResist").unwrap_or(0.0) + el3.base_eval.player.get("MissingFireResist").unwrap_or(0.0);
    assert!((max_fire - 77.0).abs() < 0.01, "Dread Banner inside L14 Enduring Legacy must grant +2% Max Ele Res (77%): got {max_fire}");
}

/// Regression (Knight 1.0 #2): `Idol of Silk` (`Companions in your Presence gain 1 Rage on hit`)
/// grants Companions 30 Rage (+30% MORE Attack Damage) without granting Rage to
/// non-Companion minions.
#[test]
fn poe2_1_0_idol_of_silk_grants_companion_30_rage() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_idol: bool, companion: bool| {
        let sceptre = if with_idol {
            r#"Rarity: RARE
Test Sceptre
Omen Sceptre
Sockets: S
Rune: Idol of Silk
Implicits: 1
{rune}Companions in your Presence gain 1 Rage on hit"#
        } else {
            r#"Rarity: RARE
Test Sceptre
Omen Sceptre
Implicits: 0"#
        };
        let gem = if companion {
            r#"<Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonBeast" skillId="SummonBeastPlayer" variantId="SummonBeast" nameSpec="Companion: Vaal Guard" level="18" quality="0" count="1" skillMinion="Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving"/>"#
        } else {
            r#"<Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSkeletonMelee" skillId="SummonSkeletonMeleePlayer" nameSpec="Skeletal Reaver" level="18" quality="0"/>"#
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">{sceptre}</Item>
    <Item id="2">Rarity: RARE
Attr Ring
Gold Ring
Implicits: 0
+200 to all Attributes</Item>
    <ItemSet id="1">
      <Slot name="Weapon 2" itemId="1"/>
      <Slot name="Ring 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">{gem}</Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let eval = |with_idol: bool, companion: bool| {
        let mut doc = pob2_model::import(&make_xml(with_idol, companion), Some(&pack), &Default::default()).expect("import");
        if companion {
            doc.beasts = vec!["Metadata/Monsters/VaalMonsters/Living/VaalGuardMortarLiving".to_string()];
        }
        let opts = Phase2Options {
            build: BuildOptions {
                overrides: undefended_enemy().set("multiplierMinionRage", pob2_model::ConfigValue::Number(30.0)),
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let c0 = eval(false, true);
    let c1 = eval(true, true);
    let cm0 = c0.base_eval.minion.as_ref().expect("base companion");
    let cm1 = c1.base_eval.minion.as_ref().expect("idol companion");
    assert_eq!(cm0.get("Rage").unwrap_or(0.0), 0.0, "Companion without Idol of Silk should have 0 Rage");
    assert_eq!(cm1.get("Rage").unwrap_or(0.0), 30.0, "Idol of Silk lets the Companion hold the configured 30 Rage");
    let dps0 = cm0.get("TotalDPS").unwrap_or(0.0);
    let dps1 = cm1.get("TotalDPS").unwrap_or(0.0);
    assert!(
        (dps1 / dps0 - 1.30).abs() < 0.02,
        "Idol of Silk 30 Rage must grant +30% MORE Companion Attack DPS, got x{:.4} ({dps0:.1} -> {dps1:.1})",
        dps1 / dps0
    );

    // Non-companion minion (Skeletal Reaver) must NOT gain extra Rage or DPS from CompanionRageOnHit.
    let s0 = eval(false, false);
    let s1 = eval(true, false);
    let sr0 = s0.base_eval.minion.as_ref().and_then(|m| m.get("Rage")).unwrap_or(0.0);
    let sr1 = s1.base_eval.minion.as_ref().and_then(|m| m.get("Rage")).unwrap_or(0.0);
    assert!((sr1 - sr0).abs() < 0.01, "Non-companion minion Rage must be unchanged by Idol of Silk: {sr0} -> {sr1}");
    let sd0 = s0.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    let sd1 = s1.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    assert!((sd1 - sd0).abs() < 0.01, "Non-companion minion DPS must be unchanged by Idol of Silk: {sd0} -> {sd1}");
}

/// Regression (Knight 1.0 #3): `Greentusk` in Weapon Swap + `Engage` parses all 4 lines cleanly,
/// emits `"Parry Debuff"` (`50%` Attack DamageTaken scaled by `ParryDebuffMagnitude`, incl. swap
/// weapon set) when `parryActive` is enabled OR on Boss/Pinnacle preset, and sets
/// `Condition:EnemyParried` so `Ulaman's Gaze` makes Critical Hit Chance Lucky.
#[test]
fn poe2_1_0_greentusk_engage_swap_parry_debuff_and_ulamans_gaze() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_greentusk_swap: bool, with_ulaman: bool, with_reprisal: bool| {
        let swap_slots = if with_greentusk_swap {
            r#"<Slot name="Weapon 1 Swap" itemId="4"/>
      <Slot name="Weapon 2 Swap" itemId="5"/>"#
        } else {
            ""
        };
        let gloves = if with_ulaman {
            r#"Rarity: RARE
Parry Gloves
Sirenscale Gloves
Sockets: S
Rune: Ulaman's Gaze
Implicits: 1
{rune}Critical Hit chance is Lucky against Parried enemies
+50 to maximum Energy Shield"#
        } else {
            r#"Rarity: RARE
Plain Gloves
Sirenscale Gloves
Implicits: 0
+50 to maximum Energy Shield"#
        };
        // Allocate Reprisal ("25% increased Parried Debuff Magnitude") via Amulet anoint so the
        // exact +25% ParryDebuffMagnitude scaling is isolated without travel-node noise.
        let amulet_line = if with_reprisal {
            "{enchant}Allocates Reprisal\n"
        } else {
            ""
        };
        let nodes = "50986";
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Main Staff
Warding Quarterstaff
Quality: 20
Implicits: 0
150% increased Physical Damage
Adds 40 to 80 Physical Damage</Item>
    <Item id="2">{gloves}</Item>
    <Item id="3">Rarity: RARE
Attr Amulet
Amber Amulet
Implicits: 1
{amulet_line}+200 to all Attributes
200% increased Critical Hit Chance</Item>
    <Item id="4">Rarity: UNIQUE
Greentusk
Sanctuary Sword
Implicits: 1
Parried lasts for an additional +2 seconds
Adds 12 to 17 Physical Damage
13% increased Attack Speed
+17 to Dexterity
Engage applies Parried on Hit while in Off-hand
Hits do not remove the Parried Debuff while in your Main Hand
All Hits count as Consuming the Parried Debuff while in your Main Hand</Item>
    <Item id="5">Rarity: UNIQUE
Greentusk
Sanctuary Sword
Implicits: 1
Parried lasts for an additional +1 second
Adds 10 to 20 Physical Damage
12% increased Attack Speed
+11 to Dexterity
Engage applies Parried on Hit while in Off-hand
Hits do not remove the Parried Debuff while in your Main Hand
All Hits count as Consuming the Parried Debuff while in your Main Hand</Item>
    <ItemSet id="1" title="Default" weaponSet="1">
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Gloves" itemId="2"/>
      <Slot name="Amulet" itemId="3"/>
      {swap_slots}
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="false">
      <Gem nameSpec="Whirling Assault" skillId="WhirlingAssaultPlayer" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" variantId="WhirlingAssault" level="20" quality="0" enabled="true" count="1"/>
    </Skill>
    <Skill enabled="true" mainActiveSkill="1" set1="false" set2="true">
      <Gem nameSpec="Engage" skillId="EngagePlayer" gemId="Metadata/Items/Gems/SkillGemEngage" variantId="Engage" level="18" quality="0" enabled="true" count="1"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="{nodes}"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let eval = |greentusk: bool, ulaman: bool, reprisal: bool, boss: &str, parry_cfg: bool| {
        let doc = pob2_model::import(&make_xml(greentusk, ulaman, reprisal), Some(&pack), &Default::default()).expect("import");
        let mut overrides = pob2_calc::config::ConfigOverrides::default()
            .set("enemyIsBoss", pob2_model::ConfigValue::String(boss.into()));
        if parry_cfg {
            overrides = overrides.set("parryActive", pob2_model::ConfigValue::Bool(true));
        }
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    // Mapping without parryActive: Greentusk stays off.
    let map_no_gt = eval(false, false, false, "None", false);
    let map_gt_off = eval(true, false, false, "None", false);
    let d_map_0 = map_no_gt.base_eval.offence.output.get("AverageDamage").unwrap_or(0.0);
    let d_map_1 = map_gt_off.base_eval.offence.output.get("AverageDamage").unwrap_or(0.0);
    assert!((d_map_1 - d_map_0).abs() < 0.01, "Mapping without parryActive must not auto-apply Greentusk Parry: {d_map_0} -> {d_map_1}");

    // Pinnacle preset WITHOUT parryActive: Greentusk + Engage auto-activates Parry Debuff!
    let pin_no_gt = eval(false, false, true, "Pinnacle", false);
    let pin_gt = eval(true, false, true, "Pinnacle", false);
    let pin_gt_ulaman = eval(true, true, true, "Pinnacle", false);

    let unparsed: Vec<_> = pin_gt_ulaman.base_eval.diagnostics.iter().filter(|d| d.code == "parse.unparsed_line").collect();
    assert!(unparsed.is_empty(), "Greentusk + Ulaman's Gaze must parse with 0 unparsed_line: {unparsed:?}");

    let d0 = pin_no_gt.base_eval.offence.output.get("AverageDamage").unwrap_or(0.0);
    let d1 = pin_gt.base_eval.offence.output.get("AverageDamage").unwrap_or(0.0);
    let ratio = d1 / d0;
    // 50% base Attack DamageTaken * (1 + 0.25 Reprisal) = 62.5% -> trunc(62.5) = 62% more -> 1.62x.
    assert!(
        (ratio - 1.62).abs() < 0.02,
        "Greentusk + Engage + Reprisal (+25% mag) on Pinnacle must apply ~1.62x Parry Debuff, got x{ratio:.4} ({d0:.1} -> {d1:.1})"
    );

    // Ulaman's Gaze ("Critical Hit chance is Lucky against Parried enemies") activates cleanly!
    let cc_plain = pin_gt.base_eval.offence.output.get("CritChance").unwrap_or(0.0);
    let cc_lucky = pin_gt_ulaman.base_eval.offence.output.get("CritChance").unwrap_or(0.0);
    let p = cc_plain / 100.0;
    let expected_lucky = (1.0 - (1.0 - p) * (1.0 - p)) * 100.0;
    assert!(
        (cc_lucky - expected_lucky).abs() < 0.5 && cc_lucky > cc_plain + 5.0,
        "Ulaman's Gaze must apply Lucky CritChance against Greentusk-Parried enemy: {cc_plain:.2}% -> {cc_lucky:.2}% (expected ~{expected_lucky:.2}%)"
    );
}

/// Regression (Knight 1.0 #4): `Holyflame Link` (`HolyflameLinkPlayer`) grants linked minions
/// level-scaled less damage taken (`-52%` Lv18, `-53%` Lv19 with Fire Mastery, `-54%` Lv20),
/// exact pack flat Fire damage, AND `2%` of Player Max Life as extra flat Fire damage (`0` on CI
/// `1` Life, `+60` on `3,000` Life), updating immediately on `+100 Life` player gear `whatif`.
#[test]
fn poe2_1_0_holyflame_link_scales_with_level_and_player_max_life() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let game = game_data(&pack);
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_link: bool, with_fire_mastery: bool, extra_life: u32, ci: bool| {
        let link_skill = if with_link {
            let fm = if with_fire_mastery {
                r#"<Gem nameSpec="Fire Mastery" skillId="SupportFireMasteryPlayer" gemId="Metadata/Items/Gems/SupportGemFireMastery" variantId="FireMasterySupport" level="1" quality="0" enabled="true"/>"#
            } else {
                ""
            };
            format!(
                r#"<Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem nameSpec="Holyflame Link" skillId="HolyflameLinkPlayer" gemId="Metadata/Items/Gem/SkillGemHolyflameLink" variantId="HolyflameLink" level="18" quality="0" enabled="true"/>
        {fm}
      </Skill>"#
            )
        } else {
            String::new()
        };
        let ci_line = if ci { "Chaos Inoculation\n" } else { "" };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Life Ring
Gold Ring
Implicits: 0
+200 to all Attributes
+{extra_life} to maximum Life
{ci_line}</Item>
    <ItemSet id="1">
      <Slot name="Ring 1" itemId="1"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSkeletonMelee" skillId="SummonSkeletonMeleePlayer" nameSpec="Skeletal Reaver" level="18" quality="0"/>
    </Skill>
    {link_skill}
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let eval = |with_link: bool, with_fm: bool, extra_life: u32, ci: bool| {
        let doc = pob2_model::import(&make_xml(with_link, with_fm, extra_life, ci), Some(&pack), &Default::default()).expect("import");
        let opts = Phase2Options {
            build: BuildOptions {
                overrides: undefended_enemy(),
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        (doc.clone(), opts.clone(), BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None))
    };

    let (_, _, no_link) = eval(false, false, 1500, false);
    let (_, _, link_ci) = eval(true, false, 0, true);
    let (_, _, link_life) = eval(true, false, 1500, false);
    let (_, _, link_fm) = eval(true, true, 1500, false);

    let unsupported: Vec<_> = link_life.base_eval.diagnostics.iter().filter(|d| d.subject.contains("HolyflameLink")).collect();
    assert!(unsupported.is_empty(), "HolyflameLinkPlayer must not emit unsupported diagnostics: {unsupported:?}");

    let dps_none = no_link.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    let dps_ci = link_ci.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    let dps_life = link_life.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);
    let dps_fm = link_fm.base_eval.minion.as_ref().and_then(|m| m.get("TotalDPS")).unwrap_or(0.0);

    // CI player has Life = 1 -> Holyflame Link adds ONLY base flat Fire (43-60 at Lv18), boosting DPS over no-link.
    assert_eq!(link_ci.base_eval.player.get("Life").unwrap_or(0.0), 1.0);
    assert!(dps_ci > dps_none * 1.05, "Holyflame Link Lv18 base flat Fire must boost CI minion DPS: {dps_none:.1} -> {dps_ci:.1}");

    // 3,000+ Life player adds +60 flat Fire on top of base 43-60 -> substantially higher DPS than CI!
    let player_life = link_life.base_eval.player.get("Life").unwrap_or(0.0);
    assert!(player_life >= 2800.0, "expected player Life >= 2800, got {player_life}");
    assert!(dps_life > dps_ci * 1.08, "Holyflame Link 2% Player Max Life must boost Life build over CI: {dps_ci:.1} -> {dps_life:.1}");

    // Linked Fire Mastery (+1 level -> Lv19) raises Holyflame Link base Fire further!
    assert!(dps_fm > dps_life, "Fire Mastery (+1 level) on Holyflame Link must raise minion DPS: {dps_life:.1} -> {dps_fm:.1}");

    // Minion DamageTaken MORE (-52% at Lv18 -> 0.48x taken) verified via minion ModDB.
    let m_dt_none = no_link.base_eval.minion.as_ref().expect("no_link minion").mod_db.more(&pob2_mods::QueryConfig::new(), &["DamageTaken"]);
    let m_dt_lv18 = link_life.base_eval.minion.as_ref().expect("lv18 minion").mod_db.more(&pob2_mods::QueryConfig::new(), &["DamageTaken"]);
    let m_dt_lv19 = link_fm.base_eval.minion.as_ref().expect("lv19 minion").mod_db.more(&pob2_mods::QueryConfig::new(), &["DamageTaken"]);
    assert!((m_dt_none - 1.0).abs() < 0.01, "baseline minion DamageTaken more=1.0, got {m_dt_none}");
    assert!((m_dt_lv18 - 0.48).abs() < 0.01, "Holyflame Link Lv18 must grant 52% less DamageTaken (0.48), got {m_dt_lv18}");
    assert!((m_dt_lv19 - 0.47).abs() < 0.01, "Holyflame Link Lv19 (+Fire Mastery) must grant 53% less DamageTaken (0.47), got {m_dt_lv19}");

    // Whatif +100 Life on player Ring must IMMEDIATELY increase minion DPS!
    let eng = Engine { pack: &pack, game: &game, parser: &parser, tree: &tree, cat: &cat };
    let ring_plus_100 = "Rarity: RARE\nLife Ring\nGold Ring\nImplicits: 0\n+200 to all Attributes\n+1600 to maximum Life\n";
    let res = whatif(
        &eng,
        &link_life,
        &[OverlayEdit::ReplaceItem { slot: "Ring 1".into(), raw: ring_plus_100.into() }],
        &WhatifOptions {
            stats: vec!["Life".into(), "AllDPS".into()],
            fulldps: false,
            ehp: None,
            scorecard: false,
            debug_verify: false,
        },
    )
    .expect("whatif +100 Life");
    let life_before = res.before.get("Life").copied().flatten().unwrap_or(0.0);
    let life_after = res.after.get("Life").copied().flatten().unwrap_or(0.0);
    let dps_before = res.before.get("AllDPS").copied().flatten().unwrap_or(0.0);
    let dps_after = res.after.get("AllDPS").copied().flatten().unwrap_or(0.0);
    assert!((life_after - (life_before + 100.0)).abs() < 1.0, "expected +100 Life: {life_before} -> {life_after}");
    assert!(dps_after > dps_before + 1.0, "+100 Player Life must immediately increase Holyflame-Linked minion DPS: {dps_before:.2} -> {dps_after:.2}");
}

/// Regression (Knight 1.0 #5): `Righteous Bastion` (`60095`: "Gain Guard for 4 seconds equal to
/// 25% of Damage Blocked") grants deterministic Guard EHP & survival-matrix credit ONLY when
/// `BlockChance > 0` (and strictly `0` when `BlockChance == 0`).
#[test]
fn poe2_1_0_righteous_bastion_guard_on_block_ehp_and_survival() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let make_xml = |with_shield: bool, with_rb: bool| {
        let shield_slot = if with_shield { r#"<Slot name="Weapon 2" itemId="2"/>"# } else { "" };
        // Connected Knight Ascendancy path: 39383 (Knight Start) -> 19198 (travel) -> 60095 (Righteous Bastion).
        let nodes = if with_rb { "50986,39383,19198,60095" } else { "50986,39383,19198" };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Life Ring
Gold Ring
Implicits: 0
+200 to all Attributes
+1000 to maximum Life</Item>
    <Item id="2">Rarity: RARE
Test Shield
Splintered Tower Shield
Implicits: 0
+20% to Block chance
+500 to Armour</Item>
    <ItemSet id="1">
      <Slot name="Ring 1" itemId="1"/>
      {shield_slot}
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="{nodes}"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let eval = |with_shield: bool, with_rb: bool| {
        let doc = pob2_model::import(&make_xml(with_shield, with_rb), Some(&pack), &Default::default()).expect("import");
        let opts = Phase2Options {
            build: BuildOptions {
                overrides: pob2_calc::config::ConfigOverrides::default()
                    .set("enemyIsBoss", pob2_model::ConfigValue::String("Pinnacle".into())),
                
                ..Default::default()
            },
            main_socket_group: None,
            main_active_skill: None,
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let no_shield_off = eval(false, false);
    let no_shield_on = eval(false, true);
    let shield_off = eval(true, false);
    let shield_on = eval(true, true);

    let unparsed: Vec<_> = shield_on.base_eval.diagnostics.iter().filter(|d| d.code == "parse.unparsed_line").collect();
    assert!(unparsed.is_empty(), "Righteous Bastion must parse cleanly with 0 unparsed_line: {unparsed:?}");

    // 0% Block: strictly 0 Guard and identical TotalEHP.
    assert_eq!(no_shield_on.base_eval.player.get("EffectiveBlockChance").unwrap_or(0.0), 0.0);
    assert_eq!(no_shield_on.base_eval.player.get("RighteousBastionGuard").unwrap_or(0.0), 0.0);
    assert_eq!(no_shield_on.base_eval.player.get("sharedGuardAbsorb").unwrap_or(0.0), 0.0);
    let ehp_ns_0 = no_shield_off.base_eval.player.get("TotalEHP").unwrap_or(0.0);
    let ehp_ns_1 = no_shield_on.base_eval.player.get("TotalEHP").unwrap_or(0.0);
    assert!((ehp_ns_1 - ehp_ns_0).abs() < 0.01, "Righteous Bastion must give 0 EHP when BlockChance == 0: {ehp_ns_0} -> {ehp_ns_1}");

    // Shield Knight (BlockChance > 0): deterministic Guard EHP + SurvivalMatrix credit!
    let blk = shield_on.base_eval.player.get("EffectiveBlockChance").unwrap_or(0.0);
    let rb_guard = shield_on.base_eval.player.get("RighteousBastionGuard").unwrap_or(0.0);
    let ehp_s_0 = shield_off.base_eval.player.get("TotalEHP").unwrap_or(0.0);
    let ehp_s_1 = shield_on.base_eval.player.get("TotalEHP").unwrap_or(0.0);
    let max_hit_0 = shield_off.base_eval.player.get("PhysicalMaximumHitTaken").unwrap_or(0.0);
    let max_hit_1 = shield_on.base_eval.player.get("PhysicalMaximumHitTaken").unwrap_or(0.0);
    assert!(blk > 20.0, "expected Shield BlockChance > 20%, got {blk}");
    assert!(rb_guard > 100.0, "expected RighteousBastionGuard > 100 on Shield Knight, got {rb_guard}");
    assert!(ehp_s_1 > ehp_s_0 + 200.0, "Righteous Bastion must boost Shield Knight TotalEHP: {ehp_s_0:.1} -> {ehp_s_1:.1}");
    assert!(max_hit_1 > max_hit_0 + 100.0, "Righteous Bastion must boost Shield Knight MaxHit: {max_hit_0:.1} -> {max_hit_1:.1}");

    let cfg = pob2_calc::survival::SurvivalConfig::default();
    let sinp_0 = pob2_calc::survival::SurvivalInputs::from_eval(&shield_off.base_eval, &game, &cfg);
    let sinp_1 = pob2_calc::survival::SurvivalInputs::from_eval(&shield_on.base_eval, &game, &cfg);
    assert!(
        sinp_1.total_hit_pool() > sinp_0.total_hit_pool() + 100.0,
        "SurvivalInputs::total_hit_pool must include Righteous Bastion Guard: {} -> {}",
        sinp_0.total_hit_pool(),
        sinp_1.total_hit_pool()
    );
}

/// Regression (PoE2 1.0 Native `Summon Squire` Engine):
/// Verifies calibrated Squire attributes (`459 Str / 185 Dex / 230 Int`), Life (`962` with
/// `Irongrasp` + `+92%` Minion Life, vs standard `+2/Str` without `Irongrasp`), Life Regen
/// (`173.2/s` with `-10%` recovery rate), `Whirling Assault` + `Tempest Bell` DPS with `Duality`
/// Finality combo-lock + `Irongrasp` + `Crown of Eyes`, FullDPS suppression of socketed Squire
/// attacks, default-kit diagnostic (`minion.squire_gear_defaulted`), and deterministic positive
/// `AllDPS` deltas across all player & `"Squire:Gloves"` `whatif` perturbations.
#[test]
fn poe2_1_0_summon_squire_calibrated_engine_and_whatif_deltas() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="73" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Config activeConfigSet="1">
    <ConfigSet id="1">
      <Input name="bannerPlanted" boolean="true"/>
      <Input name="multiplierValour" number="50"/>
      <Input name="parryActive" boolean="true"/>
    </ConfigSet>
  </Config>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Companion Band
Gold Ring
Implicits: 0
+103 to Strength
+150 to Dexterity
+150 to Intelligence
+1000 to maximum Life
Companions gain your Strength
Minions have 92% increased maximum Life
Minions deal 204% increased Damage
Minions have 10% reduced Life Recovery rate</Item>
    <ItemSet id="1">
      <Slot name="Ring 1" itemId="1"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Summon Squire" skillId="SquireCompanionPlayer" level="20" quality="0" enabled="true" count="1"/>
      <Gem nameSpec="Whirling Assault" skillId="WhirlingAssaultPlayer" level="20" quality="0" enabled="true" count="1"/>
      <Gem nameSpec="Tempest Bell" skillId="TempestBellPlayer" level="20" quality="20" enabled="true" count="1"/>
      <Gem nameSpec="Feeding Frenzy II" level="1" quality="0" enabled="true"/>
      <Gem nameSpec="Ancestral Call II" level="1" quality="0" enabled="true"/>
    </Skill>
    <Skill enabled="true" includeInFullDPS="false" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="Holyflame Link" skillId="HolyflameLinkPlayer" gemId="Metadata/Items/Gem/SkillGemHolyflameLink" variantId="HolyflameLink" level="18" quality="0" enabled="true"/>
    </Skill>
    <Skill enabled="true" includeInFullDPS="false" mainActiveSkill="1" set1="true" set2="true">
      <Gem nameSpec="War Banner" skillId="WarBannerReservationPlayer" gemId="Metadata/Items/Gem/SkillGemWarBanner" variantId="WarBanner" level="18" quality="20" enabled="true"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#;

    let squire_json = r#"{
      "schema": "squire-gear/1",
      "slots": {
        "weapon": {
          "name": "Duality",
          "base": "Runemastered Warding Quarterstaff",
          "rarity": "UNIQUE",
          "quality": 20,
          "sockets": 3,
          "runes": ["Greater Iron Rune", "Greater Iron Rune", "Greater Iron Rune"],
          "phys_min": 387,
          "phys_max": 639,
          "fire_min": 12,
          "fire_max": 24,
          "aps": 1.58,
          "crit_chance": 10.0,
          "crit_multi_add_pct": 20.0,
          "runic_ward": 49,
          "finality_combo_lock": true,
          "finality_sec_per_combo": 0.5,
          "finality_guard_amount": 752
        },
        "body": {
          "name": "Irongrasp",
          "base": "Knight Armour",
          "rarity": "UNIQUE",
          "armour": 402,
          "evasion": 363,
          "str": 124,
          "iron_will": true
        },
        "helmet": {
          "name": "Crown of Eyes",
          "base": "Vermeil Circlet",
          "rarity": "UNIQUE",
          "es": 192,
          "str": 22,
          "dex": 10,
          "int": 10,
          "fire_res": -10,
          "spell_dmg_applies_to_attacks": true
        },
        "gloves": {
          "name": "Iron Grips",
          "base": "Sectioned Bracers",
          "rarity": "RARE",
          "str": 12,
          "dex": 5,
          "flat_phys_min": 6,
          "flat_phys_max": 11,
          "flat_fire_min": 10,
          "flat_fire_max": 17,
          "flat_cold_min": 4,
          "flat_cold_max": 5,
          "inc_attack_speed_pct": 12.0,
          "inc_crit_chance_pct": 22.0,
          "cold_res": 13
        },
        "boots": {
          "name": "Stride Spurs",
          "base": "Runeforged Studded Boots",
          "rarity": "RARE",
          "str": 12,
          "fire_res": 15,
          "lightning_res": 18,
          "chaos_res": 11
        }
      }
    }"#;

    let opts = Phase2Options {
        build: BuildOptions {
            overrides: pob2_calc::config::ConfigOverrides::default()
                .set("enemyIsBoss", pob2_model::ConfigValue::String("Pinnacle".into())),
            
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: Some(1),
    };
    let eng = Engine { pack: &pack, game: &game, parser: &parser, tree: &tree, cat: &cat };

    // 1. Default Squire kit (before attaching `--squire-gear`): emits `minion.squire_gear_defaulted`
    // and still produces positive DPS responding to Player perturbations.
    let doc_default = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import default");
    let snap_default = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc_default, &opts, FullDpsSelection::Saved);
    assert!(
        snap_default.base_eval.diagnostics.iter().any(|d| d.code == "minion.squire_gear_defaulted"),
        "expected minion.squire_gear_defaulted when no Squire ItemSet is attached"
    );
    let default_dps = snap_default.base_eval.minion.as_ref().and_then(|m| m.get("CombinedDPS")).unwrap_or(0.0);
    assert!(default_dps > 1_000.0, "expected positive default Squire DPS, got {default_dps}");

    // 2. Attached calibrated Squire kit (`Duality` + `Irongrasp` + `Crown of Eyes`).
    let mut doc = doc_default;
    assert_eq!(pob2_model::attach_squire_gear_json(&mut doc, squire_json).expect("attach squire gear"), 5);
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::Saved);
    assert!(
        !snap.base_eval.diagnostics.iter().any(|d| d.code == "minion.squire_gear_defaulted"),
        "attached Squire gear must not emit minion.squire_gear_defaulted"
    );

    let m = snap.base_eval.minion.as_ref().expect("Summon Squire minion evaluation");
    assert_eq!(m.actor.template.id, "SquireCompanion");
    assert_eq!(m.actor.level, 72.0);
    assert_eq!(m.get("Str"), Some(459.0), "calibrated Squire Str");
    assert_eq!(m.get("Dex"), Some(185.0), "calibrated Squire Dex");
    assert_eq!(m.get("Int"), Some(230.0), "calibrated Squire Int");
    assert_eq!(m.get("Life"), Some(962.0), "calibrated Squire Life (Irongrasp + 92% Minion Life)");
    assert_eq!(m.get("LifeRegen"), Some(173.2), "calibrated Squire LifeRegen (20% * 0.90 recovery)");

    let wa_dps = m.get("WhirlingAssaultDPS").unwrap_or(0.0);
    let tb1_dps = m.get("TempestBell1DPS").unwrap_or(0.0);
    let tb2_dps = m.get("TempestBell2DPS").unwrap_or(0.0);
    let combined = m.get("CombinedDPS").unwrap_or(0.0);
    let worst_ele_ehp = m.get("WorstEleEHP").unwrap_or(0.0);
    assert!(wa_dps > 5_000.0, "expected positive Whirling Assault DPS, got {wa_dps}");
    assert!(tb1_dps > wa_dps * 1.4, "expected Tempest Bell 1-Bell DPS > 1.4x WA DPS: wa={wa_dps}, tb1={tb1_dps}");
    assert!(tb2_dps > tb1_dps, "expected 2-Bell DPS > 1-Bell DPS: tb1={tb1_dps}, tb2={tb2_dps}");
    assert!((combined - tb1_dps).abs() < 1e-6, "CombinedDPS must equal TempestBell1DPS");
    assert!(worst_ele_ehp > 10_000.0, "expected substantial Squire WorstEleEHP with 80% less + Holyflame Link, got {worst_ele_ehp}");

    // FullDPS must include Summon Squire's DPS and suppress socketed Whirling Assault / Tempest Bell as player rows.
    let fd = snap.fulldps.as_ref().expect("FullDPS built");
    assert!((fd.result.full_dps - tb1_dps).abs() < 1e-6, "FullDPS must equal Squire 1-Bell DPS: fd={}, tb1={}", fd.result.full_dps, tb1_dps);
    assert_eq!(fd.result.skills.len(), 1, "expected exactly 1 FullDPS actor row (Summon Squire), got {:?}", fd.result.skills);
    assert!(fd.result.skills[0].is_minion, "FullDPS row must be the Summon Squire minion");

    // 3. Removing `Irongrasp` restores standard Str -> Life (+2 Life per Squire Str).
    let plain_body = "Rarity: RARE\nPlain Vest\nKnight Armour\nImplicits: 0\n+400 to Armour\n";
    let res_no_ig = whatif(
        &eng,
        &snap,
        &[OverlayEdit::ReplaceItem { slot: "Squire:Body Armour".into(), raw: plain_body.into() }],
        &WhatifOptions {
            stats: vec!["Minion.Life".into(), "AllDPS".into()],
            fulldps: false,
            ehp: None,
            scorecard: false,
            debug_verify: true,
        },
    )
    .expect("whatif without Irongrasp");
    let life_without_ig = res_no_ig.after.get("Minion.Life").copied().flatten().unwrap_or(0.0);
    assert!(
        life_without_ig > 2_000.0,
        "without Irongrasp, Squire must gain +2 Life/Str (expected >2000, got {life_without_ig})"
    );

    // 4. All 6 required `whatif` perturbations must produce positive, deterministic `AllDPS` deltas!
    let check_delta = |label: &str, edits: Vec<OverlayEdit>, verify: bool| -> f64 {
        let r = whatif(
            &eng,
            &snap,
            &edits,
            &WhatifOptions {
                stats: vec!["AllDPS".into(), "Minion.Str".into(), "Minion.WhirlingAssaultDPS".into(), "Minion.TempestBell1DPS".into()],
                fulldps: false,
                ehp: None,
                scorecard: false,
                debug_verify: verify,
            },
        )
        .unwrap_or_else(|e| panic!("whatif {label} failed: {e:?}"));
        let before = r.before.get("AllDPS").copied().flatten().unwrap_or(0.0);
        let after = r.after.get("AllDPS").copied().flatten().unwrap_or(0.0);
        let delta = r.delta.get("AllDPS").copied().flatten().unwrap_or(0.0);
        assert!(
            delta > 1.0 && (after - before - delta).abs() < 1e-6,
            "{label}: expected positive AllDPS delta, got before={before:.2}, after={after:.2}, delta={delta:.2}"
        );
        delta
    };

    let d_str = check_delta("Player +50 Str (Sturdy Ally)", vec![OverlayEdit::AddCustomMod { line: "+50 to Strength".into() }], true);
    let d_life = check_delta("Player +100 Life (Holyflame Link)", vec![OverlayEdit::AddCustomMod { line: "+100 to maximum Life".into() }], true);
    let d_crit = check_delta("Player +40% Minion Crit Chance", vec![OverlayEdit::AddCustomMod { line: "Minions have 40% increased Critical Hit Chance".into() }], true);
    let d_cmult = check_delta("Player +30% Minion Crit Multi", vec![OverlayEdit::AddCustomMod { line: "Minions have 30% increased Critical Damage Bonus".into() }], true);
    let d_aura = check_delta("Player +15% Aura Magnitude (War Banner)", vec![OverlayEdit::AddCustomMod { line: "Aura Skills have 15% increased Magnitudes".into() }], true);

    let upgraded_gloves = "\
Rarity: RARE
Iron Grips
Sectioned Bracers
Implicits: 0
+12 to Strength
+5 to Dexterity
Adds 6 to 11 Physical Damage to Attacks
Adds 10 to 17 Fire Damage to Attacks
Adds 4 to 5 Cold Damage to Attacks
12% increased Attack Speed
22% increased Critical Hit Chance
+13% to Cold Resistance
+2 to Level of all Melee Skills
Critical Hit Chance is Lucky against Parried enemies
";
    let d_gloves = check_delta(
        "Squire:Gloves +2 Melee Skills + Ulaman's Gaze",
        vec![OverlayEdit::ReplaceItem { slot: "Squire:Gloves".into(), raw: upgraded_gloves.into() }],
        true,
    );

    assert!(d_str > 100.0 && d_life > 50.0 && d_crit > 100.0 && d_cmult > 100.0 && d_aura > 50.0 && d_gloves > 1_000.0);

    // 5. `OverlayEdit::ReplaceRune` on a Squire slot (`Squire:Gloves`) updates Squire Str & AllDPS deterministically.
    let rune_gloves = "Rarity: RARE\nSocketed Grips\nSectioned Bracers\nSockets: S\nRune: None\nImplicits: 0\n+10% to Cold Resistance\n";
    let mut doc_rune = doc.clone();
    {
        let id = doc_rune.items.keys().next_back().copied().unwrap_or(0) + 1;
        doc_rune.items.insert(id, pob2_model::itemtext::parse(id, rune_gloves));
        let sq_set = doc_rune.ensure_squire_item_set();
        if let Some(sl) = sq_set.slots.iter_mut().find(|s| s.name == "Gloves") {
            sl.item_id = id;
        }
    }
    let snap_rune = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc_rune, &opts, FullDpsSelection::None);
    let r_rune = whatif(
        &eng,
        &snap_rune,
        &[OverlayEdit::ReplaceRune { slot: "Squire:Gloves".into(), socket: 0, rune: "Greater Robust Rune".into() }],
        &WhatifOptions {
            stats: vec!["Minion.Str".into(), "AllDPS".into()],
            fulldps: false,
            ehp: None,
            scorecard: false,
            debug_verify: true,
        },
    )
    .expect("whatif Squire:Gloves ReplaceRune");
    let rune_str_delta = r_rune.delta.get("Minion.Str").copied().flatten().unwrap_or(0.0);
    let rune_dps_delta = r_rune.delta.get("AllDPS").copied().flatten().unwrap_or(0.0);
    assert!(rune_str_delta >= 12.0, "expected Greater Robust Rune on Squire:Gloves to add >=12 Str, got {rune_str_delta}");
    assert!(rune_dps_delta > 10.0, "expected Greater Robust Rune on Squire:Gloves to raise AllDPS, got {rune_dps_delta}");
}

/// Regression (PoE2 1.0): `Enduring Legacy` (`The Fallen Formation`) reserves `60` Spirit per
/// socketed Banner skill (replacing each Banner's standalone `30` Spirit reservation):
/// 3× Q0 Banners = `180` Spirit, 3× Q20 Banners (`10%` ResEff) = `round(180 / 1.10) = 164` Spirit.
#[test]
fn poe2_1_0_enduring_legacy_reserves_60_spirit_per_banner() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let eval_q = |banner_q: u32| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="91" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
The Fallen Formation
Lamellar Mail
Implicits: 1
16% increased Cooldown Recovery Rate
Grants Skill: Level 14 Enduring Legacy
+60 to Spirit</Item>
    <Item id="2">Rarity: RARE
Test Sceptre
Omen Sceptre
Implicits: 0
+160 to Spirit
+200 to all Attributes</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Weapon 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
      <Skill enabled="true" slot="Body Armour" source="Item:1:The Fallen Formation, Lamellar Mail" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemEnduringLegacyReservation" skillId="EnduringLegacyReservationPlayer" nameSpec="Enduring Legacy" level="14" quality="0"/>
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDefianceBanner" skillId="DefianceBannerReservationPlayer" nameSpec="Defiance Banner" level="18" quality="{banner_q}"/>
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemDreadBanner" skillId="DreadBannerReservationPlayer" nameSpec="Dread Banner" level="18" quality="{banner_q}"/>
        <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="18" quality="{banner_q}"/>
      </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986"/></Tree>
</PathOfBuilding2>"#
        );
        let doc = pob2_model::import(&xml, Some(&pack), &Default::default()).expect("import");
        let opts = Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let q0 = eval_q(0);
    let q20 = eval_q(20);
    assert_eq!(q0.base_eval.player.get("SpiritReserved"), Some(180.0), "3x Q0 Banners inside Enduring Legacy must reserve 180 Spirit");
    assert_eq!(q20.base_eval.player.get("SpiritReserved"), Some(164.0), "3x Q20 Banners inside Enduring Legacy must reserve 164 Spirit (round(180/1.10))");
}

/// Regression (PoE2 1.0): Passive-granted skills (`Summon Squire`) cannot receive Gemcutter's
/// Prisms or Vaal +1 corruption; authored `quality="20"` / `corruptLevel="1"` must be ignored
/// with `skill.granted_quality_ignored` and produce identical Squire attributes/DPS to `Q0`.
#[test]
fn poe2_1_0_granted_skill_ignores_gcp_quality_and_vaal_corruption() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let eval_sq = |q: u32, corrupt: i32| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="91" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
      <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
        <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemAscendancySquireCompanion" skillId="SquireCompanionPlayer" nameSpec="Summon Squire" level="20" quality="{q}" corrupted="{}" corruptLevel="{corrupt}"/>
        <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" skillId="WhirlingAssaultPlayer" nameSpec="Whirling Assault" level="20" quality="20"/>
      </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986,52006"/></Tree>
</PathOfBuilding2>"#,
            corrupt > 0
        );
        let doc = pob2_model::import(&xml, Some(&pack), &Default::default()).expect("import");
        let opts = Phase2Options {
            build: BuildOptions {
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let clean = eval_sq(0, 0);
    let dirty = eval_sq(20, 1);
    let str_clean = clean.base_eval.minion.as_ref().and_then(|m| m.get("Str")).unwrap_or(0.0);
    let str_dirty = dirty.base_eval.minion.as_ref().and_then(|m| m.get("Str")).unwrap_or(0.0);
    assert_eq!(str_clean, str_dirty, "Summon Squire Q20/corruptLevel=1 must not grant fake Str ({str_clean} vs {str_dirty})");
    assert!(
        dirty.base_eval.diagnostics.iter().any(|d| d.code == "skill.granted_quality_ignored"),
        "expected skill.granted_quality_ignored diagnostic on Q20 Summon Squire"
    );
}

/// Regression (PoE2 1.0.1):
/// - Base ActiveTrapLimit 5 -> 7 and BuriedBladeLimit 10 -> 12.
/// - `Ravenous Swarm` & `Azmerian Swarms` carry `MinionsAreUndamagable` so `Last Gasp` is ineligible.
/// - `Heart of Ice` carries `Damage` + `Hit` so damage-modifying supports can support it.
/// - `Multitrap`, `Contingency Plan`, `Streamlined Rounds`, `Volcanic Fissure`, `Living Bomb`,
///   `Cyclone`, `Worldcutter`, `Blade Vortex`, and `Buried Blade` carry 1.0.1 values.
#[test]
fn poe2_1_0_1_skill_support_and_limit_overrides() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    // 1. Undamageable swarms disqualify `Last Gasp` via native `excludeSkillTypes: ["MinionsAreUndamagable"]`.
    let last_gasp = cat.effect("SupportLastGaspPlayer").expect("Last Gasp");
    for swarm_id in ["RavenousSwarmPlayer", "AzmerianSwarmPlayer"] {
        let sw = cat.effect(swarm_id).expect(swarm_id);
        assert!(
            cat.skill_types.has(&sw.skill_types, "MinionsAreUndamagable"),
            "{swarm_id} must carry MinionsAreUndamagable in 1.0.1"
        );
        let t = pob2_calc::skills::SupportTarget {
            effect: sw,
            has_gem: true,
            source_from_item: false,
            skill_types: &sw.skill_types,
            minion_skill_types: sw.minion_skill_types.as_ref(),
            summon: None,
            actor_is_player: true,
        };
        assert!(
            pob2_calc::skills::can_support(&cat, last_gasp, false, &t).is_err(),
            "Last Gasp must NOT be able to support undamageable {swarm_id}"
        );
    }

    // 2. Heart of Ice can now be supported by damage-modifying supports (`Damage` + `Hit`).
    let hoi = cat.effect("HeartOfIcePlayer").expect("Heart of Ice");
    assert!(cat.skill_types.has(&hoi.skill_types, "Damage"), "Heart of Ice must have Damage skill type in 1.0.1");
    assert!(cat.skill_types.has(&hoi.skill_types, "Hit"), "Heart of Ice must have Hit skill type in 1.0.1");

    // 3. Multitrap (+2 traps, -20% damage, -1 cooldown uses) & Streamlined Rounds (no mana mult).
    let mt = cat.effect("SupportMultiTrapPlayer").expect("Multitrap");
    let mt_cs = &mt.stat_sets[0].constant_stats;
    assert!(mt_cs.iter().any(|(k, v)| k == "base_number_of_additional_traps_to_attempt_to_throw" && *v == 2.0));
    // The 1.0.1 client renamed both stats; whichever name the pack carries must still do something.
    for (names, want) in [
        (["support_clustertrap_damage_+%_final", "support_multithrow_damage_+%_final"], -20.0),
        (["support_multitrap_additional_cooldown_uses", "base_added_cooldown_count"], -1.0),
    ] {
        let (stat, v) = mt_cs.iter().find(|(k, _)| names.contains(&k.as_str())).unwrap_or_else(|| panic!("Multitrap lacks {names:?}"));
        assert_eq!(*v, want, "{stat}");
        assert!(
            cat.global_stat_map.contains_key(stat) || pob2_calc::mechanics::native_stat_mods(stat, *v).is_some_and(|m| !m.is_empty()),
            "Multitrap's {stat} is not mapped, so it would be ignored"
        );
    }

    let sr = cat.effect("SupportStreamlinedRoundsPlayer").expect("Streamlined Rounds");
    assert!(
        sr.levels.values().all(|r| r.get("manaMultiplier").is_none()),
        "Streamlined Rounds must have 100% mana multiplier (no manaMultiplier) in 1.0.1"
    );

    // 4. Molten Fissures aftershock -40%, Living Bomb Q20 = 30% more Ignite Magnitude, Blade Vortex -35% MS, Buried Blade 12.
    let vf = cat.effect("VolcanicFissurePlayer").expect("Volcanic Fissure");
    assert!(vf.stat_sets[0].constant_stats.iter().any(|(k, v)| k == "active_skill_aftershock_damage_+%_final" && *v == -40.0));

    let lb = cat.effect("LivingBombPlayer").expect("Living Bomb");
    assert_eq!(lb.quality_stats, vec![("active_skill_ignite_effect_+%_final".to_string(), 1.5)]);

    let bv = cat.effect("BladeVortexPlayer").expect("Blade Vortex");
    assert!(bv.stat_sets[0].constant_stats.iter().any(|(k, v)| k == "movement_speed_+%_final_while_performing_action" && *v == -35.0));
    assert!(bv.stat_sets[1].constant_stats.iter().any(|(k, v)| k == "blade_vortex_blade_hits_vs_normal_and_magic_monsters_use_+%_durability" && *v == -85.0));

    let bb = cat.effect("TriggeredBladePillarPlayer").expect("Buried Blade");
    assert!(bb.stat_sets[0].constant_stats.iter().any(|(k, v)| k == "base_maximum_number_of_blade_pillars_allowed" && *v == 12.0));

    let cyc = cat.effect("CyclonePlayer").expect("Cyclone");
    let cyc_bm = cyc.level(20).and_then(|r| r.get("baseMultiplier")).unwrap();
    // Client tables round to whole percents; the 1.0.0 patch multiplies exactly.
    assert!((cyc_bm - 0.56 * 1.28).abs() < 0.01, "Cyclone L20 baseMultiplier should be +28% ({cyc_bm})");

    let wc = cat.effect("WorldcutterPlayer").expect("Worldcutter");
    let wc_bm = wc.level(20).and_then(|r| r.get("baseMultiplier")).unwrap();
    assert!((wc_bm - 2.9 * 1.15).abs() < 0.01, "Worldcutter L20 baseMultiplier should be +15% ({wc_bm})");

    // 5. Base ActiveTrapLimit = 7; 1_0 tree overrides.
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="Stormweaver" mainSocketGroup="1"/>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemLivingBombPlayer" skillId="LivingBombPlayer" nameSpec="Living Bomb" level="20" quality="20"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/></Tree>
</PathOfBuilding2>"#;
    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: Some(1),
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
    assert_eq!(snap.base_eval.output("ActiveTrapLimit"), Some(7.0), "PoE2 1.0.1 base ActiveTrapLimit must be 7");

    // 6. Verify 1_0 tree node overrides (`Entwined Realities` Very Large radius, `Potent Incantation`, `Burnout`, `Adaptive Skin`, `Firestarter`, `Shaper of Storms`).
    let g = &tree.ctx.graph;
    let node_mods = |hash: u32| -> &[pob2_mods::Mod] {
        let idx = g.index(hash).unwrap_or_else(|| panic!("missing 1_0 node {hash}"));
        &tree.ctx.catalog.base(idx).mods
    };
    let er_mods = node_mods(32905);
    assert!(
        er_mods.iter().any(|m| {
            m.name == "AllocateFromNodeRadius"
                && matches!(&m.value, pob2_mods::ModValue::List(pob2_mods::ListPayload::Custom(t)) if t.get("radiusIndex").and_then(pob2_mods::lit::Lit::as_f64) == Some(4.0))
        }),
        "Entwined Realities (32905) must use Very Large radius (radiusIndex=4), got {er_mods:?}"
    );
    let pi_mods = node_mods(19125);
    assert!(pi_mods.iter().any(|m| m.name == "Damage" && m.number() == Some(25.0)));
    assert!(!pi_mods.iter().any(|m| m.name == "Speed" && m.number() == Some(-5.0)), "Potent Incantation must no longer have -5% Cast Speed");
    assert!(pi_mods.iter().any(|m| m.name == "ManaCostEfficiency" && m.number() == Some(25.0)));
    assert!(node_mods(43250).iter().any(|m| m.name == "ElementalResistMax" && m.number() == Some(2.0)), "Adaptive Skin must grant +2% Max Res");
    assert!(node_mods(35324).iter().any(|m| m.name == "GemProperty"), "Burnout must grant +1 to Level of all Fire Skills");
    assert!(node_mods(54911).iter().any(|m| m.name == "EnemyModifier"), "Firestarter must lower Ignited enemy Fire Res by -15%");
    assert!(node_mods(39640).iter().len() >= 2, "Merged Shaper of Storms must grant both Shock and Chill contributions");
}

/// Regression (PoE2 1.0.1):
/// - Infiltrator `Target: Cadigan's Forge` (`HasNoBaseReservation`) removes ONLY the base
///   reservation of the chosen skill while preserving additional support Spirit reservation.
/// - Assassin `Soul Collector` Killstreak milestones (150/200/350/450) apply only at milestones.
/// - Squire checks its OWN attributes for socketed Skill Gems (never firing player unmet-req
///   warnings), and equipping `Alpha's Howl` on Squire keeps all Squire skills active.
#[test]
fn poe2_1_0_1_cadigans_forge_killstreak_and_squire_fixes() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    // 1. Target: Cadigan's Forge: base reservation (30 Spirit) removed, support reservation (+10 Spirit from Vitality I) STILL applies!
    let xml_cadigan = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Ring
Iron Ring
Implicits: 0
+100 to Spirit
Chosen Skill has 100% increased Runic Ward Cost Efficiency and no Reservation</Item>
    <ItemSet id="1"><Slot name="Ring 1" itemId="1"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemRavenousSwarm" skillId="RavenousSwarmPlayer" nameSpec="Ravenous Swarm" level="18" quality="0"/>
      <Gem enabled="true" gemId="Metadata/Items/Gems/SupportGemVitality" skillId="SupportVitalityPlayer" nameSpec="Vitality I" level="1" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/></Tree>
</PathOfBuilding2>"#;
    let doc_c = pob2_model::import(xml_cadigan, Some(&pack), &Default::default()).expect("import cadigan");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: Some(1),
    };
    let snap_c = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc_c, &opts, FullDpsSelection::None);
    let reserved = snap_c.base_eval.player.get("SpiritReserved").unwrap_or(-1.0);
    assert!(
        reserved > 0.0 && reserved < 30.0,
        "Target: Cadigan's Forge must remove base 30 Spirit while retaining support reservation (got {reserved})"
    );

    // 2. Assassin `Soul Collector` Killstreak milestones (149 -> no bonus, 450 -> +10% MovementSpeed & +30% Damage).
    let mut cfg_149 = pob2_calc::ConfigContext::default();
    cfg_149.input.insert("multiplierKillstreak".into(), pob2_model::ConfigValue::Number(149.0));
    let m149 = pob2_calc::mechanics::config_mods(&cfg_149);
    assert!(!m149.iter().any(|m| m.name == "Damage" || m.name == "MovementSpeed"), "no hidden killstreak bonus below 150");

    let mut cfg_450 = pob2_calc::ConfigContext::default();
    cfg_450.input.insert("multiplierKillstreak".into(), pob2_model::ConfigValue::Number(450.0));
    let m450 = pob2_calc::mechanics::config_mods(&cfg_450);
    assert!(m450.iter().any(|m| m.name == "Damage" && m.number() == Some(30.0)));
    assert!(m450.iter().any(|m| m.name == "Condition:EnemyHaunted"));
    assert!(m450.iter().any(|m| m.name == "Condition:EnemyIntimidated"));
    assert!(m450.iter().any(|m| m.name == "MovementSpeed" && m.number() == Some(10.0)));

    // 3. Squire checks its OWN attributes (low-Dex/Int player does NOT trigger `skill.gem_requirement_unmet`
    //    for Squire's socketed `Whirling Assault`), and `Alpha's Howl` on Squire keeps skills active.
    let xml_squire = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="91" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
Alpha's Howl
Armoured Cap
Implicits: 0
+100 to Spirit
Doubles Presence Area of Effect
+50 to Evasion Rating
+25% to Cold Resistance
Cannot be Frozen</Item>
    <Item id="2">Rarity: RARE
Squire Staff
Gothic Quarterstaff
Physical Damage: 300-500
Critical Hit Chance: 10%
Attacks per Second: 1.50
Implicits: 0
+80 to Dexterity
+80 to Intelligence</Item>
    <ItemSet id="1"/>
    <ItemSet id="2" title="Squire">
      <Slot name="Weapon 1" itemId="2"/>
      <Slot name="Helmet" itemId="1"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemAscendancySquireCompanion" skillId="SquireCompanionPlayer" nameSpec="Summon Squire" level="20" quality="0"/>
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" skillId="WhirlingAssaultPlayer" nameSpec="Whirling Assault" level="20" quality="20"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986,52006"/></Tree>
</PathOfBuilding2>"#;
    let doc_sq = pob2_model::import(xml_squire, Some(&pack), &Default::default()).expect("import squire");
    let snap_sq = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc_sq, &opts, FullDpsSelection::None);
    assert!(
        !snap_sq.base_eval.diagnostics.iter().any(|d| d.code == "skill.gem_requirement_unmet" && d.subject == "Whirling Assault"),
        "Squire's socketed Whirling Assault must NOT be checked against player attributes"
    );
    let sq_out = snap_sq.base_eval.minion.as_ref().expect("Squire minion output");
    assert_eq!(sq_out.get("SquireUnmetGemReqs"), Some(0.0), "Squire meets its own Whirling Assault attributes");
    assert!(
        sq_out.get("CombinedDPS").unwrap_or(0.0) > 100.0,
        "Alpha's Howl on Squire must NOT disable Squire skills (DPS={:?})",
        sq_out.get("CombinedDPS")
    );
}

#[test]
fn squire_zero_crit_dreaming_staff_attack_skills_and_generic_limit1_augments() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: Some(1),
    };

    // 1. Dreaming Quarterstaff (`0%` base crit) must evaluate at 0% weapon crit (not silently bumped to 10%),
    //    AND distinct Limit-1 augments (`Rabbit Idol` + `The Greatwolf's Rune of Willpower`) must NOT warn,
    //    while duplicate Limit-1 (`2x Rabbit Idol`) MUST still warn.
    let mk_xml = |w_block: &str, body_runes: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="95" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Chest
Lamellar Mail
Sockets: S S
{body_runes}
Implicits: 0
+100 to Armour</Item>
    <Item id="2">{w_block}</Item>
    <ItemSet id="1"><Slot name="Body Armour" itemId="1"/></ItemSet>
    <ItemSet id="2" title="Squire"><Slot name="Weapon 1" itemId="2"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemAscendancySquireCompanion" skillId="SquireCompanionPlayer" nameSpec="Summon Squire" level="20" quality="0"/>
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" skillId="WhirlingAssaultPlayer" nameSpec="Whirling Assault" level="20" quality="20"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986,52006"/></Tree>
</PathOfBuilding2>"#
        )
    };

    let dreaming_0crit = "Rarity: RARE\nViper Pole\nDreaming Quarterstaff\nPhysical Damage: 350-500\nCritical Hit Chance: 0%\nAttacks per Second: 1.40\nImplicits: 0";
    let sinister_13crit = "Rarity: RARE\nCrit Pole\nSinister Quarterstaff\nPhysical Damage: 350-500\nCritical Hit Chance: 13%\nAttacks per Second: 1.40\nImplicits: 0";
    let sinister_atk3 = "Rarity: RARE\nCrit Pole\nSinister Quarterstaff\nPhysical Damage: 350-500\nFire Damage: 80-120\nCritical Hit Chance: 13%\nAttacks per Second: 1.40\nImplicits: 0\n+3 to Level of all Attack Skills\n50% increased Elemental Damage with Attacks";

    let distinct_runes = "Rune: Rabbit Idol\nRune: The Greatwolf's Rune of Willpower";
    let dup_runes = "Rune: Rabbit Idol\nRune: Rabbit Idol";

    let d0 = pob2_model::import(&mk_xml(dreaming_0crit, distinct_runes), Some(&pack), &Default::default()).unwrap();
    let s0 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &d0, &opts, FullDpsSelection::None);
    let m0 = s0.base_eval.minion.as_ref().expect("minion");
    assert_eq!(m0.get("CritChance"), Some(0.0), "Dreaming Quarterstaff (0% base crit, no Malice) must have 0% CritChance");
    assert!(
        !s0.base_eval.diagnostics.iter().any(|d| d.code == "item.augment_limit_exceeded"),
        "distinct Limit-1 augments must NOT trigger item.augment_limit_exceeded: {:?}",
        s0.base_eval.diagnostics
    );

    let d1 = pob2_model::import(&mk_xml(sinister_13crit, dup_runes), Some(&pack), &Default::default()).unwrap();
    let s1 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &d1, &opts, FullDpsSelection::None);
    let m1 = s1.base_eval.minion.as_ref().expect("minion");
    assert!(m1.get("CritChance").unwrap_or(0.0) >= 13.0, "Sinister 13% crit staff must have >= 13% CritChance");
    assert!(
        m1.get("CombinedDPS").unwrap_or(0.0) > m0.get("CombinedDPS").unwrap_or(0.0) * 1.10,
        "13% crit staff must beat 0% crit Dreaming Quarterstaff"
    );
    assert!(
        s1.base_eval.diagnostics.iter().any(|d| d.code == "item.augment_limit_exceeded" && d.subject == "Rabbit Idol"),
        "duplicate Limit-1 augment (2x Rabbit Idol) MUST trigger item.augment_limit_exceeded"
    );

    let d2 = pob2_model::import(&mk_xml(sinister_atk3, distinct_runes), Some(&pack), &Default::default()).unwrap();
    let s2 = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &d2, &opts, FullDpsSelection::None);
    let m2 = s2.base_eval.minion.as_ref().expect("minion");
    assert!(
        m2.get("CombinedDPS").unwrap_or(0.0) > m1.get("CombinedDPS").unwrap_or(0.0) * 1.15,
        "+3 Attack Skills + single-element Fire header + WED must significantly increase Squire DPS"
    );
}

#[test]
fn squire_gear_reuses_shared_player_resolve_item_and_mod_parser() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");

    // 1. Headerless rare Quarterstaff with Quality, local % Phys, flat Fire/Lightning, local AS,
    //    local Crit, weapon runes (Greater Iron Rune + Storm Rune), +3 Melee, WED, +Crit Multi,
    //    +Max Rage, and Gain Extra Random Element must match `pob2_calc::item::resolve_item` exactly.
    let staff = pob2_model::itemtext::parse(
        1,
        "Rarity: RARE\nStorm Spire\nGothic Quarterstaff\nQuality: 20\nSockets: S S\nRune: Greater Iron Rune\nRune: Storm Rune\nImplicits: 0\n150% increased Physical Damage\nAdds 60 to 100 Fire Damage\n15% increased Attack Speed\n25% increased Critical Hit Chance\n+30% to Critical Damage Bonus\n55% increased Elemental Damage with Attacks\n+3 to Level of all Melee Skills\n+10 to Maximum Rage\nGain 20% of Damage as Extra Damage of a random Element",
    );
    let resolved_staff = pob2_calc::item::resolve_item(&game, &parser, &staff, Some(1), false, 100).expect("resolve staff");
    let wd = resolved_staff.weapon_data.as_ref().expect("weapon_data");
    let sq_staff = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Weapon 1", &staff);
    assert_eq!(sq_staff.phys_min, wd.get("PhysicalMin").unwrap_or(0.0));
    assert_eq!(sq_staff.phys_max, wd.get("PhysicalMax").unwrap_or(0.0));
    assert_eq!(sq_staff.fire_min, wd.get("FireMin").unwrap_or(0.0));
    assert_eq!(sq_staff.fire_max, wd.get("FireMax").unwrap_or(0.0));
    assert_eq!(sq_staff.lightning_min, wd.get("LightningMin").unwrap_or(0.0));
    assert_eq!(sq_staff.lightning_max, wd.get("LightningMax").unwrap_or(0.0));
    assert!(sq_staff.lightning_max > 0.0, "Storm Rune must add local lightning damage via resolve_item");
    assert_eq!(sq_staff.aps, wd.attack_rate);
    assert_eq!(sq_staff.crit_chance, wd.crit_chance);
    assert!(sq_staff.has_crit_chance);
    assert_eq!(sq_staff.melee_skill_levels, 3);
    assert_eq!(sq_staff.crit_multi_add_pct, 30.0);
    assert_eq!(sq_staff.inc_ele_damage_pct, 55.0);
    assert_eq!(sq_staff.max_rage_add, 10.0);
    assert_eq!(sq_staff.gain_as_extra_rand_pct, 20.0);

    // 2. Headerless Dreaming Quarterstaff (0% base crit) stays 0% straight from `resolve_item`.
    let dreaming = pob2_model::itemtext::parse(
        2,
        "Rarity: RARE\nSilent Pole\nDreaming Quarterstaff\nQuality: 20\nImplicits: 0\n+3 to Level of all Attack Skills",
    );
    let sq_dream = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Weapon 1", &dreaming);
    assert!(sq_dream.has_crit_chance);
    assert_eq!(sq_dream.crit_chance, 0.0);
    assert_eq!(sq_dream.melee_skill_levels, 3);
    assert!(sq_dream.phys_max > 0.0);

    // 3. Headerless rare Armour with local % Armour, flat Armour, Quality, and Greater Robust Rune
    //    must match `resolve_item`'s `armour_data` and extract rune Strength via `pob2-mods`.
    let vest = pob2_model::itemtext::parse(
        3,
        "Rarity: RARE\nTitan Plate\nKnight Armour\nQuality: 20\nSockets: S\nRune: Greater Robust Rune\nImplicits: 0\n+100 to Armour\n80% increased Armour\n+90 to maximum Life\n+25% to Fire Resistance\n+15% to all Elemental Resistances",
    );
    let resolved_vest = pob2_calc::item::resolve_item(&game, &parser, &vest, None, false, 100).expect("resolve vest");
    let ad = resolved_vest.armour_data.as_ref().expect("armour_data");
    let sq_vest = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Body Armour", &vest);
    assert_eq!(sq_vest.armour, ad.armour);
    assert_eq!(sq_vest.evasion, ad.evasion);
    assert_eq!(sq_vest.str_val, 12.0, "Greater Robust Rune must grant +12 Str");
    assert_eq!(sq_vest.life, 90.0);
    assert_eq!(sq_vest.fire_res, 40.0);
    assert_eq!(sq_vest.cold_res, 15.0);
    assert_eq!(sq_vest.lightning_res, 15.0);

    // 4. Baked-in `squire-gear/1` Irongrasp (tagged `squireGearBakedRunes="true"` by
    //    `attach_squire_gear_json`, with runes already baked into +124 Str) must NOT
    //    double-count runes or add base armour on top of header `Armour: 402`, while `edit_item`
    //    (`raw == None`, e.g. `ReplaceRune`) re-resolves live runes cleanly.
    let mut irongrasp = pob2_model::itemtext::parse(
        4,
        "Rarity: UNIQUE\nIrongrasp\nKnight Armour\nArmour: 402\nEvasion: 363\nSockets: S S\nRune: Greater Robust Rune\nRune: Greater Robust Rune\nImplicits: 0\n+124 to Strength\n+402 to Armour\n+363 to Evasion Rating\nIron Will\nIron Grip",
    );
    irongrasp.xml_extra.insert("squireGearBakedRunes".into(), "true".into());
    let sq_ig = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Body Armour", &irongrasp);
    assert_eq!(sq_ig.str_val, 124.0, "must not double-count baked squire-gear/1 runes");
    assert_eq!(sq_ig.armour, 402.0);
    assert_eq!(sq_ig.evasion, 363.0);
    assert!(sq_ig.iron_will && sq_ig.no_str_life);

    let edited_ig = pob2_calc::item::edit_item(
        &irongrasp,
        &pob2_calc::item::ItemEdit::SetRune { socket: 0, rune: "None".into() },
    )
    .expect("edit Irongrasp rune");
    assert!(edited_ig.raw.is_none());
    let sq_ig_edited = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Body Armour", &edited_ig);
    assert_eq!(sq_ig_edited.str_val, 136.0, "raw==None after ReplaceRune re-resolves remaining live rune (+12 Str)");

    // 5. Full in-game clipboard paste with BOTH `Elemental Damage:` header and explicit per-element
    //    Fire + Lightning mods + `{rune}` lines preserves separate Fire/Lightning ranges & extra ele.
    let pasted = pob2_model::itemtext::parse(
        5,
        "Rarity: RARE\nBeast Spire\nSkullcrusher Quarterstaff\nQuality: 20\nPhysical Damage: 196-406\nElemental Damage: 84-137, 15-232\nCritical Hit Chance: 10.00%\nAttacks per Second: 1.31\nSockets: S S\nImplicits: 2\n{rune}18% increased Physical Damage\n{rune}Gain 5% of Damage as Extra Damage of all Elements\n{fractured}Adds 84 to 137 Fire Damage\n169% increased Physical Damage\nAdds 15 to 232 Lightning Damage\n+3 to Level of all Melee Skills\n5% increased Attack Speed",
    );
    let sq_pasted = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Weapon 1", &pasted);
    assert_eq!((sq_pasted.fire_min, sq_pasted.fire_max), (84.0, 137.0));
    assert_eq!((sq_pasted.lightning_min, sq_pasted.lightning_max), (15.0, 232.0));
    assert_eq!(sq_pasted.melee_skill_levels, 3);
    assert_eq!(
        (sq_pasted.gain_as_extra_fire_pct, sq_pasted.gain_as_extra_cold_pct, sq_pasted.gain_as_extra_light_pct),
        (5.0, 5.0, 5.0)
    );

    // 6. Unique mechanics via shared `Some(&game), Some(&parser)` path: Crown of Eyes, Duality,
    //    Pillar of the Caged God, Brutus' Lead Sprinkler, Ulaman's Gaze Gloves.
    let coe = pob2_model::itemtext::parse(
        6,
        "Rarity: UNIQUE\nCrown of Eyes\nVermeil Circlet\nEnergy Shield: 192\nImplicits: 0\n+22 to Strength\n+10 to Dexterity\n+10 to Intelligence\n-10% to Fire Resistance\nIncreases and Reductions to Spell Damage also apply to Attacks",
    );
    let sq_coe = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Helmet", &coe);
    assert!(sq_coe.spell_dmg_applies_to_attacks);
    assert_eq!((sq_coe.str_val, sq_coe.dex_val, sq_coe.int_val, sq_coe.fire_res, sq_coe.es), (22.0, 10.0, 10.0, -10.0, 192.0));

    let duality = pob2_model::itemtext::parse(
        7,
        "Rarity: UNIQUE\nDuality\nRunemastered Warding Quarterstaff\nQuality: 20\nRunic Ward: 49\nPhysical Damage: 387-639\nElemental Damage: 12-24\nCritical Hit Chance: 10%\nAttacks per Second: 1.58\nImplicits: 0\n+49 to maximum Runic Ward\n+20% to Critical Damage Bonus\n10% increased Weapon Damage per 5 Strength\nGain Finality for 0.5 seconds per Combo expended when using Skills\nGain 752 Guard for 0.5 seconds per Combo expended when using Skills",
    );
    let sq_dual = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Weapon 1", &duality);
    assert_eq!((sq_dual.phys_min, sq_dual.phys_max, sq_dual.aps, sq_dual.crit_chance), (387.0, 639.0, 1.58, 10.0));
    assert_eq!((sq_dual.runic_ward, sq_dual.crit_multi_add_pct, sq_dual.pillar_str_pct_per_str), (49.0, 20.0, 2.0));
    assert!(sq_dual.finality_combo_lock);
    assert_eq!((sq_dual.finality_sec_per_combo, sq_dual.finality_guard_amount), (0.5, 752.0));

    let brutus = pob2_model::itemtext::parse(
        8,
        "Rarity: UNIQUE\nBrutus' Lead Sprinkler\nRuneforged Morning Star\nImplicits: 0\n+25 to Strength\n6 to 12 Added Attack Fire Damage per 25 Strength",
    );
    let sq_brutus = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Weapon 2", &brutus);
    assert_eq!(sq_brutus.str_val, 25.0);
    assert_eq!((sq_brutus.fire_per_str_min, sq_brutus.fire_per_str_max, sq_brutus.fire_per_str_step), (6.0, 12.0, 25.0));

    let gloves = pob2_model::itemtext::parse(
        9,
        "Rarity: RARE\nRage Palm\nBound Cuffs\nImplicits: 0\n+12 to Strength\nAdds 6 to 11 Physical Damage to Attacks\nAdds 10 to 17 Fire Damage to Attacks\n12% increased Attack Speed\n22% increased Critical Hit Chance\n+2 to Level of all Melee Skills\nCritical Hit Chance is Lucky against Parried enemies",
    );
    let sq_gloves = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Gloves", &gloves);
    assert_eq!(sq_gloves.str_val, 12.0);
    assert_eq!((sq_gloves.flat_phys_min, sq_gloves.flat_phys_max), (6.0, 11.0));
    assert_eq!((sq_gloves.flat_fire_min, sq_gloves.flat_fire_max), (10.0, 17.0));
    assert_eq!((sq_gloves.inc_attack_speed_pct, sq_gloves.inc_crit_chance_pct, sq_gloves.melee_skill_levels), (12.0, 22.0, 2));
    assert!(sq_gloves.lucky_crit_vs_parried);
}

#[test]
fn composite_weapon_rune_slot_keys_resolve_sycophant_and_aldur_on_quarterstaff() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");

    // PoE2 1.0 composite slot key `"martial weapon wand or staff"` (Idol of the Sycophant)
    // must resolve on Quarterstaves without emitting `item.unknown_rune_for_slot`.
    let staff = pob2_model::itemtext::parse(
        10,
        "Rarity: RARE\nSycophant Spire\nSinister Quarterstaff\nQuality: 20\nSockets: S S\nRune: Idol of the Sycophant\nRune: Saqawal's Rune of the Sky\nImplicits: 0\n170% increased Physical Damage\n+3 to Level of all Attack Skills",
    );
    let parsed = pob2_calc::item::parse_item(&game, &parser, &staff, 100).expect("parse staff");
    assert!(
        !parsed.diagnostics.iter().any(|d| d.code == "item.unknown_rune_for_slot"),
        "Idol of the Sycophant must resolve on Sinister Quarterstaff without warning: {:?}",
        parsed.diagnostics
    );
    assert!(
        parsed.lines.iter().any(|l| format!("{:?}", l.result.raw).contains("DamageGainAsRandom")),
        "expected Idol of the Sycophant DamageGainAsRandom mod in parsed.lines: {:?}",
        parsed.lines.iter().map(|l| &l.result.raw).collect::<Vec<_>>()
    );

    let sq = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Weapon 1", &staff);
    assert!(
        (sq.gain_as_extra_rand_pct - 20.0).abs() < 1e-6,
        "expected Idol of the Sycophant +20% Extra Random Element on Squire staff, got {}",
        sq.gain_as_extra_rand_pct
    );
    assert!(
        (sq.gain_as_extra_fire_pct - 5.0).abs() < 1e-6
            && (sq.gain_as_extra_cold_pct - 5.0).abs() < 1e-6
            && (sq.gain_as_extra_light_pct - 5.0).abs() < 1e-6,
        "expected Saqawal's Rune of the Sky +5% Extra All Elements"
    );
}

#[test]
fn squire_gloves_resolve_runes_with_armour_headers_inc_crit_multi_and_emergent_possibility() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");

    // 1. Trade2 / PoB2 Squire Gloves WITH `Armour:` headers AND `Rune: Ulaman's Gaze` must NOT
    //    strip `item.runes`, and `Essence of Hysteria` `26% increased Critical Damage Bonus` must
    //    land in `crit_multi_inc_pct` (NOT base `crit_multi_add_pct`).
    let gloves = pob2_model::itemtext::parse(
        11,
        "Rarity: RARE\nCorpse Grip\nMassive Mitts\nArmour: 245\nSockets: S S\nRune: Ulaman's Gaze\nRune: The Greatwolf's Rune of Claws\nImplicits: 0\nAdds 11 to 18 Physical Damage to Attacks\n34% increased Critical Hit Chance\n{crafted}26% increased Critical Damage Bonus",
    );
    let sq = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Gloves", &gloves);
    assert!(sq.lucky_crit_vs_parried, "Ulaman's Gaze must resolve on Squire Gloves even when Armour header is present");
    assert_eq!(sq.crit_multi_add_pct, 0.0, "Gloves `% increased Critical Damage Bonus` must NOT enter base crit_multi_add_pct");
    assert!((sq.crit_multi_inc_pct - 26.0).abs() < 1e-6, "expected crit_multi_inc_pct=26, got {}", sq.crit_multi_inc_pct);
    assert!((sq.flat_phys_min - 16.0).abs() < 1e-6 && (sq.flat_phys_max - 30.0).abs() < 1e-6, "expected 11+5 to 18+12 flat phys from Greatwolf's Rune of Claws, got ({}, {})", sq.flat_phys_min, sq.flat_phys_max);
    assert_eq!(sq.socketed_rune_count, 1, "only Greatwolf's Rune of Claws is a Rune (Ulaman's Gaze is AbyssalEye)");

    // 2. `Essence of Horror` (`60% increased effect of Socketed Augment Items`) scales integer
    //    augment mods using PoE2 truncation (`floor(8 * 1.6) = 12%` AS on `Idol of Sirrius`,
    //    `floor(5 * 1.6) = 8` / `floor(12 * 1.6) = 19` on `Greatwolf's Rune of Claws`, while
    //    `floor(1 * 1.6) = 1%` per rune on `Emergent Possibility`).
    let horror_3s = pob2_model::itemtext::parse(
        12,
        "Rarity: RARE\nHorror Mitts\nMassive Mitts\nArmour: 245\nSockets: S S S\nRune: Ulaman's Gaze\nRune: Emergent Possibility\nRune: Idol of Sirrius\nImplicits: 0\n{crafted}60% increased effect of Socketed Augment Items",
    );
    let sq_h = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Gloves", &horror_3s);
    assert!(sq_h.lucky_crit_vs_parried);
    assert!((sq_h.gain_as_extra_rand_per_rune_pct - 1.0).abs() < 1e-6, "floor(1 * 1.6) = 1% per rune, got {}", sq_h.gain_as_extra_rand_per_rune_pct);
    assert!((sq_h.inc_attack_speed_pct - 12.0).abs() < 1e-6, "expected 12% AS from Idol of Sirrius * 1.6 (truncated), got {}", sq_h.inc_attack_speed_pct);
    assert_eq!(sq_h.socketed_rune_count, 1, "only Emergent Possibility is kind=Rune");

    // 3. `Legacy of Deathblow` (`Culling Strike`) sets `can_cull`.
    let cull_gloves = pob2_model::itemtext::parse(
        13,
        "Rarity: RARE\nCull Mitts\nMassive Mitts\nSockets: S\nRune: Legacy of Deathblow\nImplicits: 0",
    );
    let sq_c = pob2_calc::squire::parse_squire_item(Some(&game), Some(&parser), "Gloves", &cull_gloves);
    assert!(sq_c.can_cull, "Legacy of Deathblow must set can_cull");

    // 4. PoE2 1.0 Added Attack Time: Attack Speed modifiers scale Whirling Assault's full
    //    `(1 / weapon_aps + 1.5s)` base + added attack time proportionally (NOT unscaled Total Attack Time).
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes="1"/></Tree>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Staff
Sinister Quarterstaff
Physical Damage: 300-500
Critical Hit Chance: 12%
Attacks per Second: 1.30
Implicits: 0</Item>
    <Item id="2">Rarity: RARE
Plain Gloves
Massive Mitts
Implicits: 0</Item>
    <Item id="3">Rarity: RARE
Fast Gloves
Massive Mitts
Implicits: 0
20% increased Attack Speed</Item>
    <ItemSet id="1"><Slot name="Weapon 1" itemId="1"/></ItemSet>
    <ItemSet id="2" title="Squire"><Slot name="Weapon 1" itemId="1"/><Slot name="Gloves" itemId="2"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true">
      <Gem nameSpec="Summon Squire" skillId="SquireCompanionPlayer" level="20" quality="0" enabled="true" skillMinionItemSet="2"/>
      <Gem nameSpec="Whirling Assault" skillId="WhirlingAssaultPlayer" level="20" quality="0" enabled="true"/>
    </Skill>
  </SkillSet></Skills>
  <Config activeConfigSet="1"><ConfigSet id="1"/></Config>
</PathOfBuilding2>"#;
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: Some(1),
    };
    let doc_plain = pob2_model::import(base_xml, Some(&pack), &Default::default()).expect("parse plain");
    let fast_xml = base_xml.replace(r#"Slot name="Gloves" itemId="2""#, r#"Slot name="Gloves" itemId="3""#);
    let doc_fast = pob2_model::import(&fast_xml, Some(&pack), &Default::default()).expect("parse fast");
    let snap_plain = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc_plain, &opts, FullDpsSelection::Saved);
    let snap_fast = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc_fast, &opts, FullDpsSelection::Saved);
    let wa_plain = snap_plain.base_eval.minion.as_ref().and_then(|m| m.get("WhirlingAssaultDPS")).unwrap_or(0.0);
    let wa_fast = snap_fast.base_eval.minion.as_ref().and_then(|m| m.get("WhirlingAssaultDPS")).unwrap_or(0.0);
    let ratio = wa_fast / wa_plain;
    assert!(
        (ratio - 1.20).abs() < 1e-4,
        "20% increased Attack Speed must scale PoE2 1.0 Whirling Assault (+1.5s Added Attack Time) by exact 1.20x, got {ratio:.6} (plain={wa_plain:.1}, fast={wa_fast:.1})"
    );
}

#[test]
fn poe2_1_0_1_serrated_vermin_spectre_resolves_and_evaluates() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let vermin_id = "Metadata/Monsters/NettleAnt/NettleAntMonster_";
    let tpl = cat.template(vermin_id).expect("Serrated Vermin template must be registered for 1.0.1");
    assert_eq!(tpl.name, "Serrated Vermin");
    assert_eq!(tpl.spectre_reservation, Some(32.0));
    assert!((tpl.attack_time - 0.69).abs() < 1e-9);
    assert!(tpl.base_damage_ignores_attack_speed);
    let ant = cat.template("Metadata/Monsters/NettleAnt/NettleAnt__").expect("Nettle Ant template must be registered");
    assert_eq!(ant.name, "Nettle Ant");
    // Client row: life and damage multiplier 0.7, so the same estimated Spirit discount as for
    // every other weak Spectre applies to the 38 of the undiscounted formula.
    assert_eq!(ant.spectre_reservation, Some(24.0));

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="93" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1">
    <Spectre id="Metadata/Monsters/NettleAnt/NettleAntMonster_"/>
  </Build>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes="1"/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true">
      <Gem nameSpec="Spectre: Serrated Vermin" skillId="SummonSpectrePlayer" skillMinion="Metadata/Monsters/NettleAnt/NettleAntMonster_" level="30" quality="23" enabled="true" count="1"/>
    </Skill>
  </SkillSet></Skills>
  <Config activeConfigSet="1"><ConfigSet id="1"/></Config>
</PathOfBuilding2>"#;
    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import vermin xml");
    assert!(
        !doc.diagnostics.iter().any(|d| d.code == "import.unknown_spectre"),
        "Serrated Vermin must resolve without import.unknown_spectre: {:?}",
        doc.diagnostics
    );
    let opts = Phase2Options {
        build: BuildOptions {
            
            ..Default::default()
        },
        main_socket_group: Some(1),
        main_active_skill: Some(1),
    };
    let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::Saved);
    let m = snap.base_eval.minion.as_ref().expect("Serrated Vermin minion eval");
    let dps = m.get("TotalDPS").unwrap_or(0.0);
    let speed = m.get("Speed").unwrap_or(0.0);
    let spirit_max = snap.base_eval.player.get("Spirit").unwrap_or(0.0);
    let spirit_unres = snap.base_eval.player.get("SpiritUnreserved").unwrap_or(0.0);
    let spirit_res = spirit_max - spirit_unres;
    assert!((m.actor.level - 60.0).abs() < 1e-6, "L30 Bind Spectre must be Minion Level 60, got {}", m.actor.level);
    assert!((speed - 1.0 / 0.69).abs() < 0.01, "expected ~1.449 base APS, got {speed}");
    assert!((spirit_res - 32.0).abs() < 1e-6, "expected 32 Spirit reservation for Serrated Vermin, got {spirit_res}");
    assert!(dps > 500.0, "expected substantial bare L30 Q23 Serrated Vermin DPS, got {dps}");
}

#[test]
fn poe2_1_0_1_reconciled_bases_bat_idol_verisium_weapons_lineage_supports_and_ravenous_sets() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    // 1. Enriched Amulets & Runeforged Armour fixes.
    let crimson = game.base("Enriched Crimson Amulet").expect("Enriched Crimson Amulet base");
    assert_eq!((crimson.item_type.as_str(), crimson.req_level), ("Amulet", Some(52.0)));
    assert!(crimson.implicit.as_deref().unwrap_or("").contains("Regenerate (1.5-3)%"));
    let bloodstone = game.base("Enriched Bloodstone Amulet").expect("Enriched Bloodstone Amulet base");
    assert_eq!((bloodstone.item_type.as_str(), bloodstone.req_level), ("Amulet", Some(52.0)));
    assert!(bloodstone.implicit.as_deref().unwrap_or("").contains("(5-7)% increased maximum Life"));

    let vest = game.base("Runeforged Exquisite Vest").expect("Runeforged Exquisite Vest base");
    let vest_arm = vest.armour.as_ref().expect("vest armour");
    assert_eq!((vest_arm.evasion, vest_arm.energy_shield, vest_arm.ward), (340.0, 0.0, 142.0));

    // 2. All 7 Verisium Unique Runeforged Weapon bases (covering all 8 Verisium upgrades).
    for (name, exp_type, dmg_key, exp_max, exp_crit) in [
        ("Runeforged Arced Blade", "Two Hand Sword", "PhysicalMax", 85.0, 10.0),
        ("Runeforged Piercing Crossbow", "Crossbow", "PhysicalMax", 129.0, 12.0),
        ("Runeforged Shortsword", "One Hand Sword", "PhysicalMax", 110.0, 5.0),
        ("Runeforged Sanctuary Sword", "One Hand Sword", "PhysicalMax", 95.0, 5.0),
        ("Runeforged Glass Shank", "Dagger", "ColdMax", 56.0, 15.0),
        // 25% of 27-55 rounded down, as upstream PathOfBuilding-PoE2 exports it.
        ("Runeforged Crone Knife", "Dagger", "ColdMax", 13.0, 17.0),
        ("Runeforged Bloodletting Dagger", "Dagger", "PhysicalMax", 53.0, 16.0),
    ] {
        let b = game.base(name).unwrap_or_else(|| panic!("missing Verisium base {name}"));
        assert_eq!(b.item_type, exp_type, "{name}");
        let w = b.weapon.as_ref().unwrap_or_else(|| panic!("missing weapon block on {name}"));
        if name == "Runeforged Arced Blade" {
            // Pack already defines Runeforged Arced Blade (5% crit, 86 max) or 1.0.1 override (10% crit, 85 max).
            assert!(w.damage.get(dmg_key).copied().unwrap_or(0.0) >= 85.0, "{name}: {w:?}");
        } else {
            assert_eq!(w.damage.get(dmg_key).copied(), Some(exp_max), "{name}");
            assert_eq!(w.crit_chance_base, exp_crit, "{name}");
        }
    }
    // Winter's Bite Runeforged Glass Shank converts 100% of base weapon damage to Cold (0 Physical).
    let wb = game.base("Runeforged Glass Shank").unwrap().weapon.as_ref().unwrap();
    assert_eq!(wb.damage.get("PhysicalMin"), None);
    assert_eq!((wb.damage.get("ColdMin"), wb.damage.get("ColdMax")), (Some(&30.0), Some(&56.0)));

    // 3. Bat Idol (`Limited to: 1` on Boots & Sceptre, clean parsing, duplicate triggers limit diagnostic).
    let bat_slots = game.rune("Bat Idol").expect("Bat Idol must be registered");
    assert!(bat_slots.contains_key("boots") && bat_slots.contains_key("sceptre"));
    assert_eq!(bat_slots["boots"].limit, Some(1.0));
    assert_eq!(bat_slots["boots"].limit_id.as_deref(), Some("GenericLimit1"));

    // 4. New 1.0.1 Supports (`Toxic Residue` & `Scattered Fragments`) registered in SkillCatalog.
    assert!(cat.effect("SupportToxicResiduePlayer").is_some(), "Toxic Residue effect");
    assert!(cat.effect("SupportScatteredFragmentsPlayer").is_some(), "Scattered Fragments effect");
    assert!(cat.gem("Metadata/Items/Gem/SupportGemToxicResidue").is_some(), "Toxic Residue gem");
    assert!(cat.gem("Metadata/Items/Gems/SupportGemScatteredFragments").is_some(), "Scattered Fragments gem");

    // 5. End-to-end build eval: Enriched Bloodstone Amulet + Bat Idol (Boots + Sceptre duplicate -> Limit:1)
    //    + Innocence's Ambition (added Fire vs Ignited, CannotIgnite, 0 unmapped stats)
    //    + Sin's Lament (added Cold vs Frozen, CannotFreeze, 0 unmapped stats)
    //    + Ravenous Swarm (`ReserveInAllSets`: reserves 40 Spirit in BOTH Weapon Set 1 and Weapon Set 2!).
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="85" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes="1"/></Tree>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Bloodstone Test
Enriched Bloodstone Amulet
Implicits: 1
7% increased maximum Life
+100 to Spirit
+150 to all Attributes</Item>
    <Item id="2">Rarity: RARE
Bat Boots
Lattice Sandals
Sockets: S
Rune: Bat Idol
Implicits: 0</Item>
    <Item id="3">Rarity: RARE
Bat Sceptre
Omen Sceptre
Sockets: S
Rune: Bat Idol
Implicits: 0</Item>
    <Item id="4">Rarity: RARE
Swap Sword
Runeforged Sanctuary Sword
Implicits: 0</Item>
    <ItemSet id="1" weaponSet="1">
      <Slot name="Amulet" itemId="1"/>
      <Slot name="Boots" itemId="2"/>
      <Slot name="Weapon 1" itemId="3"/>
      <Slot name="Weapon 1 Swap" itemId="4"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" nameSpec="Spark" skillId="SparkPlayer" level="20" quality="0"/>
      <Gem enabled="true" nameSpec="Innocence's Ambition" skillId="SupportFlamepiercePlayer" level="1" quality="0"/>
      <Gem enabled="true" nameSpec="Sin's Lament" skillId="SupportFreezeforkPlayer" level="1" quality="0"/>
    </Skill>
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="false">
      <Gem enabled="true" nameSpec="Ravenous Swarm" skillId="RavenousSwarmPlayer" level="18" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Config activeConfigSet="1"><ConfigSet id="1"/></Config>
</PathOfBuilding2>"#;
    let doc = pob2_model::import(xml, Some(&pack), &Default::default()).expect("import 1.0.1 xml");
    let eval_with = |ws: u8, enemy_ignited: bool, enemy_frozen: bool| {
        let overrides = pob2_calc::config::ConfigOverrides::default()
            .set("conditionEnemyIgnited", pob2_model::ConfigValue::Bool(enemy_ignited))
            .set("conditionEnemyFrozen", pob2_model::ConfigValue::Bool(enemy_frozen));
        let opts = Phase2Options {
            build: BuildOptions {
                overrides,
                weapon_set: Some(ws),
                
                ..Default::default()
            },
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let base_snap = eval_with(1, false, false);
    let cond_snap = eval_with(1, true, true);
    let ws2_snap = eval_with(2, false, false);

    // Zero unparsed lines from Enriched Bloodstone Amulet, Bat Idol, or Runeforged Sanctuary Sword.
    let unparsed: Vec<_> = base_snap.base_eval.diagnostics.iter().filter(|d| d.code == "parse.unparsed_line").collect();
    assert!(unparsed.is_empty(), "expected zero unparsed_line diagnostics, got {unparsed:?}");

    // Duplicate Bat Idol across Boots + Sceptre triggers `item.augment_limit_exceeded`.
    assert!(
        base_snap.base_eval.diagnostics.iter().any(|d| d.code == "item.augment_limit_exceeded" && d.subject == "Bat Idol"),
        "duplicate Bat Idol (Limited to: 1) must emit item.augment_limit_exceeded: {:?}",
        base_snap.base_eval.diagnostics
    );

    // Innocence's Ambition & Sin's Lament add 20-30 Fire (when Ignited) + 40-60 Cold (when Frozen)
    // and emit zero unmapped stats for their flamepierce_/freezefork_ keys.
    let unmapped_101: Vec<_> = cond_snap
        .base_eval
        .diagnostics
        .iter()
        .filter(|d| d.code == "skill.unmapped_stat" && format!("{:?}", d.data).contains("flamepierce") || format!("{:?}", d.data).contains("freezefork"))
        .collect();
    assert!(unmapped_101.is_empty(), "Innocence's Ambition / Sin's Lament must have zero unmapped stats: {unmapped_101:?}");
    let fire_base = base_snap.base_eval.offence.output.get("FireMin").unwrap_or(0.0);
    let fire_cond = cond_snap.base_eval.offence.output.get("FireMin").unwrap_or(0.0);
    let cold_base = base_snap.base_eval.offence.output.get("ColdMin").unwrap_or(0.0);
    let cold_cond = cond_snap.base_eval.offence.output.get("ColdMin").unwrap_or(0.0);
    assert!(fire_cond > fire_base + 9.0, "Innocence's Ambition must add FireMin when enemy Ignited (scaled by Spark damage eff): {fire_base} -> {fire_cond}");
    assert!(cold_cond > cold_base + 18.0, "Sin's Lament must add ColdMin when enemy Frozen (scaled by Spark damage eff): {cold_base} -> {cold_cond}");

    // Ravenous Swarm (`ReserveInAllSets`) reserves 40 Spirit on BOTH Weapon Set 1 and Weapon Set 2!
    let sp_res_ws1 = base_snap.base_eval.player.get("SpiritReserved").unwrap_or(0.0);
    let sp_res_ws2 = ws2_snap.base_eval.player.get("SpiritReserved").unwrap_or(0.0);
    assert!(sp_res_ws1 >= 30.0, "Ravenous Swarm must reserve Spirit on WS1, got {sp_res_ws1}");
    assert!((sp_res_ws2 - sp_res_ws1).abs() < 1e-6, "Ravenous Swarm (ReserveInAllSets) must reserve identical Spirit on WS2 ({sp_res_ws2}) as WS1 ({sp_res_ws1})");
}

/// Regression (Wave 1 Calc Accuracy Fixes):
/// 1. Enduring Legacy weapon-set gating, strongest-wins when `bannerPlanted` is also ticked, and
///    `BannerLifeRegenPercent` (`Inspiring Leader`) scaling on player and minions.
/// 2. `NearbyAlly` auto-bridging when `MinionPresenceCount > 0` (and explicit config override).
/// 3. `ManaBeforeLifeIfManaExceedsLife` (`Harmony Within`, strictly hit-gated, never DoT),
///    `ElectrocuteImmune` (`ElectrocuteAvoidChance == 100`), `TotemLifeRegenPercent` (`TotemLifeRegen`).
/// 4. `CanNotUseBody` (`The Bringer of Rain`) and `CanNotUseOtherRings` (`Thief's Torment`) slot disablers.
/// 5. Support sweep for Spectres checks summoned minion `skill_list` sub-skills' skill types.
#[test]
fn wave1_calc_accuracy_enduring_legacy_nearby_ally_mods_disablers_and_spectre_sweeps() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let eval_opts = |ws: Option<u8>, overrides: pob2_calc::config::ConfigOverrides, main: u32| Phase2Options {
        build: BuildOptions {
            weapon_set: ws,
            overrides,
            
            ..Default::default()
        },
        main_socket_group: Some(main),
        main_active_skill: Some(1),
    };

    // --- 1. Enduring Legacy: WS-gated, strongest-wins when planted, and BannerLifeRegenPercent ---
    let el_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
The Fallen Formation
Lamellar Mail
Implicits: 0
Grants Skill: Level 14 Enduring Legacy
+60 to Spirit</Item>
    <Item id="2">Rarity: RARE
Aura Sceptre
Omen Sceptre
Implicits: 0
+200 to all Attributes
Aura Skills have 40% increased Magnitudes</Item>
    <ItemSet id="1">
      <Slot name="Body Armour" itemId="1"/>
      <Slot name="Weapon 1" itemId="2"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSkeletonMelee" skillId="SummonSkeletonMeleePlayer" nameSpec="Skeletal Reaver" level="18" quality="0"/>
    </Skill>
    <Skill enabled="true" slot="Body Armour" source="Item:1:The Fallen Formation, Lamellar Mail" mainActiveSkill="1" set1="true" set2="false">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemEnduringLegacyReservation" skillId="EnduringLegacyReservationPlayer" nameSpec="Enduring Legacy" level="14" quality="0"/>
      <Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="15" quality="0"/>
    </Skill><Skill enabled="true" mainActiveSkill="1" set1="true" set2="false"><Gem enabled="true" gemId="Metadata/Items/Gem/SkillGemWarBanner" skillId="WarBannerReservationPlayer" nameSpec="War Banner" level="15" quality="0"/></Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986,59779,42350,61438,28510,45969,25374,53589,48670,51299,35265,31903,37258,28304,21762,28175,48026,20842,4661"/></Tree>
</PathOfBuilding2>"#;
    let el_doc = pob2_model::import(el_xml, Some(&pack), &Default::default()).unwrap();
    let mut ov_el = pob2_calc::config::ConfigOverrides::default();
    ov_el.extra_custom_lines.push("Banners also grant 3% of Life Regenerated per second to affected targets".into());
    let ws1_el = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &el_doc, &eval_opts(Some(1), ov_el.clone(), 1), FullDpsSelection::None);
    let mut ov_planted = ov_el.clone();
    ov_planted = ov_planted.set("bannerPlanted", pob2_model::ConfigValue::Bool(true));
    let ws1_planted = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &el_doc, &eval_opts(Some(1), ov_planted, 1), FullDpsSelection::None);
    let ws2_off = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &el_doc, &eval_opts(Some(2), ov_el, 1), FullDpsSelection::None);

    let fire_el = ws1_el.base_eval.player.get("FireResist").unwrap_or(-999.0);
    let fire_planted = ws1_planted.base_eval.player.get("FireResist").unwrap_or(-999.0);
    let fire_ws2 = ws2_off.base_eval.player.get("FireResist").unwrap_or(-999.0);
    assert!(fire_el > fire_ws2 + 10.0, "EL banner active on WS1 (+15% res) must not leak into WS2 where EL is disabled: ws1={fire_el}, ws2={fire_ws2}");
    assert!(fire_planted > fire_el + 15.0, "Strongest-wins: planted banner (1.40x -> +35%) must beat L14 Enduring Legacy (0.616x -> +15%): el={fire_el}, planted={fire_planted}");
    let regen_ws1 = ws1_el.base_eval.player.get("LifeRegenRecovery").unwrap_or(0.0);
    let regen_ws2 = ws2_off.base_eval.player.get("LifeRegenRecovery").unwrap_or(0.0);
    assert!(regen_ws1 > regen_ws2 + 5.0, "BannerLifeRegenPercent must grant player life regen when banner active: ws1={regen_ws1}, ws2={regen_ws2}");

    // --- 2. NearbyAlly auto-bridging from MinionPresenceCount (and explicit config override) ---
    let mut ov_ally = pob2_calc::config::ConfigOverrides::default();
    ov_ally.extra_custom_lines.push("+40% to Fire Resistance while you have an Ally in your Presence".into());
    let ally_auto = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &el_doc, &eval_opts(Some(2), ov_ally.clone(), 1), FullDpsSelection::None);
    let ov_ally_zero = ov_ally.set("multiplierNearbyAlly", pob2_model::ConfigValue::Number(0.0));
    let ally_override_zero = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &el_doc, &eval_opts(Some(2), ov_ally_zero, 1), FullDpsSelection::None);
    let fire_auto = ally_auto.base_eval.player.get("FireResist").unwrap_or(-999.0);
    let fire_override = ally_override_zero.base_eval.player.get("FireResist").unwrap_or(-999.0);
    assert!((fire_auto - (fire_override + 40.0)).abs() < 0.01, "NearbyAlly auto-bridging must grant +40% Fire Res when minions present and respect explicit 0 override: auto={fire_auto}, override0={fire_override}");

    // --- 3. Harmony Within (hit-only, Mana > Life), ElectrocuteImmune, TotemLifeRegen ---
    let util_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Warrior" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem enabled="true" nameSpec="Dark Effigy" level="18" quality="0"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>"#;
    let util_doc = pob2_model::import(util_xml, Some(&pack), &Default::default()).unwrap();
    let mut ov_base = pob2_calc::config::ConfigOverrides::default();
    ov_base.extra_custom_lines.push("+3000 to maximum Mana".into());
    let snap_base = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &util_doc, &eval_opts(None, ov_base.clone(), 1), FullDpsSelection::None);

    let mut ov_hw = ov_base.clone();
    ov_hw.extra_custom_lines.push("Hit damage is taken from Mana before Life if your current Mana is higher than your current Life".into());
    ov_hw.extra_custom_lines.push("You cannot be Electrocuted".into());
    ov_hw.extra_custom_lines.push("Totems regenerate 5% of maximum Life per second".into());
    let snap_hw = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &util_doc, &eval_opts(None, ov_hw, 1), FullDpsSelection::None);

    let max_hit_base = snap_base.base_eval.player.get("PhysicalMaximumHitTaken").unwrap_or(0.0);
    let max_hit_hw = snap_hw.base_eval.player.get("PhysicalMaximumHitTaken").unwrap_or(0.0);
    let dot_ehp_base = snap_base.base_eval.player.get("PhysicalDotEHP").unwrap_or(0.0);
    let dot_ehp_hw = snap_hw.base_eval.player.get("PhysicalDotEHP").unwrap_or(0.0);
    assert!(max_hit_hw > max_hit_base + 1000.0, "Harmony Within must increase hit pool when Mana > Life: {max_hit_base} -> {max_hit_hw}");
    assert!((dot_ehp_hw - dot_ehp_base).abs() < 1e-3, "Harmony Within must NOT affect DoT pool: {dot_ehp_base} -> {dot_ehp_hw}");
    assert_eq!(snap_hw.base_eval.player.get("ElectrocuteAvoidChance"), Some(100.0), "ElectrocuteImmune must set ElectrocuteAvoidChance = 100");
    let totem_regen = snap_hw.base_eval.offence.output.get("TotemLifeRegen").unwrap_or(0.0);
    let totem_life = snap_hw.base_eval.offence.output.get("TotemLife");
    let totem_pct = snap_hw.base_eval.offence.output.get("TotemLifeRegenPercent");
    let ms = &snap_hw.base_eval.main_skill;
    assert!(totem_regen > 0.0, "TotemLifeRegenPercent must emit positive TotemLifeRegen, got {totem_regen} (TotemLife={totem_life:?}, pct={totem_pct:?}, main={ms:?})");

    // When Mana <= Life, Harmony Within must have zero effect on hit pool!
    let mut ov_low_mana_base = pob2_calc::config::ConfigOverrides::default();
    ov_low_mana_base.extra_custom_lines.push("+5000 to maximum Life".into());
    let mut ov_low_mana_hw = ov_low_mana_base.clone();
    ov_low_mana_hw.extra_custom_lines.push("Hit damage is taken from Mana before Life if your current Mana is higher than your current Life".into());
    let s_lm_base = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &util_doc, &eval_opts(None, ov_low_mana_base, 1), FullDpsSelection::None);
    let s_lm_hw = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &util_doc, &eval_opts(None, ov_low_mana_hw, 1), FullDpsSelection::None);
    assert!((s_lm_hw.base_eval.player.get("PhysicalMaximumHitTaken").unwrap_or(0.0) - s_lm_base.base_eval.player.get("PhysicalMaximumHitTaken").unwrap_or(0.0)).abs() < 1e-3, "Harmony Within must be inert when Mana <= Life");

    // --- 4. CanNotUseBody (The Bringer of Rain) and CanNotUseOtherRings (Thief's Torment) ---
    let disabler_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Warrior" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: UNIQUE
The Bringer of Rain
Decorated Helm
Implicits: 0
Cannot use Body Armour
+100 to maximum Life</Item>
    <Item id="2">Rarity: RARE
Test Chest
Lamellar Mail
Implicits: 0
+500 to maximum Life</Item>
    <Item id="3">Rarity: UNIQUE
Thief's Torment
Emerald Ring
Implicits: 0
Can't use other Rings
+20 to all Elemental Resistances</Item>
    <Item id="4">Rarity: RARE
Blocked Ring
Ruby Ring
Implicits: 0
+40% to Fire Resistance
+250 to maximum Life</Item>
    <ItemSet id="1">
      <Slot name="Helmet" itemId="1"/>
      <Slot name="Body Armour" itemId="2"/>
      <Slot name="Ring 1" itemId="3"/>
      <Slot name="Ring 2" itemId="4"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1"><Gem enabled="true" nameSpec="Spark" level="10" quality="0"/></Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>"#;
    let dis_doc = pob2_model::import(disabler_xml, Some(&pack), &Default::default()).unwrap();
    let dis_snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &dis_doc, &eval_opts(None, Default::default(), 1), FullDpsSelection::None);
    let eq_items = &dis_snap.sets[0].equipment.items;
    assert!(eq_items.iter().any(|s| s.slot == "Helmet"), "The Bringer of Rain must remain equipped");
    assert!(!eq_items.iter().any(|s| s.slot == "Body Armour"), "CanNotUseBody must disable Body Armour");
    assert!(eq_items.iter().any(|s| s.slot == "Ring 1"), "Thief's Torment in Ring 1 must remain equipped");
    assert!(!eq_items.iter().any(|s| s.slot == "Ring 2"), "CanNotUseOtherRings must disable Ring 2");

    // --- 5. Spectre support_pool inspects summoned minion skill_list sub-skills ---
    let spectre_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemSummonSpectre" skillId="SummonSpectrePlayer" nameSpec="Summon Spectre" level="18" quality="0" skillMinion="Metadata/Monsters/VaalGuard/VaalGuardGrenadier"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>"#;
    let spec_doc = pob2_model::import(spectre_xml, Some(&pack), &Default::default()).unwrap();
    let spec_snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &spec_doc, &eval_opts(None, Default::default(), 1), FullDpsSelection::None);
    let eng = pob2_calc::overlay::Engine { pack: &pack, game: &game, parser: &parser, tree: &tree, cat: &cat };
    let pool = pob2_calc::sweep::support_pool(&eng, &spec_snap, 1, None).expect("spectre support pool");
    assert!(!pool.names.is_empty(), "Spectre support_pool must find eligible supports");
    assert!(
        pool.names.iter().any(|n| n.contains("Brutality") || n.contains("Martial Tempo") || n.contains("Feeding Frenzy") || n.contains("Minion")),
        "Spectre support_pool must include valid attack/minion supports: {:?}",
        &pool.names[..pool.names.len().min(15)]
    );
}

/// Regression: PoE2 1.0 `Mageblood` (`Utility Belt`) expands each distinct `Legacy of <Flask>`
/// once and scales every active Legacy by `1 + duplicates * (MagesLegacyEffect / 100)` with PoE2
/// integer flooring (no double-counting duplicates).
#[test]
fn poe2_1_0_mageblood_legacies_and_duplicate_scaling() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("embedded config rules present");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");

    let eval_belt = |lines: &str, extra_config: &str| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" targetVersion="0_1" className="Duelist" ascendClassName="None" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">
Rarity: UNIQUE
Mageblood
Utility Belt
Item Level: 82
Implicits: 2
Has 2 Charm Slots
20% of Flask Recovery applied Instantly
{lines}
    </Item>
    <ItemSet id="1"><Slot name="Belt" itemId="1"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1"><Gem enabled="true" nameSpec="Spark" level="10" quality="0"/></Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="0" nodes=""/></Tree>
  <Config activeConfigSet="1"><ConfigSet id="1">{extra_config}</ConfigSet></Config>
</PathOfBuilding2>"#
        );
        let doc = pob2_model::import(&xml, Some(&pack), &Default::default()).unwrap();
        let opts = Phase2Options {
            build: BuildOptions::default(),
            main_socket_group: Some(1),
            main_active_skill: Some(1),
        };
        BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None)
    };

    let num = |snap: &BaseSnapshot, k: &str| snap.base_eval.player.get(k).unwrap_or(0.0);

    // Baseline bare character (no Mageblood)
    let bare = eval_belt("", "");
    let bare_fire = num(&bare, "FireResist");
    let bare_chaos = num(&bare, "ChaosResist");
    let bare_regen = num(&bare, "LifeRegenRecovery");

    // 1. 0 duplicates: Gold (45% IIR) + Bismuth (+45% EleRes) + Granite (+2000 Arm) + Basalt (150% inc Arm)
    //    scale = 1.0 => IIR = 45, Armour = 2000 * (1 + 1.50) = 5000, EleRes += 45
    let r0 = eval_belt(
        "All Mage's Legacies have 50% increased effect per duplicate Mage's Legacy you have\n\
         Legacy of Gold\nLegacy of Bismuth\nLegacy of Granite\nLegacy of Basalt",
        "",
    );
    assert!((num(&r0, "LootRarity") - 45.0).abs() < 1e-6, "0 dup Gold must give 45% IIR, got {}", num(&r0, "LootRarity"));
    assert!((num(&r0, "Armour") - 5000.0).abs() < 1e-6, "0 dup Granite+Basalt must give 5000 Armour, got {}", num(&r0, "Armour"));
    assert!((num(&r0, "FireResist") - (bare_fire + 45.0)).abs() < 1e-6, "0 dup Bismuth must give +45 FireRes");

    // 2. 1 duplicate @ 50%: 2x Gold + Bismuth + Granite
    //    scale = 1.50 => Gold = floor(45*1.5)=67 (NOT 90!), Bismuth = +67, Granite = +3000
    let r1 = eval_belt(
        "All Mage's Legacies have 50% increased effect per duplicate Mage's Legacy you have\n\
         Legacy of Gold\nLegacy of Gold\nLegacy of Bismuth\nLegacy of Granite",
        "",
    );
    assert!((num(&r1, "LootRarity") - 67.0).abs() < 1e-6, "1 dup @ 50% 2x Gold must give 67% IIR, got {}", num(&r1, "LootRarity"));
    assert!((num(&r1, "Armour") - 3000.0).abs() < 1e-6, "1 dup @ 50% Granite must give 3000 Armour, got {}", num(&r1, "Armour"));
    assert!((num(&r1, "ColdResist") - (bare_fire + 67.0)).abs() < 1e-6, "1 dup @ 50% Bismuth must give +67 ColdRes");

    // 3. 2 duplicates @ 44%: 2x Gold + 2x Ruby => scale = 1.88
    //    Gold = floor(45*1.88)=84, Ruby = +floor(60*1.88)=+112 FireRes & +floor(5*1.88)=+9 Max FireRes (84% cap)
    let r2 = eval_belt(
        "All Mage's Legacies have 44% increased effect per duplicate Mage's Legacy you have\n\
         +50% to Fire Resistance\n\
         Legacy of Gold\nLegacy of Gold\nLegacy of Ruby\nLegacy of Ruby",
        "",
    );
    assert!((num(&r2, "LootRarity") - 84.0).abs() < 1e-6, "2 dup @ 44% Gold must give 84% IIR, got {}", num(&r2, "LootRarity"));
    assert!((num(&r2, "FireResist") - 84.0).abs() < 1e-6, "2 dup @ 44% Ruby must raise FireResist cap to 84%, got {}", num(&r2, "FireResist"));

    // 4. Amethyst (+45 Chaos), Quicksilver (30% MS), Sulphur (Consecrated Ground while Stationary)
    let r3 = eval_belt(
        "All Mage's Legacies have 50% increased effect per duplicate Mage's Legacy you have\n\
         Legacy of Amethyst\nLegacy of Quicksilver\nLegacy of Sulphur\nLegacy of Silver",
        r#"<Input name="conditionStationary" number="1"/>"#,
    );
    assert!((num(&r3, "ChaosResist") - (bare_chaos + 45.0)).abs() < 1e-6, "Amethyst must give +45 ChaosRes");
    assert!((num(&r3, "EffectiveMovementSpeedMod") - 1.30).abs() < 0.01, "Quicksilver must give 30% MS, got {}", num(&r3, "EffectiveMovementSpeedMod"));
    assert!(num(&r3, "LifeRegenRecovery") > bare_regen, "Sulphur while Stationary must grant Consecrated Ground LifeRegen");

    // 5. PoE2 1.0.1 Subjugation Exposure cap: 2% per 1000 Armour, capped at 50% (25k Armour, not 40k).
    let subj_stat = "support_tempered_valour_banner_applies_%_elemental_exposure_per_1000_armour";
    let subj_entry = cat
        .effect("SupportRefractionPlayerThree")
        .and_then(|e| e.stat_sets.first())
        .and_then(|ss| cat.stat_map(ss, subj_stat))
        .expect("Subjugation stat_map entry");
    let mut found_cap = false;
    fn check_cap(e: &pob2_calc::gem::StatMapEntry, found: &mut bool) {
        for item in &e.items {
            match item {
                pob2_calc::gem::StatMapItem::Mod(m) => {
                    for t in &m.tags {
                        if t.kind == Some(pob2_mods::TagKind::PerStat) && t.str("stat") == Some("Armour") {
                            let lim = t.num("limit").expect("Subjugation PerStat Armour limit");
                            if t.flag("limitTotal") {
                                assert!(lim.abs() <= 50.0 + 1e-6, "Subjugation limitTotal must be <= 50, got {lim}");
                            } else {
                                assert!(lim <= 25.0 + 1e-6, "Subjugation PerStat count limit must be <= 25 (50% exposure), got {lim}");
                            }
                            *found = true;
                        }
                    }
                }
                pob2_calc::gem::StatMapItem::Group(g) => check_cap(g, found),
            }
        }
    }
    check_cap(subj_entry, &mut found_cap);
    assert!(found_cap, "Subjugation PerStat Armour cap must be present");
}

/// Regression (PoE2 1.0.1): Player-side `+X to Level of all <Attack/Melee/Whirling Assault> Skills`
/// (e.g. `Prism of Belief` Diamond or player Amulet `+Melee Skills`) does NOT apply to attack gems
/// socketed inside `Summon Squire` — only the gem's own level/corruption and Squire's own equipment
/// scale Squire's socketed skills.
#[test]
fn poe2_1_0_1_player_prism_of_belief_does_not_scale_squire_socketed_skills() {
    let pack = open_1_0_pack();
    let rules = pack.embedded_parser_rules().expect("read embedded parser rules").expect("embedded parser rules present");
    let parser = ModParser::from_rules_bytes(rules).unwrap().with_poe2_extensions(true);
    let cfg_rules = pack.embedded_config_rules().expect("read config rules").expect("config rules");
    let game = GameData::from_pack(&pack).expect("game data").with_config_rules_bytes(cfg_rules).expect("config rules");
    let tree = TreeData::new(&pack, "1_0", &parser).expect("1_0 tree");
    let cat = SkillCatalog::from_pack(&pack).expect("catalog");
    let opts = Phase2Options { build: BuildOptions::default(), main_socket_group: Some(1), main_active_skill: Some(1) };

    let mk = |extra_player_mod: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="97" targetVersion="0_1" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Test Amulet
Stellar Amulet
Implicits: 0
+20 to Strength
{extra_player_mod}</Item>
    <Item id="2">Rarity: RARE
Squire Staff
Gothic Quarterstaff
Physical Damage: 300-500
Critical Hit Chance: 10%
Attacks per Second: 1.50
Implicits: 0
+80 to Dexterity
+80 to Intelligence</Item>
    <ItemSet id="1"><Slot name="Amulet" itemId="1"/></ItemSet>
    <ItemSet id="2" title="Squire"><Slot name="Weapon 1" itemId="2"/></ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1" set1="true" set2="true">
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemAscendancySquireCompanion" skillId="SquireCompanionPlayer" nameSpec="Summon Squire" level="20" quality="0"/>
      <Gem enabled="true" gemId="Metadata/Items/Gems/SkillGemWhirlingAssault" skillId="WhirlingAssaultPlayer" nameSpec="Whirling Assault" level="20" quality="20"/>
    </Skill>
  </SkillSet></Skills>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="50986,52006"/></Tree>
</PathOfBuilding2>"#
        )
    };
    let eval_dps = |extra: &str| -> f64 {
        let doc = pob2_model::import(&mk(extra), Some(&pack), &Default::default()).expect("import");
        let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
        snap.base_eval.minion.as_ref().expect("squire").get("CombinedDPS").unwrap_or(0.0)
    };
    let base_dps = eval_dps("");
    let prism_dps = eval_dps("+3 to Level of all Whirling Assault Skills");
    let melee_dps = eval_dps("+3 to Level of all Melee Skills");
    assert!(base_dps > 100.0, "expected positive baseline Squire DPS, got {base_dps}");
    assert!(
        (prism_dps - base_dps).abs() < 1e-6,
        "player Prism of Belief (+3 Whirling Assault) must NOT scale Squire's Whirling Assault (base={base_dps}, got={prism_dps})"
    );
    assert!(
        (melee_dps - base_dps).abs() < 1e-6,
        "player +3 Melee Skills must NOT scale Squire's Whirling Assault (base={base_dps}, got={melee_dps})"
    );
}
