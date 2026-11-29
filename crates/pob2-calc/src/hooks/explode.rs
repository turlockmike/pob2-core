//! Explosion `preDamageFunc` hooks (CAP-08 §6.3, CAP-07 §4.4): on-kill monster explosions,
//! Minion Instability and Doedre's Undoing's Dark Consequences.

use std::collections::BTreeMap;

use pob2_mods::lit::Lit;
use pob2_mods::{ListPayload, Mod, ModKind, ModValue, QueryConfig};

use crate::offence::Off;

/// Pack hook id of Doedre's Undoing's Dark Consequences (`ChaosFrogExplosionPlayer`).
pub const DARK_CONSEQUENCES_HOOK: &str = "skills:skills.ChaosFrogExplosionPlayer.preDamageFunc";

/// PoE2 0.5.5 (Dark Consequences, granted by Doedre's Undoing): "Explodes a Witchtoad to deal
/// spell damage in an area."
///
/// `ChaosFrogExplosionPlayer.preDamageFunc` (Doedre's Undoing → Dark Consequences): with
/// `interval = Σ BASE ToadSpawnInterval` (the support's `doedre_cursed_ground_toad_spawn_interval_ms`
/// buff), `skillData.hitTimeMultiplier = interval / 1000`; an interval of 0 (inactive support)
/// sets `hitTimeMultiplier = math.huge` and adds the `DealNoDamage` flag (source
/// `Doedre's Undoing`), so neither hits nor ailments deal damage.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn dark_consequences_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let interval = off.sum(ModKind::Base, &scfg, &["ToadSpawnInterval"]);
    if interval == 0.0 {
        off.data.insert("hitTimeMultiplier".into(), f64::INFINITY);
        off.new_mod(Mod::flag("DealNoDamage"), "Doedre's Undoing");
    } else {
        off.data.insert("hitTimeMultiplier".into(), interval / 1000.0);
    }
}

/// PoE2 0.5.5 (Minion Instability): minions explode on reaching Low Life, dealing Fire damage
/// equal to a share of their maximum Life.
///
/// `MinionInstability.preDamageFunc`: `FireBonusMin = FireBonusMax = output.Life ×
/// skillData.selfFireExplosionLifeMultiplier`.
// @spec CAP-07#4.4, CAP-06#4.1, CAP-08#6.3
pub fn minion_instability_pre_damage(off: &mut Off<'_, '_>) {
    let life = off.env.output.num("Life");
    let mult = off.sd("selfFireExplosionLifeMultiplier").unwrap_or(0.0);
    let base = life * mult;
    off.data.insert("FireBonusMin".into(), base);
    off.data.insert("FireBonusMax".into(), base);
}

/// PoE2 0.5.5 (On Kill Monster Explosion): enemies killed explode, dealing a percentage of their
/// maximum Life as damage of the listed type.
///
/// Extract `(type, amount, value)` from a `LIST ExplodeMod` custom payload.
// @spec CAP-08#6.3, CAP-06#4.1
fn parse_explode_payload(v: &ModValue) -> Option<(String, f64, f64)> {
    let ModValue::List(ListPayload::Custom(t)) = v else {
        return None;
    };
    let ty = match t.get("type") {
        Some(Lit::Str(s)) => s.clone(),
        _ => return None,
    };
    let amount = match t.get("amount") {
        Some(Lit::Num(n)) => *n,
        _ => return None,
    };
    let value = match t.get("value") {
        Some(Lit::Num(n)) => *n,
        _ => 100.0,
    };
    Some((ty, amount, value))
}

/// `EnemyExplode.preDamageFunc` (On Kill Monster Explosion, `other.lua:21146-21195`):
/// populates `<Type>EffectiveExplodePercentage` in `skillData` and `output.ExplodeChance`
/// from `LIST ExplodeMod` entries, supporting single-source (`statSet.index != 3`),
/// guaranteed-chance (`statSet.index == 2`), and all-sources-combined (`statSet.index == 3`).
// @spec CAP-08#6.3, CAP-06#4.1
pub fn enemy_explode_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let mut explode_chance: f64 = 0.0;
    let stat_set_index = off.skill.stat_set_index;
    let q = QueryConfig {
        flags: scfg.flags,
        keyword_flags: scfg.keyword_flags,
        skill_name: Some(scfg.skill_name.as_str()),
        skill_id: Some(scfg.skill_id.as_str()),
        skill_types: &scfg.skill_types,
        skill_cond: Some(&scfg.skill_cond),
        skill_part: scfg.skill_part,
        skill_dist: scfg.skill_dist,
        slot_name: scfg.slot_name.as_deref(),
        actors: crate::offence::Off::actors(off.env),
        ..QueryConfig::new()
    };

    if stat_set_index != 3 {
        let rows: Vec<_> = off
            .skill
            .skill_mod_db
            .tabulate(Some(ModKind::List), &q, &["ExplodeMod"])
            .into_iter()
            .filter_map(|r| {
                let payload = parse_explode_payload(&r.value)?;
                Some((r.modifier.source_label.clone(), payload))
            })
            .collect();
        let wanted = off.skill.explode_source.as_deref();
        for (src, (ty, amount, value)) in rows {
            let matches_src = match wanted {
                Some(w) => src.as_deref() == Some(w),
                None => true,
            };
            if matches_src {
                if ty == "RandomElement" {
                    off.data.insert("FireEffectiveExplodePercentage".into(), amount / 3.0);
                    off.data.insert("ColdEffectiveExplodePercentage".into(), amount / 3.0);
                    off.data.insert("LightningEffectiveExplodePercentage".into(), amount / 3.0);
                } else {
                    off.data.insert(format!("{ty}EffectiveExplodePercentage"), amount);
                }
                explode_chance = if stat_set_index == 2 { 1.0 } else { value / 100.0 };
                if wanted.is_none() {
                    break;
                }
            }
        }
    } else {
        let list: Vec<(String, f64, f64)> = off
            .skill
            .skill_mod_db
            .list(&q, &["ExplodeMod"])
            .into_iter()
            .filter_map(|v| parse_explode_payload(&v))
            .collect();
        let mut by_type: BTreeMap<String, BTreeMap<u64, (f64, f64)>> = BTreeMap::new();
        for (ty, amount, value) in list {
            let entry = by_type.entry(ty).or_default().entry(amount.to_bits()).or_insert((amount, 0.0));
            entry.1 += value / 100.0;
        }
        for (ty, amounts) in by_type {
            let mut phys_explode_chance: f64 = 0.0;
            for (amount, chance) in amounts.values().copied() {
                let amount_x_chance = amount * chance;
                if ty == "RandomElement" {
                    for e in ["Fire", "Cold", "Lightning"] {
                        let k = format!("{e}EffectiveExplodePercentage");
                        let cur = off.data.get(&k).copied().unwrap_or(0.0);
                        off.data.insert(k, cur + amount_x_chance / 3.0);
                    }
                } else {
                    let k = format!("{ty}EffectiveExplodePercentage");
                    let cur = off.data.get(&k).copied().unwrap_or(0.0);
                    off.data.insert(k, cur + amount_x_chance);
                }
                if ty == "Physical" {
                    phys_explode_chance = 1.0 - ((1.0 - phys_explode_chance) * (1.0 - chance));
                }
                explode_chance = 1.0 - ((1.0 - explode_chance) * (1.0 - chance));
            }
            if ty == "Physical" && phys_explode_chance != 0.0 {
                off.new_mod(
                    Mod::num("CalcArmourAsThoughDealing", ModKind::More, 100.0 / phys_explode_chance.min(1.0) - 100.0),
                    "EnemyExplode",
                );
            }
        }
    }
    off.o[0].set("ExplodeChance", (explode_chance * 100.0).min(100.0));
}
