//! Rune / Soul Core stacking, slot augment categories, and reverse-lookup rune inference.

use std::collections::BTreeMap;

use pob2_data::Diagnostic;
use pob2_mods::ModParser;

use super::{ItemLine, LineSection};
use crate::constants::{BaseInfo, GameData};
use crate::CAP05;

/// PoB rune-line stacking: every number of `existing` is summed with the matching number of
/// `new` (`gsub("(%d%.?%d*)", …)`), formatted like Lua's `tostring`.
pub fn combine_rune_numbers(existing: &str, new: &str) -> String {
    let nums_new = scan_numbers(new);
    let mut out = String::with_capacity(existing.len());
    let mut idx = 0;
    let b = existing.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            i += 1;
            if i < b.len() && b[i] == b'.' {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let a: f64 = existing[start..i].trim_end_matches('.').parse().unwrap_or(0.0);
            let other = nums_new.get(idx).copied().unwrap_or(0.0);
            idx += 1;
            out.push_str(&lua_number(a + other));
            continue;
        }
        let ch = existing[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Numbers matched by Lua `(%d%.?%d*)` in order.
pub(super) fn scan_numbers(s: &str) -> Vec<f64> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            i += 1;
            if i < b.len() && b[i] == b'.' {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.push(s[start..i].trim_end_matches('.').parse().unwrap_or(0.0));
        } else {
            i += 1;
        }
    }
    out
}

/// Lua `tostring` of a number (integers without a fraction, else `%.14g`).
pub(super) fn lua_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let s = format!("{:.14}", n);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// `item:GetSocketedAugmentTypes()`: (`weapon` | `armour` | `caster` | none, specific type).
pub fn augment_categories(base: &BaseInfo) -> (Option<&'static str>, String) {
    let base_type = if base.weapon.is_some() {
        Some("weapon")
    } else if base.armour.is_some() {
        Some("armour")
    } else if base.has_tag("wand") || base.has_tag("staff") || base.has_tag("sceptre") {
        Some("caster")
    } else {
        None
    };
    let sub = base.sub_type.as_deref().map(str::to_lowercase);
    let it = base.item_type.to_lowercase();
    let specific = if sub.as_deref() == Some("warstaff") || it == "warstaff" {
        "quarterstaff".to_string()
    } else if it == "buckler"
        || base.has_tag("buckler")
        || (it == "shield" && (sub.as_deref() == Some("evasion") || base.name.to_lowercase().contains("buckler")))
    {
        "buckler".to_string()
    } else if it == "targe"
        || base.has_tag("targe")
        || (it == "shield" && base.name.to_lowercase().contains("targe"))
    {
        "targe".to_string()
    } else if crate::item::is_shield_type(&base.item_type) {
        "shield".to_string()
    } else {
        it
    };
    (base_type, specific)
}

/// Whether a PoE2 1.0 rune/idol slot key in the pack matches an item's `(base_type, specific)`
/// augment categories (including composite 1.0 keys like `"martial weapon wand or staff"`,
/// `"martial or caster weapon"`, `"caster weapon"`, `"buckler or targe"`, and `"non-parrying shields"`).
pub(super) fn slot_matches_rune_key(base_type: Option<&str>, specific: &str, key: &str) -> bool {
    if key == "all" || Some(key) == base_type || key == specific {
        return true;
    }
    match key {
        "buckler or targe" => matches!(specific, "buckler" | "targe"),
        "non-parrying shields" => specific == "shield",
        "martial weapon" => base_type == Some("weapon"),
        "caster weapon" => {
            base_type == Some("caster") || matches!(specific, "wand" | "staff" | "sceptre")
        }
        "martial or caster weapon" => {
            base_type == Some("weapon")
                || base_type == Some("caster")
                || matches!(specific, "wand" | "staff" | "sceptre")
        }
        "martial weapon wand or staff" => {
            base_type == Some("weapon") || matches!(specific, "wand" | "staff")
        }
        _ => false,
    }
}

/// `item:UpdateRunes()`: rune lines from the pack by slot category, combined per
/// `type:bonded:statOrder`, ordered by stat order.
pub(super) fn rune_lines<'k>(game: &'k GameData, parser: &ModParser, categories: &(Option<&'static str>, String), runes: &[String], socket_count: usize, subject: &str, diags: &mut Vec<Diagnostic>) -> Vec<ItemLine> {
    let (base_type, specific) = (categories.0, &categories.1);
    // Combined lines as text first (`type`, bonded, stat order, `#`-template, text); each final
    // text is parsed once below (intermediate stacking texts would be overwritten anyway).
    // Checking the `#`-template prevents distinct 1.0 runes that share `stat_order == 0.0` from
    // being summed into the first rune's stat (e.g. Glacial + Storm + Foundations -> "+156% Cold Res").
    struct Pending<'k> {
        kind: &'k str,
        bonded: bool,
        order: f64,
        template: String,
        text: String,
    }
    let mut pending: Vec<Pending<'_>> = Vec::new();
    let add = |kind: &'k str, line: &str, order: f64, bonded: bool, pending: &mut Vec<Pending<'k>>| {
        let template = rune_line_parts(line).0;
        if let Some(l) = pending.iter_mut().find(|l| l.bonded == bonded && l.order.to_bits() == order.to_bits() && l.kind == kind && l.template == template) {
            l.text = combine_rune_numbers(&l.text, line);
            return;
        }
        let pos = pending.iter().position(|l| l.order > order).unwrap_or(pending.len());
        pending.insert(pos, Pending { kind, bonded, order, template, text: line.to_string() });
    };
    for name in runes.iter().take(socket_count) {
        if name == "None" || name.is_empty() {
            continue;
        }
        let Some(entries) = game.rune(name) else {
            diags.push(Diagnostic::warning("item.unknown_rune_for_slot", CAP05, subject, format!("augment {name:?} is not in the pack")));
            continue;
        };
        let gathered: Vec<_> = entries
            .iter()
            .filter(|(slot_key, _)| slot_matches_rune_key(base_type, specific, slot_key))
            .map(|(_, e)| e)
            .collect();
        if gathered.is_empty() {
            diags.push(Diagnostic::warning("item.unknown_rune_for_slot", CAP05, subject, format!("augment {name:?} has no entry for slot category {:?}/{specific:?}; no mods applied", base_type.unwrap_or("-"))));
        }
        for e in gathered {
            for (i, l) in e.lines.iter().enumerate() {
                add(&e.kind, l, e.stat_order.get(i).copied().unwrap_or(0.0), false, &mut pending);
            }
            for (i, l) in e.bonded_lines.iter().enumerate() {
                add(&e.kind, l, e.bonded_stat_order.get(i).copied().unwrap_or(0.0), true, &mut pending);
            }
        }
    }
    pending
        .into_iter()
        .map(|p| {
            let mut l = ItemLine::new(LineSection::Rune, parser.parse(&p.text));
            l.bonded = p.bonded;
            l.augment_type = Some(p.kind.to_string());
            l.order = p.order;
            l
        })
        .collect()
}

/// `getRuneLineParts`: a rune line with every Lua `(%d%.?%d*)` number replaced by `#`, plus the
/// numbers (`[1]` when the line has none).
pub(super) fn rune_line_parts(line: &str) -> (String, Vec<f64>) {
    let b = line.as_bytes();
    let mut stripped = String::with_capacity(line.len());
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            i += 1;
            if i < b.len() && b[i] == b'.' {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            stripped.push('#');
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        stripped.push(ch);
        i += ch.len_utf8();
    }
    let mut values = scan_numbers(line);
    if values.is_empty() {
        values.push(1.0);
    }
    (stripped, values)
}

/// One augment's summed values for one stripped rune line (`statGroupedRunes[line][i]`).
pub(super) struct RuneCandidate<'k> {
    pub(super) name: &'k str,
    pub(super) values: Vec<f64>,
}

/// `addRuneValueSets`.
fn add_values(a: &[f64], b: &[f64]) -> Vec<f64> {
    (0..a.len().max(b.len())).map(|i| a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0)).collect()
}

/// `runeValueSetsEqual` (`eq`) / `runeValueSetExceeds` (`!eq`), 1e-9 tolerance like the oracle.
fn values_cmp(a: &[f64], b: &[f64], eq: bool) -> bool {
    let n = a.len().max(b.len());
    let at = |v: &[f64], i: usize| v.get(i).copied().unwrap_or(0.0);
    if eq {
        (0..n).all(|i| (at(a, i) - at(b, i)).abs() <= 1e-9)
    } else {
        (0..n).any(|i| at(a, i) > at(b, i) + 1e-9)
    }
}

/// `findRuneCombination`: the fewest augments (at most `max_runes`, repeats allowed) whose
/// summed values equal `target` exactly; per-candidate counts, or `None`. Bounded in depth and
/// recursive visits so adversarial clipboard items with dozens of sockets cannot stall search.
pub(super) fn find_rune_combination(group: &[RuneCandidate<'_>], target: &[f64], max_runes: usize) -> Option<Vec<usize>> {
    const MAX_RUNE_SEARCH_DEPTH: usize = 8;
    const MAX_RUNE_SEARCH_NODES: usize = 10_000;
    struct Search<'a, 'k> {
        group: &'a [RuneCandidate<'k>],
        target: &'a [f64],
        max_runes: usize,
        remaining_nodes: usize,
        counts: Vec<usize>,
        best: Option<(usize, Vec<usize>)>,
    }
    impl Search<'_, '_> {
        fn run(&mut self, start: usize, count: usize, sum: &[f64]) {
            if self.remaining_nodes == 0 {
                return;
            }
            self.remaining_nodes -= 1;
            if values_cmp(sum, self.target, true) {
                if self.best.as_ref().is_none_or(|(c, _)| count < *c) {
                    self.best = Some((count, self.counts.clone()));
                }
                return;
            }
            if count >= self.max_runes || self.best.as_ref().is_some_and(|(c, _)| count >= *c) {
                return;
            }
            for i in start..self.group.len() {
                if self.remaining_nodes == 0 {
                    break;
                }
                if self.group[i].values.iter().all(|v| *v <= 1e-9) {
                    continue;
                }
                let next = add_values(sum, &self.group[i].values);
                if !values_cmp(&next, self.target, false) {
                    self.counts[i] += 1;
                    self.run(i, count + 1, &next);
                    self.counts[i] -= 1;
                }
            }
        }
    }
    let mut s = Search {
        group,
        target,
        max_runes: max_runes.min(MAX_RUNE_SEARCH_DEPTH),
        remaining_nodes: MAX_RUNE_SEARCH_NODES,
        counts: vec![0; group.len()],
        best: None,
    };
    s.run(0, 0, &[]);
    s.best.map(|(_, c)| c)
}

/// `Item:ParseRaw` rune reverse lookup (PoB2's GAME-mode import): in-game item text shows the
/// socketed augments only as their combined `(rune)` stat lines, so the augment names are
/// inferred by finding, per line, the fewest augments for this slot category whose lines sum to
/// the shown values, within the item's socket count. Returns the inferred names in line order
/// (empty when nothing matches).
///
/// Ties between augments with identical values for a line resolve by augment name (the oracle's
/// `pairs` order is unspecified). Not ported: rescaling candidates by the item's own "increased
/// effect of Socketed …" mods (needs `itemLib.applyRange` scalability data) and soul-core slot
/// overrides; those lines find no match and stay as pasted text (see [`parse_item`]).
pub fn infer_runes(game: &GameData, categories: &(Option<&'static str>, String), rune_texts: &[&str], socket_count: usize) -> Vec<String> {
    let (base_type, specific) = (categories.0, categories.1.as_str());
    let mut grouped: BTreeMap<String, Vec<RuneCandidate<'_>>> = BTreeMap::new();
    for (name, entries) in &game.runes {
        for (slot, e) in entries {
            if !slot_matches_rune_key(base_type, specific, slot) {
                continue;
            }
            let bonded = e.bonded_lines.iter().map(|l| format!("Bonded: {l}"));
            for line in e.lines.iter().cloned().chain(bonded) {
                let (stripped, values) = rune_line_parts(&line);
                let group = grouped.entry(stripped).or_default();
                match group.iter_mut().find(|c| c.name == name.as_str()) {
                    Some(c) => c.values = add_values(&c.values, &values),
                    None => group.push(RuneCandidate { name, values }),
                }
            }
        }
    }
    // `compareRuneValueSets`: larger value sets first (stable, so ties stay in name order).
    for group in grouped.values_mut() {
        group.sort_by(|a, b| {
            let n = a.values.len().max(b.values.len());
            (0..n)
                .map(|i| b.values.get(i).copied().unwrap_or(0.0).total_cmp(&a.values.get(i).copied().unwrap_or(0.0)))
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    let mut remaining = socket_count;
    let mut inferred: Vec<String> = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for text in rune_texts.iter().filter(|t| !t.starts_with("Bonded:")) {
        let (stripped, target) = rune_line_parts(text);
        let Some(group) = grouped.get(&stripped) else { continue };
        let Some(result) = find_rune_combination(group, &target, socket_count) else { continue };
        let added: usize = group.iter().zip(&result).map(|(c, n)| n.saturating_sub(counts.get(c.name).copied().unwrap_or(0))).sum();
        if added > remaining {
            continue;
        }
        remaining -= added;
        for (c, &n) in group.iter().zip(&result) {
            if n == 0 {
                continue;
            }
            let have = counts.get(c.name).copied().unwrap_or(0);
            for _ in have..n {
                inferred.push(c.name.to_string());
            }
            counts.insert(c.name, have.max(n));
        }
    }
    inferred
}
