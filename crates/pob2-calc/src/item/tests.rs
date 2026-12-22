//! Unit tests for local mod consumption, scaling, rune stacking/inference, armour data, and item edits.

use std::borrow::Cow;
use super::runes::{find_rune_combination, lua_number, rune_line_parts, scan_numbers, RuneCandidate};
use super::weapon::LocalSplit;
use pob2_model::ModSection;
use pob2_mods::{Mod, ModDB, ModFlags, ModKind, Tag, TagKind};

use super::*;

#[test]
fn calc_local_consumes_exact_matches_only() {
    let mut list = vec![
        Mod::num("Armour", ModKind::Inc, 30.0),
        Mod::num("Armour", ModKind::Inc, 10.0).tag(Tag::condition("X")),
        Mod::num("Armour", ModKind::Inc, 5.0).with_flags(ModFlags::ATTACK),
        Mod::num("Armour", ModKind::Inc, 7.0).tag(Tag::new(TagKind::InSlot).with("num", 1.0)),
        Mod::num("Duration", ModKind::More, 50.0),
        Mod::flag("NoAttributeRequirements"),
    ];
    assert_eq!(calc_local(&mut list, "Armour", ModKind::Inc, 0), 37.0);
    assert_eq!(list.len(), 4);
    assert_eq!(calc_local_more(&mut list, "Duration", 0), 1.5);
    assert!(calc_local_flag(&mut list, "NoAttributeRequirements"));
    assert!(!calc_local_flag(&mut list, "NoAttributeRequirements"));
    assert_eq!(list.len(), 2);
}

#[test]
fn scale_mods_match_per_mod_scaling_in_order() {
    let list = vec![
        Mod::num("Life", ModKind::Base, 10.0),
        Mod::num("Mana", ModKind::Base, 7.0),
        Mod::num("Life", ModKind::Inc, 5.0).tag(Tag::condition("X")),
        Mod::num("Armour", ModKind::Base, 3.0).tag(Tag::new(TagKind::Condition).with("unscalable", true)),
        Mod::flag("Q"),
    ];
    for scale in [1.0, 1.5, 0.37] {
        let got = scale_mods(&list, scale);
        // Reference: one throw-away DB per mod (the pre-batch implementation).
        let want: Vec<Mod> = list
            .iter()
            .map(|m| {
                let mut db = ModDB::new();
                db.scaled_insert(std::slice::from_ref(m), scale, None);
                db.mods(&m.name)[0].clone()
            })
            .collect();
        assert_eq!(got, want, "scale {scale}");
        assert_eq!(scale_mod(&list[2], scale), want[2]);
    }
    assert_eq!(scale_mods(&list, 1.5)[0].number(), Some(15.0));
    assert!(scale_mods(&[], 2.0).is_empty());
}

#[test]
fn local_split_consumes_like_calc_local_and_keeps_order() {
    let list = vec![
        Mod::num("Life", ModKind::Base, 1.0),
        Mod::num("Armour", ModKind::Inc, 30.0),
        Mod::num("Armour", ModKind::Inc, 10.0).tag(Tag::condition("X")),
        Mod::num("Mana", ModKind::Base, 2.0),
        Mod::num("Armour", ModKind::Inc, 7.0).tag(Tag::new(TagKind::InSlot).with("num", 1.0)),
        Mod::num("Duration", ModKind::More, 50.0),
        Mod::num("Speed", ModKind::Inc, 4.0).with_flags(ModFlags::ATTACK),
        Mod::num("Speed", ModKind::Inc, 9.0),
    ];
    let mut split = LocalSplit::default();
    for m in &list {
        split.push(Cow::Borrowed(m));
    }
    split.push(Cow::Owned(Mod::num("Multiplier:QualityOnHelmet", ModKind::Base, 20.0)));
    let mut whole = list.clone();
    whole.push(Mod::num("Multiplier:QualityOnHelmet", ModKind::Base, 20.0));
    assert_eq!(split.calc("Armour", ModKind::Inc, 0), calc_local(&mut whole, "Armour", ModKind::Inc, 0));
    assert_eq!(split.more("Duration", 0), calc_local_more(&mut whole, "Duration", 0));
    assert_eq!(split.calc("Speed", ModKind::Inc, ModFlags::ATTACK.0), calc_local(&mut whole, "Speed", ModKind::Inc, ModFlags::ATTACK.0));
    assert_eq!(split.global_mods().count(), 4);
    assert_eq!(split.into_vec(), whole);
}

#[test]
fn rune_reverse_lookup_finds_the_fewest_exact_runes() {
    assert_eq!(rune_line_parts("+18% to Cold Resistance"), ("+#% to Cold Resistance".to_string(), vec![18.0]));
    assert_eq!(rune_line_parts("Adds 9 to 15 Cold Damage"), ("Adds # to # Cold Damage".to_string(), vec![9.0, 15.0]));
    assert_eq!(rune_line_parts("Onslaught"), ("Onslaught".to_string(), vec![1.0]));
    let group = [
        RuneCandidate { name: "Perfect", values: vec![20.0] },
        RuneCandidate { name: "Greater", values: vec![18.0] },
        RuneCandidate { name: "Plain", values: vec![16.0] },
    ];
    assert_eq!(find_rune_combination(&group, &[38.0], 2), Some(vec![1, 1, 0]));
    assert_eq!(find_rune_combination(&group, &[40.0], 2), Some(vec![2, 0, 0]));
    assert_eq!(find_rune_combination(&group, &[18.0], 3), Some(vec![0, 1, 0]));
    // Equal-size combinations: the first found in value order wins (20 + 16 over 18 + 18).
    assert_eq!(find_rune_combination(&group, &[36.0], 2), Some(vec![1, 0, 1]));
    assert_eq!(find_rune_combination(&group, &[54.0], 2), None, "needs 3 sockets");
    assert_eq!(find_rune_combination(&group, &[54.0], 3), Some(vec![1, 1, 1]));
    assert_eq!(find_rune_combination(&group, &[17.0], 3), None);
    assert_eq!(find_rune_combination(&group, &[0.0], 0), Some(vec![0, 0, 0]));
}

#[test]
fn rune_numbers_stack_like_pob() {
    assert_eq!(combine_rune_numbers("18% increased Armour, Evasion and Energy Shield", "18% increased Armour, Evasion and Energy Shield"), "36% increased Armour, Evasion and Energy Shield");
    assert_eq!(combine_rune_numbers("Gains 0.15 Charges", "Gains 0.1 Charges"), "Gains 0.25 Charges");
    assert_eq!(scan_numbers("+1 to 2.5"), vec![1.0, 2.5]);
    assert_eq!(lua_number(3.0), "3");
    assert_eq!(lua_number(0.25), "0.25");
}

#[test]
fn augment_categories_follow_get_socketed_augment_types() {
    let sceptre = BaseInfo { item_type: "Sceptre".into(), tags: vec!["sceptre".into()], ..Default::default() };
    assert_eq!(augment_categories(&sceptre), (Some("caster"), "sceptre".into()));
    let buckler = BaseInfo { item_type: "Shield".into(), sub_type: Some("Evasion".into()), armour: Some(Default::default()), ..Default::default() };
    assert_eq!(augment_categories(&buckler), (Some("armour"), "buckler".into()));
    let staff = BaseInfo { item_type: "Staff".into(), sub_type: Some("Warstaff".into()), weapon: Some(Default::default()), ..Default::default() };
    assert_eq!(augment_categories(&staff), (Some("weapon"), "quarterstaff".into()));
    let warstaff_1_0 = BaseInfo { item_type: "Warstaff".into(), weapon: Some(Default::default()), ..Default::default() };
    assert_eq!(augment_categories(&warstaff_1_0), (Some("weapon"), "quarterstaff".into()));
    let ring = BaseInfo { item_type: "Ring".into(), ..Default::default() };
    assert_eq!(augment_categories(&ring), (None, "ring".into()));
}

#[test]
fn armour_data_per_level_and_overrides() {
    let mut a = ArmourData { energy_shield: 100.0, energy_shield_per_level: 1.5, ..Default::default() };
    assert_eq!(a.value("EnergyShield", 3.0), 105.0);
    a.set("Ward", 9.0);
    a.set("BlockChance", 20.0);
    assert_eq!(a.value("Ward", 1.0), 9.0);
    assert_eq!(a.block_chance, Some(20.0));
    assert_eq!(a.value("Nope", 1.0), 0.0);
    let w = WeaponData { damage: [("PhysicalMin".to_string(), 3.0)].into(), ..Default::default() };
    assert_eq!(w.get("PhysicalMin"), Some(3.0));
}

#[test]
fn edit_item_never_mutates_the_original() {
    let base = pob2_model::itemtext::parse(1, "Rarity: RARE\nX\nIron Cuirass\nQuality: 5\nSockets: S S\nImplicits: 0\n+10 to Armour");
    let e = edit_item(&base, &ItemEdit::SetQuality(20)).unwrap();
    assert_eq!(e.quality, Some(20));
    assert_eq!(base.quality, Some(5));
    let e = edit_item(&base, &ItemEdit::SetRune { socket: 1, rune: "Iron Rune".into() }).unwrap();
    assert_eq!(e.runes[1].name, "Iron Rune");
    assert!(edit_item(&base, &ItemEdit::SetRune { socket: 5, rune: "Iron Rune".into() }).is_err());
    let e = edit_item(&base, &ItemEdit::AddLine { section: ModSection::Explicit, text: "+5 to Strength".into() }).unwrap();
    assert_eq!(e.mods.len(), 2);
    let e = edit_item(&e, &ItemEdit::RemoveLine { index: 0 }).unwrap();
    assert_eq!(e.mods.len(), 1);
    assert!(edit_item(&base, &ItemEdit::RemoveLine { index: 9 }).is_err());
    assert!(edit_item(&base, &ItemEdit::SetCorrupted(true)).unwrap().flags.corrupted);
}

#[test]
fn catalyst_and_jewel_suffix_effect_scale_numeric_lines() {
    let jewel = pob2_model::itemtext::parse(
        10,
        "Rarity: RARE\nEagle Shard\nSapphire\nCatalyst: Necrotic\nCatalystQuality: 20\nImplicits: 0\n\
         {tags:caster_speed,minion_speed,minion}{suffix}{range:1}Minions have (2-4)% increased Attack and Cast Speed\n\
         {tags:minion_damage,damage,minion,critical}{suffix}{range:1}Minions have (16-24)% increased Critical Damage Bonus\n\
         {prefix}{crafted}{range:1}(40-60)% increased Effect of Suffixes",
    );
    assert_eq!(jewel.catalyst.as_deref(), Some("Necrotic"));
    assert_eq!(jewel.catalyst_quality, Some(20));

    let ring = pob2_model::itemtext::parse(
        11,
        "Rarity: RARE\nGhoul Band\nAmethyst Ring\nCatalyst: Necrotic\nCatalystQuality: 40\nImplicits: 1\n\
         {tags:chaos_resistance}{range:1}+(7-13)% to Chaos Resistance\n\
         {tags:minion_damage,damage,minion,critical}{suffix}{range:0.25}Minions have (31-35)% increased Critical Damage Bonus\n\
         {tags:minion_damage,damage,minion}{prefix}{desecrated}{range:0.8}Minions deal (15-25)% increased Damage if you've Hit Recently",
    );
    assert_eq!(ring.catalyst.as_deref(), Some("Necrotic"));
    assert_eq!(ring.catalyst_quality, Some(40));
}
