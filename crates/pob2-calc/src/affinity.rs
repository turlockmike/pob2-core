//! PoE2 1.0 `Pale Sovereign's Demand` Affinity Engine (pure zero-IO WASM-safe Rust, C1/C2).
//!
//! Lazily counts active equipped non-flask, non-charm, non-jewel gear slots bearing each Affinity
//! modifier tag (excluding socketed runes/augments and anoints/enchants, and reflecting
//! `Kalandra's Touch` onto its opposite ring slot). Only runs when an equipped item/jewel carries
//! an Affinity modifier or when an explicit `<Config>` Affinity override is present.
//!
//! Cumulative thresholds:
//! - **Lesser** Affinity: `>= 3` matching equipped items
//! - **Moderate** Affinity: `>= 5` matching equipped items (cumulative with Lesser)
//! - **Greater** Affinity: `>= 7` matching equipped items (cumulative with Lesser & Moderate;
//!   e.g. `Greater Leadership Affinity` at 7/7 Minion-tag items grants `Your Minions are Gigantic`
//!   — `+20% more Life` & `+20% more Damage` with zero Spirit penalty — plus `+6%` Minion
//!   Reservation Efficiency).

use std::collections::{BTreeMap, BTreeSet};

use pob2_mods::{ListPayload, Mod, ModKind, ModParser, ModValue};

use crate::config::{as_num, ConfigContext};
use crate::equipment::EquippedSlot;
use crate::item::{LineSection, ParsedItem};

/// Cumulative item thresholds for Lesser / Moderate / Greater Affinity tiers.
pub const AFFINITY_LESSER_THRESHOLD: u32 = 3;
pub const AFFINITY_MODERATE_THRESHOLD: u32 = 5;
pub const AFFINITY_GREATER_THRESHOLD: u32 = 7;

/// All canonical Affinity tag keys recognized by the tag counter.
pub const AFFINITY_TAGS: [&str; 17] = [
    "Minion",
    "Fire",
    "Cold",
    "Lightning",
    "Chaos",
    "Physical",
    "Elemental",
    "Attack",
    "Caster",
    "Defence",
    "Life",
    "Mana",
    "Spirit",
    "Critical",
    "Speed",
    "Attribute",
    "Resistance",
];

/// Result of resolving Affinity modifiers across equipped items.
#[derive(Debug, Clone, Default)]
pub struct AffinityResolution {
    /// Count of active equipped gear items per Affinity tag (after `<Config>` overrides).
    pub tag_counts: BTreeMap<String, u32>,
    /// Mods emitted by active Affinity tiers / conditional Affinity lines.
    pub mods: Vec<Mod>,
    /// Multipliers (`Affinity<Tag>`) and conditions (`Affinity<Tag>3|5|7`) to expose on `EquipmentState`.
    pub multipliers: BTreeMap<String, f64>,
    pub conditions: BTreeMap<String, bool>,
}

/// Fast check: does any equipped item/jewel or `<Config>` trigger the lazy Affinity engine?
pub fn needs_affinity(items: &[EquippedSlot], config: &ConfigContext) -> bool {
    if has_config_affinity_override(config) {
        return true;
    }
    items.iter().any(|s| is_affinity_item(&s.parsed))
}

fn has_config_affinity_override(config: &ConfigContext) -> bool {
    config.flag("affinityMaxStacks")
        || config.flag("paleSovereignMaxAffinity")
        || config.input.keys().any(|k| {
            k.eq_ignore_ascii_case("affinityMinionCount")
                || k.eq_ignore_ascii_case("affinityItemsOverride")
                || k.starts_with("affinityCount_")
        })
}

/// `true` when `parsed` is `Pale Sovereign's Demand` or carries an Affinity modifier line.
pub fn is_affinity_item(parsed: &ParsedItem) -> bool {
    if parsed
        .title
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("Pale Sovereign's Demand"))
        || parsed.name.to_ascii_lowercase().contains("pale sovereign's demand")
    {
        return true;
    }
    parsed.lines.iter().any(|l| {
        if !matches!(l.section, LineSection::Implicit | LineSection::Explicit) {
            return false;
        }
        let low = l.text().to_ascii_lowercase();
        low.contains("affinity")
            || (low.contains("equipped items with") && low.contains("modifier"))
            || (low.contains("per equipped item with") && low.contains("modifier"))
    })
}

/// True when `slot` is an eligible gear slot for Affinity counting (active equipped
/// non-flask, non-charm, non-jewel gear).
fn is_countable_gear_slot(slot: &EquippedSlot) -> bool {
    let t = slot.parsed.base.item_type.as_str();
    if matches!(t, "Flask" | "Charm" | "Jewel") {
        return false;
    }
    !slot.slot.starts_with("Jewel ")
        && !slot.slot.starts_with("Flask ")
        && !slot.slot.starts_with("Charm ")
}

/// Compute the set of Affinity tags present on one equipped gear item's implicit/explicit mods,
/// strictly excluding `LineSection::Rune`, `LineSection::Enchant` (anoints), and `LineSection::Buff`.
pub fn item_affinity_tags(parsed: &ParsedItem) -> BTreeSet<&'static str> {
    let mut tags = BTreeSet::new();
    for line in &parsed.lines {
        if !matches!(line.section, LineSection::Implicit | LineSection::Explicit) {
            continue;
        }
        let raw = line.text().trim();
        if raw.is_empty() {
            continue;
        }
        let low = raw.to_ascii_lowercase();
        // Skip anoint lines even if somehow placed in implicit/explicit.
        if low.starts_with("allocates ") || low.starts_with("bonded:") {
            continue;
        }
        // Verified PoE2 1.0 rule: `Minions' Strikes have Melee Splash` alone does NOT carry the `Minion` tag.
        let is_melee_splash_only = low.contains("minions' strikes have melee splash")
            || low.contains("minions' strike skills have melee splash");
        if !is_melee_splash_only && line_has_minion_tag(&low, line.mods()) {
            tags.insert("Minion");
        }
        if line_has_fire_tag(&low, line.mods()) {
            tags.insert("Fire");
            tags.insert("Elemental");
        }
        if line_has_cold_tag(&low, line.mods()) {
            tags.insert("Cold");
            tags.insert("Elemental");
        }
        if line_has_lightning_tag(&low, line.mods()) {
            tags.insert("Lightning");
            tags.insert("Elemental");
        }
        if line_has_chaos_tag(&low, line.mods()) {
            tags.insert("Chaos");
        }
        if line_has_physical_tag(&low, line.mods()) {
            tags.insert("Physical");
        }
        if low.contains("elemental") {
            tags.insert("Elemental");
        }
        if line_has_attack_tag(&low, line.mods()) {
            tags.insert("Attack");
        }
        if line_has_caster_tag(&low, line.mods()) {
            tags.insert("Caster");
        }
        if line_has_defence_tag(&low, line.mods()) {
            tags.insert("Defence");
        }
        if line_has_life_tag(&low, line.mods()) {
            tags.insert("Life");
        }
        if line_has_mana_tag(&low, line.mods()) {
            tags.insert("Mana");
        }
        if line_has_spirit_tag(&low, line.mods()) {
            tags.insert("Spirit");
        }
        if line_has_critical_tag(&low, line.mods()) {
            tags.insert("Critical");
        }
        if line_has_speed_tag(&low, line.mods()) {
            tags.insert("Speed");
        }
        if line_has_attribute_tag(&low, line.mods()) {
            tags.insert("Attribute");
        }
        if line_has_resistance_tag(&low, line.mods()) {
            tags.insert("Resistance");
        }
    }
    // Check item-granted minion skills from implicits (e.g. Rattling Sceptre `Grants Skill: Level X Skeletal Warriors`).
    for gs in &parsed.granted_skills {
        let id_low = gs.skill_id.to_ascii_lowercase();
        if id_low.contains("skeleton")
            || id_low.contains("skeletal")
            || id_low.contains("minion")
            || id_low.contains("zombie")
            || id_low.contains("spectre")
        {
            tags.insert("Minion");
        }
    }
    tags
}

fn line_has_minion_tag(low: &str, mods: &[Mod]) -> bool {
    if low.contains("level of all minion skills")
        || low.contains("minions deal")
        || low.contains("minions have")
        || low.contains("minions revive")
        || low.contains("minions gain")
        || low.contains("minion reservation")
        || low.contains("minion skills")
        || low.contains("minion damage")
        || low.contains("minion life")
        || low.contains("skeletal warrior")
        || low.contains("skeletal arsonist")
        || low.contains("skeletal sniper")
        || low.contains("skeletal reaver")
        || low.contains("skeletal frost mage")
        || low.contains("skeletal storm mage")
        || low.contains("skeletal cleric")
        || low.contains("skeletal brute")
        || low.contains("summon spectre")
        || low.contains("temporary minion")
    {
        return true;
    }
    mods.iter().any(|m| {
        m.name == "MinionModifier"
            || m.name == "ExtraMinionSkill"
            || m.name.starts_with("Minion")
            || matches!(
                m.name.as_str(),
                "ActiveSkeletonLimit"
                    | "ActiveZombieLimit"
                    | "ActiveRagingSpiritLimit"
                    | "ActiveSpectreLimit"
                    | "ActiveRavenousSwarmLimit"
            )
    })
}

fn line_has_fire_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("fire ") || low.contains("ignite") || mods.iter().any(|m| m.name.contains("Fire"))
}

fn line_has_cold_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("cold ") || low.contains("freeze") || low.contains("chill") || mods.iter().any(|m| m.name.contains("Cold"))
}

fn line_has_lightning_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("lightning ") || low.contains("shock") || mods.iter().any(|m| m.name.contains("Lightning"))
}

fn line_has_chaos_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("chaos ") || low.contains("poison") || mods.iter().any(|m| m.name.contains("Chaos"))
}

fn line_has_physical_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("physical ") || low.contains("bleed") || mods.iter().any(|m| m.name.contains("Physical"))
}

fn line_has_attack_tag(low: &str, _mods: &[Mod]) -> bool {
    low.contains("attack ") || low.contains("attacks") || low.contains("melee") || low.contains("accuracy")
}

fn line_has_caster_tag(low: &str, _mods: &[Mod]) -> bool {
    low.contains("spell ") || low.contains("spells") || low.contains("cast speed")
}

fn line_has_defence_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("armour")
        || low.contains("evasion")
        || low.contains("energy shield")
        || low.contains("block chance")
        || mods.iter().any(|m| matches!(m.name.as_str(), "Armour" | "Evasion" | "EnergyShield"))
}

fn line_has_life_tag(low: &str, mods: &[Mod]) -> bool {
    (low.contains("maximum life") || low.contains("life regeneration") || low.contains("life per"))
        && !low.contains("minions have")
        || mods.iter().any(|m| m.name == "Life" || m.name == "LifeRegen")
}

fn line_has_mana_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("mana") || mods.iter().any(|m| m.name == "Mana" || m.name == "ManaRegen")
}

fn line_has_spirit_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("spirit") || mods.iter().any(|m| m.name == "Spirit")
}

fn line_has_critical_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("critical") || mods.iter().any(|m| m.name.contains("Crit"))
}

fn line_has_speed_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("speed") || mods.iter().any(|m| m.name == "Speed" || m.name == "MovementSpeed")
}

fn line_has_attribute_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("strength")
        || low.contains("dexterity")
        || low.contains("intelligence")
        || low.contains("all attributes")
        || mods.iter().any(|m| matches!(m.name.as_str(), "Str" | "Dex" | "Int"))
}

fn line_has_resistance_tag(low: &str, mods: &[Mod]) -> bool {
    low.contains("resistance") || mods.iter().any(|m| m.name.ends_with("Resist"))
}

/// Count active equipped non-flask/non-charm/non-jewel items per Affinity tag, reflecting
/// `Kalandra's Touch` onto its opposite ring slot.
pub fn count_affinity_tags(items: &[EquippedSlot]) -> BTreeMap<String, u32> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for slot in items {
        if !is_countable_gear_slot(slot) {
            continue;
        }
        let target: &ParsedItem = if slot.item.name.contains("Kalandra's Touch") {
            let other_slot = match slot.slot.as_str() {
                "Ring 1" => Some("Ring 2"),
                "Ring 2" => Some("Ring 1"),
                _ => None,
            };
            match other_slot
                .and_then(|o| items.iter().find(|s| s.slot == o))
                .filter(|s| !s.item.name.contains("Kalandra's Touch"))
            {
                Some(reflected) => &reflected.parsed,
                None => continue,
            }
        } else {
            &slot.parsed
        };
        for tag in item_affinity_tags(target) {
            *counts.entry(tag.to_owned()).or_insert(0) += 1;
        }
    }
    counts
}

/// Apply optional `<Config>` Affinity overrides (`affinityMaxStacks`, `paleSovereignMaxAffinity`,
/// `affinityMinionCount`, `affinityItemsOverride`, `affinityCount_<Tag>`).
fn apply_config_overrides(counts: &mut BTreeMap<String, u32>, config: &ConfigContext) {
    if config.flag("affinityMaxStacks") || config.flag("paleSovereignMaxAffinity") {
        for tag in AFFINITY_TAGS {
            let e = counts.entry(tag.to_owned()).or_insert(0);
            *e = (*e).max(10);
        }
    }
    if let Some(v) = config.input.get("affinityItemsOverride").and_then(as_num) {
        let n = v.max(0.0).round() as u32;
        for tag in AFFINITY_TAGS {
            counts.insert(tag.to_owned(), n);
        }
    }
    if let Some(v) = config.input.get("affinityMinionCount").and_then(as_num) {
        counts.insert("Minion".to_owned(), v.max(0.0).round() as u32);
    }
    for (k, v) in &config.input {
        if let Some(raw_tag) = k.strip_prefix("affinityCount_") {
            if let Some(n) = as_num(v) {
                let canon = canonical_tag(raw_tag);
                counts.insert(canon, n.max(0.0).round() as u32);
            }
        }
    }
}

fn canonical_tag(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    for t in AFFINITY_TAGS {
        if t.to_ascii_lowercase() == low {
            return t.to_owned();
        }
    }
    let mut chars = low.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Wrap an inner [`Mod`] inside a `MinionModifier` LIST mod with `source`.
fn minion_mod(inner: Mod, source: &str) -> Mod {
    let mut m = Mod::new(
        "MinionModifier",
        ModKind::List,
        ModValue::List(ListPayload::Wrapped {
            inner: Box::new(inner),
            fields: BTreeMap::new(),
        }),
    );
    m.source_label = Some(source.to_owned());
    m
}

/// Parse an effect line through `parser`, falling back to built-in PoE2 1.0 Affinity handlers
/// (such as `"Your Minions are Gigantic"` or `"#% increased Minion Reservation Efficiency"`).
fn parse_affinity_effect(parser: &ModParser, effect_text: &str, source: &str) -> Vec<Mod> {
    let trimmed = effect_text.trim().trim_end_matches('.');
    let low = trimmed.to_ascii_lowercase();
    if low == "your minions are gigantic" || low == "minions are gigantic" {
        let mut inner = Mod::flag("Gigantic");
        inner.source_label = Some(source.to_owned());
        return vec![minion_mod(inner, source)];
    }
    let r = parser.parse(trimmed);
    if r.is_parsed() && r.extra.is_none() && !r.mods.is_empty() {
        return r
            .mods
            .iter()
            .cloned()
            .map(|mut m| {
                m.source_label = Some(source.to_owned());
                m
            })
            .collect();
    }
    // Deterministic fallback for minimal parsers / PoE2 1.0 reservation phrasing.
    if let Some(pct) = parse_leading_number(&low, "% increased minion reservation efficiency") {
        let mut m = Mod::num("ReservationEfficiency", ModKind::Inc, pct);
        m.source_label = Some(source.to_owned());
        return vec![m];
    }
    Vec::new()
}

fn parse_leading_number(s: &str, suffix: &str) -> Option<f64> {
    let rest = s.strip_suffix(suffix)?.trim().trim_start_matches('+');
    rest.parse::<f64>().ok()
}

/// Emit cumulative tier effects for a named PoE2 1.0 Affinity line (e.g. `Greater Leadership Affinity`).
fn resolve_named_affinity(
    parser: &ModParser,
    line_low: &str,
    counts: &BTreeMap<String, u32>,
    source: &str,
    out: &mut Vec<Mod>,
) -> bool {
    let tier = if line_low.contains("greater ") {
        3u8
    } else if line_low.contains("moderate ") {
        2u8
    } else if line_low.contains("lesser ") {
        1u8
    } else {
        return false;
    };

    if line_low.contains("leadership affinity") {
        let cnt = counts.get("Minion").copied().unwrap_or(0);
        // Cumulative 3 / 5 / 7 thresholds for Leadership Affinity (Minion tag).
        if tier >= 1 && cnt >= AFFINITY_LESSER_THRESHOLD {
            out.extend(parse_affinity_effect(parser, "Minions deal 15% increased Damage", source));
            out.extend(parse_affinity_effect(parser, "Minions have 15% increased maximum Life", source));
        }
        if tier >= 2 && cnt >= AFFINITY_MODERATE_THRESHOLD {
            out.extend(parse_affinity_effect(parser, "Minions have 10% increased Attack and Cast Speed", source));
        }
        if tier >= 3 && cnt >= AFFINITY_GREATER_THRESHOLD {
            // Verified PoE2 1.0 Greater Leadership Affinity (7/7 Minion-tag items):
            // +6% Minion Reservation Efficiency + FREE `Your Minions are Gigantic` (+20% more Life & Damage, 0 Spirit penalty).
            out.extend(parse_affinity_effect(parser, "Minions have 6% increased Reservation Efficiency", source));
            out.extend(parse_affinity_effect(parser, "Your Minions are Gigantic", source));
        }
        return true;
    }

    if line_low.contains("horde affinity") {
        let cnt = counts.get("Minion").copied().unwrap_or(0);
        if tier >= 1 && cnt >= AFFINITY_LESSER_THRESHOLD {
            for limit_stat in ["ActiveZombieLimit", "ActiveRagingSpiritLimit"] {
                let mut m = Mod::num(limit_stat, ModKind::Base, 1.0);
                m.source_label = Some(source.to_owned());
                out.push(m);
            }
        }
        if tier >= 2 && cnt >= AFFINITY_MODERATE_THRESHOLD {
            // Verified PoE2 1.0 Moderate Horde Affinity (5/5): +3 Temporary Minion Limit.
            for limit_stat in ["ActiveZombieLimit", "ActiveRagingSpiritLimit", "TemporaryMinionLimit"] {
                let mut m = Mod::num(limit_stat, ModKind::Base, 3.0);
                m.source_label = Some(source.to_owned());
                out.push(m);
            }
        }
        if tier >= 3 && cnt >= AFFINITY_GREATER_THRESHOLD {
            out.extend(parse_affinity_effect(parser, "Minions deal 25% increased Damage", source));
            out.extend(parse_affinity_effect(parser, "Minions have 20% increased Movement Speed", source));
        }
        return true;
    }

    // Generic named elemental/combat affinities (3/5/7 cumulative).
    for (kw, tag, eff3, eff5, eff7) in [
        ("flame affinity", "Fire", "20% increased Fire Damage", "15% increased Fire Damage", "10% more Fire Damage"),
        ("frost affinity", "Cold", "20% increased Cold Damage", "15% increased Cold Damage", "10% more Cold Damage"),
        ("storm affinity", "Lightning", "20% increased Lightning Damage", "15% increased Lightning Damage", "10% more Lightning Damage"),
        ("chaos affinity", "Chaos", "20% increased Chaos Damage", "15% increased Chaos Damage", "10% more Chaos Damage"),
    ] {
        if line_low.contains(kw) {
            let cnt = counts.get(tag).copied().unwrap_or(0);
            if tier >= 1 && cnt >= AFFINITY_LESSER_THRESHOLD {
                out.extend(parse_affinity_effect(parser, eff3, source));
            }
            if tier >= 2 && cnt >= AFFINITY_MODERATE_THRESHOLD {
                out.extend(parse_affinity_effect(parser, eff5, source));
            }
            if tier >= 3 && cnt >= AFFINITY_GREATER_THRESHOLD {
                out.extend(parse_affinity_effect(parser, eff7, source));
            }
            return true;
        }
    }

    false
}

/// Parse generic PoE2 conditional Affinity text:
/// `"With at least <N> Equipped Items with <Tag> Modifiers, <effect>"`
fn resolve_conditional_affinity(
    parser: &ModParser,
    raw: &str,
    counts: &BTreeMap<String, u32>,
    source: &str,
    out: &mut Vec<Mod>,
) -> bool {
    let low = raw.to_ascii_lowercase();
    let Some(rest) = low.strip_prefix("with at least ") else {
        return false;
    };
    let Some((num_part, after_num)) = rest.split_once(" equipped items with ") else {
        return false;
    };
    let Ok(threshold) = num_part.trim().parse::<u32>() else {
        return false;
    };
    let Some((tag_part, _after_mod)) = after_num.split_once(" modifier") else {
        return false;
    };
    let tag = canonical_tag(tag_part);
    // Locate the comma in the original-cased string so parser gets canonical capitalization.
    let Some((_, effect_raw)) = raw.split_once(',') else {
        return false;
    };
    let cnt = counts.get(&tag).copied().unwrap_or(0);
    if cnt >= threshold {
        out.extend(parse_affinity_effect(parser, effect_raw, source));
    }
    true
}

/// Run the lazy Affinity Engine over resolved equipped items and config overrides.
pub fn resolve_affinities(
    parser: &ModParser,
    items: &[EquippedSlot],
    config: &ConfigContext,
) -> AffinityResolution {
    if !needs_affinity(items, config) {
        return AffinityResolution::default();
    }
    let mut counts = count_affinity_tags(items);
    apply_config_overrides(&mut counts, config);

    let mut res = AffinityResolution::default();
    for (tag, &cnt) in &counts {
        res.multipliers.insert(format!("Affinity{tag}"), cnt as f64);
        res.conditions.insert(format!("Affinity{tag}3"), cnt >= AFFINITY_LESSER_THRESHOLD);
        res.conditions.insert(format!("Affinity{tag}5"), cnt >= AFFINITY_MODERATE_THRESHOLD);
        res.conditions.insert(format!("Affinity{tag}7"), cnt >= AFFINITY_GREATER_THRESHOLD);
    }

    for slot in items {
        if !is_affinity_item(&slot.parsed) {
            continue;
        }
        let source = slot.item.mod_source.as_str();
        let mut slot_mods = Vec::new();
        for line in &slot.parsed.lines {
            if !matches!(line.section, LineSection::Implicit | LineSection::Explicit) {
                continue;
            }
            let raw = line.text().trim();
            if raw.is_empty() {
                continue;
            }
            let low = raw.to_ascii_lowercase();
            if resolve_named_affinity(parser, &low, &counts, source, &mut slot_mods) {
                continue;
            }
            let _ = resolve_conditional_affinity(parser, raw, &counts, source, &mut slot_mods);
        }
        res.mods.extend(slot_mods);
    }
    res.tag_counts = counts;
    res
}

/// Ensure a `MinionModifier` wrapping `Mod::flag("Gigantic")` has exact structure (for tests).
pub fn is_gigantic_minion_mod(m: &Mod) -> bool {
    m.name == "MinionModifier"
        && matches!(
            &m.value,
            ModValue::List(ListPayload::Wrapped { inner, .. })
                if inner.name == "Gigantic" && inner.kind == ModKind::Flag && inner.value == ModValue::Bool(true)
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{GameData, RulesVersion};
    use crate::phase1::{evaluate_build_phase1, BuildOptions, TreeData};
    use crate::phase2::{evaluate_build_phase2, Phase2Options};
    use crate::perform::PerformOptions;
    use crate::config::ConfigOverrides;
    use pob2_data::Pack;
    use pob2_model::ConfigValue;
    use std::path::Path;

    fn load_1_0() -> Option<(Pack, GameData, ModParser, TreeData, crate::gem::SkillCatalog)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        if !pack_path.is_file() {
            return None;
        }
        let pack = Pack::open(&pack_path).ok()?;
        let rules = pack.embedded_parser_rules().ok().flatten()?;
        let parser = ModParser::from_rules_bytes(rules).ok()?.with_poe2_extensions(true);
        let cfg_rules = pack.embedded_config_rules().ok().flatten()?;
        let game = GameData::from_pack(&pack).ok()?.with_config_rules_bytes(cfg_rules).ok()?;
        let tree = TreeData::new(&pack, "1_0", &parser).ok()?;
        let cat = crate::gem::SkillCatalog::from_pack(&pack).ok()?;
        Some((pack, game, parser, tree, cat))
    }

    fn build_xml_with_items(items_xml: &str, slots_xml: &str, jewel_socket_xml: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="Lich" mainSocketGroup="1"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes="28544,29123,26196,49605,54447,42771,19635,51891,20388,61444">
      <Sockets>{jewel_socket_xml}</Sockets>
    </Spec>
  </Tree>
  <Items activeItemSet="1">
    {items_xml}
    <ItemSet id="1">{slots_xml}</ItemSet>
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">
      <Gem nameSpec="Skeletal Arsonist" level="20" quality="0" enabled="true"/>
    </Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#
        )
    }

    #[test]
    fn pale_sovereign_counts_minion_tags_excludes_runes_anoints_and_melee_splash_and_reflects_kalandra() {
        let Some((pack, game, parser, tree, cat)) = load_1_0() else {
            return;
        };
        // Find a valid allocated jewel socket near Witch start so the jewel is active.
        let g = &tree.ctx.graph;
        let witch_start = g.class("Witch").and_then(|c| c.start).unwrap();
        // Pick first jewel socket reachable from witch start.
        let base_alloc = pob2_tree::Allocation {
            tree_version: "1_0".into(),
            class: "Witch".into(),
            ..Default::default()
        };
        let empty_items = pob2_tree::TreeItems::default();
        let et = pob2_tree::EffectiveTree::build(&tree.ctx, &parser, base_alloc, &empty_items, pob2_tree::TreeOptions::default());
        let (sock_idx, path) = g
            .sockets
            .iter()
            .filter_map(|&s| et.path_to(s, 0).map(|p| (s, p)))
            .min_by_key(|(_, p)| p.cost)
            .expect("reachable jewel socket");
        let sock_hash = g.hash(sock_idx);
        let mut node_hashes: Vec<String> = path.nodes.iter().map(|&i| g.hash(i).to_string()).collect();
        node_hashes.push(g.hash(witch_start).to_string());
        let nodes_csv = node_hashes.join(",");

        let items_xml = r#"
    <Item id="1">Rarity: RARE
Minion Sceptre
Omen Sceptre
Implicits: 0
+3 to Level of all Minion Skills</Item>
    <Item id="2">Rarity: RARE
Minion Helm
Ancestral Tiara
Implicits: 0
+2 to Level of all Minion Skills</Item>
    <Item id="3">Rarity: RARE
Minion Amulet
Solar Amulet
Implicits: 1
Allocates Lord of Horrors
+3 to Level of all Minion Skills</Item>
    <Item id="4">Rarity: RARE
Minion Ring
Prismatic Ring
Implicits: 0
Minions deal 25% increased Damage</Item>
    <Item id="5">Rarity: UNIQUE
Kalandra's Touch
Ring
Implicits: 0
Reflects your other Ring</Item>
    <Item id="6">Rarity: RARE
Minion Chest
Vile Robe
Implicits: 0
Minions have 20% increased maximum Life</Item>
    <Item id="7">Rarity: RARE
Minion Boots
Lattice Sandals
Implicits: 0
Minions have 12% increased Attack and Cast Speed</Item>
    <Item id="8">Rarity: RARE
Splash Only Gloves
Sirenscale Gloves
Implicits: 0
Minions' Strikes have Melee Splash</Item>
    <Item id="9">Rarity: RARE
Anoint Only Belt
Heavy Belt
Implicits: 1
{enchant}Allocates Necromantic Aegis
+50 to maximum Life</Item>
    <Item id="10">Rarity: UNIQUE
Pale Sovereign's Demand
Diamond
Implicits: 0
Greater Leadership Affinity</Item>
"#;
        // 6 minion items (Sceptre, Helm, Amulet, Ring 1, Kalandra->Ring 1, Chest) + Boots = 7!
        // Gloves (Melee Splash only) and Belt (Anoint only) MUST NOT count.
        let slots_6 = r#"
      <Slot name="Weapon 1" itemId="1"/>
      <Slot name="Helmet" itemId="2"/>
      <Slot name="Amulet" itemId="3"/>
      <Slot name="Ring 1" itemId="4"/>
      <Slot name="Ring 2" itemId="5"/>
      <Slot name="Body Armour" itemId="6"/>
      <Slot name="Gloves" itemId="8"/>
      <Slot name="Belt" itemId="9"/>
"#;
        let slots_7 = format!(
            "{slots_6}\n      <Slot name=\"Boots\" itemId=\"7\"/>"
        );
        let sock_xml = format!(r#"<Socket nodeId="{sock_hash}" itemId="10"/>"#);

        let xml_6 = build_xml_with_items(items_xml, slots_6, &sock_xml)
            .replace("nodes=\"28544,29123,26196,49605,54447,42771,19635,51891,20388,61444\"", &format!("nodes=\"{nodes_csv}\""));
        let xml_7 = build_xml_with_items(items_xml, &slots_7, &sock_xml)
            .replace("nodes=\"28544,29123,26196,49605,54447,42771,19635,51891,20388,61444\"", &format!("nodes=\"{nodes_csv}\""));

        let doc6 = pob2_model::import(&xml_6, Some(&pack), &Default::default()).unwrap();
        let doc7 = pob2_model::import(&xml_7, Some(&pack), &Default::default()).unwrap();

        let p1_6 = evaluate_build_phase1(&pack, &game, &parser, &tree, &doc6, &BuildOptions::default());
        // 6 real minion items (Kalandra reflected Ring 1 -> 6 total; Splash gloves & Anoint belt excluded!)
        assert_eq!(p1_6.equipment.multipliers.get("AffinityMinion"), Some(&6.0));
        assert_eq!(p1_6.equipment.conditions.get("AffinityMinion5"), Some(&true));
        assert_eq!(p1_6.equipment.conditions.get("AffinityMinion7"), Some(&false));
        assert!(!p1_6.equipment.item_mods.iter().any(is_gigantic_minion_mod));

        let p1_7 = evaluate_build_phase1(&pack, &game, &parser, &tree, &doc7, &BuildOptions::default());
        assert_eq!(p1_7.equipment.multipliers.get("AffinityMinion"), Some(&7.0));
        assert_eq!(p1_7.equipment.conditions.get("AffinityMinion7"), Some(&true));
        assert!(p1_7.equipment.item_mods.iter().any(is_gigantic_minion_mod));

        // Verify Config override (`affinityMaxStacks=true`) activates 7/7 Gigantic even on 6-item build!
        let mut overrides = ConfigOverrides::default();
        overrides.values.insert("affinityMaxStacks".into(), Some(ConfigValue::Bool(true)));
        let p2_6 = evaluate_build_phase2(
            &pack,
            &game,
            &parser,
            &tree,
            &cat,
            &doc6,
            &Phase2Options {
                build: BuildOptions { perform: PerformOptions { rules: Some(RulesVersion::V1_0), ..Default::default() }, ..Default::default() },
                main_socket_group: Some(1),
                main_active_skill: None,
            },
        );
        let p2_6_max = evaluate_build_phase2(
            &pack,
            &game,
            &parser,
            &tree,
            &cat,
            &doc6,
            &Phase2Options {
                build: BuildOptions {
                    overrides,
                    perform: PerformOptions { rules: Some(RulesVersion::V1_0), ..Default::default() },
                    ..Default::default()
                },
                main_socket_group: Some(1),
                main_active_skill: None,
            },
        );
        let dps_6 = p2_6.minion.as_ref().and_then(|m| m.output.get("TotalDPS")).unwrap_or(0.0);
        let dps_6_max = p2_6_max.minion.as_ref().and_then(|m| m.output.get("TotalDPS")).unwrap_or(0.0);
        assert!(dps_6 > 0.0 && dps_6_max > dps_6 * 1.18, "7/7 Greater Leadership Affinity must apply +20% MORE Gigantic damage: 6/7={dps_6} vs max={dps_6_max}");
    }
}
