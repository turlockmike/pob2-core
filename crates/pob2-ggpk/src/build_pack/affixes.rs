//! Item modifier pools (`ItemsSection::affixes`) decoded from the client's `Mods` table.
//!
//! The pool rules follow PathOfBuilding-PoE2's `src/Export/Scripts/mods.lua`. Spawn weights are
//! the client's own `SpawnWeight` column, which only holds 0 or 1 in PoE2: it says whether a mod
//! can roll on a tag, not how often it does. The real odds are not in the client.

use crate::csd::CsdDatabase;
use crate::datc64::Dat64Table;
use pob2_data::model::Affix;
use pob2_data::{Interner, Value};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, HashMap};

/// `Mods.Domain` values that hold item modifiers.
mod domain {
    pub const GENERIC: i32 = 1;
    pub const FLASK_CHARM: i32 = 2;
    pub const JEWEL: i32 = 11;
    pub const UNIQUE_JEWEL: i32 = 22;
    pub const VEILED: i32 = 28;
    pub const BLOODMARKED: i32 = 30;
    pub const ASSASSIN_COIN: i32 = 40;
}

/// `Mods.GenerationType` values. `INTRINSIC` covers base implicits and unique explicits.
mod generation {
    pub const PREFIX: i32 = 1;
    pub const SUFFIX: i32 = 2;
    pub const INTRINSIC: i32 = 3;
    pub const CORRUPTION: i32 = 5;
}

/// `Mods.NodeType` of a mod that is not a radius-jewel "Passive Skills in Radius also grant" mod.
const NODE_TYPE_NONE: i32 = 3;

/// Every pool [`pools_of`] can return. A client that fills none of one of them has moved a column
/// or a domain, so the build fails instead of shipping an empty pool.
const POOLS: [&str; 9] = [
    "Item", "Corruption", "Flask", "Charm", "Jewel", "AssassinCoin", "Exclusive", "Desecrated",
    "Bloodmarked",
];

/// The pools one mod belongs to (at most one today, but the rules are independent).
fn pools_of(id: &str, domain: i32, generation: i32, first_family: Option<&str>) -> Vec<&'static str> {
    let affix = matches!(generation, generation::PREFIX | generation::SUFFIX);
    let intrinsic = generation == generation::INTRINSIC;
    let aura = first_family == Some("AuraBonus");
    let has = |needle: &str| id.contains(needle);
    let mut out = Vec::new();
    match domain {
        domain::GENERIC if affix && !aura && !has("Cowards") && !has("Master") => out.push("Item"),
        domain::JEWEL if affix => out.push("Jewel"),
        domain::FLASK_CHARM if affix => {
            if id.starts_with("Flask") {
                out.push("Flask");
            }
            if (generation == generation::PREFIX && id.starts_with("Charm"))
                || (generation == generation::SUFFIX && !has("Immunity"))
            {
                out.push("Charm");
            }
        }
        domain::ASSASSIN_COIN if affix => out.push("AssassinCoin"),
        domain::BLOODMARKED => out.push("Bloodmarked"),
        domain::VEILED if !has("Map") => out.push("Desecrated"),
        _ => {}
    }
    if matches!(domain, domain::JEWEL | domain::GENERIC)
        && (generation == generation::CORRUPTION || (intrinsic && has("SpecialCorruption")))
    {
        out.push("Corruption");
    }
    if matches!(domain, domain::GENERIC | domain::FLASK_CHARM | domain::JEWEL | domain::UNIQUE_JEWEL)
        && intrinsic
        && !aura
        && !id.starts_with("Synthesis")
        && !["Royale", "Cowards", "Map", "Ultimatum", "SpecialCorruption"].iter().any(|s| has(s))
    {
        out.push("Exclusive");
    }
    out
}

fn kind_of(id: &str, generation: i32) -> Option<&'static str> {
    match generation {
        generation::PREFIX => Some("Prefix"),
        generation::SUFFIX => Some("Suffix"),
        generation::INTRINSIC if id.contains("SpecialCorruption") => Some("SpecialCorrupted"),
        generation::CORRUPTION => Some("Corrupted"),
        _ => None,
    }
}

/// The six `StatN`/`StatNValue` pairs of one mod as `(stat id, min, max)`.
pub(super) fn mod_stats(mods: &Dat64Table, stats: &Dat64Table, row: usize) -> Vec<(String, i64, i64)> {
    (1..=6)
        .filter_map(|n| {
            let stat = mods.get_key(row, &format!("Stat{n}")).filter(|&s| s < stats.row_count)?;
            let (lo, hi) = mods.get_interval(row, &format!("Stat{n}Value"));
            Some((stats.get_str(stat, "Id"), i64::from(lo), i64::from(hi)))
        })
        .collect()
}

/// `(stat order, line)` pairs for one mod, in display order.
pub(super) fn mod_lines(csd: &CsdDatabase, stats: &[(String, i64, i64)]) -> Vec<(f64, String)> {
    let map: BTreeMap<String, (i64, i64)> =
        stats.iter().map(|(id, lo, hi)| (id.clone(), (*lo, *hi))).collect();
    csd.describe_stats_ordered(&map)
}

/// `Id` column of every row a key-list column points at.
pub(super) fn key_ids(t: &Dat64Table, row: usize, col: &str, target: &Dat64Table) -> Vec<String> {
    t.get_key_list(row, col)
        .into_iter()
        .filter(|&k| k < target.row_count)
        .map(|k| target.get_str(k, "Id"))
        .collect()
}

pub(super) fn table<'a>(
    tables: &'a HashMap<String, Dat64Table>,
    name: &str,
) -> Result<&'a Dat64Table, String> {
    tables.get(name).filter(|t| t.row_count > 0).ok_or_else(|| {
        format!("client table `{name}` is missing or empty; item modifiers cannot be built without it")
    })
}

/// Decode every item modifier pool. Fails when a source table is missing or a pool comes out empty.
pub(super) fn build_affixes(
    tables: &HashMap<String, Dat64Table>,
    csd: &CsdDatabase,
    i: &mut Interner,
) -> Result<Vec<Affix>, String> {
    let mods = table(tables, "Mods")?;
    let stats = table(tables, "Stats")?;
    let tags = table(tables, "Tags")?;
    let types = table(tables, "ModType")?;
    let families = table(tables, "ModFamily")?;

    let mut rows: Vec<(String, &'static str, Affix)> = Vec::new();
    for r in 0..mods.row_count {
        let id = mods.get_str(r, "Id");
        let dom = mods.get_i32(r, "Domain");
        let generation = mods.get_i32(r, "GenerationType");
        let family = key_ids(mods, r, "Family", families);
        let pools = pools_of(&id, dom, generation, family.first().map(String::as_str));
        if pools.is_empty() {
            continue;
        }
        let mut lines = mod_lines(csd, &mod_stats(mods, stats, r));
        if lines.is_empty() {
            continue; // Hidden mods: nothing to show or parse.
        }
        // "Nearby Enemies" mods carry a display-only first line per matching family.
        if let Some(n) = family.iter().position(|f| f.contains("LocalDisplayNearbyEnemy")) {
            if lines.len() > n + 1 {
                lines.remove(n);
            }
        }
        let group = mods
            .get_key(r, "Type")
            .filter(|&t| t < types.row_count)
            .map(|t| types.get_str(t, "Id"))
            .ok_or_else(|| format!("mod `{id}` has no ModType"))?;
        let weight_keys: Vec<String> = key_ids(mods, r, "SpawnTags", tags)
            .into_iter()
            .map(|t| if dom == domain::JEWEL && t == "default" { "jewel".into() } else { t })
            .collect();
        let weight_vals = mods.get_i32_list(r, "SpawnWeight");
        if weight_keys.len() != weight_vals.len() {
            return Err(format!(
                "mod `{id}` has {} spawn tags but {} spawn weights; the Mods schema has drifted",
                weight_keys.len(),
                weight_vals.len()
            ));
        }
        let mut extra = Map::new();
        let own_tags = key_ids(mods, r, "Tags", tags);
        if !own_tags.is_empty() {
            extra.insert("tags".into(), json!(own_tags));
        }
        let multiplier_keys = key_ids(mods, r, "GenerationWeightTags", tags);
        if !multiplier_keys.is_empty() {
            extra.insert("weightMultiplierKey".into(), json!(multiplier_keys));
            extra.insert("weightMultiplierVal".into(), json!(mods.get_i32_list(r, "GenerationWeightValues")));
        }
        let node_type = mods.get_i32(r, "NodeType");
        if node_type != NODE_TYPE_NONE {
            extra.insert("nodeType".into(), json!(node_type));
        }
        if mods.get_bool(r, "IsUnscalable") {
            extra.insert("unscalable".into(), json!(true));
        }
        let extra = if extra.is_empty() { Value::Null } else { Value::from_json(&J::Object(extra), i) };
        let name = mods.get_str(r, "Name");
        let mod_tags = key_ids(mods, r, "ImplicitTags", tags);
        for pool in pools {
            let affix = Affix {
                id: i.intern(&id),
                pool: i.intern(pool),
                kind: kind_of(&id, generation).map(|k| i.intern(k)),
                affix: Some(i.intern(&name)),
                group: Some(i.intern(&group)),
                level: Some(f64::from(mods.get_i32(r, "Level"))),
                lines: lines.iter().map(|(_, l)| i.intern(l)).collect(),
                stat_order: lines.iter().map(|(o, _)| *o).collect(),
                mod_tags: mod_tags.iter().map(|t| i.intern(t)).collect(),
                weight_keys: weight_keys.iter().map(|t| i.intern(t)).collect(),
                weight_vals: weight_vals.iter().map(|&w| f64::from(w)).collect(),
                extra: extra.clone(),
            };
            rows.push((id.clone(), pool, affix));
        }
    }
    let empty: Vec<&str> =
        POOLS.iter().copied().filter(|p| !rows.iter().any(|(_, q, _)| q == p)).collect();
    if !empty.is_empty() {
        return Err(format!("the client data produced no modifiers for pool(s) {}", empty.join(", ")));
    }
    rows.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    Ok(rows.into_iter().map(|(_, _, a)| a).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_are_sorted_into_the_pools_the_crafting_screens_use() {
        use domain as d;
        use generation as g;
        let pool = |id, dom, gen| pools_of(id, dom, gen, None);
        assert_eq!(pool("Strength1", d::GENERIC, g::SUFFIX), ["Item"]);
        assert_eq!(pool("JunMaster1", d::GENERIC, g::SUFFIX), [""; 0]);
        assert_eq!(pool("FlaskExtraCharges1", d::FLASK_CHARM, g::PREFIX), ["Flask"]);
        assert_eq!(pool("CharmDuration1", d::FLASK_CHARM, g::PREFIX), ["Charm"]);
        assert_eq!(pool("CorruptionLife1", d::GENERIC, g::CORRUPTION), ["Corruption"]);
        assert_eq!(pool("SpecialCorruptionLife", d::GENERIC, g::INTRINSIC), ["Corruption"]);
        assert_eq!(pool("UniqueStrength1", d::GENERIC, g::INTRINSIC), ["Exclusive"]);
        assert_eq!(pool("VeiledMapMod", d::VEILED, g::PREFIX), [""; 0]);
        assert_eq!(pool("Assassin1", d::ASSASSIN_COIN, g::PREFIX), ["AssassinCoin"]);
        assert_eq!(pool("MonsterMod", 3, g::PREFIX), [""; 0]);
        assert!(pools_of("Aura1", d::GENERIC, g::SUFFIX, Some("AuraBonus")).is_empty());
        assert_eq!(kind_of("SpecialCorruptionLife", g::INTRINSIC), Some("SpecialCorrupted"));
        assert_eq!(kind_of("UniqueStrength1", g::INTRINSIC), None);
    }

    #[test]
    fn a_missing_source_table_is_an_error_not_an_empty_pool() {
        let err = build_affixes(&HashMap::new(), &CsdDatabase::default(), &mut Interner::new()).unwrap_err();
        assert!(err.contains("`Mods` is missing"), "{err}");
    }
}
