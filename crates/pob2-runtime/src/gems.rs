//! Pure-Rust 1–40 Gem Scaling Table (`gem_table`) & Cross-Gem Ranking (`rank_gems`)
//! over `pob2-data` / `pob2_calc::SkillCatalog` (C1 zero-IO WASM-safe, C2 bit-exact).

use crate::engine::Engine;
use pob2_calc::gem::{build_instance_stats, GemData, GrantedEffect, InstanceInput, SkillCatalog};
use pob2_sdk::{ErrorObject, SCHEMA};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Supported ranking metrics for `rank_gems`.
pub const RANK_GEM_METRICS: [&str; 4] = ["attack_mult", "spell_dmg", "mana", "spirit"];

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GemTableParams {
    pub gem: String,
    /// Level specification: `"1-40"` (default), `"20-30"`, `"1,20,25,30"`, or `"20"`.
    #[serde(default)]
    pub levels: Option<String>,
    #[serde(default)]
    pub quality: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RankGemsParams {
    #[serde(default)]
    pub level: Option<u32>,
    #[serde(default)]
    pub metric: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub include_supports: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GemLevelRow {
    pub level: u32,
    pub level_req: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mana_cost: Option<f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub costs: BTreeMap<String, f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spirit_reservation: Option<f64>,
    /// Attack base damage multiplier (as %, e.g. `245.0` = 245% attack damage).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attack_mult: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attack_speed_mult: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crit_chance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub damage_effectiveness: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spell_dmg_min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spell_dmg_max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spell_dmg_avg: Option<f64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub stats: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RankedGemRow {
    pub rank: usize,
    pub name: String,
    pub gem_id: String,
    pub effect_id: String,
    pub level: u32,
    pub metric: String,
    pub value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mana_cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spirit_reservation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attack_mult: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spell_dmg_avg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crit_chance: Option<f64>,
    pub tags: Vec<String>,
}

/// Parse a level range spec (`"1-40"`, `"20-30"`, `"1,20,25"`, `"20"`) into sorted unique levels
/// clamped to `1..=40`.
pub fn parse_level_spec(spec: Option<&str>) -> Result<Vec<u32>, ErrorObject> {
    let raw = spec.unwrap_or("1-40").trim();
    if raw.is_empty() {
        return Ok((1..=40).collect());
    }
    let mut levels: Vec<u32> = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let start: u32 = a
                .trim()
                .parse()
                .map_err(|_| ErrorObject::bad_args(format!("invalid --levels range {raw:?}")))?;
            let end: u32 = b
                .trim()
                .parse()
                .map_err(|_| ErrorObject::bad_args(format!("invalid --levels range {raw:?}")))?;
            if start == 0 || end == 0 || start > end || end > 40 {
                return Err(ErrorObject::bad_args(format!(
                    "--levels range {part:?} must be within 1..=40 with start <= end"
                )));
            }
            levels.extend(start..=end);
        } else {
            let lv: u32 = part
                .parse()
                .map_err(|_| ErrorObject::bad_args(format!("invalid --levels value {part:?}")))?;
            if lv == 0 || lv > 40 {
                return Err(ErrorObject::bad_args(format!(
                    "--levels value {lv} must be within 1..=40"
                )));
            }
            levels.push(lv);
        }
    }
    levels.sort_unstable();
    levels.dedup();
    if levels.is_empty() {
        return Err(ErrorObject::bad_args("empty --levels specification"));
    }
    Ok(levels)
}

/// Resolve a gem or granted effect from user input (exact name, base name, effect id, or
/// deterministic case-insensitive substring match).
fn resolve_gem_and_effect<'a>(
    cat: &'a SkillCatalog,
    query: &str,
) -> Result<(Option<&'a GemData>, &'a GrantedEffect), ErrorObject> {
    let q = query.trim();
    if q.is_empty() {
        return Err(ErrorObject::bad_args("gem name cannot be empty"));
    }
    if let Some(gem) = cat
        .gem_for_display_name(q)
        .or_else(|| cat.gem_by_name(q))
        .or_else(|| cat.gem(q))
        .or_else(|| cat.gem_by_variant(q))
    {
        if let Some(eff) = cat.effect(&gem.granted_effect_id) {
            return Ok((Some(gem), eff));
        }
    }
    if let Some(eff) = cat.effect(q) {
        return Ok((cat.gem_for_effect(&eff.id), eff));
    }
    let ql = q.to_ascii_lowercase();
    let mut matches: Vec<&GemData> = cat
        .gems
        .values()
        .filter(|g| !g.has_tag("legacy") && g.name.to_ascii_lowercase().contains(&ql))
        .collect();
    matches.sort_by(|a, b| {
        let ap = a.name.to_ascii_lowercase().starts_with(&ql);
        let bp = b.name.to_ascii_lowercase().starts_with(&ql);
        bp.cmp(&ap)
            .then(a.name.len().cmp(&b.name.len()))
            .then(a.name.cmp(&b.name))
    });
    if let Some(gem) = matches.first() {
        if let Some(eff) = cat.effect(&gem.granted_effect_id) {
            return Ok((Some(gem), eff));
        }
    }
    Err(ErrorObject::not_found(format!("no gem or skill matching {q:?}")))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Extract total base spell damage `(min, max, avg)` from interpolated instance stats.
fn spell_damage_from_stats(stats: &BTreeMap<String, f64>) -> Option<(f64, f64, f64)> {
    const PAIRS: [(&str, &str); 5] = [
        ("spell_minimum_base_physical_damage", "spell_maximum_base_physical_damage"),
        ("spell_minimum_base_fire_damage", "spell_maximum_base_fire_damage"),
        ("spell_minimum_base_cold_damage", "spell_maximum_base_cold_damage"),
        ("spell_minimum_base_lightning_damage", "spell_maximum_base_lightning_damage"),
        ("spell_minimum_base_chaos_damage", "spell_maximum_base_chaos_damage"),
    ];
    let mut min_sum = 0.0;
    let mut max_sum = 0.0;
    let mut found = false;
    for (kmin, kmax) in PAIRS {
        if let (Some(&lo), Some(&hi)) = (stats.get(kmin), stats.get(kmax)) {
            if lo > 0.0 || hi > 0.0 {
                min_sum += lo;
                max_sum += hi;
                found = true;
            }
        }
    }
    if found {
        Some((round2(min_sum), round2(max_sum), round2((min_sum + max_sum) * 0.5)))
    } else {
        None
    }
}

/// Evaluate one level row of `eff` at `level` and `quality`.
pub fn eval_gem_level(cat: &SkillCatalog, eff: &GrantedEffect, level: u32, quality: f64) -> Option<GemLevelRow> {
    let row = eff.level(level)?;
    let set = eff.stat_sets.first();
    let set_row = set.and_then(|s| s.levels.get(&level));
    let raw_mult = set_row
        .and_then(|sr| sr.extra.get("baseMultiplier").copied())
        .or_else(|| row.get("baseMultiplier"));
    let attack_mult = raw_mult.map(|m| round2(m * 100.0));
    let attack_speed_mult = set_row
        .and_then(|sr| sr.extra.get("attackSpeedMultiplier").copied())
        .or_else(|| row.get("attackSpeedMultiplier"))
        .map(round2);
    let crit_chance = set_row
        .and_then(|sr| sr.extra.get("critChance").copied())
        .or_else(|| row.get("critChance"))
        .map(round2);
    let cooldown = row.get("cooldown").map(round2);
    let damage_effectiveness = row.get("damageEffectiveness").map(round2);
    let spirit_reservation = row.get("spiritReservationFlat").filter(|&v| v > 0.0).map(round2);
    let mana_cost = row.cost.get("Mana").copied().map(round2);
    let costs: BTreeMap<String, f64> = row.cost.iter().map(|(k, &v)| (k.clone(), round2(v))).collect();

    let mut stats_map: BTreeMap<String, f64> = BTreeMap::new();
    if let Some(s) = set {
        let tbl = build_instance_stats(
            cat,
            eff,
            s,
            InstanceInput {
                level,
                quality,
                actor_level: None,
                include_alt_quality: false,
            },
        );
        for (k, v) in &tbl.entries {
            if v.is_finite() {
                stats_map.insert(k.to_owned(), round2(*v));
            }
        }
    }
    let spell_dmg = spell_damage_from_stats(&stats_map);

    Some(GemLevelRow {
        level,
        level_req: round2(row.level_requirement),
        mana_cost,
        costs,
        spirit_reservation,
        attack_mult,
        attack_speed_mult,
        crit_chance,
        cooldown,
        damage_effectiveness,
        spell_dmg_min: spell_dmg.map(|x| x.0),
        spell_dmg_max: spell_dmg.map(|x| x.1),
        spell_dmg_avg: spell_dmg.map(|x| x.2),
        stats: stats_map,
    })
}

impl Engine {
    /// Pure-Rust 1–40 Gem Scaling Table (`pob2 gem-table <GEM> [--levels 1-40]`).
    pub fn gem_table(&self, p: &GemTableParams) -> Result<Value, ErrorObject> {
        let levels = parse_level_spec(p.levels.as_deref())?;
        let quality = p.quality.unwrap_or(0.0).clamp(0.0, 100.0);
        let c = self.calc()?;
        let cat = c.catalog(&self.pack)?;
        let (gem, eff) = resolve_gem_and_effect(&cat, &p.gem)?;
        let mut rows = Vec::with_capacity(levels.len());
        for lv in levels {
            if let Some(r) = eval_gem_level(&cat, eff, lv, quality) {
                rows.push(r);
            }
        }
        Ok(json!({
            "schema": SCHEMA,
            "pack_hash": self.pack.pack_hash(),
            "name": gem.map(|g| g.name.as_str()).unwrap_or(&eff.name),
            "gem_id": gem.map(|g| g.id.as_str()),
            "effect_id": eff.id,
            "support": eff.support,
            "cast_time": eff.cast_time,
            "natural_max_level": gem.map(|g| g.natural_max_level),
            "max_available_level": eff.level_border(),
            "quality": quality,
            "tags": gem.map(|g| g.tags.clone()).unwrap_or_default(),
            "rows": rows,
            "diagnostics": [],
        }))
    }

    /// Pure-Rust Cross-Gem Ranking (`pob2 rank-gems --level 20 --metric attack_mult|spell_dmg|mana|spirit [--limit N]`).
    pub fn rank_gems(&self, p: &RankGemsParams) -> Result<Value, ErrorObject> {
        let level = p.level.unwrap_or(20);
        if level == 0 || level > 40 {
            return Err(ErrorObject::bad_args(format!("--level must be in 1..=40, got {level}")));
        }
        let metric = p.metric.as_deref().unwrap_or("attack_mult").trim().to_ascii_lowercase();
        if !RANK_GEM_METRICS.contains(&metric.as_str()) {
            return Err(ErrorObject::bad_args(format!(
                "--metric must be one of {}, got {metric:?}",
                RANK_GEM_METRICS.join(", ")
            )));
        }
        let limit = p.limit.unwrap_or(25) as usize;
        let include_supports = p.include_supports.unwrap_or(false);
        let c = self.calc()?;
        let cat = c.catalog(&self.pack)?;

        let mut scored: Vec<RankedGemRow> = Vec::new();
        for gem in cat.gems.values() {
            if gem.has_tag("legacy") || (!include_supports && gem.support) {
                continue;
            }
            let name_up = gem.name.trim().to_ascii_uppercase();
            if name_up.starts_with("DNT ")
                || name_up.starts_with("DNT-")
                || name_up.contains("[DNT]")
                || name_up.contains("[UNUSED]")
            {
                continue;
            }
            let Some(eff) = cat.effect(&gem.granted_effect_id) else {
                continue;
            };
            if eff.hidden || eff.legacy || (!include_supports && eff.support) {
                continue;
            }
            let Some(row) = eval_gem_level(&cat, eff, level, 0.0) else {
                continue;
            };
            let val = match metric.as_str() {
                "attack_mult" => row.attack_mult,
                "spell_dmg" => row.spell_dmg_avg,
                "mana" => row.mana_cost,
                "spirit" => row.spirit_reservation,
                _ => None,
            };
            let Some(value) = val.filter(|&v| v > 0.0) else {
                continue;
            };
            scored.push(RankedGemRow {
                rank: 0,
                name: gem.name.clone(),
                gem_id: gem.id.clone(),
                effect_id: eff.id.clone(),
                level,
                metric: metric.clone(),
                value,
                mana_cost: row.mana_cost,
                spirit_reservation: row.spirit_reservation,
                attack_mult: row.attack_mult,
                spell_dmg_avg: row.spell_dmg_avg,
                crit_chance: row.crit_chance,
                tags: gem.tags.clone(),
            });
        }
        scored.sort_by(|a, b| {
            b.value
                .total_cmp(&a.value)
                .then(a.name.cmp(&b.name))
                .then(a.gem_id.cmp(&b.gem_id))
        });
        let total = scored.len();
        if limit > 0 {
            scored.truncate(limit);
        }
        for (i, r) in scored.iter_mut().enumerate() {
            r.rank = i + 1;
        }
        Ok(json!({
            "schema": SCHEMA,
            "pack_hash": self.pack.pack_hash(),
            "level": level,
            "metric": metric,
            "total_matched": total,
            "rows": scored,
            "diagnostics": [],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineOptions};
    use std::path::Path;
    use std::sync::Arc;

    #[test]
    fn parse_level_spec_validates_ranges_and_lists() {
        assert_eq!(parse_level_spec(None).unwrap().len(), 40);
        assert_eq!(parse_level_spec(Some("1-5")).unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(parse_level_spec(Some("20,1,20,30")).unwrap(), vec![1, 20, 30]);
        assert!(parse_level_spec(Some("0-10")).is_err());
        assert!(parse_level_spec(Some("1-41")).is_err());
        assert!(parse_level_spec(Some("25-20")).is_err());
    }

    #[test]
    fn gem_table_and_rank_gems_work_on_1_0_pack() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        if !pack_path.is_file() {
            return;
        }
        let pack = Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let eng = Engine::new(
            pack,
            EngineOptions {
                rules_dir: Some(root.join("packs")),
                ..Default::default()
            },
        );
        let gt = eng
            .gem_table(&GemTableParams {
                gem: "Spark".into(),
                levels: Some("1-30".into()),
                quality: None,
            })
            .unwrap();
        let rows = gt["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 30, "expected 30 levels for Spark");
        let dmg_1 = rows[0]["spell_dmg_avg"].as_f64().unwrap_or(0.0);
        let dmg_20 = rows[19]["spell_dmg_avg"].as_f64().unwrap_or(0.0);
        assert!(dmg_20 > dmg_1 && dmg_1 > 0.0, "Spark spell dmg should scale with level: L1={dmg_1}, L20={dmg_20}");

        for metric in RANK_GEM_METRICS {
            let rk = eng
                .rank_gems(&RankGemsParams {
                    level: Some(20),
                    metric: Some(metric.into()),
                    limit: Some(10),
                    include_supports: None,
                })
                .unwrap();
            let rrows = rk["rows"].as_array().unwrap();
            assert!(!rrows.is_empty(), "rank_gems metric={metric} returned no rows");
            for pair in rrows.windows(2) {
                assert!(
                    pair[0]["value"].as_f64().unwrap() >= pair[1]["value"].as_f64().unwrap(),
                    "rank_gems metric={metric} not sorted descending"
                );
            }
        }
    }
}
