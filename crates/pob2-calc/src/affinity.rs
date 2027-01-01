//! Counts of equipped items by modifier tag.
//!
//! An Affinity line (`Grants Greater Leadership Affinity`) grants its Nth bonus once N equipped
//! items carry a modifier of its tag. The parser expands the line into its bonuses, each behind a
//! `MultiplierThreshold` on `AffinityItem<tag>`; this module supplies those multipliers, and
//! `<Element>ResistModItem` for modifiers that count resistance items.
//!
//! Path of Building stores a modifier's tags as `{tags:…}` on the item line. Text copied from the
//! game has none, so the tags of such an item are inferred from its lines ([`inferred_tags`]) and
//! the count is reported as an estimate.

use std::collections::{BTreeMap, BTreeSet};

use pob2_mods::ModKind;

use crate::equipment::EquippedSlot;
use crate::item::{LineSection, ParsedItem};

/// Diagnostic code of a tag count that includes inferred tags.
pub const INFERRED_TAGS: &str = "item.modifier_tags_inferred";

/// Words of a line that suggest a modifier tag. Estimate: the client assigns tags per modifier, not
/// by wording. Only used for lines without `{tags:…}`.
const TAG_WORDS: [(&str, &[&str]); 19] = [
    ("ailment", &["ignite", "shock", "freeze", "chill", "poison", "bleed", "ailment"]),
    ("armour", &["armour"]),
    ("attack", &["attack", "melee", "accuracy"]),
    ("aura", &["aura"]),
    ("caster", &["spell", "cast speed"]),
    ("chaos", &["chaos"]),
    ("cold", &["cold"]),
    ("critical", &["critical"]),
    ("curse", &["curse"]),
    ("energy_shield", &["energy shield"]),
    ("evasion", &["evasion"]),
    ("fire", &["fire"]),
    ("life", &["life"]),
    ("lightning", &["lightning"]),
    ("mana", &["mana"]),
    ("minion", &["minion"]),
    ("physical", &["physical"]),
    ("resistance", &["resistance"]),
    ("speed", &["speed"]),
];

/// Tags inferred from the item's implicit and explicit lines.
fn inferred_tags(item: &ParsedItem) -> BTreeSet<&'static str> {
    let mut tags = BTreeSet::new();
    for line in own_lines(item) {
        let low = line.text().to_ascii_lowercase();
        tags.extend(TAG_WORDS.iter().filter(|(_, words)| words.iter().any(|w| low.contains(w))).map(|(tag, _)| *tag));
    }
    tags
}

fn own_lines(item: &ParsedItem) -> impl Iterator<Item = &crate::item::ItemLine> {
    item.lines.iter().filter(|l| matches!(l.section, LineSection::Implicit | LineSection::Explicit))
}

/// Opposite ring slot mirrored by `Kalandra's Touch` (`Ring 1` <-> `Ring 2`).
pub(crate) fn opposite_ring(slot: &str) -> Option<&'static str> {
    match slot {
        "Ring 1" => Some("Ring 2"),
        "Ring 2" => Some("Ring 1"),
        _ => None,
    }
}

/// Multipliers of the equipped items, and the slots whose tags had to be inferred.
pub fn item_tag_multipliers(items: &[EquippedSlot]) -> (BTreeMap<String, f64>, Vec<String>) {
    let mut out = BTreeMap::new();
    let mut inferred = Vec::new();
    for slot in items.iter().filter(|s| !matches!(s.parsed.base.item_type.as_str(), "Jewel" | "Flask" | "Charm")) {
        let item = if slot.parsed.name.contains("Kalandra's Touch") {
            let Some(other) = opposite_ring(&slot.slot)
                .and_then(|o| items.iter().find(|s| s.slot == o))
                .filter(|s| !s.parsed.name.contains("Kalandra's Touch"))
            else {
                continue;
            };
            &other.parsed
        } else {
            &slot.parsed
        };
        let mut count = |name: String| *out.entry(name).or_insert(0.0) += 1.0;
        if item.modifier_tags.is_empty() && own_lines(item).next().is_some() {
            inferred.push(slot.slot.clone());
            inferred_tags(item).into_iter().for_each(|t| count(format!("AffinityItem{t}")));
        }
        item.modifier_tags.iter().for_each(|t| count(format!("AffinityItem{t}")));
        for resist in ["Fire", "Cold", "Lightning", "Chaos"] {
            let name = format!("{resist}Resist");
            let grants = own_lines(item)
                .flat_map(|l| l.mods())
                .any(|m| m.kind == ModKind::Base && (m.name == name || (resist != "Chaos" && m.name == "ElementalResist")));
            if grants {
                count(format!("{resist}ResistModItem"));
            }
        }
    }
    (out, inferred)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sceptre_presence_wording_does_not_infer_aura_tag() {
        let mut tags = BTreeSet::new();
        let line = "allies in your presence deal 85% increased damage";
        tags.extend(
            TAG_WORDS
                .iter()
                .filter(|(_, words)| words.iter().any(|w| line.contains(w)))
                .map(|(tag, _)| *tag),
        );
        assert!(!tags.contains("aura"), "Presence mods on Sceptres do not carry the Aura tag: {tags:?}");

        let aura_line = "aura skills have 12% increased magnitudes";
        let aura_tags: BTreeSet<&str> = TAG_WORDS
            .iter()
            .filter(|(_, words)| words.iter().any(|w| aura_line.contains(w)))
            .map(|(tag, _)| *tag)
            .collect();
        assert!(aura_tags.contains("aura"));
    }
}
