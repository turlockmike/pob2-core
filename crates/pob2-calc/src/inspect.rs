//! Item facts for the CAP-13 M1 items view (CAP-11 §6.2 `inspect`, CAP-05 §4.2 / §4.4): every
//! modifier line with its section, local / global scope (CAP-03 §6.4 `calcLocal` rule) and CAP-03
//! parse status, plus the engine-computed local values of the resolved item (defences, Spirit,
//! charm slots, weapon damage, flask / charm numbers, requirements) and whether the slot is part
//! of the evaluated env for the active weapon set.

use std::collections::BTreeMap;

use pob2_model::BuildDoc;
use pob2_mods::local::is_local;
use pob2_mods::{ItemKind, LineContext, ParseStatus};

use crate::constants::GameData;
use crate::equipment::{slot_num, slot_weapon_set, EquipmentState};
use crate::item::{parse_item, ItemLine, LineSection, ResolvedItem};
use pob2_mods::ModParser;

/// Line scope: `local` lines modify the item itself, `global` lines feed the actor's ModDB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineScope {
    Local,
    Global,
}

impl LineScope {
    // @spec CAP-03#6.4, CAP-11#6.2
    pub fn as_str(self) -> &'static str {
        match self {
            LineScope::Local => "local",
            LineScope::Global => "global",
        }
    }
}

/// One item line as the UI shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct LineDetail {
    pub text: String,
    pub scope: LineScope,
    /// `enchant`, `rune`, `implicit`, `explicit` or `buff`.
    pub kind: &'static str,
    /// `parsed`, `partial` or `unparsed` (every unparsed class).
    pub parse_status: &'static str,
}

/// One equipped item's line, scope and computed facts.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemDetail {
    pub slot: String,
    /// Weapon set of the slot: 0 = both, 1 / 2 = Weapon Set I / II.
    pub weapon_set: u8,
    /// In the evaluated env (active weapon set; flasks / charms: enabled and within limits).
    pub active: bool,
    pub lines: Vec<LineDetail>,
    /// Engine-computed local values (`armourData`, `weaponData`, Spirit, …), verbatim.
    pub computed: BTreeMap<String, f64>,
}

/// SDK parse status of a parse result.
// @spec CAP-03#6.1, CAP-11#6.2
pub fn parse_status_str(s: &ParseStatus) -> &'static str {
    match s {
        ParseStatus::Parsed => "parsed",
        ParseStatus::Partial => "partial",
        _ => "unparsed",
    }
}

/// Section name of a line.
// @spec CAP-05#4.2, CAP-11#6.2
fn section_str(s: LineSection) -> &'static str {
    match s {
        LineSection::Enchant => "enchant",
        LineSection::Rune => "rune",
        LineSection::Implicit => "implicit",
        LineSection::Explicit => "explicit",
        LineSection::Buff => "buff",
    }
}

/// CAP-03 §6.1 line context of a resolved item (its `calcLocal` category).
// @spec CAP-03#6.4, CAP-05#4.4
pub fn line_context(it: &ResolvedItem) -> LineContext {
    let item = if it.weapon_data.is_some() {
        ItemKind::Weapon
    } else if it.armour_data.is_some() {
        ItemKind::Armour
    } else if it.flask_data.is_some() {
        ItemKind::Flask
    } else if it.charm_data.is_some() {
        ItemKind::Charm
    } else if it.spirit_value.is_some() {
        ItemKind::Sceptre
    } else if it.item_type == "Belt" {
        ItemKind::Belt
    } else if it.item_type == "Jewel" {
        ItemKind::Jewel
    } else {
        ItemKind::Other
    };
    LineContext { item, has_block: it.armour_data.as_ref().is_some_and(|a| a.block_chance.is_some()) }
}

/// A line is local when it produced mods and `calcLocal` consumes every one of them.
// @spec CAP-03#6.4, CAP-05#4.2
pub fn line_detail(line: &ItemLine, cx: LineContext) -> LineDetail {
    let mods = line.mods();
    let local = !mods.is_empty() && mods.iter().all(|m| is_local(m, cx));
    LineDetail {
        text: line.text().to_string(),
        scope: if local { LineScope::Local } else { LineScope::Global },
        kind: section_str(line.section),
        parse_status: parse_status_str(&line.result.status),
    }
}

/// Engine-computed local values of a resolved item, keyed by PoB field names.
// @spec CAP-05#4.4, CAP-05#6.2, CAP-05#6.3, CAP-05#6.5, CAP-05#6.6
pub fn computed_values(it: &ResolvedItem) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let mut put = |k: &str, v: f64| {
        out.insert(k.to_string(), v);
    };
    if let Some(q) = it.quality {
        put("Quality", q);
    }
    if let Some(a) = &it.armour_data {
        put("Armour", a.armour);
        put("Evasion", a.evasion);
        put("EnergyShield", a.energy_shield);
        put("Ward", a.ward);
        if let Some(b) = a.block_chance {
            put("BlockChance", b);
        }
    }
    if let Some(w) = &it.weapon_data {
        for (k, v) in &w.damage {
            put(k, *v);
        }
        put("AttackRate", w.attack_rate);
        put("CritChance", w.crit_chance);
        put("TotalDPS", w.total_dps);
        put("Range", w.range);
    }
    if let Some(s) = it.spirit_value {
        put("Spirit", s);
    }
    if let Some(c) = it.charm_limit {
        put("CharmLimit", c);
    }
    if let Some(f) = &it.flask_data {
        put("FlaskDuration", f.duration);
        put("FlaskLifeTotal", f.life_total);
        put("FlaskManaTotal", f.mana_total);
        put("FlaskChargesMax", f.charges_max);
        put("FlaskChargesUsed", f.charges_used);
    }
    if let Some(c) = &it.charm_data {
        put("CharmDuration", c.duration);
        put("CharmChargesMax", c.charges_max);
        put("CharmChargesUsed", c.charges_used);
    }
    let r = &it.requirements;
    put("ReqLevel", r.level);
    put("ReqStr", r.str);
    put("ReqDex", r.dex);
    put("ReqInt", r.int);
    out
}

/// Item details of every equipped slot of the active item set and every socketed jewel, in
/// slot order. Slots whose item fails to parse are omitted (their diagnostic is in `eq`).
// @spec CAP-11#6.2, CAP-05#4.2, CAP-05#4.4, CAP-05#6.1, CAP-03#6.4
pub fn item_details(game: &GameData, parser: &ModParser, doc: &BuildDoc, eq: &EquipmentState) -> Vec<ItemDetail> {
    let mut slots: Vec<(String, u32)> = doc.active_item_set().map(|s| s.slots.iter().filter(|s| s.item_id != 0).map(|s| (s.name.clone(), s.item_id)).collect()).unwrap_or_default();
    for (&node, &id) in &doc.passives.jewel_sockets {
        let name = format!("Jewel {node}");
        if !slots.iter().any(|(s, _)| *s == name) {
            slots.push((name, id));
        }
    }
    let level = doc.character.level;
    let mut out = Vec::new();
    for (slot, id) in slots {
        let Some(item) = doc.items.get(&id) else { continue };
        let Ok(parsed) = parse_item(game, parser, item, level) else { continue };
        let resolved = parsed.resolve(slot_num(&slot), eq.can_use_bonded);
        let cx = line_context(&resolved);
        let active = eq.items.iter().any(|s| s.source_slot == slot) || eq.flasks.iter().chain(&eq.charms).any(|s| s.source_slot == slot && s.active);
        out.push(ItemDetail {
            weapon_set: slot_weapon_set(&slot).unwrap_or(0),
            active,
            lines: parsed.lines.iter().map(|l| line_detail(l, cx)).collect(),
            computed: computed_values(&resolved),
            slot,
        });
    }
    out
}

/// Item lines in `details` that are not fully parsed (`unparsed_count` of a summary).
// @spec CAP-11#6.4, CAP-03#6.1
pub fn unparsed_line_count(details: &[ItemDetail]) -> usize {
    details.iter().flat_map(|d| &d.lines).filter(|l| l.parse_status != "parsed").count()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#6.1, CAP-05#4.2, CAP-11#6.2
    #[test]
    fn statuses_sections_and_scopes_have_wire_names() {
        assert_eq!(parse_status_str(&ParseStatus::Parsed), "parsed");
        assert_eq!(parse_status_str(&ParseStatus::Partial), "partial");
        assert_eq!(parse_status_str(&ParseStatus::Unparsed), "unparsed");
        assert_eq!(parse_status_str(&ParseStatus::KnownUnsupported), "unparsed");
        assert_eq!(section_str(LineSection::Rune), "rune");
        assert_eq!(section_str(LineSection::Implicit), "implicit");
        assert_eq!((LineScope::Local.as_str(), LineScope::Global.as_str()), ("local", "global"));
        let d = ItemDetail { slot: "Helmet".into(), weapon_set: 0, active: true, lines: vec![LineDetail { text: "x".into(), scope: LineScope::Global, kind: "explicit", parse_status: "unparsed" }], computed: BTreeMap::new() };
        assert_eq!(unparsed_line_count(&[d]), 1);
    }
}
