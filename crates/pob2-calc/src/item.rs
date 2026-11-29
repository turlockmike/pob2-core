//! One item's modifiers and local math (docs/specs/CAP-05 §4.4, §6.2–6.6), a port of PoB2
//! `Classes/Item.lua` `UpdateRunes` / `BuildModList` / `GetActiveModListForSlotNum` /
//! `BuildModListForSlotNum` with `calcLocal` semantics:
//!
//! - item lines are parsed through the CAP-03 parser cache; rune lines are rebuilt from the
//!   pack's augment table by slot category (no cross-category fallback), identical stat orders
//!   are combined by summing the line's numbers (PoB's display/parse rule), and socketed
//!   augment effect adds a scaled copy;
//! - `Bonded:` augment lines apply only in the bonded state (`all` from the tree's
//!   `CanUseBonded`, `idol` from `SocketedIdolsUseBondedModifiers`);
//! - local mods are consumed exactly as `calcLocal` does (name, type, exact flags, no keyword
//!   flags, no tag other than `InSlot`) and feed weapon / armour / flask / charm / Spirit /
//!   charm-slot / requirement math with PoB2's rounding at the same points.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_model::{Item, ModSection, Rarity};
use pob2_mods::lit::Lit;
use pob2_mods::{KeywordFlags, ListPayload, Mod, ModDB, ModFlags, ModKind, ModParser, ModValue, ParseResult, Tag, TagKind};
use pob2_mods::round::{round, round0};

use crate::constants::{BaseInfo, GameData};
use crate::CAP05;

/// Damage types in PoB order (`dmgTypeList`).
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];
/// `<Type>Min` / `<Type>Max` / `Local<Type>Damage` per [`DMG_TYPES`] entry.
const DMG_MIN: [&str; 5] = ["PhysicalMin", "LightningMin", "ColdMin", "FireMin", "ChaosMin"];
const DMG_MAX: [&str; 5] = ["PhysicalMax", "LightningMax", "ColdMax", "FireMax", "ChaosMax"];
const DMG_LOCAL: [&str; 5] = ["LocalPhysicalDamage", "LocalLightningDamage", "LocalColdDamage", "LocalFireDamage", "LocalChaosDamage"];

/// Bonded-line activation state (`GetActiveModListForSlotNum`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BondedState {
    /// The tree grants `CanUseBonded`: every bonded augment line applies.
    All,
    /// The item has `SocketedIdolsUseBondedModifiers`: bonded lines of Idols apply.
    Idol,
    None,
}

/// Per-slot weapon numbers (`item.weaponData[slotNum]`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WeaponData {
    pub weapon_type: String,
    pub name: String,
    pub attack_speed_inc: f64,
    pub attack_rate: f64,
    pub range_bonus: f64,
    pub range: f64,
    pub reload_speed_inc: Option<f64>,
    pub reload_time: Option<f64>,
    /// `<Type>Min` / `<Type>Max` for damage types with both > 0.
    pub damage: BTreeMap<String, f64>,
    /// `<Type>DPS`.
    pub dps: BTreeMap<String, f64>,
    pub elemental_dps: Option<f64>,
    pub crit_chance: f64,
    pub total_dps: f64,
    /// Raw `WeaponData` LIST overrides (`key → value`).
    pub extra: BTreeMap<String, ModValue>,
}

impl WeaponData {
    /// `weaponData[<Type>Min|Max]`.
    // @spec CAP-05#6.2
    pub fn get(&self, key: &str) -> Option<f64> {
        self.damage.get(key).copied()
    }
}

/// Armour numbers (`item.armourData`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ArmourData {
    pub armour: f64,
    pub armour_base: f64,
    pub evasion: f64,
    pub evasion_base: f64,
    pub energy_shield: f64,
    pub energy_shield_base: f64,
    pub ward: f64,
    pub ward_base: f64,
    pub evasion_per_level: f64,
    pub energy_shield_per_level: f64,
    pub ward_per_level: f64,
    pub block_chance: Option<f64>,
}

impl ArmourData {
    /// `item:GetArmourDataValue(name, level)`: value + `round(perLevel × level)`.
    // @spec CAP-05#6.2
    pub fn value(&self, name: &str, level: f64) -> f64 {
        let (v, per) = match name {
            "Armour" => (self.armour, 0.0),
            "Evasion" => (self.evasion, self.evasion_per_level),
            "EnergyShield" => (self.energy_shield, self.energy_shield_per_level),
            "Ward" => (self.ward, self.ward_per_level),
            _ => (0.0, 0.0),
        };
        v + round0(per * level)
    }

    /// Apply an `ArmourData` LIST override (`{key, value}`).
    // @spec CAP-05#6.2
    fn set(&mut self, key: &str, v: f64) {
        match key {
            "Armour" => self.armour = v,
            "Evasion" => self.evasion = v,
            "EnergyShield" => self.energy_shield = v,
            "Ward" => self.ward = v,
            "BlockChance" => self.block_chance = Some(v),
            _ => {}
        }
    }
}

/// Flask numbers (`item.flaskData`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlaskData {
    pub duration: f64,
    pub instant_perc: f64,
    pub life_base: Option<f64>,
    pub life_instant: f64,
    pub life_gradual: f64,
    pub life_total: f64,
    pub life_additional: f64,
    pub life_effect_not_removed: bool,
    pub mana_base: Option<f64>,
    pub mana_instant: f64,
    pub mana_gradual: f64,
    pub mana_total: f64,
    pub mana_effect_not_removed: bool,
    pub charges_max: f64,
    pub charges_used: f64,
    pub gain_base: f64,
    pub gain_inc: f64,
    pub gain_mod: f64,
    pub effect_inc: f64,
}

/// Charm numbers (`item.charmData`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CharmData {
    pub duration: f64,
    pub charges_max: f64,
    pub charges_used: f64,
    pub gain_base: f64,
    pub gain_inc: f64,
    pub gain_mod: f64,
    pub effect_inc: f64,
}

/// Attribute / level requirements (`item.requirements`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Requirements {
    /// Base requirements (`base.req`).
    pub str_base: f64,
    pub dex_base: f64,
    pub int_base: f64,
    /// After local requirement mods (`strMod` / `dexMod` / `intMod`).
    pub str: f64,
    pub dex: f64,
    pub int: f64,
    pub level: f64,
    pub rune_level: f64,
}

/// A skill granted by the item (`item.grantedSkills`).
#[derive(Debug, Clone, PartialEq)]
pub struct GrantedSkill {
    pub skill_id: String,
    pub level: f64,
    pub source: String,
}

/// Section of a parsed item line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSection {
    Enchant,
    Rune,
    Implicit,
    Explicit,
    Buff,
}

/// One parsed item line.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemLine {
    pub section: LineSection,
    /// The parser's (cached, shared) result for the line; `result.line` is the line text.
    pub result: Arc<ParseResult>,
    /// PoB applies a line only when it parsed fully (`not modLine.extra`).
    pub applied: bool,
    pub bonded: bool,
    /// Augment type of a rune line (`Rune`, `SoulCore`, `Idol`, …).
    pub augment_type: Option<String>,
    pub order: f64,
}

impl ItemLine {
    /// Line of `section` from a parse result (`applied` when it parsed fully).
    // @spec CAP-05#4.2, CAP-03#6.1
    pub fn new(section: LineSection, result: Arc<ParseResult>) -> ItemLine {
        let applied = result.is_parsed() && result.extra.is_none();
        ItemLine { section, result, applied, bonded: false, augment_type: None, order: 0.0 }
    }

    /// The line text.
    // @spec CAP-05#4.2
    pub fn text(&self) -> &str {
        &self.result.line
    }

    /// The line's parsed mods (untagged, unsourced).
    // @spec CAP-05#4.2
    pub fn mods(&self) -> &[Mod] {
        &self.result.mods
    }
}

/// Slot-independent result of `ParseRaw` + `BuildModList` for one item.
#[derive(Debug, Clone)]
pub struct ParsedItem {
    pub id: u32,
    pub name: String,
    pub title: Option<String>,
    pub base_name: String,
    pub base: Arc<BaseInfo>,
    pub rarity: Rarity,
    pub corrupted: bool,
    pub quality: Option<f64>,
    pub runes: Vec<String>,
    pub socket_count: usize,
    pub jewel_socket_count: u32,
    pub limit: Option<u32>,
    pub class_restriction: Option<String>,
    pub lines: Vec<ItemLine>,
    /// `item.baseModList` after the item-level `calcLocal` calls.
    pub base_list: Vec<Mod>,
    /// Bonded mod lists of rune lines, in line order, with their augment type.
    pub bonded: Vec<(String, Vec<Mod>)>,
    pub socketed_idols_use_bonded: bool,
    pub socketed_jewel_effect_modifier: f64,
    pub requirements: Requirements,
    pub buff_mods: Vec<Mod>,
    pub granted_skills: Vec<GrantedSkill>,
    pub mod_source: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Slot-specific resolved item (CAP-05 §4.4 `ResolvedItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedItem {
    pub id: u32,
    pub name: String,
    pub title: Option<String>,
    pub base_name: String,
    pub item_type: String,
    pub sub_type: Option<String>,
    pub rarity: Rarity,
    pub corrupted: bool,
    pub quality: Option<f64>,
    /// Slot number the list was built for (`nil` → `None`).
    pub slot_num: Option<u32>,
    /// `{SlotName}` used for templates (`GetPrimarySlot`, number swapped for slot 2).
    pub template_slot: String,
    pub runes: Vec<String>,
    pub socket_count: usize,
    pub jewel_socket_count: u32,
    pub socketed_jewel_effect_modifier: f64,
    pub limit: Option<u32>,
    pub class_restriction: Option<String>,
    pub weapon_data: Option<WeaponData>,
    pub armour_data: Option<ArmourData>,
    pub flask_data: Option<FlaskData>,
    pub charm_data: Option<CharmData>,
    pub spirit_value: Option<f64>,
    pub charm_limit: Option<f64>,
    pub requirements: Requirements,
    /// Global mods of the item for this slot (local mods consumed), source-tagged.
    pub mods: Vec<Mod>,
    /// Flask / charm buff mods (`item.buffModList`).
    pub buff_mods: Vec<Mod>,
    pub granted_skills: Vec<GrantedSkill>,
    pub mod_source: String,
    pub diagnostics: Vec<Diagnostic>,
}

impl ResolvedItem {
    /// `base.weapon` present (martial weapon).
    // @spec CAP-05#4.4
    pub fn is_weapon(&self) -> bool {
        self.weapon_data.is_some()
    }

    /// `item:GetArmourDataValue(name, level)` (0 without armour data).
    // @spec CAP-05#6.2
    pub fn armour_value(&self, name: &str, level: f64) -> f64 {
        self.armour_data.as_ref().map_or(0.0, |a| a.value(name, level))
    }
}

// ------------------------------------------------------------------------------- calcLocal

/// `calcLocal` match rule: name, type, exact flags, no keyword flags, no tag but `InSlot`.
// @spec CAP-05#6.2, CAP-03#6.4
fn is_local_match(m: &Mod, name: &str, kind: &ModKind, flags: u64) -> bool {
    m.name == name
        && m.kind == *kind
        && m.flags.0 == flags
        && m.keyword_flags.0 == 0
        && m.tags.first().is_none_or(|t| t.kind == Some(TagKind::InSlot))
}

/// `calcLocal(modList, name, type, flags)` for BASE / INC: sum and remove.
// @spec CAP-05#6.2
pub fn calc_local(list: &mut Vec<Mod>, name: &str, kind: ModKind, flags: u64) -> f64 {
    let mut result = 0.0;
    list.retain(|m| {
        if is_local_match(m, name, &kind, flags) {
            result += m.number().unwrap_or(0.0);
            false
        } else {
            true
        }
    });
    result
}

/// `calcLocal(…, "MORE", …)`: product of `(100 + v) / 100`, removed.
// @spec CAP-05#6.2
pub fn calc_local_more(list: &mut Vec<Mod>, name: &str, flags: u64) -> f64 {
    let mut result = 1.0;
    list.retain(|m| {
        if is_local_match(m, name, &ModKind::More, flags) {
            result *= (100.0 + m.number().unwrap_or(0.0)) / 100.0;
            false
        } else {
            true
        }
    });
    result
}

/// `calcLocal(…, "FLAG", …)`: any truthy flag, removed.
// @spec CAP-05#6.2
pub fn calc_local_flag(list: &mut Vec<Mod>, name: &str) -> bool {
    let mut result = false;
    list.retain(|m| {
        if is_local_match(m, name, &ModKind::Flag, 0) {
            result = result || m.value.truthy();
            false
        } else {
            true
        }
    });
    result
}

/// `calcLocal(…, "FLAG", …)` read on a throw-away copy of `list`: any truthy matching flag.
// @spec CAP-05#6.2
pub fn has_local_flag(list: &[Mod], name: &str) -> bool {
    list.iter().any(|m| is_local_match(m, name, &ModKind::Flag, 0) && m.value.truthy())
}

/// `ScaleAddMod(mod, scale)` result for one mod (PoB2 scaled-insertion rounding).
// @spec CAP-05#6.3, CAP-03#5
pub fn scale_mod(m: &Mod, scale: f64) -> Mod {
    scale_mods(std::slice::from_ref(m), scale).pop().unwrap_or_else(|| m.clone())
}

/// `ScaleAddList(list, scale)` into a fresh list: one `ModDB::scaled_insert` for the whole list,
/// read back in the input order (scaling never renames a mod, so the `n`-th mod named `x` in
/// the input is the `n`-th entry of the DB's `x` bucket).
// @spec CAP-05#6.3, CAP-05#6.1.6, CAP-03#5
pub fn scale_mods(list: &[Mod], scale: f64) -> Vec<Mod> {
    if list.is_empty() {
        return Vec::new();
    }
    let mut db = ModDB::new();
    db.scaled_insert(list, scale, None);
    let mut cursor: BTreeMap<&str, usize> = BTreeMap::new();
    list.iter()
        .map(|m| {
            let i = cursor.entry(m.name.as_str()).or_insert(0);
            let out = db.mods(&m.name).get(*i).cloned().unwrap_or_else(|| m.clone());
            *i += 1;
            out
        })
        .collect()
}

/// `{key, value}` payloads of `<name>` LIST mods in a list (`modList:List(nil, name)`).
// @spec CAP-05#6.2
fn list_payloads<'a>(list: impl IntoIterator<Item = &'a Mod>, name: &str) -> Vec<(String, ModValue)> {
    let mut out = Vec::new();
    for m in list.into_iter().filter(|m| m.name == name && m.kind == ModKind::List && m.tags.is_empty()) {
        if let ModValue::List(ListPayload::Custom(t)) = &m.value {
            if let Some(k) = t.get("key").and_then(Lit::as_str) {
                let v = match t.get("value") {
                    Some(Lit::Num(n)) => ModValue::Number(*n),
                    Some(Lit::Bool(b)) => ModValue::Bool(*b),
                    Some(Lit::Str(s)) => ModValue::Str(s.clone()),
                    _ => ModValue::Nil,
                };
                out.push((k.to_string(), v));
            }
        }
    }
    out
}

// ------------------------------------------------------------------------------- runes

/// PoB rune-line stacking: every number of `existing` is summed with the matching number of
/// `new` (`gsub("(%d%.?%d*)", …)`), formatted like Lua's `tostring`.
// @spec CAP-05#6.3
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
// @spec CAP-05#6.3
fn scan_numbers(s: &str) -> Vec<f64> {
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
// @spec CAP-05#6.3
fn lua_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let s = format!("{:.14}", n);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// `item:GetSocketedAugmentTypes()`: (`weapon` | `armour` | `caster` | none, specific type).
// @spec CAP-05#6.3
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
    let specific = if sub.as_deref() == Some("warstaff") {
        "quarterstaff".to_string()
    } else if it == "shield" && sub.as_deref() == Some("evasion") {
        "buckler".to_string()
    } else {
        it
    };
    (base_type, specific)
}

/// `item:UpdateRunes()`: rune lines from the pack by slot category, combined per
/// `type:bonded:statOrder`, ordered by stat order.
// @spec CAP-05#6.3, CAP-05#4.3
fn rune_lines<'k>(game: &'k GameData, parser: &ModParser, categories: &(Option<&'static str>, String), runes: &[String], socket_count: usize, subject: &str, diags: &mut Vec<Diagnostic>) -> Vec<ItemLine> {
    let (base_type, specific) = (categories.0, &categories.1);
    // Combined lines as text first (`type`, bonded, stat order, text); each final text is parsed
    // once below (intermediate stacking texts would be overwritten anyway).
    struct Pending<'k> {
        kind: &'k str,
        bonded: bool,
        order: f64,
        text: String,
    }
    let mut pending: Vec<Pending<'_>> = Vec::new();
    // Combine key `type:bonded:statOrder` → line; keys are found by scan (a handful per item).
    let add = |kind: &'k str, line: &str, order: f64, bonded: bool, pending: &mut Vec<Pending<'k>>| {
        // `order` keys compare by bit pattern, like the `{order:?}` text key they replace.
        if let Some(l) = pending.iter_mut().find(|l| l.bonded == bonded && l.order.to_bits() == order.to_bits() && l.kind == kind) {
            l.text = combine_rune_numbers(&l.text, line);
            return;
        }
        let pos = pending.iter().position(|l| l.order > order).unwrap_or(pending.len());
        pending.insert(pos, Pending { kind, bonded, order, text: line.to_string() });
    };
    for name in runes.iter().take(socket_count) {
        if name == "None" || name.is_empty() {
            continue;
        }
        let Some(entries) = game.rune(name) else {
            diags.push(Diagnostic::warning("item.unknown_rune_for_slot", CAP05, subject, format!("augment {name:?} is not in the pack")));
            continue;
        };
        let mut gathered = Vec::new();
        if let Some(e) = base_type.and_then(|b| entries.get(b)) {
            gathered.push(e);
        }
        if let Some(e) = entries.get(specific) {
            gathered.push(e);
        }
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
// @spec CAP-05#6.3
fn rune_line_parts(line: &str) -> (String, Vec<f64>) {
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
struct RuneCandidate<'k> {
    name: &'k str,
    values: Vec<f64>,
}

/// `addRuneValueSets`.
// @spec CAP-05#6.3
fn add_values(a: &[f64], b: &[f64]) -> Vec<f64> {
    (0..a.len().max(b.len())).map(|i| a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0)).collect()
}

/// `runeValueSetsEqual` (`eq`) / `runeValueSetExceeds` (`!eq`), 1e-9 tolerance like the oracle.
// @spec CAP-05#6.3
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
// @spec CAP-05#6.3
fn find_rune_combination(group: &[RuneCandidate<'_>], target: &[f64], max_runes: usize) -> Option<Vec<usize>> {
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
        // @spec CAP-05#6.3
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
// @spec CAP-05#6.3, CAP-02#6.2
pub fn infer_runes(game: &GameData, categories: &(Option<&'static str>, String), rune_texts: &[&str], socket_count: usize) -> Vec<String> {
    let (base_type, specific) = (categories.0, categories.1.as_str());
    let mut grouped: BTreeMap<String, Vec<RuneCandidate<'_>>> = BTreeMap::new();
    for (name, entries) in &game.runes {
        for (slot, e) in entries {
            if Some(slot.as_str()) != base_type && slot != specific {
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

// ------------------------------------------------------------------------------- parsing

/// Augment placement / level legality (`ItemsTab` rune filter), reported as warnings only.
// @spec CAP-05#6.3
fn augment_placement(game: &GameData, item: &Item, base: &BaseInfo, categories: &(Option<&'static str>, String), character_level: u32, subject: &str, diags: &mut Vec<Diagnostic>) {
    let (base_type, specific) = (categories.0, &categories.1);
    let jewellery = matches!(base.item_type.as_str(), "Ring" | "Amulet");
    for name in &item.runes {
        let Some(entries) = game.rune(&name.name) else { continue };
        let Some(e) = base_type.and_then(|b| entries.get(b)).or_else(|| entries.get(specific)) else { continue };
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
// @spec CAP-05#4.2, CAP-05#6.3, CAP-05#6.5, CAP-05#6.6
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

    // Line parsing per section (PoB joins an unparsed line with the next one).
    let mut lines = Vec::new();
    let section_lines = |sec: LineSection, wanted: &[ModSection], lines: &mut Vec<ItemLine>, diags: &mut Vec<Diagnostic>| {
        let text: Vec<&str> = item.mods.iter().filter(|m| wanted.contains(&m.section)).map(|m| m.text.as_str()).collect();
        if text.is_empty() {
            return;
        }
        for r in parser.parse_text(&text.join("\n")) {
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
                granted_skills.push(GrantedSkill { skill_id: id.to_string(), level: t.get("level").and_then(Lit::as_f64).unwrap_or(1.0), source: mod_source.clone() });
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
    if item.mods.iter().any(|m| m.prefixes.iter().any(|p| p.starts_with("tags:"))) && item.properties.iter().any(|p| p.name.starts_with("Quality (")) {
        diags.push(Diagnostic::warning("item.local_math_unmodelled", CAP05, &subject, "catalyst quality scaling of tagged lines is not modelled"));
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
    // @spec CAP-05#6.3
    pub fn active_base_list(&self, can_use_bonded: bool) -> Vec<Mod> {
        self.active_base_iter(can_use_bonded).cloned().collect()
    }

    /// `active_base_list` by reference (no copies).
    // @spec CAP-05#6.3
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
    // @spec CAP-05#6.2
    pub fn per_slot_lists(&self) -> bool {
        let t = self.base.item_type.as_str();
        self.base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff" | "Ring")
    }

    /// `item:GetPrimarySlot()`.
    // @spec CAP-05#6.2
    pub fn primary_slot(&self) -> String {
        let t = self.base.item_type.as_str();
        if self.base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff") {
            "Weapon 1".into()
        } else if matches!(t, "Quiver" | "Shield") {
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
    // @spec CAP-05#5, CAP-05#6.2
    pub fn resolve(&self, slot_num: Option<u32>, can_use_bonded: bool) -> ResolvedItem {
        let slot_num = if self.per_slot_lists() { slot_num.or(Some(1)) } else { None };
        build_for_slot(self, self.active_base_iter(can_use_bonded), slot_num)
    }
}

/// Substitute `{SlotName}` / `{Hand}` / `{OtherSlotNum}` in string tag parameters.
// @spec CAP-05#6.2
fn substitute_templates(tag: &mut Tag, slot_name: &str, slot_num: Option<u32>) {
    for v in tag.params.values_mut() {
        if let Lit::Str(s) = v {
            if s.contains('{') {
                *s = s
                    .replace("{SlotName}", slot_name)
                    .replace("{Hand}", if slot_num == Some(1) { "MainHand" } else { "OffHand" })
                    .replace("{OtherSlotNum}", if slot_num == Some(1) { "2" } else { "1" });
            }
        }
    }
}

/// Every stat name `build_for_slot` reads through `calcLocal`.
// @spec CAP-05#6.2
fn is_local_name(name: &str) -> bool {
    matches!(
        name,
        "Quality" | "Spirit" | "CharmLimit" | "Speed" | "AlternateQualityLocalAttackSpeedPer8Quality" | "WeaponRange" | "WeaponRangeMetre"
            | "AlternateQualityLocalWeaponRangePer10Quality" | "ReloadSpeed" | "LocalElementalDamage" | "PhysicalMin" | "PhysicalMax" | "LightningMin"
            | "LightningMax" | "ColdMin" | "ColdMax" | "FireMin" | "FireMax" | "ChaosMin" | "ChaosMax" | "PhysicalDamage" | "AlternateQualityWeapon"
            | "LocalPhysicalDamage" | "LocalLightningDamage" | "LocalColdDamage" | "LocalFireDamage" | "LocalChaosDamage" | "CritChance"
            | "AlternateQualityLocalCritChancePer4Quality" | "Armour" | "ArmourAndEvasion" | "Evasion" | "EvasionAndEnergyShield" | "EnergyShield"
            | "ArmourAndEnergyShield" | "Ward" | "EvasionPerLevel" | "EnergyShieldPerLevel" | "WardPerLevel" | "Defences" | "AlternateQualityArmour"
            | "BlockChance" | "Duration" | "FlaskInstantRecovery" | "FlaskRecovery" | "FlaskRecoveryRate" | "FlaskAdditionalLifeRecovery"
            | "FlaskCharges" | "FlaskChargesUsed" | "FlaskChargesGenerated" | "FlaskChargesGained" | "FlaskChargeRecovery" | "FlaskEffect"
            | "LocalEffect" | "CharmEffect"
    )
}

/// A slot's mod list split once into `calcLocal` candidates (a local stat name, no keyword
/// flags, no tag but `InSlot`, a numeric / flag type) and everything else, each mod keeping its
/// input position: every `calcLocal` read scans only the short candidate slice with the same
/// order and arithmetic as a scan of the whole list, and `into_vec` restores the input order.
/// Mods are borrowed from the parsed item until they survive into the resolved list.
#[derive(Default)]
struct LocalSplit<'a> {
    local: Vec<(usize, Cow<'a, Mod>)>,
    global: Vec<Cow<'a, Mod>>,
    global_idx: Vec<usize>,
    next: usize,
}

impl<'a> LocalSplit<'a> {
    /// Append a mod (classified once).
    // @spec CAP-05#6.2
    fn push(&mut self, m: Cow<'a, Mod>) {
        let i = self.next;
        self.next += 1;
        let candidate = is_local_name(&m.name)
            && matches!(m.kind, ModKind::Base | ModKind::Inc | ModKind::More | ModKind::Flag)
            && m.keyword_flags.0 == 0
            && m.tags.first().is_none_or(|t| t.kind == Some(TagKind::InSlot));
        if candidate {
            self.local.push((i, m));
        } else {
            self.global.push(m);
            self.global_idx.push(i);
        }
    }

    /// Non-candidate mods in input order (LIST payload reads).
    // @spec CAP-05#6.2
    fn global_mods(&self) -> impl Iterator<Item = &Mod> + '_ {
        self.global.iter().map(|m| &**m)
    }

    /// Remove every mod matching `calcLocal(name, kind, flags)`, visiting each in input order.
    // @spec CAP-05#6.2
    fn consume(&mut self, name: &str, kind: ModKind, flags: u64, mut visit: impl FnMut(&Mod)) {
        self.local.retain(|(_, m)| {
            if is_local_match(m, name, &kind, flags) {
                visit(m);
                false
            } else {
                true
            }
        });
        if !is_local_name(name) {
            // Only a name missing from `is_local_name` can sit in the non-candidate part.
            debug_assert!(false, "calcLocal stat {name:?} is missing from is_local_name");
            let mut j = 0;
            while j < self.global.len() {
                if is_local_match(&self.global[j], name, &kind, flags) {
                    visit(&self.global[j]);
                    self.global.remove(j);
                    self.global_idx.remove(j);
                } else {
                    j += 1;
                }
            }
        }
    }

    /// `calcLocal` for BASE / INC: sum and remove.
    // @spec CAP-05#6.2
    fn calc(&mut self, name: &str, kind: ModKind, flags: u64) -> f64 {
        let mut result = 0.0;
        self.consume(name, kind, flags, |m| result += m.number().unwrap_or(0.0));
        result
    }

    /// `calcLocal(…, "MORE", …)`: product of `(100 + v) / 100`, removed.
    // @spec CAP-05#6.2
    fn more(&mut self, name: &str, flags: u64) -> f64 {
        let mut result = 1.0;
        self.consume(name, ModKind::More, flags, |m| result *= (100.0 + m.number().unwrap_or(0.0)) / 100.0);
        result
    }

    /// The remaining mods in input order (pushed mods last, in push order).
    // @spec CAP-05#6.2
    fn into_vec(self) -> Vec<Mod> {
        let mut out = Vec::with_capacity(self.local.len() + self.global.len());
        let mut local = self.local.into_iter().peekable();
        for (i, m) in self.global_idx.into_iter().zip(self.global) {
            while let Some((_, l)) = local.next_if(|(li, _)| *li < i) {
                out.push(l.into_owned());
            }
            out.push(m.into_owned());
        }
        out.extend(local.map(|(_, l)| l.into_owned()));
        out
    }
}

/// `BuildModListForSlotNum(baseList, slotNum)`.
// @spec CAP-05#6.2, CAP-05#6.5, CAP-05#6.6, CAP-05#4.4
fn build_for_slot<'a>(p: &'a ParsedItem, base_list: impl Iterator<Item = &'a Mod>, slot_num: Option<u32>) -> ResolvedItem {
    let mut slot_name = p.primary_slot();
    if slot_num == Some(2) {
        slot_name = slot_name.replacen('1', "2", 1);
    }
    let mut list = LocalSplit::default();
    for m in base_list {
        if m.tags.iter().any(|t| matches!(t.kind, Some(TagKind::SlotNumber) | Some(TagKind::InSlot)) && t.num("num") != slot_num.map(f64::from)) {
            continue;
        }
        // Copied only when a tag parameter holds a template to substitute.
        if m.tags.iter().any(|t| t.params.values().any(|v| matches!(v, Lit::Str(s) if s.contains('{')))) {
            let mut m = m.clone();
            for t in &mut m.tags {
                substitute_templates(t, &slot_name, slot_num);
            }
            list.push(Cow::Owned(m));
        } else {
            list.push(Cow::Borrowed(m));
        }
    }
    let mut quality = p.quality;
    let crafted = list.calc("Quality", ModKind::Base, 0);
    if crafted != 0.0 {
        quality = Some(quality.unwrap_or(0.0) + crafted);
    }
    if let Some(q) = quality {
        let mut m = Mod::num(&format!("Multiplier:QualityOn{slot_name}"), ModKind::Base, q);
        m.source_label = Some("Quality".into());
        list.push(Cow::Owned(m));
    }
    let q = quality.unwrap_or(0.0);
    let base = &p.base;
    let spirit_value = base.spirit.map(|s| {
        let sb = s + list.calc("Spirit", ModKind::Base, 0);
        let si = list.calc("Spirit", ModKind::Inc, 0);
        round0(sb * (1.0 + si / 100.0))
    });
    let charm_limit = base.charm_limit.map(|c| c + list.calc("CharmLimit", ModKind::Base, 0));
    let (mut weapon_data, mut armour_data, mut flask_data, mut charm_data) = (None, None, None, None);
    let mut hand_tag: Option<&str> = None;
    if let Some(w) = &base.weapon {
        let mut wd = WeaponData { weapon_type: base.item_type.clone(), name: p.name.clone(), ..Default::default() };
        wd.attack_speed_inc = list.calc("Speed", ModKind::Inc, ModFlags::ATTACK.0) + libm::floor(q / 8.0 * list.calc("AlternateQualityLocalAttackSpeedPer8Quality", ModKind::Inc, 0));
        wd.attack_rate = round(w.attack_rate_base * (1.0 + wd.attack_speed_inc / 100.0), 2);
        wd.range_bonus = list.calc("WeaponRange", ModKind::Base, 0) + 10.0 * list.calc("WeaponRangeMetre", ModKind::Base, 0) + libm::floor(q / 10.0 * list.calc("AlternateQualityLocalWeaponRangePer10Quality", ModKind::Base, 0));
        wd.range = w.range + wd.range_bonus;
        if let Some(rt) = w.reload_time_base {
            let inc = list.calc("ReloadSpeed", ModKind::Inc, ModFlags::ATTACK.0) + wd.attack_speed_inc;
            wd.reload_speed_inc = Some(inc);
            wd.reload_time = Some(round(rt / (1.0 + inc / 100.0), 2));
        }
        let local_inc_ele = list.calc("LocalElementalDamage", ModKind::Inc, 0);
        for (ti, t) in DMG_TYPES.into_iter().enumerate() {
            let (min_key, max_key) = (DMG_MIN[ti], DMG_MAX[ti]);
            let mut min = w.damage.get(min_key).copied().unwrap_or(0.0) + list.calc(min_key, ModKind::Base, 0);
            let mut max = w.damage.get(max_key).copied().unwrap_or(0.0) + list.calc(max_key, ModKind::Base, 0);
            if t == "Physical" {
                let phys_inc = list.calc("PhysicalDamage", ModKind::Inc, 0);
                let q_scalar = if list.calc("AlternateQualityWeapon", ModKind::Base, 0) > 0.0 { 0.0 } else { q };
                min = round0(min * (1.0 + phys_inc / 100.0) * (1.0 + q_scalar / 100.0));
                max = round0(max * (1.0 + phys_inc / 100.0) * (1.0 + q_scalar / 100.0));
            } else if t != "Chaos" {
                let inc = list.calc(DMG_LOCAL[ti], ModKind::Inc, 0) + local_inc_ele;
                min = round0(min * (1.0 + inc / 100.0));
                max = round0(max * (1.0 + inc / 100.0));
            }
            if min > 0.0 && max > 0.0 {
                wd.damage.insert(min_key.to_string(), min);
                wd.damage.insert(max_key.to_string(), max);
                let dps = (min + max) / 2.0 * wd.attack_rate;
                wd.dps.insert(t.to_string(), dps);
                if t != "Physical" && t != "Chaos" {
                    wd.elemental_dps = Some(wd.elemental_dps.unwrap_or(0.0) + dps);
                }
            }
        }
        let crit_base = w.crit_chance_base + list.calc("CritChance", ModKind::Base, 0);
        let crit_inc = list.calc("CritChance", ModKind::Inc, 0) + libm::floor(q / 4.0 * list.calc("AlternateQualityLocalCritChancePer4Quality", ModKind::Inc, 0));
        wd.crit_chance = round(crit_base * (1.0 + crit_inc / 100.0), 2);
        for (k, v) in list_payloads(list.global_mods(), "WeaponData") {
            wd.extra.insert(k, v);
        }
        hand_tag = Some(if slot_num == Some(1) { "MainHandAttack" } else { "OffHandAttack" });
        wd.total_dps = DMG_TYPES.iter().map(|t| wd.dps.get(*t).copied().unwrap_or(0.0)).sum();
        weapon_data = Some(wd);
    } else if let Some(a) = &base.armour {
        let armour_base = list.calc("Armour", ModKind::Base, 0) + a.armour;
        let ae_base = list.calc("ArmourAndEvasion", ModKind::Base, 0);
        let evasion_base = list.calc("Evasion", ModKind::Base, 0) + a.evasion;
        let ees_base = list.calc("EvasionAndEnergyShield", ModKind::Base, 0);
        let es_base = list.calc("EnergyShield", ModKind::Base, 0) + a.energy_shield;
        let aes_base = list.calc("ArmourAndEnergyShield", ModKind::Base, 0);
        let ward_base = list.calc("Ward", ModKind::Base, 0) + a.ward;
        let evasion_pl = list.calc("EvasionPerLevel", ModKind::Base, 0);
        let es_pl = list.calc("EnergyShieldPerLevel", ModKind::Base, 0);
        let ward_pl = list.calc("WardPerLevel", ModKind::Base, 0);
        let armour_inc = list.calc("Armour", ModKind::Inc, 0);
        let ae_inc = list.calc("ArmourAndEvasion", ModKind::Inc, 0);
        let evasion_inc = list.calc("Evasion", ModKind::Inc, 0);
        let ees_inc = list.calc("EvasionAndEnergyShield", ModKind::Inc, 0);
        let es_inc = list.calc("EnergyShield", ModKind::Inc, 0);
        let ward_inc = list.calc("Ward", ModKind::Inc, 0);
        let aes_inc = list.calc("ArmourAndEnergyShield", ModKind::Inc, 0);
        let def_inc = list.calc("Defences", ModKind::Inc, 0);
        let q_scalar = if list.calc("AlternateQualityArmour", ModKind::Base, 0) > 0.0 { 0.0 } else { q };
        let qm = 1.0 + q_scalar / 100.0;
        let mut ad = ArmourData {
            armour_base: a.armour,
            armour: round0((armour_base + ae_base + aes_base) * (1.0 + (armour_inc + ae_inc + aes_inc + def_inc) / 100.0) * qm),
            evasion_base: a.evasion,
            evasion: round0((evasion_base + ae_base + ees_base) * (1.0 + (evasion_inc + ae_inc + ees_inc + def_inc) / 100.0) * qm),
            energy_shield_base: a.energy_shield,
            energy_shield: round0((es_base + ees_base + aes_base) * (1.0 + (es_inc + aes_inc + ees_inc + def_inc) / 100.0) * qm),
            ward_base: a.ward,
            ward: round0(ward_base * (1.0 + (ward_inc + def_inc) / 100.0) * qm),
            evasion_per_level: evasion_pl * (1.0 + (evasion_inc + ae_inc + ees_inc + def_inc) / 100.0) * qm,
            energy_shield_per_level: es_pl * (1.0 + (es_inc + aes_inc + ees_inc + def_inc) / 100.0) * qm,
            ward_per_level: ward_pl * (1.0 + (ward_inc + def_inc) / 100.0) * qm,
            block_chance: None,
        };
        if let Some(b) = a.block_chance {
            let flat = list.calc("BlockChance", ModKind::Base, 0);
            let inc = list.calc("BlockChance", ModKind::Inc, 0);
            ad.block_chance = Some(libm::floor((b + flat) * (1.0 + inc / 100.0)));
        }
        if let Some(pen) = a.movement_penalty {
            let mut m = Mod::num("MovementSpeed", ModKind::Base, -pen).tag(Tag::condition("IgnoreMovementPenalties").with("neg", true));
            m.source_label = Some(p.mod_source.clone());
            list.push(Cow::Owned(m));
        }
        for (k, v) in list_payloads(list.global_mods(), "ArmourData") {
            if let Some(n) = v.as_f64() {
                ad.set(&k, n);
            }
        }
        armour_data = Some(ad);
    } else if let Some(f) = &base.flask {
        let dur_inc = list.calc("Duration", ModKind::Inc, 0);
        let dur_more = list.more("Duration", 0);
        let mut fd = FlaskData::default();
        if f.life.is_some() || f.mana.is_some() {
            fd.instant_perc = list.calc("FlaskInstantRecovery", ModKind::Base, 0);
            let recovery_mod = 1.0 + list.calc("FlaskRecovery", ModKind::Inc, 0) / 100.0;
            let rate_mod = 1.0 + list.calc("FlaskRecoveryRate", ModKind::Inc, 0) / 100.0;
            fd.duration = round(f.duration * (1.0 + dur_inc / 100.0) / rate_mod * dur_more, 1);
            if let Some(life) = f.life {
                let lb = life * (1.0 + q / 100.0) * recovery_mod;
                fd.life_base = Some(lb);
                fd.life_instant = lb * fd.instant_perc / 100.0;
                fd.life_gradual = lb * (1.0 - fd.instant_perc / 100.0);
                fd.life_total = fd.life_instant + fd.life_gradual;
                fd.life_additional = list.calc("FlaskAdditionalLifeRecovery", ModKind::Base, 0);
                fd.life_effect_not_removed = has_local_flag(&p.base_list, "LifeFlaskEffectNotRemoved");
            }
            if let Some(mana) = f.mana {
                let mb = mana * (1.0 + q / 100.0) * recovery_mod;
                fd.mana_base = Some(mb);
                fd.mana_instant = mb * fd.instant_perc / 100.0;
                fd.mana_gradual = mb * (1.0 - fd.instant_perc / 100.0);
                fd.mana_total = fd.mana_instant + fd.mana_gradual;
                fd.mana_effect_not_removed = has_local_flag(&p.base_list, "ManaFlaskEffectNotRemoved");
            }
        }
        fd.charges_max = (f.charges_max + list.calc("FlaskCharges", ModKind::Base, 0)) * (1.0 + list.calc("FlaskCharges", ModKind::Inc, 0) / 100.0);
        fd.charges_used = libm::floor(f.charges_used * (1.0 + list.calc("FlaskChargesUsed", ModKind::Inc, 0) / 100.0));
        fd.gain_base = list.calc("FlaskChargesGenerated", ModKind::Base, 0);
        fd.gain_inc = list.calc("FlaskChargesGained", ModKind::Inc, 0);
        fd.gain_mod = 1.0 + list.calc("FlaskChargeRecovery", ModKind::Inc, 0) / 100.0;
        fd.effect_inc = list.calc("FlaskEffect", ModKind::Inc, 0) + list.calc("LocalEffect", ModKind::Inc, 0);
        flask_data = Some(fd);
    } else if let Some(c) = &base.charm {
        let dur_inc = list.calc("Duration", ModKind::Inc, 0);
        let dur_more = list.more("Duration", 0);
        let cd = CharmData {
            duration: round(c.duration * (1.0 + dur_inc / 100.0) * (1.0 + q / 100.0) * dur_more, 1),
            charges_max: (c.charges_max + list.calc("FlaskCharges", ModKind::Base, 0)) * (1.0 + list.calc("FlaskCharges", ModKind::Inc, 0) / 100.0),
            charges_used: libm::floor(c.charges_used * (1.0 + list.calc("FlaskChargesUsed", ModKind::Inc, 0) / 100.0)),
            gain_base: list.calc("FlaskChargesGenerated", ModKind::Base, 0),
            gain_inc: list.calc("FlaskChargesGained", ModKind::Inc, 0),
            gain_mod: 1.0 + list.calc("FlaskChargeRecovery", ModKind::Inc, 0) / 100.0,
            effect_inc: list.calc("CharmEffect", ModKind::Inc, 0) + list.calc("LocalEffect", ModKind::Inc, 0),
        };
        charm_data = Some(cd);
    }
    let mut list = list.into_vec();
    if let Some(hand) = hand_tag {
        for m in &mut list {
            let kw_ok = m.keyword_flags.0 == 0 || m.keyword_flags == KeywordFlags::ATTACK;
            let converts = (m.name == "Accuracy" && m.flags.0 == 0)
                || (m.name == "CritMultiplier" && m.flags.0 == 0)
                || (m.name == "ImpaleChance" && m.flags != ModFlags::SPELL)
                || ((m.name == "LifeOnHit" || m.name == "ManaOnHit") && m.flags == ModFlags::ATTACK)
                || ((m.name == "PhysicalDamageLifeLeech" || m.name == "PhysicalDamageManaLeech") && m.flags == ModFlags::ATTACK);
            let ailment = (m.name == "PoisonChance" || m.name == "BleedChance")
                && m.flags != ModFlags::SPELL
                && (m.tags.is_empty() || (m.tags.len() == 1 && m.tags[0].kind == Some(TagKind::Condition) && m.tags[0].str("var") == Some("CriticalStrike")));
            if (converts && kw_ok && m.tags.is_empty()) || ailment {
                m.tags.push(Tag::condition(hand));
            }
        }
    }
    ResolvedItem {
        id: p.id,
        name: p.name.clone(),
        title: p.title.clone(),
        base_name: p.base_name.clone(),
        item_type: base.item_type.clone(),
        sub_type: base.sub_type.clone(),
        rarity: p.rarity,
        corrupted: p.corrupted,
        quality,
        slot_num,
        template_slot: slot_name,
        runes: p.runes.clone(),
        socket_count: p.socket_count,
        jewel_socket_count: p.jewel_socket_count,
        socketed_jewel_effect_modifier: p.socketed_jewel_effect_modifier,
        limit: p.limit,
        class_restriction: p.class_restriction.clone(),
        weapon_data,
        armour_data,
        flask_data,
        charm_data,
        spirit_value,
        charm_limit,
        requirements: p.requirements.clone(),
        mods: list,
        buff_mods: p.buff_mods.clone(),
        granted_skills: p.granted_skills.clone(),
        mod_source: p.mod_source.clone(),
        diagnostics: p.diagnostics.clone(),
    }
}

/// CAP-05 §5 `resolve_item`: parse and resolve one item for a slot number and bonded state.
// @spec CAP-05#5, CAP-05#4.4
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
// @spec CAP-05#5, CAP-05#2.4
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

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-05#6.2, CAP-03#6.4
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

    // @spec CAP-05#6.3, CAP-05#6.1.6, CAP-03#5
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

    // @spec CAP-05#6.2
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
    // @spec CAP-05#6.3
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

    // @spec CAP-05#6.3
    #[test]
    fn rune_numbers_stack_like_pob() {
        assert_eq!(combine_rune_numbers("18% increased Armour, Evasion and Energy Shield", "18% increased Armour, Evasion and Energy Shield"), "36% increased Armour, Evasion and Energy Shield");
        assert_eq!(combine_rune_numbers("Gains 0.15 Charges", "Gains 0.1 Charges"), "Gains 0.25 Charges");
        assert_eq!(scan_numbers("+1 to 2.5"), vec![1.0, 2.5]);
        assert_eq!(lua_number(3.0), "3");
        assert_eq!(lua_number(0.25), "0.25");
    }

    // @spec CAP-05#6.3
    #[test]
    fn augment_categories_follow_get_socketed_augment_types() {
        let sceptre = BaseInfo { item_type: "Sceptre".into(), tags: vec!["sceptre".into()], ..Default::default() };
        assert_eq!(augment_categories(&sceptre), (Some("caster"), "sceptre".into()));
        let buckler = BaseInfo { item_type: "Shield".into(), sub_type: Some("Evasion".into()), armour: Some(Default::default()), ..Default::default() };
        assert_eq!(augment_categories(&buckler), (Some("armour"), "buckler".into()));
        let staff = BaseInfo { item_type: "Staff".into(), sub_type: Some("Warstaff".into()), weapon: Some(Default::default()), ..Default::default() };
        assert_eq!(augment_categories(&staff), (Some("weapon"), "quarterstaff".into()));
        let ring = BaseInfo { item_type: "Ring".into(), ..Default::default() };
        assert_eq!(augment_categories(&ring), (None, "ring".into()));
    }

    // @spec CAP-05#6.2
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

    // @spec CAP-05#5, CAP-05#2.4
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
}
