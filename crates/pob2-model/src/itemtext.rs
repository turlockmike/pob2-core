//! PoB item text (CAP-02 §6.2): parse to structured [`Item`] fields following PoB2
//! `Item:ParseRaw` (rarity, name/base lines, headers, `Implicits: N`, `{tag}` prefixes,
//! trailing `Corrupted`/`Sanctified`/`Mirrored`), and build text following `Item:BuildRaw`.
//! PoE2 in-game clipboard text is converted to PoB text first ([`crate::clipboard`], §6.2).

use crate::doc::{Item, ItemFlags, ModLine, ModSection, Rarity, RuneRef};
use pob2_data::strip_markup;
use std::collections::BTreeMap;

/// Header keys PoB writes between the name lines and `Implicits:`.
const HEADER_KEYS: &[&str] = &[
    "Unique ID",
    "Item Level",
    "Quality",
    "Sockets",
    "Rune",
    "LevelReq",
    "Radius",
    "Limited to",
    "Charm Slots",
    "Spirit",
    "Armour",
    "Evasion",
    "Energy Shield",
    "Runic Ward",
    "Physical Damage",
    "Elemental Damage",
    "Chaos Damage",
    "Critical Hit Chance",
    "Attacks per Second",
    "League",
    "Unreleased",
    "Crafted",
    "Prefix",
    "Suffix",
    "Catalyst",
    "CatalystQuality",
    "Cluster Jewel Skill",
    "Cluster Jewel Node Count",
    "Talisman Tier",
    "Version",
    "Selected Version",
    "Base Variant",
    "Selected Base Variant",
    "Variant",
    "Selected Variant",
    "Selected Variant Group",
    "Has Alt Variant",
    "Selected Alt Variant",
    "Has Alt Variant Two",
    "Selected Alt Variant Two",
    "Has Alt Variant Three",
    "Selected Alt Variant Three",
    "Has Alt Variant Four",
    "Selected Alt Variant Four",
    "Has Alt Variant Five",
    "Selected Alt Variant Five",
    "Allow Duplicate Variants",
    "Requires",
    "Item Class",
];

fn header(line: &str) -> Option<(&str, &str)> {
    if let Some(rest) = line.strip_prefix("Requires Class ") {
        return Some(("Requires Class", rest.trim()));
    }
    let (k, v) = line.split_once(':')?;
    HEADER_KEYS.contains(&k).then(|| (k, v.trim()))
}

pub(crate) fn leading_u32(s: &str) -> Option<u32> {
    let digits: String = s.trim_start_matches('+').chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Normalise item text: trim each line, drop blank lines, `\r\n` → `\n`.
pub fn normalise(raw: &str) -> String {
    raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Split PoB `{tag}` prefixes off a mod line: returns (flags/prefixes, text).
fn split_prefixes(mut line: &str) -> (Vec<String>, &str) {
    let mut tags = Vec::new();
    while line.starts_with('{') {
        let Some(close) = line.find('}') else { break };
        tags.push(line[1..close].to_owned());
        line = &line[close + 1..];
    }
    (tags, line)
}

/// Build a mod line from a PoB text line in the implicit zone (`implicit`) or explicit zone.
pub fn parse_mod_line(line: &str, implicit_zone: bool) -> ModLine {
    let (tags, text) = split_prefixes(line);
    let mut section = if implicit_zone { ModSection::Implicit } else { ModSection::Explicit };
    let mut mutated = false;
    let mut prefixes = Vec::new();
    for t in tags {
        match t.as_str() {
            "rune" => section = ModSection::Rune,
            "enchant" if section != ModSection::Rune => section = ModSection::Enchant,
            "enchant" => {}
            "crafted" => section = ModSection::Crafted,
            "fractured" => section = ModSection::Fractured,
            "desecrated" => section = ModSection::Desecrated,
            "mutated" => mutated = true,
            _ => prefixes.push(t),
        }
    }
    let text = strip_markup(text).into_owned();
    ModLine { section, bonded: text.starts_with("Bonded:"), mutated, prefixes, text }
}

/// Parse PoB item text, or PoE2 in-game `Ctrl+C` clipboard text (converted to PoB text first,
/// so `raw` always holds PoB text). `id` is the XML item id. Base resolution (longest base-name
/// match for magic/normal items) is done later against the pack.
pub fn parse(id: u32, raw: &str) -> Item {
    let raw = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let norm = if crate::clipboard::is_clipboard(raw) { crate::clipboard::to_pob(raw) } else { normalise(raw) };
    let lines: Vec<&str> = norm.lines().collect();
    let mut i = 0;
    let mut rarity = Rarity::Normal;
    if let Some(r) = lines.first().and_then(|l| l.strip_prefix("Rarity:")) {
        rarity = Rarity::parse(r).unwrap_or(Rarity::Normal);
        i = 1;
    }
    let mut title = None;
    let base_name;
    if rarity.has_title() && i + 1 < lines.len() && header(lines[i + 1]).is_none() {
        title = Some(lines[i].to_owned());
        base_name = lines[i + 1].to_owned();
        i += 2;
    } else {
        base_name = lines.get(i).map(|s| s.to_string()).unwrap_or_default();
        i += 1;
    }
    let mut item = Item {
        id,
        unique_id: None,
        rarity,
        title,
        base_name,
        name_prefix: None,
        name_suffix: None,
        base_res: Default::default(),
        unique_res: Default::default(),
        item_level: None,
        quality: None,
        catalyst: None,
        catalyst_quality: None,
        rune_sockets: 0,
        jewel_sockets: 0,
        runes: Vec::new(),
        mods: Vec::new(),
        flags: ItemFlags::default(),
        level_req: None,
        class_restriction: None,
        charm_limit: None,
        radius: None,
        limit: None,
        anoints: Vec::new(),
        socketed_gems: Vec::new(),
        properties: Vec::new(),
        flavour: Vec::new(),
        raw: Some(norm.clone()),
        xml_extra: BTreeMap::new(),
    };
    let has_implicits_line = lines[i.min(lines.len())..].iter().any(|l| l.starts_with("Implicits:"));
    let mut implicit_left: Option<usize> = None;
    let mut in_headers = true;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        match line {
            "Corrupted" => {
                item.flags.corrupted = true;
                continue;
            }
            "Twice Corrupted" => {
                item.flags.corrupted = true;
                item.flags.double_corrupted = true;
                continue;
            }
            "Sanctified" => {
                item.flags.sanctified = true;
                continue;
            }
            "Mirrored" => {
                item.flags.mirrored = true;
                continue;
            }
            _ => {}
        }
        if in_headers {
            if let Some(n) = line.strip_prefix("Implicits:") {
                implicit_left = Some(n.trim().parse().unwrap_or(0));
                in_headers = false;
                continue;
            }
            if let Some((k, v)) = header(line) {
                match k {
                    "Unique ID" => item.unique_id = Some(v.to_owned()),
                    "Item Level" => item.item_level = leading_u32(v),
                    "Quality" => item.quality = leading_u32(v),
                    "Catalyst" => {
                        if !v.is_empty() && v != "None" {
                            item.catalyst = Some(v.to_owned());
                        }
                    }
                    "CatalystQuality" => item.catalyst_quality = leading_u32(v),
                    "Sockets" => {
                        for s in v.split_whitespace() {
                            if s.eq_ignore_ascii_case("J") {
                                item.jewel_sockets += 1;
                            } else {
                                item.rune_sockets += 1;
                            }
                        }
                    }
                    "Rune" => {
                        if v != "None" && !v.is_empty() {
                            item.runes.push(RuneRef { name: v.to_owned(), res: Default::default() });
                        }
                    }
                    "LevelReq" => item.level_req = leading_u32(v),
                    "Radius" => item.radius = Some(v.to_owned()),
                    "Limited to" => item.limit = leading_u32(v),
                    "Charm Slots" => item.charm_limit = leading_u32(v),
                    "Requires Class" => item.class_restriction = Some(v.to_owned()),
                    _ => {}
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("Quality (") {
                if let Some((kind, val)) = rest.split_once("):") {
                    let cat = kind.trim().trim_end_matches("Modifiers").trim();
                    if !cat.is_empty() {
                        item.catalyst = Some(cat.to_owned());
                        item.catalyst_quality = leading_u32(val.trim());
                    }
                    continue;
                }
            }
            if has_implicits_line {
                // Unrecognised header-zone line (kept in `raw`).
                continue;
            }
            in_headers = false;
        }
        let implicit_zone = match implicit_left.as_mut() {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        };
        item.mods.push(parse_mod_line(line, implicit_zone));
    }
    item.flags.fractured = item.mods.iter().any(|m| m.section == ModSection::Fractured);
    item.flags.desecrated = item.mods.iter().any(|m| m.section == ModSection::Desecrated);
    item.flags.mutated = item.mods.iter().any(|m| m.mutated);
    item.anoints = crate::ggg::anoints_of(&item.mods);
    item
}

fn write_mod(m: &ModLine, out: &mut Vec<String>) {
    let mut tags = String::new();
    match m.section {
        ModSection::Rune => tags.push_str("{rune}"),
        ModSection::Enchant => tags.push_str("{enchant}"),
        ModSection::Crafted => tags.push_str("{crafted}"),
        ModSection::Fractured => tags.push_str("{fractured}"),
        ModSection::Desecrated => tags.push_str("{desecrated}"),
        _ => {}
    }
    if m.mutated {
        tags.push_str("{mutated}");
    }
    for p in &m.prefixes {
        tags.push('{');
        tags.push_str(p);
        tags.push('}');
    }
    for (n, part) in m.text.split('\n').enumerate() {
        if n == 0 {
            out.push(format!("{tags}{part}"));
        } else {
            out.push(part.to_owned());
        }
    }
}

/// PoB item text for `item` (`Item:BuildRaw` order). Items imported from XML return their raw text.
pub fn build(item: &Item) -> String {
    if let Some(raw) = &item.raw {
        return raw.clone();
    }
    let mut out: Vec<String> = vec![format!("Rarity: {}", item.rarity.as_str())];
    match &item.title {
        Some(t) => {
            out.push(t.clone());
            out.push(item.base_name.clone());
        }
        None => out.push(item.display_name()),
    }
    if let Some(c) = item.charm_limit {
        out.push(format!("Charm Slots: {c}"));
    }
    if let Some(u) = &item.unique_id {
        out.push(format!("Unique ID: {u}"));
    }
    if let Some(l) = item.item_level {
        out.push(format!("Item Level: {l}"));
    }
    if let Some(q) = item.quality {
        out.push(format!("Quality: {q}"));
    }
    if item.rune_sockets > 0 {
        out.push(format!("Sockets: {}", vec!["S"; item.rune_sockets as usize].join(" ")));
        for n in 0..item.rune_sockets as usize {
            out.push(format!("Rune: {}", item.runes.get(n).map(|r| r.name.as_str()).unwrap_or("None")));
        }
    }
    if item.jewel_sockets > 0 {
        out.push(format!("Sockets: {}", vec!["J"; item.jewel_sockets as usize].join(" ")));
    }
    if let Some(l) = item.level_req {
        out.push(format!("LevelReq: {l}"));
    }
    if let Some(r) = &item.radius {
        out.push(format!("Radius: {r}"));
    }
    if let Some(l) = item.limit {
        out.push(format!("Limited to: {l}"));
    }
    if let Some(c) = &item.class_restriction {
        out.push(format!("Requires Class {c}"));
    }
    // Utility mods are part of the charm base in PoB (its importer ignores them); not written.
    let zone = |s: ModSection| matches!(s, ModSection::Rune | ModSection::Enchant | ModSection::Implicit);
    let mut implicit_lines = Vec::new();
    for section in [ModSection::Rune, ModSection::Enchant, ModSection::Implicit] {
        for m in item.lines(section) {
            write_mod(m, &mut implicit_lines);
        }
    }
    out.push(format!("Implicits: {}", implicit_lines.len()));
    out.extend(implicit_lines);
    for m in item.mods.iter().filter(|m| !zone(m.section) && m.section != ModSection::Utility) {
        write_mod(m, &mut out);
    }
    if item.flags.mirrored {
        out.push("Mirrored".into());
    }
    if item.flags.sanctified {
        out.push("Sanctified".into());
    }
    if item.flags.double_corrupted {
        out.push("Twice Corrupted".into());
    } else if item.flags.corrupted {
        out.push("Corrupted".into());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "
        Rarity: UNIQUE
        Tempest Cry
        Rattling Sceptre
        Unique ID: abc
        Item Level: 82
        Quality: 20
        Sockets: S S
        Rune: Primate Idol
        Rune: None
        LevelReq: 78
        Implicits: 2
        {rune}Allies in your Presence deal 40% increased Damage
        {enchant}Allocates Warlord Leader
        +4 to Level of all Minion Skills
        {fractured}+3 to Level of all Minion Skills
        {desecrated}{range:0.5}44% increased Spirit
        {mutated}+4 to Level of all Skills
        Bonded: +40 to maximum Life
        Sanctified
        Corrupted
    ";

    #[test]
    fn parses_pob_item_text() {
        let it = parse(7, RAW);
        assert_eq!(it.rarity, Rarity::Unique);
        assert_eq!(it.title.as_deref(), Some("Tempest Cry"));
        assert_eq!(it.base_name, "Rattling Sceptre");
        assert_eq!((it.item_level, it.quality, it.level_req), (Some(82), Some(20), Some(78)));
        assert_eq!(it.rune_sockets, 2);
        assert_eq!(it.runes.len(), 1);
        let secs: Vec<_> = it.mods.iter().map(|m| m.section).collect();
        assert_eq!(
            secs,
            [
                ModSection::Rune,
                ModSection::Enchant,
                ModSection::Explicit,
                ModSection::Fractured,
                ModSection::Desecrated,
                ModSection::Explicit,
                ModSection::Explicit
            ]
        );
        assert_eq!(it.mods[4].prefixes, ["range:0.5"]);
        assert!(it.mods[5].mutated && it.mods[6].bonded);
        assert!(it.flags.sanctified && it.flags.corrupted && it.flags.fractured && it.flags.desecrated);
        assert_eq!(it.anoints.len(), 1);
        assert_eq!(it.anoints[0].name, "Warlord Leader");
    }

    #[test]
    fn build_then_parse_is_stable() {
        let mut it = parse(1, RAW);
        it.raw = None;
        let text = build(&it);
        let again = parse(1, &text);
        assert_eq!(again.mods, it.mods);
        assert_eq!(again.flags, it.flags);
        assert_eq!((again.title, again.base_name), (it.title, it.base_name));
        assert_eq!(normalise(&text), text);
    }

    #[test]
    fn garbage_text_does_not_panic() {
        for raw in ["", "Rarity:", "Rarity: RARE", "Implicits: 99\nx", "{{{{", "{a}{b", "Rarity: UNIQUE\nA\nSockets: S S S\nRune: X"] {
            let _ = build(&parse(1, raw));
        }
    }

    #[test]
    fn parses_windows_utf8_bom_item_text() {
        let bom_raw = "\u{FEFF}Rarity: UNIQUE\nBones of Ullr\nLattice Sandals\nImplicits: 0\n+30 to maximum Life\n";
        let it = parse(42, bom_raw);
        assert_eq!(it.rarity, Rarity::Unique);
        assert_eq!(it.title.as_deref(), Some("Bones of Ullr"));
        assert_eq!(it.base_name, "Lattice Sandals");
    }
}
