//! Skill stat sets (`GrantedEffectStatSets` + `GrantedEffectStatSetsPerLevel`) as pack JSON.
//!
//! A skill's first stat set is its base. Every further set (Fireball's Explosion, a slam's
//! Aftershock) only stores what it adds, so it is merged onto the base set: base stats first,
//! minus the set's `RemoveStats`, then its own.

use crate::datc64::Dat64Table;
use serde_json::{json, Map, Value as J};
use std::collections::HashMap;

/// With more levels than this the rows carry resolved values; the few-level rows of minion skills
/// keep their effectiveness interpolation.
const MAX_INTERPOLATED_LEVELS: usize = 5;

/// The tables a stat set is read from.
pub(super) struct StatSetTables<'a> {
    pub sets: &'a Dat64Table,
    pub per_level: &'a Dat64Table,
    pub stats: &'a Dat64Table,
    pub labels: &'a Dat64Table,
    /// `GrantedEffectStatSets` row -> its per-level rows.
    pub rows_by_set: &'a HashMap<usize, Vec<usize>>,
    /// `EffectivenessCostConstants.Value` by row.
    pub effectiveness: &'a [f64],
}

/// One `GrantedEffectStatSetsPerLevel` row.
#[derive(Clone, Default)]
struct LevelRow {
    gem_level: i32,
    actor_level: f64,
    crit: i32,
    offhand_crit: i32,
    base_multiplier: i32,
    /// Stat ID, value, interpolation kind; float stats first, then the additional stats.
    floats: Vec<(String, f64, u32)>,
    additional: Vec<(String, f64)>,
    flags: Vec<String>,
}

/// One `GrantedEffectStatSets` row.
#[derive(Clone, Default)]
struct SetRow {
    base_effectiveness: f64,
    incremental: f64,
    damage_incremental: f64,
    implicit: Vec<String>,
    constants: Vec<(String, f64)>,
    levels: Vec<LevelRow>,
}

impl StatSetTables<'_> {
    fn stat_ids(&self, table: &Dat64Table, row: usize, column: &str) -> Vec<String> {
        table.get_key_list(row, column).into_iter().filter(|&s| s < self.stats.row_count).map(|s| self.stats.get_str(s, "Id")).collect()
    }

    fn level(&self, row: usize, resolved: bool) -> LevelRow {
        let t = self.per_level;
        let base_resolved = t.get_i32_list(row, "BaseResolvedValues");
        let raw = t.get_f32_list(row, "FloatStatsValues");
        let bases = t.get_key_list(row, "InterpolationBases");
        let kinds = t.get_i32_list(row, "StatInterpolations");
        let floats = self.stat_ids(t, row, "FloatStats").into_iter().enumerate();
        let floats = floats.map(|(i, id)| {
            if resolved {
                return (id, f64::from(base_resolved.get(i).copied().unwrap_or(0)), 1);
            }
            let base = bases.get(i).and_then(|&b| self.effectiveness.get(b)).copied().unwrap_or(1.0).max(0.00001);
            (id, f64::from(raw.get(i).copied().unwrap_or(0.0)) / base, kinds.get(i).copied().unwrap_or(1).max(0) as u32)
        });
        let values = t.get_i32_list(row, "AdditionalStatsValues");
        let additional = self.stat_ids(t, row, "AdditionalStats").into_iter().enumerate();
        LevelRow {
            gem_level: t.get_i32(row, "GemLevel"),
            actor_level: f64::from(t.get_f32(row, "ActorLevel")),
            crit: t.get_i32(row, "AttackCritChance"),
            offhand_crit: t.get_i32(row, "OffhandCritChance"),
            base_multiplier: t.get_i32(row, "BaseMultiplier"),
            floats: floats.collect(),
            additional: additional.map(|(i, id)| (id, f64::from(values.get(i).copied().unwrap_or(0)))).collect(),
            flags: self.stat_ids(t, row, "AdditionalBooleanStats"),
        }
    }

    fn set(&self, row: usize) -> SetRow {
        let t = self.sets;
        let values = t.get_i32_list(row, "ConstantStatsValues");
        let mut rows = self.rows_by_set.get(&row).cloned().unwrap_or_default();
        rows.sort_by_key(|&r| self.per_level.get_i32(r, "GemLevel"));
        let resolved = rows.len() > MAX_INTERPOLATED_LEVELS;
        SetRow {
            base_effectiveness: f64::from(t.get_f32(row, "BaseEffectiveness")),
            incremental: f64::from(t.get_f32(row, "IncrementalEffectiveness")),
            damage_incremental: f64::from(t.get_f32(row, "DamageIncrementalEffectiveness")),
            implicit: self.stat_ids(t, row, "ImplicitStats"),
            constants: self.stat_ids(t, row, "ConstantStats").into_iter().enumerate().map(|(i, id)| (id, f64::from(values.get(i).copied().unwrap_or(0)))).collect(),
            levels: rows.into_iter().map(|r| self.level(r, resolved)).filter(|l| l.gem_level > 0).collect(),
        }
    }

    /// Pack JSON of the stat set at `row`; `base` is the skill's first set when this is a later one.
    pub fn json(&self, row: usize, base: Option<usize>, skill_name: &str) -> J {
        let label = self
            .sets
            .get_key(row, "LabelType")
            .filter(|&l| l < self.labels.row_count)
            .map(|l| crate::diff::strip_ggg_markup(&self.labels.get_str(l, "Label")))
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| skill_name.to_string());
        merge(&self.set(row), base.map(|b| self.set(b)).as_ref(), &self.stat_ids(self.sets, row, "RemoveStats"), &label)
    }
}

/// Remove the first `id` from `list`; true when it was there.
fn take(list: &mut Vec<String>, id: &str) -> bool {
    list.iter().position(|x| x == id).map(|p| list.remove(p)).is_some()
}

/// Stat values by position. A stat can be listed twice (once from the base set), so a position is
/// a stat ID and its occurrence within the level.
#[derive(Default)]
struct Positions {
    order: Vec<String>,
    index: HashMap<(String, usize), usize>,
}

impl Positions {
    fn of(&mut self, id: &str, seen: &mut HashMap<String, usize>) -> usize {
        let n = seen.entry(id.to_string()).or_default();
        let next = self.order.len();
        let pos = *self.index.entry((id.to_string(), *n)).or_insert(next);
        *n += 1;
        if pos == next {
            self.order.push(id.to_string());
        }
        pos
    }
}

fn merge(own: &SetRow, base: Option<&SetRow>, remove_stats: &[String], label: &str) -> J {
    let empty = SetRow::default();
    let inherited = base.unwrap_or(&empty);
    let inherit = |v: f64, unset: f64, from: fn(&SetRow) -> f64| if v == unset { base.map_or(v, from) } else { v };

    let mut remove = remove_stats.to_vec();
    let mut pos = Positions::default();
    let mut flags: Vec<String> = Vec::new();
    /// The stat values with their interpolation kind, further level fields, and the gem level.
    type ResolvedLevel = (Vec<Option<(f64, u32)>>, Map<String, J>, i32);
    let mut rows: Vec<ResolvedLevel> = Vec::new();
    for (i, lvl) in own.levels.iter().enumerate() {
        let none = LevelRow::default();
        let b = inherited.levels.get(i).unwrap_or(&none);
        // Only what the base set grants can be removed.
        let in_base = |id: &String| {
            inherited.implicit.contains(id) || inherited.constants.iter().any(|c| &c.0 == id) || b.floats.iter().any(|f| &f.0 == id) || b.additional.iter().any(|a| &a.0 == id)
        };
        remove.retain(in_base);
        let mut removing = remove.clone();
        let mut seen = HashMap::new();
        let mut values: Vec<Option<(f64, u32)>> = Vec::new();
        let floats = b.floats.iter().chain(&lvl.floats).map(|(id, v, k)| (id, *v, *k));
        let additional = b.additional.iter().chain(&lvl.additional).map(|(id, v)| (id, *v, 1));
        for (id, v, kind) in floats.chain(additional) {
            let v = if take(&mut removing, id) { 0.0 } else { v };
            let p = pos.of(id, &mut seen);
            if values.len() <= p {
                values.resize(p + 1, None);
            }
            values[p] = Some((v, kind));
        }
        for id in &lvl.flags {
            if !take(&mut removing, id) && !flags.contains(id) {
                flags.push(id.clone());
            }
        }
        let mut extra = Map::new();
        if lvl.actor_level > 0.0 {
            extra.insert("actorLevel".into(), json!(lvl.actor_level));
        }
        // The first set's critical hit chance and damage multiplier are on the skill's own levels.
        if base.is_some() {
            for (own_crit, base_crit) in [(lvl.crit, b.crit), (lvl.offhand_crit, b.offhand_crit)] {
                if own_crit != 0 {
                    extra.insert("critChance".into(), json!(f64::from(base_crit + own_crit) / 100.0));
                }
            }
            if lvl.base_multiplier != 0 {
                extra.insert("baseMultiplier".into(), json!(f64::from(lvl.base_multiplier + 10000) / 10000.0));
            }
        }
        rows.push((values, extra, lvl.gem_level));
    }

    let explicit = pos.order.len();
    let mut stats = pos.order;
    stats.extend(flags.into_iter().filter(|f| !stats.contains(f)).collect::<Vec<_>>());
    let mut constants: Vec<(String, f64)> = Vec::new();
    let mut implicit: Vec<&String> = Vec::new();
    for id in inherited.implicit.iter().chain(&own.implicit) {
        if take(&mut remove, id) || implicit.contains(&id) {
            continue;
        }
        implicit.push(id);
        match stats.iter().position(|s| s == id) {
            None => stats.push(id.clone()),
            // A level value would replace the implicit 1, so that becomes a constant.
            Some(p) if p < explicit => constants.push((id.clone(), 1.0)),
            Some(_) => {}
        }
    }
    for (id, v) in inherited.constants.iter().chain(&own.constants) {
        if !take(&mut remove, id) {
            constants.push((id.clone(), *v));
        }
    }

    let mut levels = Map::new();
    for (values, mut level, gem_level) in rows {
        // A level without a value for a stat other levels have grants 0 of it.
        let filled: Vec<(f64, u32)> = (0..explicit).map(|p| values.get(p).copied().flatten().unwrap_or((0.0, 1))).collect();
        for (p, (v, _)) in filled.iter().enumerate() {
            level.insert((p + 1).to_string(), json!(v));
        }
        level.insert("statInterpolation".into(), json!(filled.iter().map(|f| f.1).collect::<Vec<_>>()));
        levels.insert(gem_level.to_string(), J::Object(level));
    }
    json!({
        "label": label,
        "baseEffectiveness": inherit(own.base_effectiveness, 1.0, |b| b.base_effectiveness),
        "incrementalEffectiveness": inherit(own.incremental, 0.0, |b| b.incremental),
        "damageIncrementalEffectiveness": inherit(own.damage_incremental, 0.0, |b| b.damage_incremental),
        "constantStats": constants,
        "stats": stats,
        "levels": levels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(floats: &[(&str, f64)], flags: &[&str]) -> LevelRow {
        LevelRow {
            gem_level: 1,
            actor_level: 1.0,
            floats: floats.iter().map(|&(id, v)| (id.to_string(), v, 1)).collect(),
            flags: flags.iter().map(|f| f.to_string()).collect(),
            ..LevelRow::default()
        }
    }

    #[test]
    fn a_later_set_inherits_the_base_set_minus_its_removed_stats() {
        let base = SetRow {
            base_effectiveness: 2.5,
            incremental: 0.1,
            implicit: vec!["is_projectile".into()],
            constants: vec![("speed".into(), -70.0)],
            levels: vec![LevelRow { crit: 700, ..level(&[("min_fire", 9.0), ("max_fire", 13.0)], &[]) }],
            ..SetRow::default()
        };
        let own = SetRow {
            base_effectiveness: 1.0,
            constants: vec![("radius".into(), 17.0)],
            levels: vec![LevelRow { crit: 300, ..level(&[("max_fire", 4.0)], &["is_area"]) }],
            ..SetRow::default()
        };
        let j = merge(&own, Some(&base), &["speed".into(), "min_fire".into(), "not_in_base".into()], "Explosion");
        assert_eq!(j["stats"], json!(["min_fire", "max_fire", "max_fire", "is_area", "is_projectile"]));
        assert_eq!(j["constantStats"], json!([["radius", 17.0]]));
        assert_eq!((&j["baseEffectiveness"], &j["incrementalEffectiveness"]), (&json!(2.5), &json!(0.1)));
        let l = &j["levels"]["1"];
        assert_eq!((&l["1"], &l["2"], &l["3"]), (&json!(0.0), &json!(13.0), &json!(4.0)), "a removed stat grants 0; the set's own value adds to the base's");
        assert_eq!(l["critChance"], json!(10.0));
    }

    #[test]
    fn a_stat_missing_from_a_level_grants_nothing_there() {
        let mut second = level(&[("a", 2.0), ("late", 5.0)], &[]);
        second.gem_level = 2;
        let j = merge(&SetRow { levels: vec![level(&[("a", 1.0)], &[]), second], ..SetRow::default() }, None, &[], "");
        assert_eq!((&j["levels"]["1"]["2"], &j["levels"]["2"]["2"]), (&json!(0.0), &json!(5.0)));
    }
}
