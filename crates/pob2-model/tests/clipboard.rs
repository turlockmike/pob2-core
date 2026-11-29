//! CAP-02 §6.2: PoE2 in-game `Ctrl+C` / `Ctrl+Alt+C` item text goes through the same
//! `itemtext::parse` as PoB item text, so XML import, `replace_item` and the calc engine all
//! accept it. Fixtures are under `tests/fixtures/clipboard/`; `pob_spec_*` are verbatim game
//! pastes from PoB2's own `spec/System/TestItemParse_spec.lua`, `alfred_example` is the task's
//! sample verbatim (its base `Expert Hexer's Robe` is not in the 0.5 pack).

mod common;

use common::*;
use pob2_model::clipboard::{is_clipboard, to_pob};
use pob2_model::itemtext::{build, parse};
use pob2_model::{Item, ModSection, Rarity};

// @spec CAP-02#6.2
fn clip(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/clipboard/{name}.txt"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

// @spec CAP-02#6.2
fn item(name: &str) -> Item {
    let raw = clip(name);
    assert!(is_clipboard(&raw), "{name} is clipboard text");
    parse(1, &raw)
}

// @spec CAP-02#6.2
fn mods(it: &Item) -> Vec<(ModSection, &str)> {
    it.mods.iter().map(|m| (m.section, m.text.as_str())).collect()
}

const ALL: [&str; 16] = [
    "rare_body_armour",
    "unique_belt",
    "unique_ring",
    "rare_crossbow",
    "rare_amulet",
    "magic_charm",
    "magic_flask",
    "rare_jewel",
    "timelost_jewel",
    "advanced_ring",
    "alfred_example",
    "rare_shield",
    "rare_diamond",
    "unidentified_amulet",
    "pob_spec_spear",
    "pob_spec_darkness_enthroned",
];

/// Rare armour: `[Tag|Display]` markup, `(augmented)` quality, `(unmet)` requirement,
/// sockets, `(rune)` / `(fractured)` / `(desecrated)` lines and `Corrupted`.
// @spec CAP-02#6.2
#[test]
fn rare_armour_with_markup_and_tags() {
    let it = item("rare_body_armour");
    assert_eq!(it.rarity, Rarity::Rare);
    assert_eq!(it.title.as_deref(), Some("Dread Shell"));
    assert_eq!(it.base_name, "Hexer's Robe");
    assert_eq!((it.quality, it.item_level, it.level_req, it.rune_sockets), (Some(20), Some(82), Some(78), 2));
    assert!(it.flags.corrupted && it.flags.fractured && it.flags.desecrated);
    assert_eq!(
        mods(&it),
        vec![
            (ModSection::Rune, "+18% to Cold Resistance"),
            (ModSection::Explicit, "+124 to maximum Energy Shield"),
            (ModSection::Explicit, "85% increased Energy Shield"),
            (ModSection::Fractured, "+32 to Intelligence"),
            (ModSection::Desecrated, "+41% to Fire Resistance"),
        ]
    );
    assert!(it.mods.iter().all(|m| !m.text.contains('[') && !m.text.contains("(rune)")));
}

/// Unique belt: `Charm Slots` property, one-line `Requires:`, implicit, and the flavour text
/// after the explicit block is not read as mods.
// @spec CAP-02#6.2
#[test]
fn unique_belt_skips_flavour() {
    let it = item("unique_belt");
    assert_eq!((it.rarity, it.title.as_deref(), it.base_name.as_str()), (Rarity::Unique, Some("Headhunter"), "Heavy Belt"));
    assert_eq!((it.charm_limit, it.level_req, it.item_level), (Some(1), Some(56), Some(84)));
    let m = mods(&it);
    assert_eq!(m[0], (ModSection::Implicit, "30% increased Stun Threshold"));
    assert_eq!(m.len(), 5);
    assert_eq!(m[4], (ModSection::Explicit, "When you kill a Rare monster, you gain its Modifiers for 60 seconds"));
    assert!(it.mods.iter().all(|m| !m.text.contains("Kaom")));
}

/// Unique ring: flavour and a trailing `Note:` are dropped.
// @spec CAP-02#6.2
#[test]
fn unique_ring_drops_flavour_and_note() {
    let it = item("unique_ring");
    assert_eq!((it.title.as_deref(), it.base_name.as_str(), it.level_req), (Some("Andvarius"), "Gold Ring", Some(20)));
    assert_eq!(it.mods.len(), 5);
    assert_eq!(it.mods[0].section, ModSection::Implicit);
    assert!(it.mods.iter().all(|m| !m.text.contains("price") && !m.text.contains("Fairgraves")));
}

/// Weapon: weapon-class line and damage properties dropped, `Quality: +20% (augmented)`,
/// `Requires: Level 79, 89 (unmet) Str, …`, a (combined) rune line, implicit and a `(crafted)` explicit.
// @spec CAP-02#6.2
#[test]
fn weapon_with_runes_and_augmented_quality() {
    let it = item("rare_crossbow");
    assert_eq!(it.base_name, "Siege Crossbow");
    assert_eq!((it.quality, it.level_req, it.rune_sockets), (Some(20), Some(79), 2));
    let m = mods(&it);
    assert_eq!(m[0], (ModSection::Rune, "38% increased Physical Damage"));
    assert_eq!(m[1], (ModSection::Implicit, "Grenade Skills have +1 Cooldown Use"));
    assert!(m.contains(&(ModSection::Crafted, "15% increased Attack Speed")));
    assert_eq!(m.len(), 7);
}

/// Amulet: `Allocates X (enchant)` becomes an enchant line and an anoint; `Sanctified` flag.
// @spec CAP-02#6.2
#[test]
fn amulet_enchant_allocates() {
    let it = item("rare_amulet");
    assert_eq!(it.base_name, "Stellar Amulet");
    assert_eq!(it.anoints.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Warlord Leader"]);
    assert_eq!(mods(&it)[..2], [(ModSection::Enchant, "Allocates Warlord Leader"), (ModSection::Implicit, "+11 to all Attributes")]);
    assert!(it.flags.sanctified && !it.flags.corrupted);
}

/// Charm and flask (magic): charm/flask property text and usage instructions are not mods.
// @spec CAP-02#6.2
#[test]
fn charm_and_flask() {
    let c = item("magic_charm");
    assert_eq!((c.rarity, c.base_name.as_str(), c.level_req), (Rarity::Magic, "Thawing Charm of the Ox", Some(32)));
    assert_eq!(mods(&c), vec![(ModSection::Implicit, "Used when you become Frozen"), (ModSection::Explicit, "+16 to Strength")]);
    let f = item("magic_flask");
    assert_eq!((f.quality, f.item_level), (Some(20), Some(82)));
    assert_eq!(mods(&f), vec![(ModSection::Explicit, "23% increased Charges gained")]);
}

/// Jewels: no requirements, `Radius` / `Limited to` on Time-Lost jewels, usage text skipped.
// @spec CAP-02#6.2
#[test]
fn jewels() {
    let s = item("rare_jewel");
    assert_eq!((s.base_name.as_str(), s.level_req), ("Sapphire", None));
    assert_eq!(s.mods.len(), 3);
    assert_eq!(s.mods[2].section, ModSection::Fractured);
    let t = item("timelost_jewel");
    assert_eq!((t.base_name.as_str(), t.radius.as_deref(), t.limit), ("Time-Lost Diamond", Some("Medium"), Some(1)));
    assert_eq!(t.mods.len(), 2);
    assert!(t.mods.iter().all(|m| !m.text.contains("Jewel Socket")));
}

/// `Ctrl+Alt+C` advanced text: `{ … }` modifier headers skipped (an `Implicit Modifier` header
/// puts its lines in the implicit zone, a `Fractured` header tags them), `25(20-30)` ranges reduced.
// @spec CAP-02#6.2
#[test]
fn advanced_copy_strips_headers_and_ranges() {
    let it = item("advanced_ring");
    assert!(it.flags.mirrored);
    assert_eq!(
        mods(&it),
        vec![
            (ModSection::Implicit, "+25% to Fire Resistance"),
            (ModSection::Explicit, "+60 to maximum Life"),
            (ModSection::Explicit, "Adds 5 to 11 Physical Damage to Attacks"),
            (ModSection::Fractured, "+28 to Dexterity"),
        ]
    );
}

/// The task's sample, verbatim: same item as `rare_body_armour` without markup.
// @spec CAP-02#6.2
#[test]
fn task_example_verbatim() {
    let a = item("alfred_example");
    let b = item("rare_body_armour");
    assert_eq!(a.base_name, "Expert Hexer's Robe");
    assert_eq!(mods(&a), mods(&b));
    assert_eq!((a.quality, a.item_level, a.level_req, a.rune_sockets, &a.flags), (b.quality, b.item_level, b.level_req, b.rune_sockets, &b.flags));
}

/// Shield: block / armour properties dropped, rune, and a `Grants Skill:` section is implicit.
// @spec CAP-02#6.2
#[test]
fn shield_with_granted_skill() {
    let it = item("rare_shield");
    assert_eq!((it.base_name.as_str(), it.rune_sockets, it.level_req), ("Fortress Tower Shield", 1, Some(70)));
    let m = mods(&it);
    assert_eq!(m[..2], [(ModSection::Rune, "+18% to Lightning Resistance"), (ModSection::Implicit, "Grants Skill: Raise Shield")]);
    assert_eq!(m.len(), 6);
    assert!(m[2..].iter().all(|(s, _)| *s == ModSection::Explicit));
}

/// Diamond jewel and an unidentified rare (one name line, implicit only).
// @spec CAP-02#6.2
#[test]
fn diamond_and_unidentified() {
    let d = item("rare_diamond");
    assert_eq!((d.title.as_deref(), d.base_name.as_str(), d.mods.len()), (Some("Keen Eye"), "Diamond", 2));
    let u = item("unidentified_amulet");
    assert_eq!((u.rarity, u.title.as_deref(), u.base_name.as_str()), (Rarity::Rare, None, "Lapis Amulet"));
    assert_eq!(mods(&u), vec![(ModSection::Implicit, "+12 to Intelligence")]);
}

/// PoB2 spec sample "Pasted separated base granted skills stay implicit": two implicits
/// (the second from the separate `Grants Skill:` section), explicits start at `Adds 39 to 62`.
// @spec CAP-02#6.2
#[test]
fn pob_spec_spear_granted_skill_stays_implicit() {
    let it = item("pob_spec_spear");
    let imp: Vec<_> = it.mods.iter().filter(|m| m.section == ModSection::Implicit).map(|m| m.text.as_str()).collect();
    assert_eq!(imp, ["Bleeding you inflict deals Damage 11% faster", "Grants Skill: Spear Throw"]);
    let exp: Vec<_> = it.mods.iter().filter(|m| m.section == ModSection::Explicit).map(|m| m.text.as_str()).collect();
    assert_eq!(exp.len(), 5);
    assert_eq!(exp[0], "Adds 39 to 62 Fire Damage");
    assert_eq!(it.level_req, Some(59));
}

/// PoB2 spec sample (advanced copy of Darkness Enthroned): three rune lines, implicits from
/// `{ Implicit Modifier }` headers, `— Unscalable Value` stripped, flavour and note dropped.
// @spec CAP-02#6.2
#[test]
fn pob_spec_advanced_unique() {
    let it = item("pob_spec_darkness_enthroned");
    assert_eq!((it.title.as_deref(), it.base_name.as_str(), it.rune_sockets), (Some("Darkness Enthroned"), "Fine Belt", 2));
    assert!(it.flags.corrupted);
    assert_eq!(
        mods(&it),
        vec![
            (ModSection::Rune, "28% increased Armour, Evasion and Energy Shield"),
            (ModSection::Rune, "12% increased Skill Effect Duration"),
            (ModSection::Rune, "12% increased Cooldown Recovery Rate"),
            (ModSection::Implicit, "Flasks gain 0.17 charges per Second"),
            (ModSection::Implicit, "Has 1 Charm Slot"),
            (ModSection::Explicit, "This item gains bonuses from Socketed Items as though it was a Helmet"),
            (ModSection::Explicit, "61% increased effect of Socketed Augment Items"),
        ]
    );
}

/// Clipboard text and the equivalent hand-written PoB text give the same item.
// @spec CAP-02#6.2
#[test]
fn clipboard_equals_pob_text() {
    let pob = "Rarity: RARE\nDread Shell\nHexer's Robe\nQuality: 20\nSockets: S S\nItem Level: 82\nLevelReq: 78\nImplicits: 1\n\
               {rune}+18% to Cold Resistance\n+124 to maximum Energy Shield\n85% increased Energy Shield\n\
               {fractured}+32 to Intelligence\n{desecrated}+41% to Fire Resistance\nCorrupted";
    let a = item("rare_body_armour");
    let b = parse(1, pob);
    assert!(!is_clipboard(pob));
    assert_eq!(mods(&a), mods(&b));
    assert_eq!((a.quality, a.item_level, a.level_req, a.rune_sockets, &a.flags), (b.quality, b.item_level, b.level_req, b.rune_sockets, &b.flags));
}

/// Every fixture: the stored raw text is PoB text, and `build` → `parse` is stable, so XML
/// export of an item imported from the clipboard round-trips. CRLF clipboard text parses the same.
// @spec CAP-02#6.2
#[test]
fn every_fixture_round_trips_as_pob_text() {
    for name in ALL {
        let raw = clip(name);
        let it = parse(7, &raw);
        assert!(!it.base_name.is_empty() && !it.mods.is_empty(), "{name}");
        let stored = it.raw.clone().unwrap_or_default();
        assert!(!is_clipboard(&stored) && !stored.contains("--------") && !stored.contains("Item Class:"), "{name}: {stored}");
        let again = parse(7, &build(&it));
        assert_eq!(mods(&again), mods(&it), "{name}");
        assert_eq!((again.rarity, &again.title, &again.base_name, &again.flags), (it.rarity, &it.title, &it.base_name, &it.flags), "{name}");
        let crlf_raw = raw.replace('\n', "\r\n");
        assert_eq!(mods(&parse(7, &crlf_raw)), mods(&it), "{name} CRLF");
        assert_eq!(to_pob(&raw), to_pob(&crlf_raw), "{name}");
    }
}

/// Every rare/unique fixture base (and the magic bases after longest-base resolution) is in
/// the 0.5 pack, so the calc engine can look it up.
// @spec CAP-02#6.2
#[test]
fn every_fixture_base_is_in_the_pack() {
    for name in ALL.into_iter().filter(|n| *n != "alfred_example") {
        let it = item(name);
        let found = pob2_model::resolve::longest_base_in(pack(), &it.base_name).map(|(b, _)| b);
        assert!(found.is_some(), "{name}: base {:?} not in pack", it.base_name);
        if it.rarity != Rarity::Magic {
            assert_eq!(found, Some(it.base_name.as_str()), "{name}");
        }
    }
}
