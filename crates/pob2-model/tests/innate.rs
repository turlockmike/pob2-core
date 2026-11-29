//! Phase 8 innate item skills (CAP-02 §6.2, §7): `SocketGroup::innate_slot` marks a group bound to
//! an item's granted skill. It is set by every importer that sees an item group, defaults to None
//! for old BuildDoc JSON, and the PoB2 `source="Item:<id>:<name>"` attribute is derived from it on
//! export (so a swapped item exports the new item's id).

mod common;

use common::*;
use pob2_model::*;

// @spec CAP-02#11.2
fn opts() -> ImportOptions {
    ImportOptions::default()
}

/// Put `raw` item text into `slot` of the active item set; returns the new item id.
// @spec CAP-02#6.2
fn swap(doc: &mut BuildDoc, slot: &str, raw: &str) -> u32 {
    let id = doc.items.keys().next_back().copied().unwrap_or(0) + 1;
    doc.items.insert(id, itemtext::parse(id, raw));
    let si = doc.item_sets.iter().position(|s| s.id == doc.selection.active_item_set).unwrap_or(0);
    doc.item_sets[si].slots.iter_mut().find(|s| s.name == slot).expect("slot").item_id = id;
    id
}

// @spec CAP-02#6.2
#[test]
fn ggg_import_marks_the_sceptre_group_innate() {
    let doc = import(&moonlaif_json(), Some(pack()), &opts()).unwrap();
    let innate: Vec<_> = doc.groups().iter().map(|g| g.innate_slot.as_deref()).collect();
    assert_eq!(innate[0], Some("Weapon 1"));
    assert!(innate[1..].iter().all(Option::is_none), "{innate:?}");
    assert_eq!(doc.groups()[0].innate(), Some("Weapon 1"));
}

// @spec CAP-02#6.2, CAP-02#3
#[test]
fn old_json_without_innate_slot_defaults_to_none() {
    let doc = import(&moonlaif_json(), Some(pack()), &opts()).unwrap();
    let mut v = serde_json::to_value(&doc.groups()[1]).unwrap();
    assert!(v.get("innate_slot").is_none(), "None is not serialized");
    v.as_object_mut().unwrap().remove("innate_slot");
    let g: SocketGroup = serde_json::from_value(v).unwrap();
    assert_eq!(g.innate_slot, None);
    let v0 = serde_json::to_value(&doc.groups()[0]).unwrap();
    assert_eq!(v0["innate_slot"], "Weapon 1");
    assert_eq!(serde_json::from_value::<SocketGroup>(v0).unwrap().innate_slot.as_deref(), Some("Weapon 1"));
}

// @spec CAP-02#6.2, CAP-02#7
#[test]
fn pob_xml_import_sets_innate_slot_and_round_trips_source() {
    let xml = fixture("adversarial/p3_01_spirit_reservation_stacking.xml");
    let doc = import(&xml, Some(pack()), &opts()).unwrap();
    let g = doc.groups().iter().find(|g| g.innate_slot.is_some()).expect("item group");
    assert_eq!(g.innate_slot.as_deref(), Some("Weapon 1"));
    let out = export_xml(&doc);
    assert!(out.contains(r#"source="Item:1:Spirit Rattle, Rattling Sceptre""#), "consistent source kept verbatim");
}

// @spec CAP-02#6.2, CAP-02#7
#[test]
fn pob_xml_export_follows_the_swapped_item() {
    let xml = fixture("adversarial/p3_01_spirit_reservation_stacking.xml");
    let mut doc = import(&xml, Some(pack()), &opts()).unwrap();
    let id = swap(&mut doc, "Weapon 1", "Rarity: NORMAL\nRattling Sceptre\nImplicits: 1\nGrants Skill: Level 19 Skeletal Warrior Minion");
    let out = export_xml(&doc);
    let name = doc.items[&id].display_name();
    assert!(out.contains(&format!(r#"source="Item:{id}:{name}""#)), "source re-derived for item {id}");
    assert!(!out.contains(r#"source="Item:1:"#), "stale item source not exported");
    // Re-import keeps the group innate and its gems.
    let back = import(&out, Some(pack()), &opts()).unwrap();
    let before = doc.groups().iter().find(|g| g.innate_slot.is_some()).unwrap();
    let after = back.groups().iter().find(|g| g.innate_slot.is_some()).expect("still innate");
    assert_eq!(after.gems.len(), before.gems.len());
}
