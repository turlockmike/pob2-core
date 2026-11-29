//! Natively ported skill behavior hooks (docs/specs/CAP-06 §4.1, §8; CAP-08 §6.3): the Lua
//! closures a granted effect carries (`preDamageFunc`, …) re-implemented in Rust and registered
//! by pack hook id. [`crate::gem::SkillCatalog::hook_implemented`] consults [`is_native`], so a
//! registered hook raises neither `skill.unsupported_hook` nor `calc.unsupported_hook`;
//! [`crate::offence`] runs it at the same point of `calcs.offence` as `runSkillFunc(kind)`.

use std::collections::BTreeMap;

use pob2_mods::lit::Lit;
use pob2_mods::{ListPayload, Mod, ModKind, ModValue, QueryConfig};

use crate::offence::Off;

/// A ported hook: `grantedEffect[kind](activeSkill, output)` over the offence state.
pub type HookFn = for<'r, 'a> fn(&mut Off<'r, 'a>);

/// Pack hook id → native implementation (16/16 `preDamageFunc` hooks natively ported).
const NATIVE_HOOKS: &[(&str, HookFn)] = &[
    ("skills:skills.BonestormPlayer.preDamageFunc", bonestorm_pre_damage),
    (crate::infernal_legion::PRE_DAMAGE_HOOK, crate::infernal_legion::pre_damage),
    (DARK_CONSEQUENCES_HOOK, dark_consequences_pre_damage),
    ("skills:skills.DetonatingArrowPlayer.preDamageFunc", detonating_arrow_pre_damage),
    ("skills:skills.EnemyExplode.preDamageFunc", enemy_explode_pre_damage),
    ("skills:skills.FlameblastPlayer.preDamageFunc", flameblast_pre_damage),
    ("skills:skills.FlickerStrikePlayer.preDamageFunc", flicker_strike_pre_damage),
    ("skills:skills.GatheringStormPlayer.preDamageFunc", channel_percent_of_attack_time_pre_damage),
    ("skills:skills.IncineratePlayer.preDamageFunc", incinerate_pre_damage),
    ("skills:skills.MinionInstability.preDamageFunc", minion_instability_pre_damage),
    ("skills:skills.PerfectStrikePlayer.preDamageFunc", channel_percent_of_attack_time_pre_damage),
    ("skills:skills.PlasmaBlastPlayer.preDamageFunc", plasma_blast_pre_damage),
    ("skills:skills.ShieldChargePlayer.preDamageFunc", shield_charge_pre_damage),
    ("skills:skills.SnipePlayer.preDamageFunc", channel_percent_of_attack_time_pre_damage),
    ("skills:skills.SuperchargedSlamPlayer.preDamageFunc", supercharged_slam_pre_damage),
    ("skills:skills.TemperWeaponPlayer.preDamageFunc", temper_weapon_pre_damage),
];

/// Pack hook id of Doedre's Undoing's Dark Consequences (`ChaosFrogExplosionPlayer`).
pub const DARK_CONSEQUENCES_HOOK: &str = "skills:skills.ChaosFrogExplosionPlayer.preDamageFunc";

/// The native implementation registered for a pack hook id.
// @spec CAP-06#4.1, CAP-06#8
pub fn native(hook: &str) -> Option<HookFn> {
    NATIVE_HOOKS.iter().find(|(id, _)| *id == hook).map(|(_, f)| *f)
}

/// `true` when the engine implements `hook` natively.
// @spec CAP-06#4.1, CAP-06#8
pub fn is_native(hook: &str) -> bool {
    native(hook).is_some()
}

/// The Lua function kind of a pack hook id (`…​.preDamageFunc` → `preDamageFunc`).
// @spec CAP-06#4.1
pub fn kind(hook: &str) -> &str {
    hook.rsplit('.').next().unwrap_or(hook)
}

/// `BonestormPlayer.preDamageFunc`: with `stage = Σ BASE Multiplier:BonestormStage`,
/// `skillData.hitTimeMultiplier = skillData.channelTimeMultiplier = ceil(stage /
/// output.ProjectileCount)` and `skillData.dpsMultiplier = stage`. (Lua's `/ … or 1` binds to
/// the quotient, which is never nil, so the fallback is dead; a missing count reads as 1.)
// @spec CAP-08#6.3, CAP-06#4.1
pub fn bonestorm_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:BonestormStage"]);
    let proj = off.o[0].get("ProjectileCount").unwrap_or(1.0);
    let mult = libm::ceil(stage / proj);
    off.data.insert("hitTimeMultiplier".into(), mult);
    off.data.insert("channelTimeMultiplier".into(), mult);
    off.data.insert("dpsMultiplier".into(), stage);
}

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

/// `DetonatingArrowPlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier =
/// Σ BASE Multiplier:DetonatingArrowStage`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn detonating_arrow_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:DetonatingArrowStage"]);
    off.data.insert("hitTimeMultiplier".into(), stage);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

/// `FlameblastPlayer.preDamageFunc`: `channelTimeMultiplier = Σ BASE Multiplier:FlameblastStage`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn flameblast_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:FlameblastStage"]);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

/// `FlickerStrikePlayer.preDamageFunc`: `averageBurstHits = 1 + Σ BASE AdditionalFlickersPerPowerCharge`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn flicker_strike_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let strikes_per_charge = off.sum(ModKind::Base, &scfg, &["AdditionalFlickersPerPowerCharge"]);
    off.data.insert("averageBurstHits".into(), 1.0 + strikes_per_charge);
}

/// Shared `preDamageFunc` of `GatheringStormPlayer`, `PerfectStrikePlayer`, and `SnipePlayer`:
/// sets `hitTimeMultiplier = channelTimeMultiplier = skillData.channelPercentOfAttackTime`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn channel_percent_of_attack_time_pre_damage(off: &mut Off<'_, '_>) {
    if let Some(pct) = off.sd("channelPercentOfAttackTime") {
        off.data.insert("hitTimeMultiplier".into(), pct);
        off.data.insert("channelTimeMultiplier".into(), pct);
    }
}

/// `IncineratePlayer.preDamageFunc`: `channelTimeMultiplier = Σ BASE Multiplier:IncinerateStage`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn incinerate_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:IncinerateStage"]);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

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

/// `PlasmaBlastPlayer.preDamageFunc`: `channelTimeMultiplier = 1`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn plasma_blast_pre_damage(off: &mut Off<'_, '_>) {
    off.data.insert("channelTimeMultiplier".into(), 1.0);
}

/// `ShieldChargePlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier = 1`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn shield_charge_pre_damage(off: &mut Off<'_, '_>) {
    off.data.insert("hitTimeMultiplier".into(), 1.0);
    off.data.insert("channelTimeMultiplier".into(), 1.0);
}

/// `SuperchargedSlamPlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier =
/// Σ BASE Multiplier:SuperchargedSlamStage`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn supercharged_slam_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:SuperchargedSlamStage"]);
    off.data.insert("hitTimeMultiplier".into(), stage);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

/// `TemperWeaponPlayer.preDamageFunc` (Smith of Kitava):
/// `channelTimeMultiplier = Σ BASE Multiplier:TemperWeaponStage`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn temper_weapon_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:TemperWeaponStage"]);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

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
