//! CAP-02 §6.2: PoE2 in-game clipboard item text (`crates/pob2-model/tests/fixtures/clipboard/`),
//! imported through `pob2_model::itemtext::parse`, goes through `pob2_calc::item::parse_item`
//! with every mod line fully parsed (no unparsed line, no unmatched remainder), except the lines
//! the parser rules (extracted from PoB2's ModParser) do not model as stats, listed in
//! [`NOT_STAT_LINES`].
//!
//! Rune lines: game text gives only the rune's stat text, not the rune name, and the engine
//! rebuilds rune lines from rune names (`item:UpdateRunes`). PoB2 infers the names from the
//! pasted lines (`Item:ParseRaw` "GAME" mode); until that lands here, clipboard rune lines are
//! imported and round-trip but contribute no engine lines. This test pins that gap.

mod common;

use common::*;
use pob2_model::{itemtext, resolve, ModSection, Rarity};

/// Every fixture except `alfred_example` (its base `Expert Hexer's Robe` is not in the 0.5 pack).
const FIXTURES: [&str; 15] = [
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
    "rare_shield",
    "rare_diamond",
    "unidentified_amulet",
    "pob_spec_spear",
    "pob_spec_darkness_enthroned",
];

/// Real 0.5 item text that PoB2's ModParser leaves unmatched whatever the import format: the
/// Headhunter effect and a charm's trigger condition (both straight from the pack's item data).
const NOT_STAT_LINES: [&str; 2] = ["When you kill a Rare monster, you gain its Modifiers for 60 seconds", "Used when you become Frozen"];

// @spec CAP-02#6.2
#[test]
fn clipboard_items_parse_with_zero_unparsed_lines() {
    let mut failures = Vec::new();
    let (mut checked, mut rune_lines) = (0, 0);
    for name in FIXTURES {
        let raw = String::from_utf8(bytes(&format!("crates/pob2-model/tests/fixtures/clipboard/{name}.txt"))).unwrap();
        let mut item = itemtext::parse(1, &raw);
        if item.rarity == Rarity::Magic {
            // Magic names carry affixes until import resolution (CAP-02 §8) picks the base.
            item.base_name = resolve::longest_base_in(pack(), &item.base_name).expect("magic base in pack").0.to_string();
        }
        let runes = item.mods.iter().filter(|m| m.section == ModSection::Rune).count();
        rune_lines += runes;
        assert!(item.runes.is_empty(), "{name}: clipboard text names no runes");
        let parsed = pob2_calc::item::parse_item(game(), parser(), &item, 90).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        // Every non-rune mod line reaches the engine (it may add base lines, e.g. a charm's buff).
        for m in item.mods.iter().filter(|m| m.section != ModSection::Rune) {
            assert!(parsed.lines.iter().any(|l| l.result.line == m.text), "{name}: {:?} not in the engine lines", m.text);
        }
        for l in &parsed.lines {
            checked += 1;
            if (!l.result.is_parsed() || l.result.extra.is_some()) && !NOT_STAT_LINES.contains(&l.result.line.as_str()) {
                failures.push(format!("{name}: {:?} (extra {:?})", l.result.line, l.result.extra));
            }
        }
    }
    assert!(failures.is_empty(), "unparsed clipboard lines:\n{}", failures.join("\n"));
    println!("{checked} engine lines checked ({} known non-stat), {rune_lines} rune lines not applied", NOT_STAT_LINES.len());
    assert_eq!((checked, rune_lines), (CHECKED, RUNES));
}

const CHECKED: usize = 57;
const RUNES: usize = 6;
