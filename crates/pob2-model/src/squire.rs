//! Companion / Summon Squire gear loader (`squire-gear/1` JSON -> PoB2 `ItemSet`).
//!
//! Pure Rust, zero-IO, deterministic (C1/C2): parses a `squire-gear/1` JSON document, synthesizes
//! clean PoB2 item text for each equipped Squire slot, inserts the items with fresh unused
//! `ItemId`s into [`BuildDoc::items`], and attaches them to the `"Squire"` [`ItemSet`].

use crate::doc::{BuildDoc, ItemSlot, Rarity, is_squire_gem};
use crate::error::ImportError;
use crate::itemtext;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Schema identifier for the Squire equipment JSON format.
pub const SQUIRE_GEAR_SCHEMA: &str = "squire-gear/1";

/// Top-level `squire-gear/1` JSON payload.
#[derive(Debug, Clone, Deserialize)]
pub struct SquireGearFile {
    #[serde(default)]
    pub schema: Option<String>,
    pub slots: SquireSlots,
}

/// Slot table for a Squire's equipped gear.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SquireSlots {
    #[serde(default, alias = "Weapon 1")]
    pub weapon: Option<SquireSlotGear>,
    #[serde(default, alias = "Weapon 2", alias = "offhand")]
    pub weapon2: Option<SquireSlotGear>,
    #[serde(default, alias = "Body Armour")]
    pub body: Option<SquireSlotGear>,
    #[serde(default, alias = "Helmet", alias = "helm")]
    pub helmet: Option<SquireSlotGear>,
    #[serde(default, alias = "Gloves")]
    pub gloves: Option<SquireSlotGear>,
    #[serde(default, alias = "Boots")]
    pub boots: Option<SquireSlotGear>,
}

/// One equipped Squire gear piece in `squire-gear/1` format.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SquireSlotGear {
    pub name: String,
    pub base: String,
    pub rarity: Option<String>,
    pub item_level: Option<u32>,
    pub quality: Option<u32>,
    pub sockets: u32,
    pub runes: Vec<String>,

    // Weapon tooltip stats
    pub phys_min: f64,
    pub phys_max: f64,
    pub fire_min: f64,
    pub fire_max: f64,
    pub cold_min: f64,
    pub cold_max: f64,
    pub lightning_min: f64,
    pub lightning_max: f64,
    pub chaos_min: f64,
    pub chaos_max: f64,
    pub aps: f64,
    pub crit_chance: Option<f64>,

    // Defences / pools / attributes
    pub armour: f64,
    pub evasion: f64,
    pub es: f64,
    pub runic_ward: f64,
    pub life: f64,
    pub accuracy: f64,
    pub str: f64,
    pub dex: f64,
    pub int: f64,

    // Flat added attack damage (e.g. gloves)
    pub flat_phys_min: f64,
    pub flat_phys_max: f64,
    pub flat_fire_min: f64,
    pub flat_fire_max: f64,
    pub flat_cold_min: f64,
    pub flat_cold_max: f64,
    pub flat_lightning_min: f64,
    pub flat_lightning_max: f64,
    pub flat_chaos_min: f64,
    pub flat_chaos_max: f64,

    // Offense / utility % stats
    pub inc_attack_speed_pct: f64,
    pub inc_crit_chance_pct: f64,
    pub crit_multi_add_pct: f64,
    pub move_speed_pct: f64,
    pub reduced_chill_duration_pct: f64,

    // Resistances
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,

    // Skill levels & unique/special mechanics
    pub melee_skill_levels: i32,
    pub lucky_crit_vs_parried: bool,
    pub iron_will: bool,
    pub iron_grip: bool,
    pub no_str_life: bool,
    pub spell_dmg_applies_to_attacks: bool,
    pub pillar_str_scaling: bool,
    pub fire_per_str_min: f64,
    pub fire_per_str_max: f64,
    pub fire_per_str_step: Option<f64>,
    pub finality_combo_lock: bool,
    pub finality_sec_per_combo: Option<f64>,
    pub finality_guard_amount: f64,
    pub finality_guard_sec_per_combo: Option<f64>,

    /// Optional extra raw explicit modifier lines appended verbatim.
    pub extra_mods: Vec<String>,
    /// When `true`, socketed `runes` have NOT been pre-baked into the numeric fields above, so
    /// `pob2-calc` resolves them directly from the Data Pack.
    pub unbaked_runes: bool,
}

fn is_nonzero(v: f64) -> bool {
    v.is_finite() && v.abs() > 1e-9
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let rounded = v.round();
    if (v - rounded).abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn fmt_signed(v: f64) -> String {
    if !v.is_finite() || v.abs() <= 1e-9 {
        return "+0".into();
    }
    if v > 0.0 {
        format!("+{}", fmt_num(v))
    } else {
        format!("-{}", fmt_num(-v))
    }
}

/// Format a [`SquireSlotGear`] entry as clean PoB2 item text.
pub fn format_squire_item_text(gear: &SquireSlotGear) -> String {
    let rarity = gear
        .rarity
        .as_deref()
        .and_then(Rarity::parse)
        .unwrap_or(Rarity::Rare);
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("Rarity: {}", rarity.as_str()));

    let name = gear.name.trim();
    let base = gear.base.trim();
    if rarity.has_title() {
        let title_line = if !name.is_empty() {
            name
        } else if !base.is_empty() {
            base
        } else {
            "Squire Item"
        };
        let base_line = if !base.is_empty() {
            base
        } else if !name.is_empty() {
            name
        } else {
            "Unknown Base"
        };
        lines.push(title_line.to_owned());
        lines.push(base_line.to_owned());
    } else {
        let base_line = if !base.is_empty() {
            base
        } else if !name.is_empty() {
            name
        } else {
            "Unknown Base"
        };
        lines.push(base_line.to_owned());
    }

    if let Some(ilvl) = gear.item_level.filter(|&l| l > 0) {
        lines.push(format!("Item Level: {ilvl}"));
    }
    if let Some(q) = gear.quality.filter(|&q| q > 0) {
        lines.push(format!("Quality: {q}"));
    }

    // Armour / defence headers
    if gear.armour > 0.0 {
        lines.push(format!("Armour: {}", fmt_num(gear.armour)));
    }
    if gear.evasion > 0.0 {
        lines.push(format!("Evasion: {}", fmt_num(gear.evasion)));
    }
    if gear.es > 0.0 {
        lines.push(format!("Energy Shield: {}", fmt_num(gear.es)));
    }
    if gear.runic_ward > 0.0 {
        lines.push(format!("Runic Ward: {}", fmt_num(gear.runic_ward)));
    }

    // Weapon headers
    if gear.phys_max > 0.0 {
        lines.push(format!("Physical Damage: {}-{}", fmt_num(gear.phys_min), fmt_num(gear.phys_max)));
    }
    let mut ele_parts = Vec::new();
    for (min, max) in [
        (gear.fire_min, gear.fire_max),
        (gear.cold_min, gear.cold_max),
        (gear.lightning_min, gear.lightning_max),
    ] {
        if max > 0.0 {
            ele_parts.push(format!("{}-{}", fmt_num(min), fmt_num(max)));
        }
    }
    if !ele_parts.is_empty() {
        lines.push(format!("Elemental Damage: {}", ele_parts.join(", ")));
    }
    if gear.fire_max > 0.0 {
        lines.push(format!("Fire Damage: {}-{}", fmt_num(gear.fire_min), fmt_num(gear.fire_max)));
    }
    if gear.cold_max > 0.0 {
        lines.push(format!("Cold Damage: {}-{}", fmt_num(gear.cold_min), fmt_num(gear.cold_max)));
    }
    if gear.lightning_max > 0.0 {
        lines.push(format!(
            "Lightning Damage: {}-{}",
            fmt_num(gear.lightning_min),
            fmt_num(gear.lightning_max)
        ));
    }
    if gear.chaos_max > 0.0 {
        lines.push(format!("Chaos Damage: {}-{}", fmt_num(gear.chaos_min), fmt_num(gear.chaos_max)));
    }
    if let Some(cc) = gear.crit_chance.filter(|&c| c.is_finite() && c >= 0.0) {
        lines.push(format!("Critical Hit Chance: {}%", fmt_num(cc)));
    }
    if gear.aps > 0.0 {
        lines.push(format!("Attacks per Second: {}", fmt_num(gear.aps)));
    }

    // Sockets & runes
    let socket_count = gear.sockets.max(gear.runes.len() as u32) as usize;
    if socket_count > 0 {
        lines.push(format!("Sockets: {}", vec!["S"; socket_count].join(" ")));
        for idx in 0..socket_count {
            let rune = gear
                .runes
                .get(idx)
                .map(|r| r.trim())
                .filter(|r| !r.is_empty())
                .unwrap_or("None");
            lines.push(format!("Rune: {rune}"));
        }
    }

    lines.push("Implicits: 0".into());

    // Explicit modifier lines (deterministic canonical order)
    if is_nonzero(gear.str) {
        lines.push(format!("{} to Strength", fmt_signed(gear.str)));
    }
    if is_nonzero(gear.dex) {
        lines.push(format!("{} to Dexterity", fmt_signed(gear.dex)));
    }
    if is_nonzero(gear.int) {
        lines.push(format!("{} to Intelligence", fmt_signed(gear.int)));
    }
    if is_nonzero(gear.life) {
        lines.push(format!("{} to maximum Life", fmt_signed(gear.life)));
    }
    if is_nonzero(gear.es) {
        lines.push(format!("{} to maximum Energy Shield", fmt_signed(gear.es)));
    }
    if is_nonzero(gear.armour) {
        lines.push(format!("{} to Armour", fmt_signed(gear.armour)));
    }
    if is_nonzero(gear.evasion) {
        lines.push(format!("{} to Evasion Rating", fmt_signed(gear.evasion)));
    }
    if is_nonzero(gear.runic_ward) {
        lines.push(format!("{} to maximum Runic Ward", fmt_signed(gear.runic_ward)));
    }
    if is_nonzero(gear.accuracy) {
        lines.push(format!("{} to Accuracy Rating", fmt_signed(gear.accuracy)));
    }

    for (min, max, elem) in [
        (gear.flat_phys_min, gear.flat_phys_max, "Physical"),
        (gear.flat_fire_min, gear.flat_fire_max, "Fire"),
        (gear.flat_cold_min, gear.flat_cold_max, "Cold"),
        (gear.flat_lightning_min, gear.flat_lightning_max, "Lightning"),
        (gear.flat_chaos_min, gear.flat_chaos_max, "Chaos"),
    ] {
        if max > 0.0 {
            lines.push(format!("Adds {} to {} {} Damage to Attacks", fmt_num(min), fmt_num(max), elem));
        }
    }

    if is_nonzero(gear.inc_attack_speed_pct) {
        if gear.inc_attack_speed_pct > 0.0 {
            lines.push(format!("{}% increased Attack Speed", fmt_num(gear.inc_attack_speed_pct)));
        } else {
            lines.push(format!("{}% reduced Attack Speed", fmt_num(-gear.inc_attack_speed_pct)));
        }
    }
    if is_nonzero(gear.inc_crit_chance_pct) {
        if gear.inc_crit_chance_pct > 0.0 {
            lines.push(format!("{}% increased Critical Hit Chance", fmt_num(gear.inc_crit_chance_pct)));
        } else {
            lines.push(format!("{}% reduced Critical Hit Chance", fmt_num(-gear.inc_crit_chance_pct)));
        }
    }
    if is_nonzero(gear.crit_multi_add_pct) {
        lines.push(format!("{}% to Critical Damage Bonus", fmt_signed(gear.crit_multi_add_pct)));
    }
    if is_nonzero(gear.move_speed_pct) {
        if gear.move_speed_pct > 0.0 {
            lines.push(format!("{}% increased Movement Speed", fmt_num(gear.move_speed_pct)));
        } else {
            lines.push(format!("{}% reduced Movement Speed", fmt_num(-gear.move_speed_pct)));
        }
    }
    if is_nonzero(gear.reduced_chill_duration_pct) {
        lines.push(format!(
            "{}% reduced Chill Duration on you",
            fmt_num(gear.reduced_chill_duration_pct.abs())
        ));
    }

    if is_nonzero(gear.fire_res) {
        lines.push(format!("{}% to Fire Resistance", fmt_signed(gear.fire_res)));
    }
    if is_nonzero(gear.cold_res) {
        lines.push(format!("{}% to Cold Resistance", fmt_signed(gear.cold_res)));
    }
    if is_nonzero(gear.lightning_res) {
        lines.push(format!("{}% to Lightning Resistance", fmt_signed(gear.lightning_res)));
    }
    if is_nonzero(gear.chaos_res) {
        lines.push(format!("{}% to Chaos Resistance", fmt_signed(gear.chaos_res)));
    }

    if gear.melee_skill_levels != 0 {
        let sign = if gear.melee_skill_levels > 0 { "+" } else { "" };
        lines.push(format!("{sign}{} to Level of all Melee Skills", gear.melee_skill_levels));
    }

    if gear.lucky_crit_vs_parried {
        lines.push("Critical Hit Chance is Lucky against Parried enemies".into());
    }
    if gear.iron_will {
        lines.push("Iron Will".into());
    }
    if gear.iron_grip {
        lines.push("Iron Grip".into());
    }
    if gear.no_str_life && !gear.iron_will {
        lines.push("Strength provides no bonus to Maximum Life".into());
    }
    if gear.spell_dmg_applies_to_attacks {
        lines.push("Increases and Reductions to Spell Damage also apply to Attacks".into());
    }
    if gear.pillar_str_scaling {
        lines.push("10% increased Weapon Damage per 5 Strength".into());
    }
    if gear.fire_per_str_max > 0.0 {
        let step = gear.fire_per_str_step.filter(|&v| v > 0.0).unwrap_or(25.0);
        lines.push(format!(
            "{} to {} Added Attack Fire Damage per {} Strength",
            fmt_num(gear.fire_per_str_min),
            fmt_num(gear.fire_per_str_max),
            fmt_num(step)
        ));
    }
    if gear.finality_combo_lock {
        let sec = gear.finality_sec_per_combo.filter(|&v| v > 0.0).unwrap_or(0.5);
        lines.push(format!(
            "Gain Finality for {} seconds per Combo expended when using Skills",
            fmt_num(sec)
        ));
    }
    if gear.finality_guard_amount > 0.0 {
        let sec = gear.finality_guard_sec_per_combo.filter(|&v| v > 0.0).unwrap_or(0.5);
        lines.push(format!(
            "Gain {} Guard for {} seconds per Combo expended when using Skills",
            fmt_num(gear.finality_guard_amount),
            fmt_num(sec)
        ));
    }

    for extra in &gear.extra_mods {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_owned());
        }
    }

    lines.join("\n")
}

/// Parse a `squire-gear/1` JSON string, insert the synthesized items into `doc.items` with fresh
/// unused `ItemId`s, attach/replace them in the `"Squire"` [`crate::doc::ItemSet`], and return
/// the number of equipped Squire slots.
pub fn attach_squire_gear_json(doc: &mut BuildDoc, json_str: &str) -> Result<usize, ImportError> {
    let parsed: SquireGearFile = serde_json::from_str(json_str).map_err(|e| {
        ImportError::new("import.json_malformed", "squire_gear", format!("invalid squire-gear JSON: {e}"))
            .at(format!("line {} column {}", e.line(), e.column()))
    })?;

    if let Some(schema) = parsed.schema.as_deref() {
        if schema != SQUIRE_GEAR_SCHEMA {
            return Err(ImportError::new(
                "import.unknown_format",
                "squire_gear",
                format!("unsupported squire gear schema {schema:?}; expected {SQUIRE_GEAR_SCHEMA:?}"),
            )
            .at("schema"));
        }
    }

    let ordered_slots: [(&str, Option<&SquireSlotGear>); 6] = [
        ("Weapon 1", parsed.slots.weapon.as_ref()),
        ("Weapon 2", parsed.slots.weapon2.as_ref()),
        ("Body Armour", parsed.slots.body.as_ref()),
        ("Helmet", parsed.slots.helmet.as_ref()),
        ("Gloves", parsed.slots.gloves.as_ref()),
        ("Boots", parsed.slots.boots.as_ref()),
    ];

    let mut next_id = doc.items.keys().next_back().copied().unwrap_or(0) + 1;
    let mut new_slots: Vec<ItemSlot> = Vec::new();
    for (slot_name, maybe_gear) in ordered_slots {
        let Some(gear) = maybe_gear else { continue };
        let id = next_id;
        next_id += 1;
        let text = format_squire_item_text(gear);
        let mut item = itemtext::parse(id, &text);
        if !item.runes.is_empty() && !gear.unbaked_runes {
            item.xml_extra.insert("squireGearBakedRunes".into(), "true".into());
        }
        doc.items.insert(id, item);
        new_slots.push(ItemSlot {
            name: slot_name.to_owned(),
            item_id: id,
            xml_extra: BTreeMap::new(),
        });
    }

    let prev_squire_ids: Vec<u32> = doc
        .squire_item_set()
        .map(|s| s.slots.iter().map(|sl| sl.item_id).filter(|&id| id != 0).collect())
        .unwrap_or_default();

    let squire_set_id = {
        let set = doc.ensure_squire_item_set();
        if set.title.is_none() {
            set.title = Some("Squire".into());
        }
        set.slots = new_slots;
        set.id
    };

    // Link any Summon Squire gem in the active SkillSet to this ItemSet.
    let active_ss = doc.selection.active_skill_set;
    let ss_idx = doc
        .skill_sets
        .iter()
        .position(|s| s.id == active_ss)
        .or_else(|| (!doc.skill_sets.is_empty()).then_some(0));
    if let Some(idx) = ss_idx {
        for group in &mut doc.skill_sets[idx].groups {
            for gem in &mut group.gems {
                if is_squire_gem(gem) {
                    gem.xml_extra.insert("skillMinionItemSet".into(), squire_set_id.to_string());
                }
            }
        }
    }

    // Remove replaced Squire items that are no longer referenced anywhere in the BuildDoc.
    if !prev_squire_ids.is_empty() {
        let mut referenced: BTreeSet<u32> = doc.passives.jewel_sockets.values().copied().collect();
        for set in &doc.item_sets {
            for sl in &set.slots {
                if sl.item_id != 0 {
                    referenced.insert(sl.item_id);
                }
            }
        }
        for old_id in prev_squire_ids {
            if !referenced.contains(&old_id) {
                doc.items.remove(&old_id);
            }
        }
    }

    let equipped = doc.squire_item_set().map(|s| s.slots.len()).unwrap_or(0);
    Ok(equipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{GemInstance, GroupOrigin, ItemSet, Res, SkillSet, SocketGroup, SourceFormat};

    const SAMPLE_SQUIRE_JSON: &str = r#"{
      "schema": "squire-gear/1",
      "slots": {
        "weapon": {
          "name": "Duality",
          "base": "Runemastered Warding Quarterstaff",
          "rarity": "UNIQUE",
          "quality": 20,
          "sockets": 3,
          "runes": ["Greater Iron Rune", "Greater Iron Rune", "Greater Iron Rune"],
          "phys_min": 387,
          "phys_max": 639,
          "fire_min": 12,
          "fire_max": 24,
          "aps": 1.58,
          "crit_chance": 10.0,
          "crit_multi_add_pct": 20.0,
          "runic_ward": 49,
          "pillar_str_scaling": true,
          "finality_combo_lock": true,
          "finality_sec_per_combo": 0.5,
          "finality_guard_amount": 752,
          "finality_guard_sec_per_combo": 0.5
        },
        "body": {
          "name": "Irongrasp",
          "base": "Knight Armour",
          "rarity": "UNIQUE",
          "sockets": 2,
          "runes": ["Greater Robust Rune", "Greater Robust Rune"],
          "armour": 402,
          "evasion": 363,
          "str": 124,
          "iron_will": true,
          "iron_grip": true
        },
        "helmet": {
          "name": "Crown of Eyes",
          "base": "Vermeil Circlet",
          "rarity": "UNIQUE",
          "quality": 20,
          "sockets": 1,
          "runes": ["Greater Robust Rune"],
          "es": 192,
          "accuracy": 156,
          "str": 22,
          "dex": 10,
          "int": 10,
          "fire_res": -10,
          "spell_dmg_applies_to_attacks": true
        },
        "gloves": {
          "name": "Iron Grips",
          "base": "Sectioned Bracers",
          "rarity": "RARE",
          "sockets": 1,
          "runes": ["Greater Robust Rune"],
          "str": 12,
          "dex": 5,
          "flat_phys_min": 6,
          "flat_phys_max": 11,
          "flat_fire_min": 10,
          "flat_fire_max": 17,
          "flat_cold_min": 4,
          "flat_cold_max": 5,
          "inc_attack_speed_pct": 12.0,
          "inc_crit_chance_pct": 22.0,
          "cold_res": 13,
          "melee_skill_levels": 2,
          "lucky_crit_vs_parried": true
        },
        "boots": {
          "name": "Stride Spurs",
          "base": "Runeforged Studded Boots",
          "rarity": "RARE",
          "sockets": 1,
          "runes": ["Greater Robust Rune"],
          "life": 15,
          "str": 12,
          "move_speed_pct": 25.0,
          "fire_res": 15,
          "lightning_res": 18,
          "chaos_res": 11,
          "reduced_chill_duration_pct": 37.0
        }
      }
    }"#;

    fn mk_squire_gem() -> GemInstance {
        GemInstance {
            name_spec: "Summon Squire".into(),
            gem_id: None,
            variant_id: None,
            skill_id: Some("SquireCompanionPlayer".into()),
            resolved_gem: None,
            res: Res::Unchecked,
            support: false,
            level: 20,
            quality: 20,
            enabled: true,
            enable_global1: true,
            enable_global2: true,
            count: 1,
            corrupted: false,
            corrupt_level: None,
            skill_minion: None,
            minion_res: Res::Unchecked,
            reservation: None,
            xml_extra: BTreeMap::new(),
        }
    }

    #[test]
    fn attach_squire_gear_json_roundtrips_through_xml() {
        let mut doc = BuildDoc::empty(SourceFormat::Xml, "1_0");
        doc.character.class = "Warrior".into();
        doc.character.level = 80;
        // Pre-populate a player item set with id 1 and item 1 so Squire gets fresh IDs.
        doc.items.insert(1, itemtext::parse(1, "Rarity: RARE\nPlayer Helm\nVermeil Circlet\nImplicits: 0\n+50 to maximum Life"));
        doc.item_sets.push(ItemSet {
            id: 1,
            title: None,
            use_second_weapon_set: false,
            slots: vec![ItemSlot { name: "Helmet".into(), item_id: 1, xml_extra: BTreeMap::new() }],
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        doc.skill_sets.push(SkillSet {
            id: 1,
            title: None,
            groups: vec![SocketGroup {
                label: String::new(),
                enabled: true,
                include_in_full_dps: true,
                group_count: None,
                slot: None,
                source: None,
                origin: GroupOrigin::Gem,
                innate_slot: None,
                set1: true,
                set2: true,
                main_active_skill: 1,
                main_active_skill_calcs: 1,
                gems: vec![mk_squire_gem()],
                xml_extra: BTreeMap::new(),
            }],
            xml_extra: BTreeMap::new(),
        });

        let equipped = attach_squire_gear_json(&mut doc, SAMPLE_SQUIRE_JSON).expect("attach squire gear");
        assert_eq!(equipped, 5);
        assert_eq!(doc.items.len(), 6);

        let xml = crate::export_xml(&doc);
        let reparsed = crate::pob_xml::import(&xml, SourceFormat::Xml).expect("reparse XML");

        let squire_set = reparsed.squire_item_set().expect("squire ItemSet present after XML round-trip");
        assert_eq!(squire_set.title.as_deref(), Some("Squire"));
        assert_eq!(squire_set.id, 2);
        assert_eq!(
            reparsed.skill_sets[0].groups[0].gems[0].xml_extra.get("skillMinionItemSet").map(String::as_str),
            Some("2")
        );

        // Verify all 5 slots and key generated lines survived XML round-trip.
        let wep = reparsed.items.get(&squire_set.slot("Weapon 1").unwrap()).unwrap();
        assert_eq!(wep.rarity, Rarity::Unique);
        assert_eq!(wep.title.as_deref(), Some("Duality"));
        assert_eq!(wep.quality, Some(20));
        assert_eq!(wep.rune_sockets, 3);
        assert_eq!(wep.runes.len(), 3);
        let wep_raw = wep.raw.as_deref().unwrap();
        assert!(wep_raw.contains("Physical Damage: 387-639"), "{wep_raw}");
        assert!(wep_raw.contains("Elemental Damage: 12-24"), "{wep_raw}");
        assert!(wep_raw.contains("Critical Hit Chance: 10%"), "{wep_raw}");
        assert!(wep_raw.contains("Attacks per Second: 1.58"), "{wep_raw}");
        let wep_mods: Vec<&str> = wep.mods.iter().map(|m| m.text.as_str()).collect();
        assert!(wep_mods.contains(&"+49 to maximum Runic Ward"), "{wep_mods:?}");
        assert!(wep_mods.contains(&"+20% to Critical Damage Bonus"), "{wep_mods:?}");
        assert!(wep_mods.contains(&"10% increased Weapon Damage per 5 Strength"), "{wep_mods:?}");
        assert!(wep_mods.contains(&"Gain Finality for 0.5 seconds per Combo expended when using Skills"), "{wep_mods:?}");
        assert!(wep_mods.contains(&"Gain 752 Guard for 0.5 seconds per Combo expended when using Skills"), "{wep_mods:?}");

        let body = reparsed.items.get(&squire_set.slot("Body Armour").unwrap()).unwrap();
        let body_mods: Vec<&str> = body.mods.iter().map(|m| m.text.as_str()).collect();
        assert!(body_mods.contains(&"+124 to Strength"));
        assert!(body_mods.contains(&"+402 to Armour"));
        assert!(body_mods.contains(&"+363 to Evasion Rating"));
        assert!(body_mods.contains(&"Iron Will"));

        let helm = reparsed.items.get(&squire_set.slot("Helmet").unwrap()).unwrap();
        let helm_mods: Vec<&str> = helm.mods.iter().map(|m| m.text.as_str()).collect();
        assert!(helm_mods.contains(&"-10% to Fire Resistance"));
        assert!(helm_mods.contains(&"+192 to maximum Energy Shield"));
        assert!(helm_mods.contains(&"Increases and Reductions to Spell Damage also apply to Attacks"));

        let gloves = reparsed.items.get(&squire_set.slot("Gloves").unwrap()).unwrap();
        let gloves_mods: Vec<&str> = gloves.mods.iter().map(|m| m.text.as_str()).collect();
        assert!(gloves_mods.contains(&"Adds 6 to 11 Physical Damage to Attacks"));
        assert!(gloves_mods.contains(&"Adds 10 to 17 Fire Damage to Attacks"));
        assert!(gloves_mods.contains(&"Adds 4 to 5 Cold Damage to Attacks"));
        assert!(gloves_mods.contains(&"12% increased Attack Speed"));
        assert!(gloves_mods.contains(&"22% increased Critical Hit Chance"));
        assert!(gloves_mods.contains(&"+2 to Level of all Melee Skills"));
        assert!(gloves_mods.contains(&"Critical Hit Chance is Lucky against Parried enemies"));

        let boots = reparsed.items.get(&squire_set.slot("Boots").unwrap()).unwrap();
        let boots_mods: Vec<&str> = boots.mods.iter().map(|m| m.text.as_str()).collect();
        assert!(boots_mods.contains(&"+15 to maximum Life"));
        assert!(boots_mods.contains(&"+15% to Fire Resistance"));
        assert!(boots_mods.contains(&"+18% to Lightning Resistance"));
        assert!(boots_mods.contains(&"+11% to Chaos Resistance"));
    }

    #[test]
    fn squire_item_set_prefers_gem_skill_minion_item_set_over_title() {
        let mut doc = BuildDoc::empty(SourceFormat::Xml, "1_0");
        doc.item_sets.push(ItemSet {
            id: 1,
            title: Some("Squire".into()),
            use_second_weapon_set: false,
            slots: Vec::new(),
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        doc.item_sets.push(ItemSet {
            id: 7,
            title: Some("Custom Companion Gear".into()),
            use_second_weapon_set: false,
            slots: Vec::new(),
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        let mut gem = mk_squire_gem();
        gem.xml_extra.insert("skillMinionItemSet".into(), "7".into());
        doc.skill_sets.push(SkillSet {
            id: 1,
            title: None,
            groups: vec![SocketGroup {
                label: String::new(),
                enabled: true,
                include_in_full_dps: false,
                group_count: None,
                slot: None,
                source: None,
                origin: GroupOrigin::Gem,
                innate_slot: None,
                set1: true,
                set2: true,
                main_active_skill: 1,
                main_active_skill_calcs: 1,
                gems: vec![gem],
                xml_extra: BTreeMap::new(),
            }],
            xml_extra: BTreeMap::new(),
        });

        assert_eq!(doc.squire_item_set().map(|s| s.id), Some(7));
        assert_eq!(doc.squire_item_set_mut().map(|s| s.id), Some(7));
        assert_eq!(doc.ensure_squire_item_set().id, 7);
    }

    #[test]
    fn attach_squire_gear_replaces_existing_and_rejects_bad_schema() {
        let mut doc = BuildDoc::empty(SourceFormat::Xml, "1_0");
        let err = attach_squire_gear_json(&mut doc, r#"{"schema":"squire-gear/99","slots":{}}"#).unwrap_err();
        assert_eq!(err.code, "import.unknown_format");

        assert_eq!(attach_squire_gear_json(&mut doc, SAMPLE_SQUIRE_JSON).unwrap(), 5);
        assert_eq!(doc.items.len(), 5);
        let partial = r#"{"schema":"squire-gear/1","slots":{"weapon":{"name":"Staff","base":"Quarterstaff","rarity":"RARE","phys_min":50,"phys_max":100}}}"#;
        assert_eq!(attach_squire_gear_json(&mut doc, partial).unwrap(), 1);
        assert_eq!(doc.items.len(), 1);
        assert_eq!(doc.squire_item_set().unwrap().slots.len(), 1);

        // Explicit 0% base crit (e.g. Dreaming Quarterstaff) must emit `Critical Hit Chance: 0%`,
        // while omitted `crit_chance` must omit the header so base/fallback logic applies.
        let zero_crit = r#"{"schema":"squire-gear/1","slots":{"weapon":{"name":"Viper","base":"Dreaming Quarterstaff","rarity":"RARE","phys_min":300,"phys_max":450,"aps":1.4,"crit_chance":0.0}}}"#;
        attach_squire_gear_json(&mut doc, zero_crit).unwrap();
        let raw = doc.items.values().next().unwrap().raw.as_deref().unwrap();
        assert!(raw.contains("Critical Hit Chance: 0%"), "expected explicit 0% crit header, got:\n{raw}");

        // Tri-elemental weapons must emit per-element tooltip headers so `TooltipHeaders`
        // overrides base weapon elemental damage accurately without losing or double-counting.
        let tri_ele = r#"{"schema":"squire-gear/1","slots":{"weapon":{"name":"Bolting","base":"Bolting Quarterstaff","rarity":"RARE","phys_min":55,"phys_max":100,"fire_min":140,"fire_max":240,"cold_min":125,"cold_max":215,"lightning_min":25,"lightning_max":410,"aps":1.45,"crit_chance":13.0}}}"#;
        attach_squire_gear_json(&mut doc, tri_ele).unwrap();
        let raw_ele = doc.items.values().next().unwrap().raw.as_deref().unwrap();
        assert!(raw_ele.contains("Fire Damage: 140-240"), "missing fire header:\n{raw_ele}");
        assert!(raw_ele.contains("Cold Damage: 125-215"), "missing cold header:\n{raw_ele}");
        assert!(raw_ele.contains("Lightning Damage: 25-410"), "missing lightning header:\n{raw_ele}");
    }
}
