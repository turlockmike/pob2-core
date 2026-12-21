//! Item bases, runes/soul cores, liquid emotions, and uniques section assembly.

use super::uniques::build_uniques;
use crate::csd::CsdDatabase;
use crate::datc64::{BaseItemTypeRow, Dat64Table};
use crate::diff::strip_ggg_markup;
use crate::uniques::LoadedUniqueCatalog;
use pob2_data::model::*;
use pob2_data::{Interner, Sym, Value};
use serde_json::{json, Map, Value as J};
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
        "Trap Tools" => "Trap Tool",
        other => other,
    }
}

pub(super) fn build_items_section(
    tables: &HashMap<String, Dat64Table>,
    csd_general: &CsdDatabase,
    base_rows: &[BaseItemTypeRow],
    loaded_uniques: Option<&LoadedUniqueCatalog>,
    i: &mut Interner,
) -> ItemsSection {
    let stats_tbl = &tables["Stats"];
    let ic_tbl = &tables["ItemClasses"];

    let wt = &tables["WeaponTypes"];
    let at = &tables["ArmourTypes"];
    let st = &tables["ShieldTypes"];
    let fl = &tables["Flasks"];
    let cc = &tables["ComponentCharges"];
    let ar = &tables["AttributeRequirements"];
    let isp = &tables["ItemSpirit"];

    let mut wep_by_bit: HashMap<usize, J> = HashMap::new();
    for r in 0..wt.row_count {
        if let Some(br) = wt.get_key(r, "BaseItemType") {
            let speed_ms = wt.get_i32(r, "Speed").max(1);
            let atk_rate = ((1000.0 / f64::from(speed_ms)) * 100.0).round() / 100.0;
            wep_by_bit.insert(
                br,
                json!({
                    "PhysicalMin": wt.get_i32(r, "DamageMin"),
                    "PhysicalMax": wt.get_i32(r, "DamageMax"),
                    "CritChanceBase": f64::from(wt.get_i32(r, "CritChance")) / 100.0,
                    "AttackRateBase": atk_rate,
                }),
            );
        }
    }
    let mut arm_by_bit: HashMap<usize, Map<String, J>> = HashMap::new();
    for r in 0..at.row_count {
        if let Some(br) = at.get_key(r, "BaseItemType") {
            let mut m = Map::new();
            m.insert("Armour".into(), json!(at.get_i32(r, "Armour")));
            m.insert("Evasion".into(), json!(at.get_i32(r, "Evasion")));
            m.insert("EnergyShield".into(), json!(at.get_i32(r, "EnergyShield")));
            m.insert("Ward".into(), json!(at.get_i32(r, "Ward")));
            let mp = at.get_i32(r, "MovementPenalty");
            if mp != 0 {
                // `ArmourTypes.MovementPenalty` (`IncreasedMovementSpeed`) is stored in
                // ten-thousandths (e.g. `-400` = `-4%` movement speed); `weapon.rs` subtracts
                // `MovementPenalty` directly from `1.0`.
                m.insert("MovementPenalty".into(), json!(-f64::from(mp) / 10000.0));
            }
            arm_by_bit.insert(br, m);
        }
    }
    for r in 0..st.row_count {
        if let Some(br) = st.get_key(r, "BaseItemType") {
            arm_by_bit
                .entry(br)
                .or_default()
                .insert("BlockChance".into(), json!(st.get_i32(r, "Block")));
        }
    }
    let mut charges_by_bit: HashMap<usize, (i32, i32)> = HashMap::new();
    for r in 0..cc.row_count {
        if let Some(br) = cc.get_key(r, "BaseItemType") {
            charges_by_bit.insert(br, (cc.get_i32(r, "Max"), cc.get_i32(r, "PerUse")));
        }
    }
    let mut flask_by_bit: HashMap<usize, J> = HashMap::new();
    for r in 0..fl.row_count {
        if let Some(br) = fl.get_key(r, "BaseItemType") {
            let (cmax, cuse) = charges_by_bit.get(&br).copied().unwrap_or((0, 0));
            flask_by_bit.insert(
                br,
                json!({
                    "life": fl.get_i32(r, "LifePerUse"),
                    "mana": fl.get_i32(r, "ManaPerUse"),
                    "duration": f64::from(fl.get_i32(r, "RecoveryTime")) / 10.0,
                    "chargesMax": cmax,
                    "chargesUsed": cuse,
                }),
            );
        }
    }
    let mut req_by_bit: HashMap<usize, J> = HashMap::new();
    for r in 0..ar.row_count {
        if let Some(br) = ar.get_key(r, "BaseType") {
            req_by_bit.insert(
                br,
                json!({
                    "str": ar.get_i32(r, "ReqStr"),
                    "dex": ar.get_i32(r, "ReqDex"),
                    "int": ar.get_i32(r, "ReqInt"),
                }),
            );
        }
    }
    let mut spirit_by_bit: HashMap<usize, f64> = HashMap::new();
    for r in 0..isp.row_count {
        if let Some(br) = isp.get_key(r, "BaseItemType") {
            spirit_by_bit.insert(br, f64::from(isp.get_i32(r, "Value")));
        }
    }

    let mut bases_by_name: BTreeMap<String, Base> = BTreeMap::new();
    for b in base_rows {
        let nm = strip_ggg_markup(&b.name);
        if nm.is_empty() || nm.starts_with("[DNT") || nm.starts_with("DNT ") || nm.starts_with("[UNUSED") {
            continue;
        }
        let ic_name = b
            .item_class
            .filter(|&c| c < ic_tbl.row_count)
            .map(|c| strip_ggg_markup(&ic_tbl.get_str(c, "Name")))
            .unwrap_or_default();
        let has_combat_block = wep_by_bit.contains_key(&b.row)
            || arm_by_bit.contains_key(&b.row)
            || flask_by_bit.contains_key(&b.row)
            || spirit_by_bit.contains_key(&b.row)
            || matches!(
                ic_name.as_str(),
                "Amulets" | "Rings" | "Belts" | "Jewels" | "Quivers" | "Charms" | "Foci" | "Sceptres" | "Wands" | "Staves" | "Trap Tools"
            );
        if !has_combat_block {
            continue;
        }
        let mut extra_map = Map::new();
        if let Some(w) = wep_by_bit.get(&b.row) {
            extra_map.insert("weapon".into(), w.clone());
        }
        if let Some(a) = arm_by_bit.get(&b.row) {
            extra_map.insert("armour".into(), J::Object(a.clone()));
        }
        if let Some(f) = flask_by_bit.get(&b.row) {
            let key = if ic_name == "Charms" { "charm" } else { "flask" };
            extra_map.insert(key.into(), f.clone());
        }
        let mut req_obj = req_by_bit
            .get(&b.row)
            .and_then(J::as_object)
            .cloned()
            .unwrap_or_default();
        if b.drop_level > 0 {
            req_obj.insert("level".into(), json!(b.drop_level));
        }
        if !req_obj.is_empty() {
            extra_map.insert("req".into(), J::Object(req_obj));
        }
        let extra = if extra_map.is_empty() {
            Value::Null
        } else {
            Value::from_json(&J::Object(extra_map), i)
        };
        let canon_type = canonical_item_type(&ic_name);
        let file_sym = i.intern(&canon_type.to_ascii_lowercase());
        let mut tags: Vec<Sym> = Vec::new();
        tags.push(i.intern(&canon_type.to_ascii_lowercase().replace(' ', "_")));
        if let Some(a) = arm_by_bit.get(&b.row) {
            if a.get("Armour").and_then(J::as_i64).unwrap_or(0) > 0 {
                tags.push(i.intern("str_armour"));
            }
            if a.get("Evasion").and_then(J::as_i64).unwrap_or(0) > 0 {
                tags.push(i.intern("dex_armour"));
            }
            if a.get("EnergyShield").and_then(J::as_i64).unwrap_or(0) > 0 {
                tags.push(i.intern("int_armour"));
            }
        }
        bases_by_name.entry(nm.clone()).or_insert_with(|| Base {
            name: i.intern(&nm),
            file: file_sym,
            item_type: i.intern(canon_type),
            sub_type: None,
            tags,
            implicit: None,
            quality: None,
            socket_limit: None,
            spirit: spirit_by_bit.get(&b.row).copied(),
            charm_limit: None,
            hidden: false,
            extra,
        });
    }
    let bases: Vec<Base> = bases_by_name.into_values().collect();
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

    let uniques = build_uniques(tables, loaded_uniques, &base_name_set, i);
    let affixes = load_seed_affixes(i);

    ItemsSection {
        bases,
        uniques,
        affixes,
        runes,
        emotions,
    }
}

/// Seed item crafting affixes & Vaal corruptions from the sibling `packs/poe2-0_5.pack` when
/// available so PoB Redux's Craft Item editor works seamlessly on GGPK-built packs.
fn load_seed_affixes(i: &mut Interner) -> Vec<pob2_data::model::Affix> {
    let candidates = [
        std::path::PathBuf::from("packs/poe2-0_5.pack"),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-0_5.pack"),
    ];
    let Some(ref_pack) = candidates
        .iter()
        .find(|p| p.is_file())
        .and_then(|p| pob2_data::Pack::open(p).ok())
    else {
        return Vec::new();
    };
    ref_pack
        .items()
        .affixes
        .iter()
        .map(|a| {
            let extra_json = a.extra.to_json(ref_pack.symbols());
            pob2_data::model::Affix {
                id: i.intern(ref_pack.str(a.id)),
                pool: i.intern(ref_pack.str(a.pool)),
                kind: a.kind.map(|s| i.intern(ref_pack.str(s))),
                affix: a.affix.map(|s| i.intern(ref_pack.str(s))),
                group: a.group.map(|s| i.intern(ref_pack.str(s))),
                level: a.level,
                lines: a.lines.iter().map(|&s| i.intern(ref_pack.str(s))).collect(),
                stat_order: a.stat_order.clone(),
                mod_tags: a.mod_tags.iter().map(|&s| i.intern(ref_pack.str(s))).collect(),
                weight_keys: a.weight_keys.iter().map(|&s| i.intern(ref_pack.str(s))).collect(),
                weight_vals: a.weight_vals.clone(),
                extra: pob2_data::Value::from_json(&extra_json, i),
            }
        })
        .collect()
}
