//! `info` / `groups` / `inspect` derived from the moonlaif BuildDoc equal the oracle's outputs
//! (fixtures/snapshots/moonlaif.phase0.oracle.json) and validate against the generated schema.

mod common;

use common::*;
use pob2_sdk::*;
use serde_json::Value;

// @spec CAP-12#6.3.1
fn oracle(id: &str) -> Value {
    let snap = read_json("fixtures/snapshots/moonlaif.phase0.oracle.json");
    snap["queries"].as_array().unwrap().iter().find(|q| q["id"] == id).unwrap()["outputs"].clone()
}

// @spec CAP-11#6.2, CAP-11#7.2, CAP-11#6.4, CAP-11#6.3, CAP-11#15.2
#[test]
fn info_equals_oracle_info() {
    let info = build::info(moonlaif(), Identity::build("b1", "s1"), 3.5, Some(pack().pack_hash()));
    let v = serde_json::to_value(&info).unwrap();
    assert_valid("InfoResult", &v);
    let o = oracle("info");
    for (k, want) in o.as_object().unwrap() {
        assert_eq!(&v[k], want, "info.{k}");
    }
    assert_eq!(info.main_skill.as_deref(), Some("Spectre: Gargantuan Wasp"));
    assert_eq!(info.name.as_deref(), Some("moonlaif"));
    assert!(info.diagnostics.iter().all(|d| !d.is_error()));
    // summary.build block (CAP-11 §6.4).
    let b = serde_json::to_value(BuildSummaryRef::from(&info)).unwrap();
    assert_valid("BuildSummaryRef", &b);
    for (k, want) in o.as_object().unwrap() {
        assert_eq!(&b[k], want, "summary.build.{k}");
    }
}

// @spec CAP-11#6.2, CAP-11#7.2, CAP-11#15.2
#[test]
fn groups_equal_oracle_groups_byte_for_byte() {
    let g = build::groups(moonlaif(), Identity::default(), None);
    let v = serde_json::to_value(&g).unwrap();
    assert_valid("GroupsResult", &v);
    assert_eq!(v["groups"], oracle("groups"));
    assert_eq!(serde_json::to_string(&v["groups"]).unwrap(), serde_json::to_string(&oracle("groups")).unwrap());
}

// @spec CAP-11#6.2, CAP-11#7.2, CAP-12#6.4
#[test]
fn inspect_reports_every_reference_resolved() {
    let ins = build::inspect(moonlaif(), Identity::build("b1", "s1"), Some(pack().pack_hash()));
    let v = serde_json::to_value(&ins).unwrap();
    assert_valid("InspectResult", &v);
    assert_eq!(ins.items.len(), 20, "15 equipped + 5 jewels");
    assert_eq!(ins.items.iter().filter(|i| i.slot.starts_with("Jewel ")).count(), 5);
    assert_eq!(ins.runes.len(), 10); // 1+2+1+1+2+3 augments; the sceptre's socketed Skeletal Warrior is a gem
    assert_eq!(ins.gems.len(), 57);
    assert!(ins.items.iter().all(|i| i.status == ResolutionStatus::Resolved), "{:#?}", ins.items);
    assert!(ins.runes.iter().all(|r| r.status == ResolutionStatus::Resolved));
    assert!(ins.gems.iter().all(|g| g.status == ResolutionStatus::Resolved));
    assert!(ins.gems.iter().all(|g| g.id.starts_with("Metadata/Items/Gems/")), "{:#?}", ins.gems);
    assert_eq!(ins.tree.version, "0_5");
    assert_eq!(ins.tree.allocated, 128);
    assert!(ins.tree.unknown.is_empty());
    assert_eq!(ins.tree.jewels, Some(5));
    let amulet = ins.items.iter().find(|i| i.slot == "Amulet").unwrap();
    assert_eq!(amulet.name, "Apocalypse Clasp, Solar Amulet");
    assert_eq!(amulet.rarity.as_deref(), Some("RARE"));
    let wasp = ins.gems.iter().find(|g| g.name == "Spectre: Gargantuan Wasp").unwrap();
    assert_eq!(wasp.group, 4);
    assert_eq!(wasp.minion.as_deref(), Some("Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer"));
}

// @spec CAP-11#6.2, CAP-11#7.2, README#5.3
#[test]
fn unresolved_references_surface_in_inspect() {
    let xml = r#"<PathOfBuilding2><Build level="10" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
<Config activeConfigSet="1"><ConfigSet id="1"><Input name="notARealVar" boolean="true"/></ConfigSet></Config>
<Items activeItemSet="1"><Item id="1">Rarity: NORMAL
Mystery Sceptre
Implicits: 0</Item><ItemSet id="1"><Slot name="Weapon 1" itemId="1"/></ItemSet></Items>
<Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" mainActiveSkill="1"><Gem nameSpec="Not A Gem" level="1" quality="0" enabled="true"/></Skill></SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="0_5" classId="3" ascendClassId="0" nodes="1,7960"/></Tree></PathOfBuilding2>"#;
    let doc = pob2_model::import(xml, Some(pack()), &Default::default()).unwrap();
    let ins = build::inspect(&doc, Identity::default(), Some(pack().pack_hash()));
    assert_valid("InspectResult", &serde_json::to_value(&ins).unwrap());
    assert_eq!(ins.items[0].status, ResolutionStatus::Unresolved);
    assert_eq!(ins.gems[0].status, ResolutionStatus::Unresolved);
    assert_eq!(ins.tree.unknown, [1]);
    assert_eq!(ins.config[0].var, "notARealVar");
    assert_eq!(ins.config[0].status, ResolutionStatus::Unresolved);
    assert!(ins.diagnostics.iter().any(|d| d.code == "import.unknown_base"));
    let info = build::info(&doc, Identity::default(), 0.0, None);
    assert_eq!(info.ascendancy, "None");
    assert_eq!(info.source, "xml");
    // Without a pack nothing is checked.
    let doc = pob2_model::import(xml, None, &Default::default()).unwrap();
    let ins = build::inspect(&doc, Identity::default(), None);
    assert!(ins.items.iter().chain(std::iter::empty()).all(|i| i.status == ResolutionStatus::Unchecked));
    assert_eq!(ins.config[0].status, ResolutionStatus::Unchecked);
}

/// `info.allocatedNodes` counts like PoB: a PoB XML lists its class / ascendancy start nodes in
/// `Spec@nodes`, the oracle's count excludes them (moonlaif GGG JSON lists none).
// @spec CAP-11#6.2, CAP-11#7.2, CAP-02#4
#[test]
fn allocated_nodes_exclude_class_and_ascendancy_starts() {
    assert_eq!(build::info_in(moonlaif(), Identity::default(), 0.0, pack()).allocated_nodes, 128);
    let adv = read_json("fixtures/adversarial/phase1_adversarial.oracle.json");
    let mut checked = 0;
    for b in adv["build_order"].as_array().unwrap().iter().map(|b| b.as_str().unwrap()) {
        let build = &adv["builds"][b];
        let doc = pob2_model::import(&read(build["input"]["path"].as_str().unwrap()), Some(pack()), &Default::default()).unwrap();
        let first = build["variant_order"][0].as_str().unwrap();
        let want = build["variants"][first]["info"]["allocatedNodes"].as_u64().unwrap() as u32;
        let info = build::info_in(&doc, Identity::default(), 0.0, pack());
        assert_eq!(info.allocated_nodes, want, "{b}");
        assert_eq!(info.pack_hash.as_deref(), Some(pack().pack_hash()));
        assert!(doc.passives.allocated_count() as u32 > want, "{b}: the XML lists its start node(s)");
        checked += 1;
    }
    assert_eq!(checked, 12);
}
