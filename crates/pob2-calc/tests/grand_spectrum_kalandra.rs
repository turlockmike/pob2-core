//! Regression tests for:
//! 1. `Grand Spectrum` jewel multiplier (`GrandSpectrum`) population, stacking math, cap, and
//!    plain-jewel snapshot cache exclusion.
//! 2. `Kalandra's Touch` mirroring of opposite-ring Affinity tags (`AffinityItem<tag>`) and
//!    `<Element>ResistModItem` counts.

mod common;

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, OnceLock};

use pob2_calc::fulldps::FullDpsSelection;
use pob2_calc::gem::SkillCatalog;
use pob2_calc::{whatif, BaseSnapshot, BuildOptions, Engine, OverlayEdit, Phase2Options, WhatifOptions};
use pob2_model::{import, BuildDoc, ImportOptions};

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

fn engine() -> Engine<'static> {
    Engine { pack: common::pack(), game: common::game(), parser: parser(), tree: common::tree_data(), cat: skill_catalog() }
}

const ARC_GROUP: &str = r#"<Skill enabled="true" label="" mainActiveSkill="1" includeInFullDPS="false" set1="true" set2="true"><Gem enabled="true" enableGlobal1="true" enableGlobal2="true" count="1" gemId="Metadata/Items/Gems/SkillGemArc" skillId="ArcPlayer" nameSpec="Arc" level="20" quality="0" corrupted="false" corruptLevel="0"/></Skill>"#;

const GRAND_SPECTRUM_RUBY: &str = "Rarity: UNIQUE\nGrand Spectrum\nRuby\nLimited to: 3\nImplicits: 0\n{tags:resource,life}2% increased Maximum Life per socketed Grand Spectrum";
const GRAND_SPECTRUM_RUBY_NO_LIMIT: &str = "Rarity: UNIQUE\nGrand Spectrum\nRuby\nImplicits: 0\n{tags:resource,life}2% increased Maximum Life per socketed Grand Spectrum";
const GRAND_SPECTRUM_EMERALD: &str = "Rarity: UNIQUE\nGrand Spectrum\nEmerald\nLimited to: 3\nImplicits: 0\n2% increased Spirit per socketed Grand Spectrum";
const GRAND_SPECTRUM_SAPPHIRE: &str = "Rarity: UNIQUE\nGrand Spectrum\nSapphire\nLimited to: 3\nImplicits: 0\n{tags:elemental,fire,cold,lightning,resistance}+6% to all Elemental Resistances per socketed Grand Spectrum";
const KALANDRAS_TOUCH: &str = "Rarity: UNIQUE\nKalandra's Touch\nRing\nMirrored\nImplicits: 0\nReflects your other Ring";

/// Find `count` jewel sockets reachable from `class` start without traversing through other jewel
/// sockets or keystones, returning `(socket_hashes, allocated_node_hashes_for_prefix)`.
fn connected_jewel_sockets(class: &str, count: usize) -> (Vec<u32>, Vec<Vec<u32>>) {
    let g = &common::tree_data().ctx.graph;
    let start = g.class(class).expect("class exists").start.expect("class start");
    let mut parent = vec![u32::MAX; g.len()];
    let mut seen = vec![false; g.len()];
    let mut q = VecDeque::new();
    seen[start as usize] = true;
    q.push_back(start);

    let mut sockets = Vec::new();
    while let Some(u) = q.pop_front() {
        let nu = g.node(u);
        if nu.ntype == pob2_tree::NodeType::Socket {
            sockets.push(u);
            if sockets.len() == count {
                break;
            }
            continue;
        }
        for &v in g.neighbours(u) {
            if seen[v as usize] {
                continue;
            }
            let nv = g.node(v);
            if nv.asc != 0 || nv.ntype.is_start() || nv.ntype == pob2_tree::NodeType::Keystone {
                continue;
            }
            seen[v as usize] = true;
            parent[v as usize] = u;
            q.push_back(v);
        }
    }
    assert_eq!(sockets.len(), count, "expected {count} reachable jewel sockets for {class}");

    let mut paths = Vec::with_capacity(count);
    for &sock in &sockets {
        let mut path = Vec::new();
        let mut cur = sock;
        while cur != start && cur != u32::MAX {
            path.push(g.hash(cur));
            cur = parent[cur as usize];
        }
        paths.push(path);
    }
    let hashes: Vec<u32> = sockets.iter().map(|&idx| g.hash(idx)).collect();
    (hashes, paths)
}

fn alloc_union(paths: &[Vec<u32>]) -> Vec<u32> {
    let set: BTreeSet<u32> = paths.iter().flat_map(|p| p.iter().copied()).collect();
    set.into_iter().collect()
}

fn build_doc(class: &str, items: &[(&str, &str)], alloc_nodes: &[u32], sockets: &[(u32, &str)], custom: &str) -> BuildDoc {
    let mut item_xml = String::new();
    let mut slot_xml = String::new();
    let mut socket_xml = String::new();
    let mut next_id = 1u32;
    for (text, slot) in items {
        item_xml.push_str(&format!("<Item id=\"{next_id}\">\n{text}\n</Item>"));
        slot_xml.push_str(&format!(r#"<Slot name="{slot}" itemId="{next_id}"/>"#));
        next_id += 1;
    }
    for (node_id, text) in sockets {
        item_xml.push_str(&format!("<Item id=\"{next_id}\">\n{text}\n</Item>"));
        socket_xml.push_str(&format!(r#"<Socket nodeId="{node_id}" itemId="{next_id}"/>"#));
        next_id += 1;
    }
    let nodes_csv: String = alloc_nodes.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let class_id = common::tree_data().ctx.graph.class(class).expect("class").integer_id;
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
<Build level="90" className="{class}" ascendClassName="None" mainSocketGroup="1" targetVersion="0_1"/>
<Skills activeSkillSet="1" defaultGemLevel="normalMaximum" defaultGemQuality="0"><SkillSet id="1">{ARC_GROUP}</SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="{class_id}" ascendClassId="0" nodes="{nodes_csv}" masteryEffects=""><Sockets>{socket_xml}</Sockets></Spec></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false">{item_xml}<ItemSet id="1" useSecondWeaponSet="false">{slot_xml}</ItemSet></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"><CustomModifierBlock enabled="true" title="Default">{custom}</CustomModifierBlock></ConfigSet></Config>
</PathOfBuilding2>"#
    );
    import(&xml, Some(common::pack()), &ImportOptions::default()).expect("hand-built XML imports")
}

fn snap_of(doc: &BuildDoc) -> Arc<BaseSnapshot> {
    let eng = engine();
    let opts = Phase2Options { build: BuildOptions::default(), main_socket_group: Some(1), main_active_skill: None };
    BaseSnapshot::build(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, doc, &opts, FullDpsSelection::None)
}

fn eq(sn: &BaseSnapshot) -> &pob2_calc::equipment::EquipmentState {
    &sn.sets[0].equipment
}

fn out(sn: &BaseSnapshot, k: &str) -> f64 {
    sn.base_eval.output(k).unwrap_or_else(|| panic!("missing output {k}"))
}

#[test]
fn grand_spectrum_ruby_stacks_quadratically_and_respects_cap() {
    let (s, paths) = connected_jewel_sockets("Sorceress", 4);
    let alloc3 = alloc_union(&paths[..3]);
    let alloc4 = alloc_union(&paths[..4]);
    let alloc_unalloc_third: Vec<u32> = alloc3.iter().copied().filter(|&n| n != s[2]).collect();
    let run = |alloc: &[u32], jewels: &[(u32, &str)]| snap_of(&build_doc("Sorceress", &[], alloc, jewels, ""));

    let sn0 = run(&alloc3, &[]);
    let sn1 = run(&alloc3, &[(s[0], GRAND_SPECTRUM_RUBY)]);
    let sn2 = run(&alloc3, &[(s[0], GRAND_SPECTRUM_RUBY), (s[1], GRAND_SPECTRUM_RUBY)]);
    let sn3 = run(&alloc3, &[(s[0], GRAND_SPECTRUM_RUBY), (s[1], GRAND_SPECTRUM_RUBY), (s[2], GRAND_SPECTRUM_RUBY)]);

    assert_eq!(eq(&sn0).multipliers.get("GrandSpectrum").copied().unwrap_or(0.0), 0.0);
    assert_eq!(eq(&sn1).multipliers.get("GrandSpectrum").copied(), Some(1.0));
    assert_eq!(eq(&sn2).multipliers.get("GrandSpectrum").copied(), Some(2.0));
    assert_eq!(eq(&sn3).multipliers.get("GrandSpectrum").copied(), Some(3.0));

    let base_life = out(&sn0, "Life");
    assert!((out(&sn1, "Life") / base_life - 1.02).abs() < 1e-3, "1x Ruby Grand Spectrum should give +2% Life: {} vs {}", out(&sn1, "Life"), base_life * 1.02);
    assert!((out(&sn2, "Life") / base_life - 1.08).abs() < 1e-3, "2x Ruby Grand Spectrum should give +8% Life: {} vs {}", out(&sn2, "Life"), base_life * 1.08);
    assert!((out(&sn3, "Life") / base_life - 1.18).abs() < 1e-3, "3x Ruby Grand Spectrum should give +18% Life (3 x 6%): {} vs {}", out(&sn3, "Life"), base_life * 1.18);

    // 4th Grand Spectrum is capped at 3 both with and without an explicit `Limited to: 3` line.
    let sn3_on_alloc4 = run(&alloc4, &[(s[0], GRAND_SPECTRUM_RUBY), (s[1], GRAND_SPECTRUM_RUBY), (s[2], GRAND_SPECTRUM_RUBY)]);
    for (label, text) in [("explicit limit", GRAND_SPECTRUM_RUBY), ("implicit limit", GRAND_SPECTRUM_RUBY_NO_LIMIT)] {
        let sn4 = run(&alloc4, &[(s[0], text), (s[1], text), (s[2], text), (s[3], text)]);
        assert_eq!(eq(&sn4).multipliers.get("GrandSpectrum").copied(), Some(3.0), "{label}: capped at 3");
        assert!(eq(&sn4).diagnostics.iter().any(|d| d.code == "item.jewel_limit_exceeded"), "{label}: emits limit warning");
        assert_eq!(out(&sn4, "Life"), out(&sn3_on_alloc4, "Life"), "{label}: 4th jewel adds no extra Life");
    }

    // Unallocated jewel socket does not count toward GrandSpectrum.
    let sn_unalloc = run(&alloc_unalloc_third, &[(s[0], GRAND_SPECTRUM_RUBY), (s[1], GRAND_SPECTRUM_RUBY), (s[2], GRAND_SPECTRUM_RUBY)]);
    assert_eq!(eq(&sn_unalloc).multipliers.get("GrandSpectrum").copied(), Some(2.0));
    assert_eq!(out(&sn_unalloc, "Life"), out(&sn2, "Life"));

    // Snapshot what-if removing one Grand Spectrum socket must drop from +18% to +8% with 0 cache mismatch.
    let wi_opts = WhatifOptions { stats: vec!["Life".to_string()], debug_verify: true, ..Default::default() };
    let wi = whatif(&engine(), &sn3, &[OverlayEdit::RemoveNodes { ids: vec![s[2]] }], &wi_opts).expect("whatif succeeds");
    assert!(!wi.diagnostics.iter().any(|d| d.code == "cache.reuse_mismatch"), "no cache mismatch: {:?}", wi.diagnostics);
    assert_eq!(wi.after["Life"], Some(out(&sn2, "Life")), "removing one Grand Spectrum via snapshot whatif must recompute GrandSpectrum multiplier");
}

#[test]
fn grand_spectrum_mixed_colors_share_total_count() {
    let (s, paths) = connected_jewel_sockets("Sorceress", 3);
    let alloc = alloc_union(&paths);
    let base = snap_of(&build_doc("Sorceress", &[], &alloc, &[], "+100 to Spirit"));
    let mixed = snap_of(&build_doc("Sorceress", &[], &alloc, &[(s[0], GRAND_SPECTRUM_RUBY), (s[1], GRAND_SPECTRUM_EMERALD), (s[2], GRAND_SPECTRUM_SAPPHIRE)], "+100 to Spirit"));
    assert_eq!(eq(&mixed).multipliers.get("GrandSpectrum").copied(), Some(3.0));

    assert!((out(&mixed, "Life") / out(&base, "Life") - 1.06).abs() < 1e-3, "1 Ruby out of 3 Grand Spectrums = +6% Life");
    assert!((out(&mixed, "Spirit") / out(&base, "Spirit") - 1.06).abs() < 1e-3, "1 Emerald out of 3 Grand Spectrums = +6% Spirit");
    for res in ["FireResistTotal", "ColdResistTotal", "LightningResistTotal"] {
        assert!((out(&mixed, res) - out(&base, res) - 18.0).abs() < 1e-6, "1 Sapphire out of 3 Grand Spectrums = +18% {res}");
    }
}

#[test]
fn kalandras_touch_mirrors_opposite_ring_affinity_and_resist_tags() {
    let tagged_item = |base: &str, mods: &str| format!("Rarity: RARE\nTest\n{base}\nImplicits: 0\n{mods}");
    let life_body = tagged_item("Tattered Robe", "{tags:resource,life}+50 to maximum Life");
    let life_helm = tagged_item("Twig Circlet", "{tags:resource,life}+50 to maximum Life");
    let life_gloves = tagged_item("Torn Gloves", "{tags:resource,life}+50 to maximum Life");
    let life_boots = tagged_item("Straw Sandals", "{tags:resource,life}+50 to maximum Life");
    let life_amulet = tagged_item("Amber Amulet", "{tags:resource,life}+50 to maximum Life");
    let life_fire_ring = tagged_item("Ruby Ring", "{tags:resource,life}+50 to maximum Life\n{tags:elemental,fire,resistance}+30% to Fire Resistance");

    // 3 non-ring Life items + 1 Life Ring = 4 Life items (below Greater Vitae's 5-item +6% inc Life tier);
    // adding Kalandra's Touch in Ring 2 mirrors Ring 1's `life` tag -> 5 Life items, unlocking +6% inc Life.
    let four_items: Vec<(&str, &str)> = vec![
        (&life_body, "Body Armour"),
        (&life_helm, "Helmet"),
        (&life_gloves, "Gloves"),
        (&life_fire_ring, "Ring 1"),
    ];
    let mut five_with_kalandra = four_items.clone();
    five_with_kalandra.push((KALANDRAS_TOUCH, "Ring 2"));

    let sn4_no = snap_of(&build_doc("Sorceress", &four_items, &[], &[], ""));
    let sn4 = snap_of(&build_doc("Sorceress", &four_items, &[], &[], "Grants Greater Vitae Affinity"));
    let sn5_no = snap_of(&build_doc("Sorceress", &five_with_kalandra, &[], &[], ""));
    let sn5 = snap_of(&build_doc("Sorceress", &five_with_kalandra, &[], &[], "Grants Greater Vitae Affinity"));

    assert_eq!(eq(&sn4).multipliers.get("AffinityItemlife").copied(), Some(4.0));
    assert_eq!(eq(&sn5).multipliers.get("AffinityItemlife").copied(), Some(5.0));
    // At 4 items: Greater Vitae grants only +60 flat Life (threshold 1). At 5 items: also +6% inc Max Life.
    assert!((out(&sn4, "Life") - (out(&sn4_no, "Life") + 60.0)).abs() < 1e-6, "4 items: only +60 flat Life");
    let expected_5 = ((out(&sn5_no, "Life") + 60.0) * 1.06).floor();
    assert!((out(&sn5, "Life") - expected_5).abs() <= 1.0, "5 items via Kalandra's Touch unlocks +6% inc Life: got {} vs ~{expected_5}", out(&sn5, "Life"));

    // 5 non-ring Life items + 1 Life/Fire ring + Kalandra's Touch = 7/7 Life items, 2 FireResistModItems.
    let six_items: Vec<(&str, &str)> = vec![
        (&life_body, "Body Armour"),
        (&life_helm, "Helmet"),
        (&life_gloves, "Gloves"),
        (&life_boots, "Boots"),
        (&life_amulet, "Amulet"),
        (&life_fire_ring, "Ring 1"),
    ];
    let mut seven_with_kalandra = six_items.clone();
    seven_with_kalandra.push((KALANDRAS_TOUCH, "Ring 2"));

    let sn6 = snap_of(&build_doc("Sorceress", &six_items, &[], &[], "Grants Greater Vitae Affinity"));
    let sn7 = snap_of(&build_doc("Sorceress", &seven_with_kalandra, &[], &[], "Grants Greater Vitae Affinity"));
    assert_eq!(eq(&sn6).multipliers.get("AffinityItemlife").copied(), Some(6.0));
    assert_eq!(eq(&sn6).multipliers.get("FireResistModItem").copied(), Some(1.0));
    assert_eq!(eq(&sn7).multipliers.get("AffinityItemlife").copied(), Some(7.0), "Kalandra's Touch must mirror Ring 1's life tag to reach 7/7");
    assert_eq!(eq(&sn7).multipliers.get("FireResistModItem").copied(), Some(2.0), "Kalandra's Touch must mirror Ring 1's Fire resist item count");
    assert!(
        !eq(&sn7).diagnostics.iter().any(|d| d.code == "item.modifier_tags_inferred"),
        "Kalandra's Touch mirroring a tagged ring must not emit inferred-tags warning"
    );

    // Symmetric: Kalandra's Touch in Ring 1 mirrors Ring 2.
    let sn_sym = snap_of(&build_doc("Sorceress", &[(KALANDRAS_TOUCH, "Ring 1"), (&life_fire_ring, "Ring 2")], &[], &[], ""));
    assert_eq!(eq(&sn_sym).multipliers.get("AffinityItemlife").copied(), Some(2.0));
    assert_eq!(eq(&sn_sym).multipliers.get("FireResistModItem").copied(), Some(2.0));

    // Untyped clipboard text (inferred tags) also mirrors cleanly.
    let raw_life_ring = tagged_item("Ruby Ring", "+50 to maximum Life\n+30% to Fire Resistance");
    let sn_inferred = snap_of(&build_doc("Sorceress", &[(&raw_life_ring, "Ring 1"), (KALANDRAS_TOUCH, "Ring 2")], &[], &[], "Grants Greater Vitae Affinity"));
    assert_eq!(eq(&sn_inferred).multipliers.get("AffinityItemlife").copied(), Some(2.0));
    assert_eq!(eq(&sn_inferred).multipliers.get("FireResistModItem").copied(), Some(2.0));

    // Empty opposite ring or dual Kalandra's Touch contribute zero tags and do not loop.
    let sn_solo = snap_of(&build_doc("Sorceress", &[(KALANDRAS_TOUCH, "Ring 2")], &[], &[], "Grants Greater Vitae Affinity"));
    assert_eq!(eq(&sn_solo).multipliers.get("AffinityItemlife").copied().unwrap_or(0.0), 0.0);
    assert!(!eq(&sn_solo).diagnostics.iter().any(|d| d.code == "item.modifier_tags_inferred"));

    let sn_dual = snap_of(&build_doc("Sorceress", &[(KALANDRAS_TOUCH, "Ring 1"), (KALANDRAS_TOUCH, "Ring 2")], &[], &[], "Grants Greater Vitae Affinity"));
    assert_eq!(eq(&sn_dual).multipliers.get("AffinityItemlife").copied().unwrap_or(0.0), 0.0);
}
