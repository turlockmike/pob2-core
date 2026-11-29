//! Enemy armour/resistance/penetration mitigation, seals, random gains, totem/minion stats, durations, and cooldown setup.

use pob2_mods::round::{round, round0};
use pob2_mods::{Mod, ModKind, ModValue, QueryConfig};

use super::{is_elemental, OCfg, Off};
use crate::stat_keys::dmg_type_index;

const DMG_TAKEN_PAIR: [&[&str]; 5] = [
    &["DamageTaken", "PhysicalDamageTaken"],
    &["DamageTaken", "LightningDamageTaken"],
    &["DamageTaken", "ColdDamageTaken"],
    &["DamageTaken", "FireDamageTaken"],
    &["DamageTaken", "ChaosDamageTaken"],
];
const DMG_IGNORE_RES: [&[&str]; 5] = [
    &["IgnorePhysicalResistance"],
    &["IgnoreLightningResistance", "IgnoreElementalResistances"],
    &["IgnoreColdResistance", "IgnoreElementalResistances"],
    &["IgnoreFireResistance", "IgnoreElementalResistances"],
    &["IgnoreChaosResistance"],
];
const DMG_SELF_IGNORE_RES: [&str; 5] = [
    "SelfIgnorePhysicalResistance",
    "SelfIgnoreLightningResistance",
    "SelfIgnoreColdResistance",
    "SelfIgnoreFireResistance",
    "SelfIgnoreChaosResistance",
];
const DMG_PEN_NAMES: [&[&str]; 5] = [
    &[],
    &["LightningPenetration", "ElementalPenetration"],
    &["ColdPenetration", "ElementalPenetration"],
    &["FirePenetration", "ElementalPenetration"],
    &["ChaosPenetration"],
];
const DMG_PEN_MIN_NAMES: [&[&str]; 5] = [
    &[],
    &["LightningPenetrationMinimum", "ElementalPenetrationMinimum"],
    &["ColdPenetrationMinimum", "ElementalPenetrationMinimum"],
    &["FirePenetrationMinimum", "ElementalPenetrationMinimum"],
    &[],
];

/// `calcs.armourReductionF(armour, raw)` (negative armour mirrored).
// @spec CAP-08#6.3
pub fn armour_reduction_f(armour: f64, raw: f64, ratio: f64) -> f64 {
    if armour == 0.0 && raw == 0.0 {
        0.0
    } else if armour < 0.0 {
        let a = -armour;
        -(a / (a + raw * ratio) * 100.0)
    } else {
        armour / (armour + raw * ratio) * 100.0
    }
}

/// `calcHitResist(resist, minPen, pen, cannotElePenIgnore, ignoreNonNegativeEleRes)`.
// @spec CAP-08#6.3
pub fn calc_hit_resist(resist: f64, min_pen: f64, pen: f64, cannot_pen: bool, ignore_non_negative: bool) -> f64 {
    if !cannot_pen && ignore_non_negative && resist >= 0.0 {
        return 0.0;
    }
    if cannot_pen {
        resist
    } else if resist > min_pen {
        f64::max(resist - pen, min_pen)
    } else {
        resist
    }
}

// @spec CAP-08#6.3
pub(super) fn seal_repeat_penalty(off: &Off<'_, '_>, scfg: &OCfg) -> f64 {
    if off.flag_nil(&["HasSeals"]) && off.flag_nil(&["DamageSeal"]) && !off.flag_nil(&["NoRepeatBonuses"]) {
        off.calc_mod(scfg, &["SealRepeatPenalty"])
    } else {
        1.0
    }
}

/// The name of the gem granting `flag` (`getSkillNameFromFlag`: the first FLAG mod's
/// `Skill:<effect id>` source), else `Support`.
// @spec CAP-08#6.3
fn skill_name_from_flag(off: &Off<'_, '_>, flag: &str) -> String {
    let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
    let rows = off.skill.skill_mod_db.tabulate(Some(ModKind::Flag), &q, &[flag]);
    rows.first()
        .and_then(|r| r.modifier.source_label.as_deref())
        .and_then(|s| off.cat.effect(s.strip_prefix("Skill:").unwrap_or(s)))
        .map_or_else(|| "Support".to_string(), |e| e.name.clone())
}

/// Seals (`HasSeals`, Zarokh's Revolt / Unleash; CalcOffence.lua:1291): `SealCooldown`,
/// `SealMax`, `TimeMaxSeals`; a damage seal sets `AverageBurstHits = SealMax` and adds the
/// seal-repeat DPS MORE (or, with `UseMaxUnleash`, the max-seal crit / DPS and
/// `hitTimeOverride`); an area seal adds INC `AreaOfEffect`.
// @spec CAP-08#6.3
pub(super) fn seals(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.flag_nil(&["HasSeals"]) || off.flag_nil(&["NoRepeatBonuses"]) {
        return;
    }
    let cast_time = off.skill.effect.cast_time.unwrap_or(0.0);
    let total_cast_speed = 1.0 / cast_time * off.calc_mod(scfg, &["Speed"]);
    let cooldown = cast_time * off.sum(ModKind::Base, scfg, &["SealGainFrequency"]) / off.calc_mod(scfg, &["SealGainFrequency"]) / 100.0;
    let max = off.sum(ModKind::Base, scfg, &["SealCount"]);
    let time_max = cooldown * max;
    off.o[0].set("SealCooldown", cooldown);
    off.o[0].set("SealMax", max);
    off.o[0].set("TimeMaxSeals", time_max);
    let penalty = off.calc_mod(scfg, &["SealRepeatPenalty"]);
    let max_unleash = off.flag_nil(&["UseMaxUnleash"]);
    if off.flag_nil(&["DamageSeal"]) {
        off.o[0].set("AverageBurstHits", max);
    }
    if off.flag_nil(&["DamageSeal"]) && off.sd("hitTimeOverride").is_none() {
        let name = skill_name_from_flag(off, "DamageSeal");
        if max_unleash {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill.skill_mod_db.tabulate(Some(ModKind::Inc), &q, &["MaxSealCrit"]).into_iter().map(|r| r.modifier.clone()).collect()
            };
            for m in rows {
                let mut n = m;
                n.name = "CritChance".into();
                off.skill.skill_mod_db.add_mod(n);
            }
            off.new_mod(Mod::num("DPS", ModKind::More, max * penalty * 100.0), &name);
            // TODO(Phase 10 / CAP-12 oracle_bug): PoB2 `CalcOffence.lua` compares seconds
            // (`time_max`) with casts per second (`total_cast_speed * 1.1`); the PoE2-correct
            // term is seconds per cast (`1 / (total_cast_speed * 1.1)`). Kept verbatim for
            // oracle parity (no Phase 0..6 fixture sets UseMaxUnleash). Fixing it diverges from
            // PoB2 and must land with an `oracle_bug` entry in docs/divergences.json.
            off.data.insert("hitTimeOverride".into(), f64::max(time_max, total_cast_speed * 1.1));
        } else {
            off.new_mod(Mod::num("DPS", ModKind::More, round(1.0 / cooldown / (total_cast_speed * 1.1) * penalty * 100.0, 2)), &name);
        }
    }
    if off.flag_nil(&["AreaSeal"]) {
        let name = skill_name_from_flag(off, "AreaSeal");
        let area = (penalty - 1.0) * 100.0;
        if max_unleash {
            off.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, max * area), &name);
            // TODO(Phase 10 / CAP-12 oracle_bug): same seconds-vs-casts/s unit mismatch as above.
            off.data.insert("hitTimeOverride".into(), f64::max(time_max, total_cast_speed * 1.1));
        } else {
            off.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, round(1.0 / cooldown / total_cast_speed * area, 2)), &name);
        }
    }
}

/// `DamageGainAsRandom` / `PhysicalDamageGainAsRandom` / `PhysicalDamageConvertToRandom` /
/// `PhysicalDamageGainAsColdOrLightning` re-expressed per element (`physMode`, default AVERAGE).
// @spec CAP-08#6.3
pub(super) fn random_gains(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.sum(ModKind::Base, scfg, &["PhysicalDamageGainAsRandom", "PhysicalDamageConvertToRandom", "PhysicalDamageGainAsColdOrLightning", "DamageGainAsRandom"]) <= 0.0 {
        return;
    }
    off.flags.insert("randomPhys".into());
    let mode = off.config_str("physMode").unwrap_or_else(|| "AVERAGE".into());
    let rows = |off: &Off<'_, '_>, name: &str| -> Vec<(Mod, f64)> {
        bind_q!(q = scfg, Off::actors(off.env));
        off.skill.skill_mod_db.tabulate(Some(ModKind::Base), &q, &[name]).into_iter().map(|r| (r.modifier.clone(), r.value.as_f64().unwrap_or(0.0))).collect()
    };
    let add = |off: &mut Off<'_, '_>, m: &Mod, name: &str, v: f64| {
        let mut n = m.clone();
        n.name = name.to_string();
        n.kind = ModKind::Base;
        n.value = ModValue::Number(v);
        off.skill.skill_mod_db.add_mod(n);
    };
    for (prefix, src, div) in [("DamageGainAs", "DamageGainAsRandom", 3.0), ("PhysicalDamageGainAs", "PhysicalDamageGainAsRandom", 3.0), ("PhysicalDamageConvertTo", "PhysicalDamageConvertToRandom", 3.0)] {
        for (m, v) in rows(off, src) {
            match mode.as_str() {
                "AVERAGE" => {
                    for e in ["Fire", "Cold", "Lightning"] {
                        add(off, &m, &format!("{prefix}{e}"), v / div);
                    }
                }
                "FIRE" => add(off, &m, &format!("{prefix}Fire"), v),
                "COLD" => add(off, &m, &format!("{prefix}Cold"), v),
                "LIGHTNING" => add(off, &m, &format!("{prefix}Lightning"), v),
                _ => {}
            }
        }
    }
    for (m, v) in rows(off, "PhysicalDamageGainAsColdOrLightning") {
        match mode.as_str() {
            "AVERAGE" | "FIRE" => {
                add(off, &m, "PhysicalDamageGainAsCold", v / 2.0);
                add(off, &m, "PhysicalDamageGainAsLightning", v / 2.0);
            }
            "COLD" => add(off, &m, "PhysicalDamageGainAsCold", v),
            "LIGHTNING" => add(off, &m, "PhysicalDamageGainAsLightning", v),
            _ => {}
        }
    }
}

/// `getTotemBaseStats(activeSkill).skillLevel`: the summoning skill's level for `SummonsTotem`
/// / innate `UsedByTotem` skills, else the level of the first (non-superseded) support that adds
/// `UsedByTotem`.
// @spec CAP-07#4.1, CAP-06#6.5
fn totem_base(off: &Off<'_, '_>) -> (Option<u32>, Option<f64>) {
    let eff = off.skill.effect;
    let types = &off.cat.skill_types;
    if off.has_type("SummonsTotem") || (off.has_type("UsedByTotem") && types.has(&eff.skill_types, "UsedByTotem")) {
        return (Some(off.skill.level), eff.skill_totem_id);
    }
    let Some(used_by_totem) = types.id("UsedByTotem") else { return (None, None) };
    for s in off.skill.supports.iter().filter(|s| !s.superseded) {
        if let Some(se) = off.cat.effect(&s.effect_id).filter(|se| se.add_skill_types.contains(&used_by_totem)) {
            return (Some(s.level), se.skill_totem_id);
        }
    }
    (None, None)
}

/// Skill type stats of minion and totem skills (CalcOffence "Calculate skill type stats"):
/// `ActiveMinionLimit` / `SummonedMinionsPerCast` of a minion skill, and the totem placement,
/// limit, `TotemsSummoned`, `TotemLife` / ES / block / armour outputs of a totem skill
/// (`skillData.totemLevel = minionLevelTable[totem base level] or 1`, `skillTotemId` from the
/// effect, its totem base or the gem colour).
// @spec CAP-07#4.1, CAP-07#6.4, CAP-08#6.3
pub(super) fn minion_and_totem_stats(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.flag("minion") {
        let limit = off.skill.minion.as_deref().and_then(|id| off.cat.template(id)).and_then(|t| t.limit.clone());
        if let Some(limit) = limit {
            let val = |off: &Off<'_, '_>, name: &str| {
                let base = off.sum(ModKind::Base, scfg, &[name]);
                if base != 0.0 {
                    base * off.calc_mod(scfg, &[name])
                } else {
                    0.0
                }
            };
            let ov = off.env.override_num(&[&limit]);
            let v = ov.unwrap_or_else(|| val(off, &limit) + val(off, "ActiveMinionLimit"));
            off.o[0].set("ActiveMinionLimit", libm::floor(v));
        }
        let per_cast = {
            let base = off.sum(ModKind::Base, scfg, &["MinionPerCastCount"]);
            if base != 0.0 {
                libm::floor(base * off.calc_mod(scfg, &["MinionPerCastCount"]))
            } else {
                0.0
            }
        };
        off.o[0].set("SummonedMinionsPerCast", if per_cast == 0.0 { 1.0 } else { per_cast });
    }
    if !off.flag("totem") {
        return;
    }
    let (base_level, base_totem_id) = totem_base(off);
    let tables = &off.env.game.minion;
    let totem_level = base_level.and_then(|l| tables.level_for_gem(l)).unwrap_or(1.0);
    off.data.insert("totemLevel".into(), totem_level);
    let totem_id = off.skill.effect.skill_totem_id.or(base_totem_id).unwrap_or(match off.skill.effect.color {
        Some(2.0) => 2.0,
        Some(3.0) => 3.0,
        _ => 1.0,
    });
    let place = if off.flag("ballista") { "BallistaPlacementTime" } else { "TotemPlacementTime" };
    let base_speed = 1.0 / off.sum(ModKind::Base, scfg, &[place]);
    let tps = base_speed * off.calc_mod(scfg, &["TotemPlacementSpeed"]) * off.env.output.num("ActionSpeedMod");
    off.o[0].set("TotemPlacementSpeed", tps);
    off.o[0].set("TotemPlacementTime", 1.0 / tps);
    let limit = off.override_q(scfg, &["ActiveTotemLimit", "ActiveBallistaLimit"]).unwrap_or_else(|| off.sum(ModKind::Base, scfg, &["ActiveTotemLimit", "ActiveBallistaLimit"]));
    off.o[0].set("ActiveTotemLimit", limit);
    off.o[0].set("TotemsSummoned", off.env.override_num(&["TotemsSummoned"]).unwrap_or(limit));
    let life_mod = off.calc_mod(scfg, &["TotemLife"]);
    off.o[0].set("TotemLifeMod", life_mod);
    let mult = tables.totem_life_mult.get(&(totem_id as u32)).copied().unwrap_or(f64::NAN);
    let life = round0(libm::floor(crate::constants::CombatData::at(&tables.ally_life, totem_level) * mult) * life_mod);
    off.o[0].set("TotemLife", life);
    off.o[0].set("TotemLevel", totem_level);
    off.o[0].set("SkillTotemId", totem_id);
    for k in ["TotemEnergyShield", "TotemBlockChance", "TotemArmour"] {
        let v = off.sum(ModKind::Base, scfg, &[k]);
        off.o[0].set(k, v);
    }
}

/// Skill duration outputs (`Duration`, `DurationSecondary`), tick-rounded.
// @spec CAP-08#6.3, CAP-08#6.9
pub(super) fn durations(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let tick = off.misc("ServerTickRate");
    let mine = off.sd_true("mineDurationAppliesToSkill");
    let names: &[&str] = if mine {
        &["Duration", "PrimaryDuration", "DamagingAilmentDuration", "MineDuration"]
    } else {
        &["Duration", "PrimaryDuration", "DamagingAilmentDuration"]
    };
    let dm = f64::max(off.calc_mod(scfg, names), 0.0);
    off.o[0].set("DurationMod", dm);
    let base = off.sd("duration").unwrap_or(0.0) + off.sum(ModKind::Base, scfg, &["Duration", "PrimaryDuration"]);
    if base > 0.0 {
        let mut d = base * dm;
        if off.sd_true("debuff") {
            d *= off.debuff_duration_mult;
        }
        off.o[0].set("Duration", libm::ceil(d * tick) / tick);
    }
    let base2 = off.sd("durationSecondary").unwrap_or(0.0) + off.sum(ModKind::Base, scfg, &["Duration", "SecondaryDuration"]);
    if base2 > 0.0 {
        let n2: &[&str] = if mine {
            &["Duration", "SecondaryDuration", "DamagingAilmentDuration", "MineDuration"]
        } else {
            &["Duration", "SecondaryDuration", "DamagingAilmentDuration"]
        };
        let mut d = base2 * f64::max(off.calc_mod(scfg, n2), 0.0);
        if off.sd_true("debuffSecondary") {
            d *= off.debuff_duration_mult;
        }
        off.o[0].set("DurationSecondary", libm::ceil(d * tick) / tick);
    }
    let tdm = f64::max(off.calc_mod(scfg, &["TotemDuration"]), 0.0);
    off.o[0].set("TotemDurationMod", tdm);
    let tbase = off.sum(ModKind::Base, scfg, &["TotemDuration"]);
    off.o[0].set("TotemDuration", libm::ceil(tbase * tdm * tick) / tick);
}

/// Cooldown (`calcSkillCooldown`) for skills with a cooldown or added `CooldownRecovery`.
// @spec CAP-08#6.3, CAP-06#6.7, CAP-08#6.9
pub(super) fn cooldown(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if (off.flag("trap") || off.flag("mine") || off.flag("totem")) && off.sd("cooldown").is_some() {
        off.unsupported("TrapMineTotemCooldown", "trap / mine / totem throwing cooldown is not ported");
    }
    let added = off.sum(ModKind::Base, scfg, &["CooldownRecovery"]);
    if off.sd("cooldown").is_none() && added <= 0.0 {
        return;
    }
    let ov = off.override_q(scfg, &["CooldownRecovery"]);
    let temporalis = off.sum(ModKind::Base, scfg, &["CooldownRecoveryFromTemporalis"]);
    let base = off.sd("cooldown").map(|c| c + temporalis);
    let stores = off.sd("storedUses").is_some_and(|u| u > 1.0) || off.sd("VaalStoredUses").is_some_and(|u| u > 1.0) || off.sum(ModKind::Base, scfg, &["AdditionalCooldownUses"]) > 0.0;
    let rmod = off.calc_mod(scfg, &["CooldownRecovery"]);
    let mut cd = ov.unwrap_or_else(|| (base.unwrap_or(0.0) + added) / f64::max(0.0, rmod));
    if off.sd("cooldown").is_some() && temporalis != 0.0 {
        cd = f64::max(cd, 0.1);
    }
    let tick = off.misc("ServerTickRate");
    if !stores {
        cd = libm::ceil(cd * tick) / tick;
    }
    off.o[0].set("Cooldown", cd);
    off.o[0].set("EffectiveCooldown", cd);
}

// @spec CAP-08#6.3
pub(super) fn mitigation(off: &Off<'_, '_>, cfg: &OCfg, t: &str, avg: f64) -> f64 {
    let ti = dmg_type_index(t).unwrap_or(0);
    let mut resist;
    let mut pen = 0.0;
    let mut min_pen = 0.0;
    let mut taken_inc = off.esum(ModKind::Inc, Some(cfg), DMG_TAKEN_PAIR[ti]);
    let taken_more = off.emore(Some(cfg), DMG_TAKEN_PAIR[ti]);
    if ti == 0 {
        let mut armour_min = 0.0;
        if off.env.player.get_condition("CanArmourBreakBelowZero", &off.env.q()) {
            armour_min = -off.env.enemy.sum(ModKind::Base, &QueryConfig::new().with_source("Config"), &["Armour"]);
        }
        let mut armour = off.eoverride(None, &["Armour"]).unwrap_or_else(|| f64::max(off.eval("Armour"), armour_min));
        let chance_ignore = f64::min(off.sum(ModKind::Base, cfg, &["ChanceToIgnoreEnemyArmour"]) / 100.0, 1.0);
        let ignore = if off.flag_q(cfg, &["IgnoreEnemyArmour"]) { armour } else { off.eval("IgnoreArmour") };
        if armour > 0.0 {
            armour = f64::max(armour - ignore, 0.0);
        }
        let reduction = armour_reduction_f(armour, avg * off.more(cfg, &["CalcArmourAsThoughDealing"]), off.misc("ArmourRatio"));
        let mut chance_pdr = f64::min(off.sum(ModKind::Base, cfg, &["ChanceToIgnoreEnemyPhysicalDamageReduction"]), 100.0);
        if chance_pdr > 0.0 && chance_pdr < 100.0 {
            match off.config_str("ChanceToIgnoreEnemyPhysicalDamageReductionMode").as_deref() {
                Some("MAX") => chance_pdr = 100.0,
                Some("MIN") => chance_pdr = 0.0,
                _ => {}
            }
        }
        if off.flag_q(cfg, &["IgnoreEnemyPhysicalDamageReduction"]) || chance_pdr >= 100.0 {
            resist = 0.0;
        } else {
            resist = f64::min(
                f64::max(-off.misc("NegArmourDmgBonusCap"), off.esum(ModKind::Base, None, &["PhysicalDamageReduction"]) + off.sum(ModKind::Base, cfg, &["EnemyPhysicalDamageReduction"]) + reduction * (1.0 - chance_ignore)),
                off.misc("EnemyPhysicalDamageReductionCap"),
            );
            if resist > 0.0 {
                let partial = off.sum_nil(ModKind::Base, &["PartialIgnoreEnemyPhysicalDamageReduction"]) / 100.0;
                resist *= 1.0 - (partial + chance_pdr / 100.0);
            }
        }
    } else {
        resist = off.resist_for_type(t, Some(cfg));
        let chaos_highest = ti == 4 && off.flag_q(cfg, &["ChaosDamageUsesHighestResistance"]);
        let chaos_lowest = ti == 4 && off.flag_q(cfg, &["ChaosDamageUsesLowestResistance"]);
        let ele_flag = is_elemental(t);
        if chaos_lowest || chaos_highest || (ele_flag && off.flag_q(cfg, &["ElementalDamageUsesLowestResistance"])) {
            let mut used_i = ti;
            if ele_flag {
                taken_inc += off.esum(ModKind::Inc, Some(cfg), &["ElementalDamageTaken"]);
            }
            for (ei, ele) in [(1usize, "Lightning"), (2, "Cold"), (3, "Fire")] {
                if ei != ti
                    && !off.flag_q(cfg, DMG_IGNORE_RES[ei])
                    && !off.eflag(None, &[DMG_SELF_IGNORE_RES[ei]])
                {
                    let cur = off.resist_for_type(ele, Some(cfg));
                    let replace = if chaos_highest { resist < cur } else { resist > cur };
                    if replace {
                        resist = cur;
                        used_i = ei;
                    }
                }
            }
            if matches!(used_i, 1..=3) {
                pen = off.sum(ModKind::Base, cfg, DMG_PEN_NAMES[used_i]);
                min_pen = off.sum(ModKind::Base, cfg, DMG_PEN_MIN_NAMES[used_i]);
            } else if used_i == 4 {
                pen = off.sum(ModKind::Base, cfg, &["ChaosPenetration"]);
            }
        } else if ele_flag {
            pen = off.sum(ModKind::Base, cfg, DMG_PEN_NAMES[ti]);
            min_pen = off.sum(ModKind::Base, cfg, DMG_PEN_MIN_NAMES[ti]);
            taken_inc += off.esum(ModKind::Inc, Some(cfg), &["ElementalDamageTaken"]);
        } else if ti == 4 {
            pen = off.sum(ModKind::Base, cfg, &["ChaosPenetration"]);
        }
    }
    if off.flag("projectile") {
        taken_inc += off.esum(ModKind::Inc, None, &["ProjectileDamageTaken"]);
    }
    if off.flag("projectile") && off.flag("attack") {
        taken_inc += off.esum(ModKind::Inc, None, &["ProjectileAttackDamageTaken"]);
    }
    if off.flag("trap") || off.flag("mine") {
        taken_inc += off.esum(ModKind::Inc, None, &["TrapMineDamageTaken"]);
    }
    let mut eff = (1.0 + taken_inc / 100.0) * taken_more;
    let use_res = !off.flag_q(cfg, DMG_IGNORE_RES[ti]) && !off.eflag(None, &[DMG_SELF_IGNORE_RES[ti]]);
    let cannot_pen = is_elemental(t) && off.flag_q(cfg, &["CannotElePenIgnore"]);
    let ignore_nn = is_elemental(t) && off.pflag(Some(cfg), &["IgnoreNonNegativeEleRes"]);
    let normal = calc_hit_resist(resist, min_pen, pen, cannot_pen, ignore_nn);
    // `HitsInvertEleResChance` (Rakiata's Flow): the chance-weighted mix of the normal and the
    // inverted (`-resist`) hit resistance.
    let invert = if is_elemental(t) { off.sum(ModKind::Other("CHANCE".into()), cfg, &["HitsInvertEleResChance"]).clamp(0.0, 1.0) } else { 0.0 };
    if cannot_pen || use_res {
        let effective = if invert > 0.0 { normal * (1.0 - invert) + calc_hit_resist(-resist, min_pen, pen, cannot_pen, ignore_nn) * invert } else { normal };
        eff *= 1.0 - effective / 100.0;
    }
    eff
}
