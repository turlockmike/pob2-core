//! PoE2 in-game `Ctrl+C` / `Ctrl+Alt+C` clipboard item text (CAP-02 §6.2), converted to PoB item
//! text so [`crate::itemtext::parse`], and with it every consumer of item text (XML import,
//! what-if item swaps, CAP-05 item parsing), accepts both forms.
//!
//! The clipboard form differs from PoB text: an `Item Class:` header, `--------` section
//! separators instead of `Implicits: N`, `(augmented)` / `(unmet)` value suffixes, trailing
//! `(implicit)` / `(enchant)` / `(rune)` / `(fractured)` / `(desecrated)` / `(crafted)` tags
//! instead of `{tag}` prefixes, GGG `[Tag|Display]` markup, a property block (defences, damage,
//! charm/flask charges) that PoB recomputes from the base, a requirement block, and trailing
//! flavour / usage text. `Ctrl+Alt+C` adds `{ Prefix Modifier "Name" (Tier: 1) }` headers and
//! `(min-max)` roll ranges; both are dropped.

use pob2_data::strip_markup;

/// The clipboard section separator.
pub const SEPARATOR: &str = "--------";

/// Trailing line tags → PoB `{tag}` prefix (`None` = implicit, which has no PoB prefix but
/// belongs to the `Implicits: N` zone).
const LINE_TAGS: [(&str, Option<&str>); 7] = [
    ("implicit", None),
    ("enchant", Some("enchant")),
    ("rune", Some("rune")),
    ("fractured", Some("fractured")),
    ("desecrated", Some("desecrated")),
    ("crafted", Some("crafted")),
    ("mutated", Some("mutated")),
];

/// `Ctrl+Alt+C` modifier header words → PoB `{tag}` prefix for the lines below the header.
const HEADER_TAGS: [(&str, &str); 3] = [("Crafted", "crafted"), ("Fractured", "fractured"), ("Desecrated", "desecrated")];

/// Value suffixes on property / requirement lines.
const VALUE_SUFFIXES: [&str; 3] = ["(augmented)", "(unmet)", "(Max)"];

/// Usage / instruction text GGG appends to jewels, flasks, charms, relics and waystones.
const USAGE_PREFIXES: [&str; 9] = [
    "Place into an allocated",
    "Right click to",
    "Right-click to",
    "Can only hold charges",
    "Can be used in a personal Map Device",
    "Travel to this Map",
    "Place in a Relic Altar",
    "Used automatically when",
    "Can be socketed",
];

/// `true` when `raw` looks like in-game clipboard text: a `--------` separator line and a first
/// line of `Item Class:` or `Rarity:`. PoB item text never contains the separator.
// @spec CAP-02#6.2
pub fn is_clipboard(raw: &str) -> bool {
    let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
    let first_ok = lines.next().is_some_and(|l| l.starts_with("Item Class:") || l.starts_with("Rarity:"));
    first_ok && raw.lines().any(|l| l.trim() == SEPARATOR)
}

/// Strip `(augmented)` / `(unmet)` suffixes from a property value.
// @spec CAP-02#6.2
fn clean_value(v: &str) -> String {
    let mut v = v.trim();
    loop {
        let before = v;
        for s in VALUE_SUFFIXES {
            v = v.strip_suffix(s).map(str::trim_end).unwrap_or(v);
        }
        if v == before {
            return v.to_owned();
        }
    }
}

/// Split trailing ` (tag)` markers off a mod line: (implicit?, PoB prefixes, text).
// @spec CAP-02#6.2
fn split_tags(line: &str) -> (bool, Vec<&'static str>, &str) {
    let mut text = line.trim_end();
    let mut implicit = false;
    let mut tags = Vec::new();
    'outer: loop {
        for (name, prefix) in LINE_TAGS {
            let marker = format!("({name})");
            if let Some(rest) = text.strip_suffix(marker.as_str()) {
                text = rest.trim_end();
                match prefix {
                    None => implicit = true,
                    Some(p) => tags.insert(0, p),
                }
                continue 'outer;
            }
        }
        return (implicit, tags, text);
    }
}

/// Remove `Ctrl+Alt+C` roll ranges: `+124(100-129)` → `+124`, `1.5(1.2-1.8)%` → `1.5%`.
// @spec CAP-02#6.2
fn strip_ranges(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'(' && i > 0 && b[i - 1].is_ascii_digit() {
            if let Some(len) = line[i + 1..].find(')') {
                let inner = &line[i + 1..i + 1 + len];
                let is_range = inner.contains('-')
                    && inner.split('-').filter(|s| !s.is_empty()).all(|s| s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '+'))
                    && inner.chars().any(|c| c.is_ascii_digit());
                if is_range {
                    i += len + 2;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().expect("index is on a char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// One clipboard mod line, ready for PoB text.
struct ModOut {
    zone: Zone,
    text: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Zone {
    Rune,
    Enchant,
    Implicit,
    Explicit,
}

/// Convert clipboard item text to PoB item text (`Rarity:` / name lines / headers /
/// `Implicits: N` / `{tag}`-prefixed mods / trailing flags). Never panics; text that is not
/// clipboard text is returned normalised and otherwise unchanged.
// @spec CAP-02#6.2
pub fn to_pob(raw: &str) -> String {
    if !is_clipboard(raw) {
        return crate::itemtext::normalise(raw);
    }
    let lines: Vec<String> = raw.lines().map(|l| strip_markup(l.trim()).into_owned()).filter(|l| !l.is_empty()).collect();
    let mut sections: Vec<Vec<&str>> = vec![Vec::new()];
    for l in &lines {
        if l == SEPARATOR {
            sections.push(Vec::new());
        } else {
            sections.last_mut().expect("starts non-empty").push(l.as_str());
        }
    }
    sections.retain(|s| !s.is_empty());
    let Some((head, rest)) = sections.split_first() else { return String::new() };

    // Header: `Item Class:`, `Rarity:`, then one (magic / normal / unidentified) or two name lines.
    let mut rarity = "NORMAL".to_owned();
    let mut names = Vec::new();
    for l in head {
        if let Some(r) = l.strip_prefix("Rarity:") {
            rarity = r.trim().to_ascii_uppercase();
        } else if !l.starts_with("Item Class:") {
            names.push(*l);
        }
    }

    // Sections up to and including the one with `Item Level:` are properties / requirements /
    // sockets; the rest are mods. Without an `Item Level:` line, every leading section whose
    // lines are all `Key: value` (or `Requirements:`) counts as a property section.
    let ilvl_at = rest.iter().position(|s| s.iter().any(|l| l.starts_with("Item Level:")));
    let prop_end = match ilvl_at {
        Some(n) => n + 1,
        None => rest.iter().take_while(|s| s.iter().all(|l| l.contains(':') && !split_tags(l).0 && split_tags(l).1.is_empty())).count(),
    };
    let mut headers: Vec<String> = Vec::new();
    let mut quality = None;
    let mut level_req = None;
    for sec in &rest[..prop_end.min(rest.len())] {
        let mut in_requirements = false;
        for l in sec {
            if *l == "Requirements:" {
                in_requirements = true;
                continue;
            }
            let Some((k, v)) = l.split_once(':') else { continue };
            let (k, v) = (k.trim(), clean_value(v));
            match k {
                "Quality" => quality = crate::itemtext::leading_u32(&v),
                "Item Level" => headers.push(format!("Item Level: {v}")),
                "Sockets" => headers.push(format!("Sockets: {v}")),
                "Radius" => headers.push(format!("Radius: {v}")),
                "Limited to" => headers.push(format!("Limited to: {v}")),
                "Charm Slots" => headers.push(format!("Charm Slots: {v}")),
                "Level" if in_requirements => level_req = crate::itemtext::leading_u32(&v),
                // One-line form: `Requires: Level 78, 157 Int`.
                "Requires" => level_req = v.split(',').find_map(|p| p.trim().strip_prefix("Level ")).and_then(crate::itemtext::leading_u32),
                _ => {}
            }
        }
    }

    let mut mods: Vec<ModOut> = Vec::new();
    let mut flags: Vec<&str> = Vec::new();
    let mut explicit_seen = false;
    let unique = rarity == "UNIQUE" || rarity == "RELIC";
    for sec in rest.iter().skip(prop_end) {
        // (implicit?, prefixes, text) per mod line. `Ctrl+Alt+C` marks implicits (and crafted /
        // fractured / desecrated mods) by the `{ … Modifier … }` header above the line rather
        // than a trailing tag.
        let mut parsed: Vec<(bool, Vec<&str>, String)> = Vec::new();
        let mut has_headers = false;
        let mut usage = false;
        let mut header: (bool, Option<&'static str>) = (false, None);
        for l in sec {
            match *l {
                "Corrupted" | "Twice Corrupted" | "Sanctified" | "Mirrored" => flags.push(l),
                "Unidentified" | "Split" => {}
                _ if l.starts_with("Note:") => {}
                // `{ Prefix Modifier "Hale" (Tier: 1) — Life }` / `{ Implicit Modifier }`.
                _ if l.starts_with('{') && l.ends_with('}') => {
                    has_headers = true;
                    header = (l.contains("Implicit Modifier"), HEADER_TAGS.iter().find(|(k, _)| l.contains(k)).map(|(_, t)| *t));
                }
                // Reminder text: `(Implicit Modifiers are those that come from …)`.
                _ if l.starts_with('(') && l.ends_with(')') => {}
                _ => {
                    usage |= USAGE_PREFIXES.iter().any(|p| l.starts_with(p));
                    let (imp, mut tags, text) = split_tags(l);
                    if let Some(t) = header.1.filter(|t| !tags.contains(t)) {
                        tags.push(t);
                    }
                    // `… — Unscalable Value` annotations.
                    let text = text.split(" \u{2014} ").next().unwrap_or(text);
                    parsed.push((imp || header.0, tags, strip_ranges(text)));
                }
            }
        }
        if parsed.is_empty() || usage {
            continue;
        }
        // A section of only `Grants Skill:` lines is the base's granted skill (implicit zone).
        if parsed.iter().all(|(_, _, t)| t.starts_with("Grants Skill:")) {
            parsed.iter_mut().for_each(|p| p.0 = true);
        }
        let implicit_like = parsed.iter().all(|(imp, tags, _)| *imp || tags.contains(&"enchant") || tags.contains(&"rune"));
        if !implicit_like {
            if explicit_seen && unique && !has_headers {
                // A second untagged block on a unique is its flavour text.
                continue;
            }
            explicit_seen = true;
        }
        for (imp, tags, text) in parsed {
            let zone = if tags.contains(&"rune") {
                Zone::Rune
            } else if tags.contains(&"enchant") {
                Zone::Enchant
            } else if imp {
                Zone::Implicit
            } else {
                Zone::Explicit
            };
            let prefix: String = tags.iter().map(|t| format!("{{{t}}}")).collect();
            mods.push(ModOut { zone, text: format!("{prefix}{text}") });
        }
    }
    // PoB keeps rune, enchant and implicit lines in the `Implicits: N` zone, in that order
    // (`Item:BuildRaw`), followed by the explicit lines; the sort is stable within a zone.
    mods.sort_by_key(|m| m.zone);

    let mut out = vec![format!("Rarity: {rarity}")];
    out.extend(names.iter().map(|n| n.to_string()));
    if let Some(q) = quality {
        out.push(format!("Quality: {q}"));
    }
    out.extend(headers);
    if let Some(l) = level_req {
        out.push(format!("LevelReq: {l}"));
    }
    let implicit_count = mods.iter().filter(|m| m.zone != Zone::Explicit).count();
    out.push(format!("Implicits: {implicit_count}"));
    out.extend(mods.into_iter().map(|m| m.text));
    for f in ["Mirrored", "Sanctified", "Twice Corrupted", "Corrupted"] {
        if flags.contains(&f) && !(f == "Corrupted" && flags.contains(&"Twice Corrupted")) {
            out.push(f.to_owned());
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec CAP-02#6.2
    fn detection() {
        assert!(is_clipboard("Item Class: Rings\nRarity: Rare\nX\nRuby Ring\n--------\nItem Level: 1"));
        assert!(is_clipboard("\r\n  Rarity: Magic\r\nX\r\n--------\r\n"));
        assert!(!is_clipboard("Rarity: RARE\nX\nRuby Ring\nImplicits: 0"));
        assert!(!is_clipboard("hello\n--------"));
        assert!(!is_clipboard(""));
    }

    #[test]
    // @spec CAP-02#6.2
    fn tags_values_and_ranges() {
        assert_eq!(split_tags("+18% to Cold Resistance (rune)"), (false, vec!["rune"], "+18% to Cold Resistance"));
        assert_eq!(split_tags("+5 to Strength (implicit)"), (true, vec![], "+5 to Strength"));
        assert_eq!(split_tags("+5 to Strength (fractured) (crafted)"), (false, vec!["fractured", "crafted"], "+5 to Strength"));
        assert_eq!(split_tags("+5 to Strength"), (false, vec![], "+5 to Strength"));
        assert_eq!(clean_value(" +20% (augmented)"), "+20%");
        assert_eq!(clean_value("157 (unmet)"), "157");
        assert_eq!(strip_ranges("+124(100-129) to maximum Energy Shield"), "+124 to maximum Energy Shield");
        assert_eq!(strip_ranges("Adds 3(2-4) to 7(6-8) Fire Damage"), "Adds 3 to 7 Fire Damage");
        assert_eq!(strip_ranges("1.5(1.2-1.8)% of Damage"), "1.5% of Damage");
        assert_eq!(strip_ranges("Gain 5 (of 10) Rage"), "Gain 5 (of 10) Rage");
        assert_eq!(strip_ranges("x(1-2)ünï"), "x(1-2)ünï");
        assert_eq!(strip_ranges("-4(-5--3) to x"), "-4 to x");
    }

    #[test]
    // @spec CAP-02#6.2, CAP-02#11.6
    fn malformed_clipboard_never_panics() {
        for raw in [
            "Rarity: Rare\n--------",
            "Item Class: X\n--------\n--------\n--------",
            "Rarity:\n--------\nItem Level:\n--------\n(implicit)\n(rune)",
            "Rarity: Unique\nA\nB\n--------\nRequirements:\nLevel:\n--------\n{ x }\n--------\n9(1-",
            "Item Class: Belts\nRarity: Unique\n--------\nRequires: Level , 5 Str\n--------\nCorrupted",
        ] {
            let pob = to_pob(raw);
            assert!(pob.starts_with("Rarity: "), "{pob}");
            let _ = crate::itemtext::parse(1, raw);
        }
        assert_eq!(to_pob("Rarity: RARE\nX\nY\nImplicits: 0"), "Rarity: RARE\nX\nY\nImplicits: 0");
    }
}
