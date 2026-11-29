//! CAP-02 §6.2: PoE2 in-game clipboard item text (`crates/pob2-model/tests/fixtures/clipboard/`),
//! imported through `pob2_model::itemtext::parse`, goes through `pob2_calc::item::parse_item`
//! with every mod line fully parsed (no unparsed line, no unmatched remainder), except the lines
//! the parser rules (extracted from PoB2's ModParser) do not model as stats, listed in
//! [`NOT_STAT_LINES`].
//!
//! Rune lines: game text gives only the combined `(rune)` stat lines, not the rune names. Like
//! PoB2's `Item:ParseRaw`, `parse_item` infers the socketed augments from those lines
//! (`item::infer_runes`) and rebuilds the rune lines (with their bonded lines) from the pack;
//! with no match the pasted lines apply as written.

mod common;

use common::*;
use pob2_calc::item::{LineSection, ParsedItem};
use pob2_model::{itemtext, resolve, ModSection, Rarity};
use pob2_mods::{ModKind, ModValue};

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

/// Parse one clipboard fixture through the model and the engine.
// @spec CAP-02#6.2
fn parsed(name: &str) -> (pob2_model::Item, ParsedItem) {
    let raw = String::from_utf8(bytes(&format!("crates/pob2-model/tests/fixtures/clipboard/{name}.txt"))).unwrap();
    let mut item = itemtext::parse(1, &raw);
    if item.rarity == Rarity::Magic {
        // Magic names carry affixes until import resolution (CAP-02 §8) picks the base.
        item.base_name = resolve::longest_base_in(pack(), &item.base_name).expect("magic base in pack").0.to_string();
    }
    let p = pob2_calc::item::parse_item(game(), parser(), &item, 90).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    (item, p)
}

// @spec CAP-02#6.2
#[test]
fn clipboard_items_parse_with_zero_unparsed_lines() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for name in FIXTURES {
        let (item, p) = parsed(name);
        assert!(item.runes.is_empty(), "{name}: clipboard text names no runes");
        // Every non-rune mod line reaches the engine (it may add base lines, e.g. a charm's buff).
        for m in item.mods.iter().filter(|m| m.section != ModSection::Rune) {
            assert!(p.lines.iter().any(|l| l.result.line == m.text), "{name}: {:?} not in the engine lines", m.text);
        }
        for l in &p.lines {
            checked += 1;
            if (!l.result.is_parsed() || l.result.extra.is_some()) && !NOT_STAT_LINES.contains(&l.result.line.as_str()) {
                failures.push(format!("{name}: {:?} (extra {:?})", l.result.line, l.result.extra));
            }
        }
    }
    assert!(failures.is_empty(), "unparsed clipboard lines:\n{}", failures.join("\n"));
    println!("{checked} engine lines checked ({} known non-stat)", NOT_STAT_LINES.len());
    assert_eq!(checked, CHECKED);
}

/// 57 non-rune lines + rune lines: 2 for the crossbow (its two runes stack into one stat line
/// and one bonded line), 3 each for the body armour and shield (stat + 2 bonded), 3 pasted lines
/// for the belt.
const CHECKED: usize = 68;

/// (fixture, inferred augments, unbonded rune line, (stat, value) it adds to the item's
/// base mod list, bonded rune lines).
type RuneCase = (&'static str, &'static [&'static str], &'static str, (&'static str, f64), &'static [&'static str]);
const RUNE_CASES: [RuneCase; 3] = [
    // 38% = Perfect Iron Rune (20%) + Greater Iron Rune (18%), the only 2-rune sum; the local
    // Physical Damage increase scales the crossbow's own damage.
    ("rare_crossbow", &["Perfect Iron Rune", "Greater Iron Rune"], "38% increased Physical Damage", ("PhysicalDamage", 38.0), &["40% increased effect of Fully Broken Armour"]),
    ("rare_body_armour", &["Greater Glacial Rune"], "+18% to Cold Resistance", ("ColdResist", 18.0), &["+20 to maximum Life", "+20 to maximum Mana"]),
    ("rare_shield", &["Greater Storm Rune"], "+18% to Lightning Resistance", ("LightningResist", 18.0), &["+20 to maximum Life", "+20 to maximum Mana"]),
];

// @spec CAP-02#6.2, CAP-05#6.3
#[test]
fn clipboard_rune_lines_resolve_socketed_runes_and_apply_their_stats() {
    for (name, runes, line, (stat, value), bonded) in RUNE_CASES {
        let (_, p) = parsed(name);
        assert_eq!(p.runes, runes, "{name}: inferred runes");
        assert!(!p.diagnostics.iter().any(|d| d.code == "item.rune_inference_failed"), "{name}: {:?}", p.diagnostics);
        let rune_lines: Vec<_> = p.lines.iter().filter(|l| l.section == LineSection::Rune).collect();
        let main: Vec<&str> = rune_lines.iter().filter(|l| !l.bonded).map(|l| l.result.line.as_str()).collect();
        let bonds: Vec<&str> = rune_lines.iter().filter(|l| l.bonded).map(|l| l.result.line.as_str()).collect();
        assert_eq!(main, [line], "{name}: rune lines rebuilt from the pack");
        assert_eq!(bonds, bonded, "{name}: bonded rune lines");
        assert!(rune_lines.iter().all(|l| l.augment_type.as_deref() == Some("Rune") && l.result.is_parsed()), "{name}");
        // The exact rune stat reaches the item's mod list, once.
        let hits: Vec<f64> = p
            .base_list
            .iter()
            .filter(|m| m.name == stat)
            .filter_map(|m| match m.value {
                ModValue::Number(n) => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(hits.iter().filter(|&&n| n == value).count(), 1, "{name}: {stat} {value} in {hits:?}");
        // Bonded lines stay out of the base list (they need the bonded unlock).
        assert_eq!(p.bonded.len(), bonded.len(), "{name}");
    }
    // The crossbow's 38% rune is a local increase on top of the 120% explicit one.
    let (_, p) = parsed("rare_crossbow");
    let inc: f64 = p.base_list.iter().filter(|m| m.name == "PhysicalDamage" && m.kind == ModKind::Inc).filter_map(|m| if let ModValue::Number(n) = m.value { Some(n) } else { None }).sum();
    assert_eq!(inc, 158.0);
}

/// A unique belt has no rune category in the pack (Darkness Enthroned's "as though it was a
/// Helmet" slot override is not modelled), so nothing is inferred and the pasted lines apply.
// @spec CAP-02#6.2, CAP-05#6.3
#[test]
fn unmatched_clipboard_rune_lines_apply_as_written() {
    let (_, p) = parsed("pob_spec_darkness_enthroned");
    assert!(p.runes.is_empty());
    assert!(p.diagnostics.iter().any(|d| d.code == "item.rune_inference_failed"));
    let lines: Vec<&str> = p.lines.iter().filter(|l| l.section == LineSection::Rune).map(|l| l.result.line.as_str()).collect();
    assert_eq!(lines, ["28% increased Armour, Evasion and Energy Shield", "12% increased Skill Effect Duration", "12% increased Cooldown Recovery Rate"]);
    assert!(p.base_list.iter().any(|m| m.name == "CooldownRecovery" && m.value == ModValue::Number(12.0)));
}

/// Adversarial clipboard text with dozens of rune sockets and an unreachable rune total must
/// terminate immediately (bounded DFS) and fall back to applying the pasted rune line as written.
// @spec CAP-02#6.2, CAP-05#6.3
#[test]
fn adversarial_many_sockets_rune_inference_is_bounded() {
    let sockets = vec!["S"; 64].join(" ");
    let raw = format!(
        "Item Class: Body Armours\nRarity: Rare\nDoom Shell\nVile Robe\n--------\nSockets: {sockets}\n--------\nItem Level: 80\n--------\n+999% to Fire Resistance (rune)\n+50 to maximum Energy Shield\n"
    );
    let mut item = pob2_model::itemtext::parse(1, &raw);
    if game().base(&item.base_name).is_none() && !item.rarity.has_title() {
        let full = item.display_name();
        if let Some((bn, pos)) = pob2_model::resolve::longest_base_in(pack(), &full) {
            item.base_name = bn.to_owned();
            item.name_prefix = (pos > 0).then(|| full[..pos].to_owned());
        }
    }
    let p = pob2_calc::item::parse_item(game(), parser(), &item, 97).expect("adversarial item parses without hanging");
    assert!(p.runes.is_empty());
    assert!(p.diagnostics.iter().any(|d| d.code == "item.rune_inference_failed"));
}
