//! Item bases (`ItemsSection::bases`) decoded from the client's base-item tables and `.it` files.
//!
//! The rules follow PathOfBuilding-PoE2's `src/Export/Scripts/bases.lua`.

use super::affixes::{key_ids, mod_lines, mod_stats, table};
use super::items::canonical_item_type;
use crate::bundle::BundleIndex;
use crate::csd::{decode_csd_text, CsdDatabase};
use crate::datc64::{BaseItemTypeRow, Dat64Table};
use crate::diff::strip_ggg_markup;
use pob2_data::model::Base;
use pob2_data::{Interner, Value};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The implicit every belt has when its base row lists no charm-slot implicit of its own.
const DEFAULT_BELT_CHARM_SLOTS: &str = "BeltImplicitCharmSlots3";
/// Mod type of the implicit that marks a bejewelled base (one augment and one jewel socket).
const BEJEWELLED_MOD_TYPE: &str = "DummyBejewelledDescription";
/// Granted by the Genesis Tree at runtime, so `BaseItemTypes` never lists them. Without them the
/// `genesis_tree_*` belt and ring modifiers would match no base.
const GENESIS_TREE_TAGS: [&str; 2] = ["genesis_tree_minion", "genesis_tree_caster"];

/// What an item's `.it` template chain says about its bases.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ItemTemplate {
    pub tags: Vec<String>,
    pub max_quality: Option<f64>,
}

impl ItemTemplate {
    /// Apply one template file on top of `self`, its parent. `tag` lines repeat, so
    /// [`crate::templates::GggTemplate`]'s one-value-per-key map would lose all but the last.
    fn extend_from(mut self, text: &str) -> Self {
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim().trim_matches('"');
            match key.trim() {
                "tag" => self.tags.push(value.to_string()),
                "remove_tag" => {
                    if let Some(at) = self.tags.iter().position(|t| t == value) {
                        self.tags.remove(at);
                    }
                }
                "max_quality" => self.max_quality = value.parse().ok(),
                _ => {}
            }
        }
        self
    }
}

fn parent_of(text: &str) -> Option<&str> {
    let line = text.lines().map(str::trim).find(|l| l.starts_with("extends "))?;
    Some(line["extends ".len()..].trim().trim_matches('"')).filter(|p| !p.is_empty() && *p != "nothing")
}

fn load_template(
    idx: &BundleIndex,
    path: &str,
    done: &mut HashMap<String, ItemTemplate>,
    codecs: &mut BTreeMap<String, usize>,
) -> Result<ItemTemplate, String> {
    if let Some(t) = done.get(path) {
        return Ok(t.clone());
    }
    let text = decode_csd_text(&idx.extract(&format!("{path}.it"), codecs)?);
    let parent = match parent_of(&text) {
        Some(p) => load_template(idx, p, done, codecs)?,
        None => ItemTemplate::default(),
    };
    let own = parent.extend_from(&text);
    done.insert(path.to_string(), own.clone());
    Ok(own)
}

/// Load the template chain behind every equippable base, keyed by `BaseItemTypes.BaseType`.
pub(super) fn load_item_templates(
    idx: &BundleIndex,
    tables: &HashMap<String, Dat64Table>,
    base_rows: &[BaseItemTypeRow],
    codecs: &mut BTreeMap<String, usize>,
) -> Result<HashMap<String, ItemTemplate>, String> {
    let bit = table(tables, "BaseItemTypes")?;
    let classes = table(tables, "ItemClasses")?;
    let mut done = HashMap::new();
    for b in base_rows {
        if base_class(b, classes).is_some() {
            load_template(idx, &bit.get_str(b.row, "BaseType"), &mut done, codecs)?;
        }
    }
    Ok(done)
}

/// Item class id and canonical type of a base a character can equip or socket.
fn base_class(b: &BaseItemTypeRow, classes: &Dat64Table) -> Option<(String, String)> {
    let c = b.item_class.filter(|&c| c < classes.row_count)?;
    let id = classes.get_str(c, "Id");
    let name = strip_ggg_markup(&classes.get_str(c, "Name"));
    let kind = canonical_item_type(&name);
    let kind = match id.as_str() {
        "IncursionArm" | "IncursionLeg" => "Transcendent Limb",
        "AssassinCoin" => "Prospero's Coin",
        _ => kind,
    };
    let known = socket_limit(kind).is_some()
        || matches!(
            kind,
            "Amulet" | "Ring" | "Belt" | "Jewel" | "Quiver" | "Charm" | "Flask" | "Transcendent Limb" | "Prospero's Coin"
        );
    known.then(|| (id, kind.to_string()))
}

/// Most augment sockets a base of `item_type` can have.
///
/// Not in the client tables. Source: the `#socketLimit` directives in PathOfBuilding-PoE2 v0.28.1
/// `src/Export/Bases/*.txt` (checked against its exported 1.0.1 bases). Confidence: high.
fn socket_limit(item_type: &str) -> Option<f64> {
    match item_type {
        "Body Armour" | "Two Hand Axe" | "Two Hand Mace" | "Two Hand Sword" | "Bow" | "Crossbow"
        | "Warstaff" | "Staff" | "Talisman" | "Trap" | "Fishing Rod" => Some(4.0),
        "Helmet" | "Gloves" | "Boots" | "Shield" | "Tower Shield" | "Targe" | "Crest Shield" | "Focus" | "One Hand Axe" | "One Hand Mace"
        | "One Hand Sword" | "Claw" | "Dagger" | "Flail" | "Spear" | "Sceptre" | "Wand" => Some(3.0),
        _ => None,
    }
}

/// `PoB`-style sub type: armour kind, flask kind, jewel kind or limb.
fn sub_type(class_id: &str, item_type: &str, tags: &BTreeSet<String>, armour: Option<&Map<String, J>>) -> Option<String> {
    let fixed = match (class_id, item_type) {
        ("IncursionArm", _) => Some("Transcendent Arm"),
        ("IncursionLeg", _) => Some("Transcendent Leg"),
        (_, "Flask") if tags.contains("life_flask") => Some("Life"),
        (_, "Flask") if tags.contains("mana_flask") => Some("Mana"),
        (_, "Jewel") if tags.contains("radius_jewel") => Some("Radius"),
        _ => None,
    };
    if let Some(s) = fixed {
        return Some(s.to_string());
    }
    if item_type == "Focus" {
        return None;
    }
    // `str_dex_armour` and friends name the kind even on bases whose own defences are zero.
    let by_tag = |attr: &str| {
        tags.iter().filter_map(|t| t.strip_suffix("armour")).any(|t| t.split('_').any(|p| p == attr))
    };
    let kinds: Vec<&str> =
        [("Armour", "str", "Armour"), ("Evasion", "dex", "Evasion"), ("EnergyShield", "int", "Energy Shield")]
            .into_iter()
            .filter(|(stat, attr, _)| armour.is_some_and(|a| a.contains_key(*stat) || by_tag(attr)))
            .map(|(_, _, label)| label)
            .collect();
    (!kinds.is_empty()).then(|| kinds.join("/"))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// One-to-one lookup from a key column to its row.
fn by_key(t: &Dat64Table, col: &str) -> HashMap<usize, usize> {
    let mut out = HashMap::new();
    for r in 0..t.row_count {
        if let Some(k) = t.get_key(r, col) {
            out.entry(k).or_insert(r);
        }
    }
    out
}

/// Weapon damage after the base's hidden implicits convert part of it or add flat damage.
fn weapon_damage(min: i32, max: i32, implicit_stats: &[(String, i64, i64)]) -> Map<String, J> {
    let stat = |id: String| -> i64 { implicit_stats.iter().filter(|(s, _, _)| *s == id).map(|(_, lo, _)| lo).sum() };
    let elements = ["Fire", "Cold", "Lightning", "Chaos"];
    let converted: Vec<f64> = elements
        .iter()
        .map(|e| stat(format!("local_weapon_implicit_hidden_%_base_damage_is_{}", e.to_lowercase())) as f64)
        .collect();
    let total: f64 = converted.iter().sum();
    let scale = if total > 100.0 { 100.0 / total } else { 1.0 };
    let mut out = Map::new();
    let mut put = |kind: &str, share: f64, add_min: i64, add_max: i64| {
        let part = |v: i32| (f64::from(v) * share).floor() as i64;
        if share != 0.0 || add_min != 0 || add_max != 0 {
            out.insert(format!("{kind}Min"), json!(part(min) + add_min));
            out.insert(format!("{kind}Max"), json!(part(max) + add_max));
        }
    };
    put("Physical", 1.0 - (total / 100.0).min(1.0), 0, 0);
    for (e, c) in elements.iter().zip(converted) {
        let added = |bound: &str| stat(format!("local_weapon_implicit_hidden_added_{bound}_{}_damage", e.to_lowercase()));
        put(e, c * scale / 100.0, added("minimum"), added("maximum"));
    }
    out
}

struct Tables<'a> {
    bit: &'a Dat64Table,
    mods: &'a Dat64Table,
    mod_types: &'a Dat64Table,
    stats: &'a Dat64Table,
    tags: &'a Dat64Table,
    gems: &'a Dat64Table,
    base_rows: &'a [BaseItemTypeRow],
}

impl Tables<'_> {
    fn mod_type(&self, m: usize) -> Option<String> {
        self.mods.get_key(m, "Type").filter(|&t| t < self.mod_types.row_count).map(|t| self.mod_types.get_str(t, "Id"))
    }

    fn gem_name(&self, gem: usize) -> Option<String> {
        self.gems.get_key(gem, "BaseItemType").and_then(|b| self.base_rows.get(b)).map(|b| strip_ggg_markup(&b.name))
    }
}

/// Decode every equippable base, sorted by name.
///
/// Bases are looked up by name. When several rows share one, a base players can find wins over the
/// hidden ones uniques use, then the lowest level, then the first id (upstream's `getItemBase`).
pub(super) fn build_bases(
    tables: &HashMap<String, Dat64Table>,
    templates: &HashMap<String, ItemTemplate>,
    csd: &CsdDatabase,
    base_rows: &[BaseItemTypeRow],
    i: &mut Interner,
) -> Result<Vec<Base>, String> {
    let t = |name: &str| table(tables, name);
    let tb = Tables {
        bit: t("BaseItemTypes")?,
        mods: t("Mods")?,
        mod_types: t("ModType")?,
        stats: t("Stats")?,
        tags: t("Tags")?,
        gems: t("SkillGems")?,
        base_rows,
    };
    let classes = t("ItemClasses")?;
    let (weapons, armours, shields) = (t("WeaponTypes")?, t("ArmourTypes")?, t("ShieldTypes")?);
    let (flasks, charges) = (t("Flasks")?, t("ComponentCharges")?);
    let (buffs, buff_defs) = (t("UtilityFlaskBuffs")?, t("BuffDefinitions")?);
    let (attributes, spirits) = (t("AttributeRequirements")?, t("ItemSpirit")?);
    let (inherent, displayed) = (t("ItemInherentSkills")?, t("CharacterSkillDisplayMods")?);

    let weapon_rows = by_key(weapons, "BaseItemType");
    let armour_rows = by_key(armours, "BaseItemType");
    let shield_rows = by_key(shields, "BaseItemType");
    let flask_rows = by_key(flasks, "BaseItemType");
    let attribute_rows = by_key(attributes, "BaseType");
    let spirit_rows = by_key(spirits, "BaseItemType");
    let inherent_rows = by_key(inherent, "BaseItemType");
    let displayed_rows = by_key(displayed, "Mod");
    let charge_rows: HashMap<String, usize> =
        (0..charges.row_count).map(|r| (charges.get_str(r, "BaseItemType"), r)).collect();
    let default_charm_slots = (0..tb.mods.row_count)
        .find(|&m| tb.mods.get_str(m, "Id") == DEFAULT_BELT_CHARM_SLOTS)
        .ok_or_else(|| format!("client has no `{DEFAULT_BELT_CHARM_SLOTS}` modifier; belts would lose their charm slots"))?;

    let mut out: BTreeMap<String, ((bool, i32, &str), Base)> = BTreeMap::new();
    for b in base_rows {
        let Some((class_id, kind)) = base_class(b, classes) else { continue };
        let mut name = strip_ggg_markup(&b.name).trim().to_string();
        if name == "Energy Blade" {
            // The one- and two-handed forms share a name but not their stats.
            name.push_str(if kind == "One Hand Sword" { " One Handed" } else { " Two Handed" });
        }
        if name.is_empty() || name.contains("DNT") || name.starts_with("[UNUSED") {
            continue;
        }
        let weapon = weapon_rows.get(&b.row).copied();
        let armour_row = armour_rows.get(&b.row).copied();
        let flask = flask_rows.get(&b.row).copied();

        let implicit_mods: Vec<usize> =
            tb.bit.get_key_list(b.row, "ImplicitMods").into_iter().filter(|&m| m < tb.mods.row_count).collect();
        let mod_types: Vec<Option<String>> = implicit_mods.iter().map(|&m| tb.mod_type(m)).collect();
        let has_type = |id: &str| mod_types.iter().any(|x| x.as_deref() == Some(id));

        let base_type = tb.bit.get_str(b.row, "BaseType");
        let template = templates
            .get(&base_type)
            .ok_or_else(|| format!("no item template `{base_type}.it` for base `{}`", b.id))?;
        let mut tags: BTreeSet<String> = template.tags.iter().cloned().collect();
        tags.extend(key_ids(tb.bit, b.row, "Tags", tb.tags));
        for &m in &implicit_mods {
            tags.extend(key_ids(tb.mods, m, "Tags", tb.tags));
        }
        if tags.contains("belt") || tags.contains("ring") {
            tags.extend(GENESIS_TREE_TAGS.map(str::to_string));
        }

        // Implicit text, in stat order, then the skills the base grants.
        let mut described: Vec<(f64, usize, Vec<String>)> = implicit_mods
            .iter()
            .copied()
            .chain((kind == "Belt" && !has_type("CharmSlots")).then_some(default_charm_slots))
            .map(|m| {
                let lines = mod_lines(csd, &mod_stats(tb.mods, tb.stats, m));
                let order = lines.first().map_or(0.0, |(o, _)| *o);
                (order, m, lines.into_iter().map(|(_, l)| l).collect())
            })
            .collect();
        described.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut implicit: Vec<String> = Vec::new();
        let mut implicit_tags: Vec<Vec<String>> = Vec::new();
        for (_, m, lines) in described {
            let prefix = if tb.mods.get_bool(m, "IsUnscalable") { "{unscalable}" } else { "" };
            for line in lines {
                implicit_tags.resize(implicit.len(), Vec::new());
                implicit.push(format!("{prefix}{line}"));
                implicit_tags.push(key_ids(tb.mods, m, "ImplicitTags", tb.tags));
            }
            if let Some(&d) = displayed_rows.get(&m) {
                let gem = displayed.get_key(d, "SkillGem").and_then(|g| tb.gem_name(g));
                let gem = gem.ok_or_else(|| format!("implicit skill of `{}` names no gem", b.id))?;
                implicit.push(format!("Grants Skill: {gem}"));
            }
        }
        let mut variants: Vec<String> = Vec::new();
        let inherent_row = inherent_rows.get(&b.row).copied();
        if let Some(r) = inherent_row {
            let skills = inherent.get_key_list(r, "Skill");
            for (n, &gem) in skills.iter().enumerate() {
                let (skill, max_level) = inherent_skill(tables, gem).ok_or_else(|| {
                    format!("inherent skill {} of base `{}` does not resolve to an active skill", n + 1, b.id)
                })?;
                let level = if max_level > 1 { format!("Level (1-{max_level}) ") } else { String::new() };
                let line = format!("Grants Skill: {level}{skill}");
                if skills.len() > 1 {
                    implicit.push(format!("{{variant:{}}}{line}", n + 1));
                    variants.push(skill);
                } else {
                    implicit.push(line);
                }
            }
        }

        let mut extra = Map::new();
        if let Some(r) = weapon {
            let stats: Vec<_> = implicit_mods.iter().flat_map(|&m| mod_stats(tb.mods, tb.stats, m)).collect();
            let mut w = weapon_damage(weapons.get_i32(r, "DamageMin"), weapons.get_i32(r, "DamageMax"), &stats);
            w.insert("CritChanceBase".into(), json!(f64::from(weapons.get_i32(r, "CritChance")) / 100.0));
            w.insert("AttackRateBase".into(), json!(round2(1000.0 / f64::from(weapons.get_i32(r, "Speed").max(1)))));
            w.insert("Range".into(), json!(weapons.get_i32(r, "Range")));
            let reload = weapons.get_i32(r, "ReloadTime");
            if reload > 0 {
                w.insert("ReloadTimeBase".into(), json!(round2(f64::from(reload) / 1000.0)));
            }
            extra.insert("weapon".into(), J::Object(w));
        }
        let mut armour: Option<Map<String, J>> = None;
        if let Some(r) = armour_row {
            let mut a = Map::new();
            if let Some(&s) = shield_rows.get(&b.row) {
                a.insert("BlockChance".into(), json!(shields.get_i32(s, "Block")));
            }
            for col in ["Armour", "Evasion", "EnergyShield", "Ward"] {
                let v = armours.get_i32(r, col);
                if v > 0 {
                    a.insert(col.into(), json!(v));
                }
            }
            let penalty = armours.get_i32(r, "MovementPenalty");
            if penalty != 0 {
                // Stored in ten-thousandths of movement speed (`-400` = 4% slower).
                a.insert("MovementPenalty".into(), json!(-f64::from(penalty) / 10000.0));
            }
            extra.insert("armour".into(), J::Object(a.clone()));
            armour = Some(a);
        }
        if let Some(r) = flask.filter(|_| matches!(kind.as_str(), "Flask" | "Charm")) {
            let c = *charge_rows.get(&b.id).ok_or_else(|| format!("`{}` has no ComponentCharges row", b.id))?;
            let mut f = Map::new();
            for (key, col) in [("life", "LifePerUse"), ("mana", "ManaPerUse")] {
                let v = flasks.get_i32(r, col);
                if v > 0 {
                    f.insert(key.into(), json!(v));
                }
            }
            f.insert("duration".into(), json!(f64::from(flasks.get_i32(r, "RecoveryTime")) / 10.0));
            f.insert("chargesUsed".into(), json!(charges.get_i32(c, "PerUse")));
            f.insert("chargesMax".into(), json!(charges.get_i32(c, "Max")));
            let mut stats: BTreeMap<String, (i64, i64)> = BTreeMap::new();
            for u in flasks.get_key_list(r, "UtilityBuffs").into_iter().filter(|&u| u < buffs.row_count) {
                let Some(d) = buffs.get_key(u, "BuffDefinitionsKey").filter(|&d| d < buff_defs.row_count) else { continue };
                let values = buffs.get_i32_list(u, "StatValues");
                for (stat, v) in key_ids(buff_defs, d, "GrantedStats", tb.stats).into_iter().zip(values) {
                    stats.insert(stat, (i64::from(v), i64::from(v)));
                }
                for flag in key_ids(buff_defs, d, "GrantedFlags", tb.stats) {
                    stats.insert(flag, (1, 1));
                }
            }
            if !stats.is_empty() {
                f.insert("buff".into(), json!(csd.describe_stats(&stats)));
            }
            extra.insert(kind.to_lowercase(), J::Object(f));
        }

        let attribute_row = attribute_rows.get(&b.row).copied();
        let mut req = Map::new();
        let gear = weapon.is_some() || armour_row.is_some() || inherent_row.is_some() || attribute_row.is_some();
        let potion = matches!(kind.as_str(), "Flask" | "Charm");
        let from_drop = if (gear && b.drop_level > 4) || (potion && b.drop_level > 2) { b.drop_level } else { 1 };
        let from_mods = implicit_mods.iter().map(|&m| tb.mods.get_i32(m, "Level") * 4 / 5).max().unwrap_or(0);
        let level = from_drop.max(from_mods);
        if level > 1 {
            req.insert("level".into(), json!(level));
        }
        if let Some(r) = attribute_row {
            for (key, col) in [("str", "ReqStr"), ("dex", "ReqDex"), ("int", "ReqInt")] {
                let v = attributes.get_i32(r, col);
                if v > 0 {
                    req.insert(key.into(), json!(v));
                }
            }
        }
        if !req.is_empty() {
            extra.insert("req".into(), J::Object(req));
        }
        if implicit_tags.iter().any(|t| !t.is_empty()) {
            extra.insert("implicitModTypes".into(), json!(implicit_tags));
        }
        if !variants.is_empty() {
            extra.insert("variantList".into(), json!(variants));
        }
        let bejewelled = has_type(BEJEWELLED_MOD_TYPE);
        if bejewelled {
            extra.insert("jewelSocketLimit".into(), json!(1));
        }
        if inherent_row.is_some_and(|r| inherent.get_bool(r, "NoReservation")) {
            extra.insert("grantedSkillsHaveNoReservation".into(), json!(true));
        }

        let hidden = b.id.contains("Unique")
            || name.contains("Runemastered")
            || ["StormBlade", "SwordDev", "JewelTimeless", "GlovesDexIntAscendancy"].iter().any(|s| b.id.contains(s));
        let rank = (hidden, level, b.id.as_str());
        if out.get(&name).is_some_and(|(kept, _)| *kept <= rank) {
            continue;
        }
        let sub = if b.id.ends_with("/JewelTimeless") {
            Some("Timeless".to_string())
        } else {
            sub_type(&class_id, &kind, &tags, armour.as_ref())
        };
        let base = Base {
            name: i.intern(&name),
            file: i.intern(&kind.to_lowercase()),
            item_type: i.intern(&kind),
            sub_type: sub.map(|s| i.intern(&s)),
            tags: tags.iter().map(|t| i.intern(t)).collect(),
            implicit: (!implicit.is_empty()).then(|| i.intern(&implicit.join("\n"))),
            quality: template.max_quality.filter(|&q| q != 0.0),
            socket_limit: if bejewelled { Some(1.0) } else { socket_limit(&kind) },
            spirit: spirit_rows.get(&b.row).map(|&r| f64::from(spirits.get_i32(r, "Value"))),
            charm_limit: (kind == "Belt").then_some(0.0),
            hidden,
            extra: if extra.is_empty() { Value::Null } else { Value::from_json(&J::Object(extra), i) },
        };
        out.insert(name, (rank, base));
    }
    if out.is_empty() {
        return Err("the client data produced no item bases".into());
    }
    Ok(out.into_values().map(|(_, base)| base).collect())
}

/// Display name and natural maximum level of the skill a base grants through `gem`.
fn inherent_skill(tables: &HashMap<String, Dat64Table>, gem: usize) -> Option<(String, usize)> {
    let gems = tables.get("SkillGems").filter(|t| gem < t.row_count)?;
    let effects = tables.get("GemEffects")?;
    let granted = tables.get("GrantedEffects")?;
    let actives = tables.get("ActiveSkills")?;
    let levels = tables.get("ItemExperiencePerLevel")?;
    let effect = *gems.get_key_list(gem, "GemEffects").first().filter(|&&e| e < effects.row_count)?;
    let ge = effects.get_key(effect, "GrantedEffect").filter(|&g| g < granted.row_count)?;
    let active = granted.get_key(ge, "ActiveSkill").filter(|&a| a < actives.row_count)?;
    let max = if gems.get_is_support(gem, "IsSupport") {
        1
    } else {
        let progression = gems.get_key(gem, "GemLevelProgression");
        (0..levels.row_count)
            .filter(|&r| progression.is_some() && levels.get_key(r, "ItemExperienceType") == progression)
            .count()
            .max(1)
    };
    Some((strip_ggg_markup(&actives.get_str(active, "DisplayName")), max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_inherit_repeated_tags_and_drop_removed_ones() {
        let parent = ItemTemplate::default()
            .extend_from("version 2\nextends \"nothing\"\nBase\n{\n\ttag = \"armour\"\n\ttag = \"default\"\n}\nQuality\n{\n\tmax_quality = 20\n}");
        assert_eq!(parent.tags, ["armour", "default"]);
        let child_text = "extends \"Metadata/Items/Armours/AbstractArmour\"\nBase\n{\n\ttag = \"gloves\"\n\tremove_tag = \"default\"\n}";
        assert_eq!(parent_of(child_text), Some("Metadata/Items/Armours/AbstractArmour"));
        assert_eq!(parent_of("extends \"nothing\""), None);
        let child = parent.extend_from(child_text);
        assert_eq!(child.tags, ["armour", "gloves"]);
        assert_eq!(child.max_quality, Some(20.0));
    }

    #[test]
    fn hidden_implicits_convert_and_add_weapon_damage() {
        let conv = |e: &str, v| (format!("local_weapon_implicit_hidden_%_base_damage_is_{e}"), v, v);
        assert_eq!(J::Object(weapon_damage(10, 21, &[])), json!({"PhysicalMin": 10, "PhysicalMax": 21}));
        assert_eq!(
            J::Object(weapon_damage(27, 55, &[conv("cold", 25)])),
            json!({"PhysicalMin": 20, "PhysicalMax": 41, "ColdMin": 6, "ColdMax": 13})
        );
        // Over 100% is scaled back to 100% and leaves no physical damage.
        assert_eq!(
            J::Object(weapon_damage(10, 20, &[conv("fire", 100), conv("cold", 100)])),
            json!({"FireMin": 5, "FireMax": 10, "ColdMin": 5, "ColdMax": 10})
        );
        let added = [
            ("local_weapon_implicit_hidden_added_minimum_chaos_damage".to_string(), 3, 3),
            ("local_weapon_implicit_hidden_added_maximum_chaos_damage".to_string(), 9, 9),
        ];
        assert_eq!(
            J::Object(weapon_damage(10, 20, &added)),
            json!({"PhysicalMin": 10, "PhysicalMax": 20, "ChaosMin": 3, "ChaosMax": 9})
        );
    }

    #[test]
    fn sub_types_follow_the_base_defences() {
        let armour = |keys: &[&str]| keys.iter().map(|k| ((*k).to_string(), json!(1))).collect::<Map<_, _>>();
        let none = BTreeSet::new();
        let hybrid = armour(&["Armour", "EnergyShield", "Ward"]);
        assert_eq!(sub_type("Gloves", "Gloves", &none, Some(&hybrid)).as_deref(), Some("Armour/Energy Shield"));
        let tagged = BTreeSet::from(["str_dex_armour".to_string(), "body_armour".to_string()]);
        assert_eq!(sub_type("Gloves", "Gloves", &tagged, Some(&armour(&[]))).as_deref(), Some("Armour/Evasion"));
        assert_eq!(sub_type("Focus", "Focus", &none, Some(&armour(&["EnergyShield"]))), None);
        assert_eq!(sub_type("Ring", "Ring", &none, None), None);
        let life = BTreeSet::from(["life_flask".to_string()]);
        assert_eq!(sub_type("LifeFlask", "Flask", &life, None).as_deref(), Some("Life"));
        assert_eq!(sub_type("IncursionLeg", "x", &none, None).as_deref(), Some("Transcendent Leg"));
    }
}
