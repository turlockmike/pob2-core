//! Items section assembly: runes/soul cores and liquid emotions, plus the bases, modifier pools
//! and uniques from their own modules.

use super::affixes::build_affixes;
use super::bases::{build_bases, ItemTemplate};
use super::uniques::build_uniques;
use crate::csd::CsdDatabase;
use crate::datc64::{BaseItemTypeRow, Dat64Table};
use crate::diff::strip_ggg_markup;
use crate::uniques::LoadedUniqueCatalog;
use pob2_data::model::*;
use pob2_data::{Interner, Sym, Value};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Map GGG `ItemClasses.Name` (often plural) to canonical PoB2 `Base::item_type` names.
pub(super) fn canonical_item_type(ic_name: &str) -> &str {
    match ic_name {
        "Amulets" => "Amulet",
        "Rings" => "Ring",
        "Belts" => "Belt",
        "Jewels" => "Jewel",
        "Quivers" => "Quiver",
        "Charms" => "Charm",
        "Foci" => "Focus",
        "Sceptres" => "Sceptre",
        "Wands" => "Wand",
        "Staves" => "Staff",
        "Quarterstaves" => "Warstaff",
        "Body Armours" => "Body Armour",
        "Helmets" => "Helmet",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Shields" | "Bucklers" => "Shield",
        "Tower Shields" => "Tower Shield",
        "Targes" => "Targe",
        "Crest Shields" => "Crest Shield",
        "Life Flasks" | "Mana Flasks" | "Hybrid Flasks" | "Utility Flasks" => "Flask",
        "One Hand Axes" => "One Hand Axe",
        "Two Hand Axes" => "Two Hand Axe",
        "One Hand Maces" => "One Hand Mace",
        "Two Hand Maces" => "Two Hand Mace",
        "One Hand Swords" => "One Hand Sword",
        "Two Hand Swords" => "Two Hand Sword",
        "Thrusting One Hand Swords" => "Thrusting One Hand Sword",
        "Fishing Rods" => "Fishing Rod",
        "Bows" => "Bow",
        "Crossbows" => "Crossbow",
        "Daggers" => "Dagger",
        "Claws" => "Claw",
        "Flails" => "Flail",
        "Spears" => "Spear",
        "Talismans" => "Talisman",
        "Traps" => "Trap",
        other => other,
    }
}

pub(super) fn build_items_section(
    tables: &HashMap<String, Dat64Table>,
    templates: &HashMap<String, ItemTemplate>,
    csd_general: &CsdDatabase,
    base_rows: &[BaseItemTypeRow],
    loaded_uniques: Option<&LoadedUniqueCatalog>,
    i: &mut Interner,
) -> Result<ItemsSection, String> {
    let stats_tbl = &tables["Stats"];
    let bases = build_bases(tables, templates, csd_general, base_rows, i)?;
    let base_name_set: BTreeSet<String> = bases.iter().map(|b| i.get(b.name).to_string()).collect();

    // Runes / Soul Cores (`SoulCores` + `SoulCoreStats`)
    let sc_tbl = &tables["SoulCores"];
    let scs_tbl = &tables["SoulCoreStats"];
    let sct_tbl = &tables["SoulCoreTypes"];
    let scc_tbl = &tables["SoulCoreStatCategories"];
    let scl_tbl = &tables["SoulCoreLimits"];
    let mut runes: Vec<RuneEntry> = Vec::new();
    for r in 0..scs_tbl.row_count {
        let Some(sc_row) = scs_tbl.get_key(r, "Id") else {
            continue;
        };
        if sc_row >= sc_tbl.row_count {
            continue;
        }
        let name = sc_tbl
            .get_key(sc_row, "BaseItemTypes")
            .and_then(|br| base_rows.get(br))
            .map(|b| strip_ggg_markup(&b.name))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let raw_slot = scs_tbl
            .get_key(r, "Category")
            .filter(|&c| c < scc_tbl.row_count)
            .map(|c| scc_tbl.get_str(c, "Id").to_ascii_lowercase())
            .unwrap_or_else(|| "default".into());
        let expanded_slots: Vec<String> = match raw_slot.as_str() {
            "martial weapon" => vec!["weapon".into()],
            "wand or staff" => vec!["wand".into(), "staff".into()],
            "wand, staff, or sceptre" => vec!["wand".into(), "staff".into(), "sceptre".into()],
            other => vec![other.to_string()],
        };
        let kind = sc_tbl
            .get_key(sc_row, "Type")
            .filter(|&t| t < sct_tbl.row_count)
            .map(|t| sct_tbl.get_str(t, "Id"))
            .unwrap_or_else(|| "Rune".into());
        let (limit, limit_id) = sc_tbl
            .get_key(sc_row, "Limit")
            .filter(|&l| l < scl_tbl.row_count)
            .map(|l| {
                (
                    Some(f64::from(scl_tbl.get_i32(l, "Limit"))),
                    Some(i.intern(&scl_tbl.get_str(l, "Id"))),
                )
            })
            .unwrap_or((None, None));
        let render_stat_pair = |keys: &[usize], vals: &[i32]| -> Vec<String> {
            let mut smap = BTreeMap::new();
            for (k_i, &srow) in keys.iter().enumerate() {
                if srow < stats_tbl.row_count {
                    let v = i64::from(vals.get(k_i).copied().unwrap_or(0));
                    smap.insert(stats_tbl.get_str(srow, "Id"), (v, v));
                }
            }
            csd_general.describe_stats(&smap)
        };
        let lines: Vec<Sym> = render_stat_pair(
            &scs_tbl.get_key_list(r, "Stats"),
            &scs_tbl.get_i32_list(r, "StatValue"),
        )
        .iter()
        .map(|s| i.intern(s))
        .collect();
        let bonded_lines: Vec<Sym> = render_stat_pair(
            &scs_tbl.get_key_list(r, "BondedStats"),
            &scs_tbl.get_i32_list(r, "BondedValues"),
        )
        .iter()
        .map(|s| i.intern(s))
        .collect();
        let rune_extra = Value::from_json(
            &json!({
                "canSocketInUniqueItems": sc_tbl.get_bool(sc_row, "CanSocketInUniqueItems"),
                "canSocketInJewellery": sc_tbl.get_bool(sc_row, "CanSocketInJewellery"),
                "canSocketInCorruptedSanctified": sc_tbl.get_bool(sc_row, "CanSocketInCorruptedSanctified"),
            }),
            i,
        );
        for slot in expanded_slots {
            runes.push(RuneEntry {
                name: i.intern(&name),
                slot: i.intern(&slot),
                kind: i.intern(&kind),
                level_req: f64::from(sc_tbl.get_i32(sc_row, "LevelReq")),
                local_mod: false,
                lines: lines.clone(),
                bonded_lines: bonded_lines.clone(),
                stat_order: Vec::new(),
                limit,
                limit_id,
                extra: rune_extra.clone(),
            });
        }
    }
    runes.sort_by(|a, b| (i.get(a.name), i.get(a.slot)).cmp(&(i.get(b.name), i.get(b.slot))));

    // Emotions (`LiquidEmotionOutcomes`)
    let le_tbl = &tables["LiquidEmotionOutcomes"];
    let mut emotions: Vec<Emotion> = Vec::new();
    for r in 0..le_tbl.row_count {
        let Some(br) = le_tbl.get_key(r, "BaseItemType") else {
            continue;
        };
        let Some(bit) = base_rows.get(br) else {
            continue;
        };
        let nm = strip_ggg_markup(&bit.name);
        emotions.push(Emotion {
            id: i.intern(&bit.id),
            name: i.intern(&nm),
            tier: r as f64,
            radius_jewel: le_tbl.get_bool(r, "RadiusJewel"),
            mods: Value::Null,
        });
    }
    emotions.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));

    let uniques = build_uniques(tables, csd_general, loaded_uniques, &base_name_set, i);
    let affixes = build_affixes(tables, csd_general, i)?;

    Ok(ItemsSection {
        bases,
        uniques,
        affixes,
        runes,
        emotions,
    })
}
