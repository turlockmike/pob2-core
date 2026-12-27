//! Item parsing (`parse_item`), `ParsedItem::resolve`, `resolve_item`, and `ItemEdit` mutations.

use std::borrow::Cow;
use pob2_data::Diagnostic;
use pob2_model::{Item, ModSection};
use pob2_mods::lit::Lit;
use pob2_mods::{ListPayload, Mod, ModKind, ModParser, ModValue};

use super::runes::{augment_categories, infer_runes, rune_lines};
use super::weapon::{build_for_slot, calc_local, calc_local_flag, scale_mods};
use super::{BondedState, GrantedSkill, ItemLine, LineSection, ParsedItem, Requirements, ResolvedItem};
use crate::constants::{BaseInfo, GameData};
use crate::CAP05;

/// Augment placement / level legality (`ItemsTab` rune filter), reported as warnings only.
fn augment_placement(game: &GameData, item: &Item, base: &BaseInfo, categories: &(Option<&'static str>, String), character_level: u32, subject: &str, diags: &mut Vec<Diagnostic>) {
    let (base_type, specific) = (categories.0, &categories.1);
    let jewellery = matches!(base.item_type.as_str(), "Ring" | "Amulet");
    for name in &item.runes {
        let Some(entries) = game.rune(&name.name) else { continue };
        let Some(e) = base_type
            .and_then(|b| entries.get(b))
            .or_else(|| entries.get(specific))
            .or_else(|| matches!(specific.as_str(), "buckler" | "targe").then(|| entries.get("buckler or targe")).flatten())
            .or_else(|| (specific == "shield").then(|| entries.get("non-parrying shields")).flatten())
        else {
            continue;
        };
        let corrupted_like = item.flags.corrupted || item.flags.sanctified;
        if (item.rarity.is_unique() && !e.can_socket_in_unique) || (jewellery && !e.can_socket_in_jewellery) || (corrupted_like && !e.can_socket_in_corrupted) {
            diags.push(Diagnostic::warning("item.augment_placement_invalid", CAP05, subject, format!("augment {:?} cannot normally be socketed in this item; mods still applied", name.name)));
        }
        if e.level_req > character_level as f64 {
            diags.push(Diagnostic::warning("item.augment_level_req", CAP05, subject, format!("augment {:?} requires level {}; character is {character_level}", name.name, e.level_req)));
        }
    }
}

/// Parse one item into its slot-independent state (`ParseRaw` + `BuildModList`).
#[allow(clippy::result_large_err)]
pub fn parse_item(game: &GameData, parser: &ModParser, item: &Item, character_level: u32) -> Result<ParsedItem, Diagnostic> {
    let name = item.display_name();
    let subject = format!("item:{}", item.id);
    let base = game
        .base_arc(&item.base_name)
        .ok_or_else(|| Diagnostic::error("item.slot_invalid", CAP05, &subject, format!("unknown item base {:?}", item.base_name)))?;
    let mut diags = Vec::new();
    let mod_source = format!("Item:{}:{}", item.id, name);
    let quality = if base.quality.is_some() { Some(item.quality.unwrap_or(0) as f64) } else { item.quality.map(f64::from) };
    let socket_count = item.rune_sockets as usize;
    let categories = augment_categories(&base);
    // `ParseRaw`: an item with rune lines but no `Rune:` names (in-game clipboard text) gets its
    // augments inferred from those lines; with no match the pasted lines apply as written.
    let rune_texts: Vec<&str> = item.mods.iter().filter(|m| m.section == ModSection::Rune).map(|m| m.text.as_str()).collect();
    let infer = item.runes.is_empty() && !rune_texts.is_empty();
    let runes: Vec<String> = if infer { infer_runes(game, &categories, &rune_texts, socket_count) } else { item.runes.iter().map(|r| r.name.clone()).collect() };

    // PoE2 1.0 Catalyst quality + Jewel Suffix/Prefix Effect (`Potent Liquid of Ferocity`, etc.).
    let is_jewel = base.item_type.eq_ignore_ascii_case("Jewel");
    let (mut suffix_eff_pct, mut prefix_eff_pct) = (0.0_f64, 0.0_f64);
    if is_jewel {
        for m in &item.mods {
            if matches!(m.section, ModSection::Explicit | ModSection::Crafted | ModSection::Fractured | ModSection::Desecrated) {
                let resolved = apply_range(&m.text, &m.prefixes);
                let low = resolved.trim().to_ascii_lowercase();
                if let Some(pct) = parse_leading_pct(&low, "% increased effect of suffixes") {
                    suffix_eff_pct += pct;
                } else if let Some(pct) = parse_leading_pct(&low, "% increased effect of prefixes") {
                    prefix_eff_pct += pct;
                }
            }
        }
    }
    let catalyst_q = item.catalyst_quality.unwrap_or(0) as f64;
    let catalyst_kind = item.catalyst.as_deref();

    // Line parsing per section (PoB joins an unparsed line with the next one).
    let mut lines = Vec::new();
    let section_lines = |sec: LineSection, wanted: &[ModSection], lines: &mut Vec<ItemLine>, diags: &mut Vec<Diagnostic>| {
        let is_explicit_zone = matches!(sec, LineSection::Explicit);
        let text: Vec<Cow<'_, str>> = item
            .mods
            .iter()
            .filter(|m| wanted.contains(&m.section))
            .map(|m| {
                let mut line = apply_range(&m.text, &m.prefixes);
                let cat_scale = if catalyst_q > 0.0 && catalyst_matches(catalyst_kind, &m.prefixes) {
                    1.0 + catalyst_q / 100.0
                } else {
                    1.0
                };
                let aff_scale = if is_jewel && is_explicit_zone {
                    if suffix_eff_pct > 0.0 && m.prefixes.iter().any(|p| p == "suffix") {
                        1.0 + suffix_eff_pct / 100.0
                    } else if prefix_eff_pct > 0.0 && m.prefixes.iter().any(|p| p == "prefix") {
                        1.0 + prefix_eff_pct / 100.0
                    } else {
                        1.0
                    }
                } else {
                    1.0
                };
                if (cat_scale - 1.0).abs() > 1e-9 || (aff_scale - 1.0).abs() > 1e-9 {
                    line = Cow::Owned(scale_line_numbers(&line, cat_scale, aff_scale));
                }
                line
            })
            .collect();
        if text.is_empty() {
            return;
        }
        let joined: Vec<&str> = text.iter().map(Cow::as_ref).collect();
        for r in parser.parse_text(&joined.join("\n")) {
            if !(r.is_parsed() && r.extra.is_none()) {
                for mut d in r.diagnostics() {
                    d.subject = subject.clone();
                    d.location = Some(r.line.clone());
                    diags.push(d);
                }
            }
            lines.push(ItemLine::new(sec, r));
        }
    };
    section_lines(LineSection::Enchant, &[ModSection::Enchant], &mut lines, &mut diags);
    let mut rune_diags = Vec::new();
    lines.extend(rune_lines(game, parser, &categories, &runes, socket_count, &subject, &mut rune_diags));
    diags.extend(rune_diags);
    if infer && runes.is_empty() {
        // No augment matched: the pasted lines stay (`Bonded:` display lines are skipped).
        section_lines(LineSection::Rune, &[ModSection::Rune], &mut lines, &mut diags);
        lines.retain(|l| !(l.section == LineSection::Rune && l.result.line.starts_with("Bonded:")));
        diags.push(Diagnostic::info("item.rune_inference_failed", CAP05, &subject, "no socketed augment matches the item's rune lines; they are applied as written"));
    }
    augment_placement(game, item, &base, &categories, character_level, &subject, &mut diags);
    section_lines(LineSection::Implicit, &[ModSection::Implicit, ModSection::Corrupted], &mut lines, &mut diags);
    section_lines(LineSection::Explicit, &[ModSection::Explicit, ModSection::Crafted, ModSection::Fractured, ModSection::Desecrated], &mut lines, &mut diags);

    // processModLine: applied lines into the base list, bonded rune lines into their own list.
    let mut base_list: Vec<Mod> = Vec::new();
    let mut bonded: Vec<(String, Vec<Mod>)> = Vec::new();
    let mut bonded_index: Vec<Option<usize>> = Vec::with_capacity(lines.len());
    for l in &lines {
        if !l.applied {
            bonded_index.push(None);
            continue;
        }
        let tagged = l.mods().iter().map(|m| {
            let mut m = m.clone();
            m.source_label = Some(mod_source.clone());
            m
        });
        if l.bonded {
            bonded.push((l.augment_type.clone().unwrap_or_default(), tagged.collect()));
            bonded_index.push(Some(bonded.len() - 1));
        } else {
            base_list.extend(tagged);
            bonded_index.push(None);
        }
    }
    let socketed_idols_use_bonded = calc_local_flag(&mut base_list, "SocketedIdolsUseBondedModifiers");
    let soul_eff = calc_local(&mut base_list, "SocketedSoulCoreEffect", ModKind::Inc, 0) / 100.0;
    let rune_eff = calc_local(&mut base_list, "SocketedRuneEffect", ModKind::Inc, 0) / 100.0;
    let aug_eff = calc_local(&mut base_list, "SocketedAugmentItemEffect", ModKind::Inc, 0) / 100.0;
    for (l, bi) in lines.iter().zip(&bonded_index) {
        if l.section != LineSection::Rune || !l.applied {
            continue;
        }
        let eff = aug_eff
            + match l.augment_type.as_deref() {
                Some("SoulCore") => soul_eff,
                Some("Rune") => rune_eff,
                _ => 0.0,
            };
        if eff == 0.0 {
            continue;
        }
        let tagged: Vec<Mod> = l
            .mods()
            .iter()
            .map(|m| {
                let mut m = m.clone();
                m.source_label = Some(mod_source.clone());
                m
            })
            .collect();
        let scaled = scale_mods(&tagged, eff);
        match bi {
            Some(i) => bonded[*i].1.extend(scaled),
            None => base_list.extend(scaled),
        }
    }
    let mut granted_skills = Vec::new();
    for m in base_list.iter().filter(|m| m.name == "ExtraSkill" && m.kind == ModKind::List) {
        if let ModValue::List(ListPayload::Custom(t)) = &m.value {
            let id = t.get("skillId").and_then(Lit::as_str).unwrap_or("Unknown");
            if t.get("name").and_then(Lit::as_str) != Some("Unknown") {
                let states_level = !lines.iter().any(|l| {
                    let text = l.result.line.to_ascii_lowercase();
                    text.starts_with("grants skill: ") && !text.contains(|c: char| c.is_ascii_digit()) && l.mods().iter().any(|g| g.name == "ExtraSkill" && g.value == m.value)
                });
                granted_skills.push(GrantedSkill { skill_id: id.to_string(), level: t.get("level").and_then(Lit::as_f64).unwrap_or(1.0), states_level, source: mod_source.clone() });
            }
        }
    }
    // Requirements (`BuildModList` tail).
    let mut req = Requirements { str_base: base.req_str, dex_base: base.req_dex, int_base: base.req_int, ..Default::default() };
    req.rune_level = runes.iter().filter_map(|r| game.rune(r)).flat_map(|m| m.values().map(|e| e.level_req)).fold(0.0, f64::max);
    let natural = item.level_req.map(f64::from).or(base.req_level).unwrap_or(0.0);
    req.level = natural.max(req.rune_level);
    if calc_local_flag(&mut base_list, "NoAttributeRequirements") {
        req.str = 0.0;
        req.dex = 0.0;
        req.int = 0.0;
    } else if calc_local_flag(&mut base_list, "AttributeRequirementsConverted") {
        let sc = calc_local(&mut base_list, "AttributeRequirementsConvertedToStrength", ModKind::Base, 0) / 100.0;
        let dc = calc_local(&mut base_list, "AttributeRequirementsConvertedToDexterity", ModKind::Base, 0) / 100.0;
        let ic = calc_local(&mut base_list, "AttributeRequirementsConvertedToIntelligence", ModKind::Base, 0) / 100.0;
        let (s, d, i) = (req.str_base, req.dex_base, req.int_base);
        let int_base = ic * (s + d) + (i + calc_local(&mut base_list, "IntRequirement", ModKind::Base, 0)) - i * (sc + dc);
        req.int = libm::floor(int_base * (1.0 + calc_local(&mut base_list, "IntRequirement", ModKind::Inc, 0) / 100.0));
        let dex_base = dc * (s + i) + (d + calc_local(&mut base_list, "DexRequirement", ModKind::Base, 0)) - d * (sc + ic);
        req.dex = libm::floor(dex_base * (1.0 + calc_local(&mut base_list, "DexRequirement", ModKind::Inc, 0) / 100.0));
        let str_base = sc * (i + d) + (s + calc_local(&mut base_list, "StrRequirement", ModKind::Base, 0)) - s * (dc + ic);
        req.str = libm::floor(str_base * (1.0 + calc_local(&mut base_list, "StrRequirement", ModKind::Inc, 0) / 100.0));
    } else {
        req.str = libm::floor((req.str_base + calc_local(&mut base_list, "StrRequirement", ModKind::Base, 0)) * (1.0 + calc_local(&mut base_list, "StrRequirement", ModKind::Inc, 0) / 100.0));
        req.dex = libm::floor((req.dex_base + calc_local(&mut base_list, "DexRequirement", ModKind::Base, 0)) * (1.0 + calc_local(&mut base_list, "DexRequirement", ModKind::Inc, 0) / 100.0));
        req.int = libm::floor((req.int_base + calc_local(&mut base_list, "IntRequirement", ModKind::Base, 0)) * (1.0 + calc_local(&mut base_list, "IntRequirement", ModKind::Inc, 0) / 100.0));
    }
    let socketed_jewel_effect_modifier = 1.0 + calc_local(&mut base_list, "SocketedJewelEffect", ModKind::Inc, 0) / 100.0;
    // Flask / charm buff lines from the base.
    let mut buff_mods = Vec::new();
    let buff_lines: &[String] = base.flask.as_ref().map(|f| f.buff.as_slice()).or_else(|| base.charm.as_ref().map(|c| c.buff.as_slice())).unwrap_or_default();
    for bl in buff_lines {
        let l = ItemLine::new(LineSection::Buff, parser.parse(bl));
        if l.applied {
            buff_mods.extend(l.mods().iter().map(|m| {
                let mut m = m.clone();
                m.source_label = Some(mod_source.clone());
                m
            }));
        }
        lines.push(l);
    }
    if item.mods.iter().any(|m| m.text.contains('(') && m.text.contains('-') && m.text.contains(')')) {
        diags.push(Diagnostic::info("item.local_math_unmodelled", CAP05, &subject, "line with an unrolled range: resolve the roll before parsing (CAP-03 parse.unresolved_range)"));
    }
    Ok(ParsedItem {
        id: item.id,
        name,
        title: item.title.clone(),
        base_name: item.base_name.clone(),
        base,
        rarity: item.rarity,
        corrupted: item.flags.corrupted,
        quality,
        runes,
        socket_count,
        jewel_socket_count: item.jewel_sockets,
        limit: item.limit,
        class_restriction: item.class_restriction.clone(),
        lines,
        modifier_tags: item
            .mods
            .iter()
            .filter(|m| !matches!(m.section, ModSection::Enchant | ModSection::Rune))
            .flat_map(|m| m.prefixes.iter().filter_map(|p| p.strip_prefix("tags:")))
            .flat_map(|t| t.split(',').map(|t| t.trim().to_string()))
            .collect(),
        base_list,
        bonded,
        socketed_idols_use_bonded,
        socketed_jewel_effect_modifier,
        requirements: req,
        buff_mods,
        granted_skills,
        mod_source,
        diagnostics: diags,
    })
}

impl ParsedItem {
    /// `GetActiveModListForSlotNum` base list: bonded lines (per state) prepended.
    pub fn active_base_list(&self, can_use_bonded: bool) -> Vec<Mod> {
        self.active_base_iter(can_use_bonded).cloned().collect()
    }

    /// `active_base_list` by reference (no copies).
    pub fn active_base_iter(&self, can_use_bonded: bool) -> impl Iterator<Item = &Mod> + '_ {
        let state = if can_use_bonded {
            BondedState::All
        } else if self.socketed_idols_use_bonded {
            BondedState::Idol
        } else {
            BondedState::None
        };
        self.bonded
            .iter()
            .filter(move |(kind, _)| state == BondedState::All || (state == BondedState::Idol && kind == "Idol"))
            .flat_map(|(_, mods)| mods.iter())
            .chain(self.base_list.iter())
    }

    /// `true` when the item builds one list per slot number (weapons, wands, sceptres, staves,
    /// rings), `BuildModListsForSlots`.
    pub fn per_slot_lists(&self) -> bool {
        let t = self.base.item_type.as_str();
        self.base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff" | "Ring")
    }

    /// `item:GetPrimarySlot()`.
    pub fn primary_slot(&self) -> String {
        let t = self.base.item_type.as_str();
        if self.base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff") {
            "Weapon 1".into()
        } else if t == "Quiver" || super::is_shield_type(t) {
            "Weapon 2".into()
        } else if t == "Ring" {
            "Ring 1".into()
        } else if t == "Flask" {
            "Flask 1".into()
        } else if self.base.sub_type.as_deref() == Some("Transcendent Leg") {
            "Leg 1".into()
        } else if self.base.sub_type.as_deref() == Some("Transcendent Arm") {
            "Arm 1".into()
        } else {
            t.to_string()
        }
    }

    /// Resolve for an equipped slot number (`GetActiveModListForSlotNum` + local math).
    pub fn resolve(&self, slot_num: Option<u32>, can_use_bonded: bool) -> ResolvedItem {
        let slot_num = if self.per_slot_lists() { slot_num.or(Some(1)) } else { None };
        build_for_slot(self, self.active_base_iter(can_use_bonded), slot_num)
    }
}

/// CAP-05 §5 `resolve_item`: parse and resolve one item for a slot number and bonded state.
#[allow(clippy::result_large_err)]
pub fn resolve_item(game: &GameData, parser: &ModParser, item: &Item, slot_num: Option<u32>, can_use_bonded: bool, character_level: u32) -> Result<ResolvedItem, Diagnostic> {
    Ok(parse_item(game, parser, item, character_level)?.resolve(slot_num, can_use_bonded))
}

/// One deterministic crafting edit (CAP-05 §5 `edit_item`).
#[derive(Debug, Clone, PartialEq)]
pub enum ItemEdit {
    AddLine { section: ModSection, text: String },
    RemoveLine { index: usize },
    SetQuality(u32),
    SetRune { socket: usize, rune: String },
    SetCorrupted(bool),
}

/// Apply an edit to a copy of the item (the original is never mutated).
#[allow(clippy::result_large_err)]
pub fn edit_item(item: &Item, edit: &ItemEdit) -> Result<Item, Diagnostic> {
    let mut out = item.clone();
    out.raw = None;
    match edit {
        ItemEdit::AddLine { section, text } => out.mods.push(pob2_model::ModLine::new(*section, text.clone())),
        ItemEdit::RemoveLine { index } => {
            if *index >= out.mods.len() {
                return Err(Diagnostic::error("item.slot_invalid", CAP05, format!("item:{}", item.id), format!("no line {index}")));
            }
            out.mods.remove(*index);
        }
        ItemEdit::SetQuality(q) => out.quality = Some(*q),
        ItemEdit::SetRune { socket, rune } => {
            if *socket >= out.rune_sockets as usize {
                return Err(Diagnostic::error("item.slot_invalid", CAP05, format!("item:{}", item.id), format!("item has {} augment sockets", out.rune_sockets)));
            }
            while out.runes.len() <= *socket {
                out.runes.push(pob2_model::RuneRef { name: "None".into(), res: Default::default() });
            }
            out.runes[*socket] = pob2_model::RuneRef { name: rune.clone(), res: Default::default() };
        }
        ItemEdit::SetCorrupted(c) => out.flags.corrupted = *c,
    }
    Ok(out)
}

/// Resolve every `(min-max)` roll in `text` at `roll` (0 = worst, 1 = best).
pub fn resolve_rolls(text: &str, roll: f64) -> String {
    apply_range(text, &[format!("range:{roll}")]).into_owned()
}

/// PoB2 `Item:ApplyRange`: resolve `(min-max)` rolls in a mod line when a `{range:...}` prefix is
/// present (`{range:0.85}`, `{range:0.59,0.06}`). Lines without a `{range:...}` prefix are left
/// untouched so raw unrolled templates still emit `parse.unresolved_range` (C3).
fn apply_range<'a>(text: &'a str, prefixes: &[String]) -> Cow<'a, str> {
    let Some(range_str) = prefixes.iter().find_map(|p| p.strip_prefix("range:")) else {
        return Cow::Borrowed(text);
    };
    if !text.contains('(') {
        return Cow::Borrowed(text);
    }
    let ranges: Vec<f64> = range_str
        .split(',')
        .filter_map(|s| s.trim().parse::<f64>().ok())
        .collect();
    if ranges.is_empty() {
        return Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut idx = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some(rel_end) = text[i + 1..].find(')') {
                let inner = &text[i + 1..i + 1 + rel_end];
                if let Some((min_s, max_s)) = split_range_bounds(inner) {
                    if let (Ok(min_v), Ok(max_v)) = (min_s.parse::<f64>(), max_s.parse::<f64>()) {
                        let r = ranges.get(idx).copied().unwrap_or(ranges[0]).clamp(0.0, 1.0);
                        idx += 1;
                        let val = min_v + (max_v - min_v) * r;
                        let dec_a = min_s.split_once('.').map_or(0, |(_, f)| f.len());
                        let dec_b = max_s.split_once('.').map_or(0, |(_, f)| f.len());
                        let dec = dec_a.max(dec_b);
                        if dec == 0 {
                            let rounded = libm::floor(val + 0.5) as i64;
                            out.push_str(&rounded.to_string());
                        } else {
                            let pow = libm::pow(10.0, dec as f64);
                            let rounded = libm::floor(val * pow + 0.5) / pow;
                            let s = format!("{rounded:.dec$}");
                            out.push_str(s.trim_end_matches('0').trim_end_matches('.'));
                        }
                        changed = true;
                        i = i + 1 + rel_end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    if changed { Cow::Owned(out) } else { Cow::Borrowed(text) }
}

/// Split `min-max` inside `(min-max)`, allowing a leading `-` on either bound (e.g. `-10--5`).
fn split_range_bounds(inner: &str) -> Option<(&str, &str)> {
    let b = inner.as_bytes();
    let start = usize::from(b.first() == Some(&b'-'));
    let dash = inner[start..].find('-')? + start;
    let (a, rest) = inner.split_at(dash);
    let c = rest.strip_prefix('-')?;
    if a.is_empty() || c.is_empty() {
        return None;
    }
    let valid_num = |s: &str| {
        let s = s.strip_prefix('-').unwrap_or(s);
        !s.is_empty() && s.bytes().all(|x| x.is_ascii_digit() || x == b'.') && s.bytes().filter(|&x| x == b'.').count() <= 1
    };
    (valid_num(a) && valid_num(c)).then_some((a, c))
}

fn parse_leading_pct(low: &str, suffix: &str) -> Option<f64> {
    let rest = low.strip_suffix(suffix)?;
    rest.trim().trim_start_matches('+').parse::<f64>().ok()
}

/// Match PoE2 1.0 Catalyst type against a mod line's `{tags:...}` prefix list.
fn catalyst_matches(catalyst: Option<&str>, prefixes: &[String]) -> bool {
    let Some(cat) = catalyst else { return false };
    let cat_low = cat.trim().to_ascii_lowercase();
    let wanted: &[&str] = match cat_low.as_str() {
        "necrotic" | "minion" => &["minion", "minion_damage", "minion_speed", "minion_life"],
        "adaptive" | "intrinsic" | "attribute" | "attributes" => &["attribute"],
        "flesh" | "fertile" | "life" => &["life"],
        "neural" | "mana" => &["mana"],
        "carapace" | "tempering" | "defence" | "defences" => &["defences", "armour", "evasion", "energy_shield"],
        "reaver" | "abrasive" | "attack" => &["attack"],
        "sibilant" | "imbued" | "caster" => &["caster"],
        "skittering" | "accelerating" | "speed" => &["speed"],
        "xoph" | "xoph's" | "fire" => &["fire", "fire_resistance"],
        "tul" | "tul's" | "cold" => &["cold", "cold_resistance"],
        "esh" | "esh's" | "lightning" => &["lightning", "lightning_resistance"],
        "chayula" | "chayula's" | "noxious" | "chaos" => &["chaos", "chaos_resistance"],
        "uul-netol" | "uul-netol's" | "physical" => &["physical", "physical_damage"],
        "turbulent" | "elemental" => &["elemental", "elemental_damage", "fire", "cold", "lightning"],
        "prismatic" | "resistance" | "resistances" => &["resistance", "elemental_resistance", "fire_resistance", "cold_resistance", "lightning_resistance", "chaos_resistance"],
        _ => return false,
    };
    prefixes.iter().any(|p| {
        p.strip_prefix("tags:")
            .is_some_and(|list| list.split(',').any(|t| wanted.contains(&t.trim())))
    })
}

/// Scale all numeric tokens in a resolved mod line by catalyst quality then jewel affix effect,
/// flooring integer values at each step to match PoE2's in-game tooltip rounding.
fn scale_line_numbers(line: &str, cat_scale: f64, aff_scale: f64) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let tok = &line[start..i];
            if let Ok(v) = tok.parse::<f64>() {
                let dec = tok.split_once('.').map_or(0, |(_, f)| f.len());
                if dec == 0 {
                    let mut n = v;
                    if (cat_scale - 1.0).abs() > 1e-9 {
                        n = libm::floor(n * cat_scale + 1e-9);
                    }
                    if (aff_scale - 1.0).abs() > 1e-9 {
                        n = libm::floor(n * aff_scale + 1e-9);
                    }
                    out.push_str(&(n as i64).to_string());
                } else {
                    let pow = libm::pow(10.0, dec as f64);
                    let scaled = libm::floor(v * cat_scale * aff_scale * pow + 1e-9) / pow;
                    let s = format!("{scaled:.dec$}");
                    out.push_str(s.trim_end_matches('0').trim_end_matches('.'));
                }
                continue;
            }
            out.push_str(tok);
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
