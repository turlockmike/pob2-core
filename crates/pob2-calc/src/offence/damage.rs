//! Damage conversion tables, base/added/converted/gained damage, corpse explosion, and per-pass hit damage calculation.

use std::sync::OnceLock;

use pob2_mods::round::{round, round0};
use pob2_mods::{Mod, ModFlags, ModKind, ReadTrace, StatGroup};

use super::mitigation::{mitigation, seal_repeat_penalty};
use super::{is_elemental, weapon_source, OCfg, Off, DMG_TYPES};
use crate::stat_keys::{
    DMG_ADDED_NAMES, DMG_BONUS_MAX, DMG_BONUS_MIN, DMG_EFFECTIVE_EXPLODE_PCT, DMG_GAIN_NAMES,
    DMG_EFF_MULT, DMG_MAX, DMG_MAX_BASE, DMG_MIN, DMG_MIN_BASE, DMG_MOD_NAMES, DMG_MORE_MAX, DMG_MORE_MIN,
    DMG_SELF_MAX, DMG_SELF_MIN, DMG_SKILL_GAIN_NAMES, DMG_STORED_COMBINED_AVG, DMG_SUMMED_MAX_BASE,
    DMG_SUMMED_MIN_BASE,
};

const DMG_LUCKY_NAMES: [&[&str]; 5] = [
    &["PhysicalLuckyHitsChance", "LuckyHitsChance"],
    &["LightningLuckyHitsChance", "LuckyHitsChance"],
    &["ColdLuckyHitsChance", "LuckyHitsChance"],
    &["FireLuckyHitsChance", "LuckyHitsChance"],
    &["ChaosLuckyHitsChance", "LuckyHitsChance"],
];
const DMG_STORED_CRIT_AVG: [&str; 5] = ["PhysicalStoredCritAvg", "LightningStoredCritAvg", "ColdStoredCritAvg", "FireStoredCritAvg", "ChaosStoredCritAvg"];
const DMG_STORED_CRIT_MIN: [&str; 5] = ["PhysicalStoredCritMin", "LightningStoredCritMin", "ColdStoredCritMin", "FireStoredCritMin", "ChaosStoredCritMin"];
const DMG_STORED_CRIT_MAX: [&str; 5] = ["PhysicalStoredCritMax", "LightningStoredCritMax", "ColdStoredCritMax", "FireStoredCritMax", "ChaosStoredCritMax"];
const DMG_STORED_HIT_AVG: [&str; 5] = ["PhysicalStoredHitAvg", "LightningStoredHitAvg", "ColdStoredHitAvg", "FireStoredHitAvg", "ChaosStoredHitAvg"];
const DMG_STORED_HIT_MIN: [&str; 5] = ["PhysicalStoredHitMin", "LightningStoredHitMin", "ColdStoredHitMin", "FireStoredHitMin", "ChaosStoredHitMin"];
const DMG_STORED_HIT_MAX: [&str; 5] = ["PhysicalStoredHitMax", "LightningStoredHitMax", "ColdStoredHitMax", "FireStoredHitMax", "ChaosStoredHitMax"];
const DMG_CRIT_AVG: [&str; 5] = ["PhysicalCritAverage", "LightningCritAverage", "ColdCritAverage", "FireCritAverage", "ChaosCritAverage"];
const DMG_HIT_AVG: [&str; 5] = ["PhysicalHitAverage", "LightningHitAverage", "ColdHitAverage", "FireHitAverage", "ChaosHitAverage"];
const DMG_COND_HAS_DAMAGE: [&str; 5] = [
    "Condition:PhysicalHasDamage",
    "Condition:LightningHasDamage",
    "Condition:ColdHasDamage",
    "Condition:FireHasDamage",
    "Condition:ChaosHasDamage",
];
const DMG_COND_IS_HIGHEST: [&str; 5] = [
    "Condition:PhysicalIsHighestDamageType",
    "Condition:LightningIsHighestDamageType",
    "Condition:ColdIsHighestDamageType",
    "Condition:FireIsHighestDamageType",
    "Condition:ChaosIsHighestDamageType",
];

/// `processDamageConversion`: per destination share (0..1) and the total percent, scaled to
/// 100 % when over.
pub fn scale_conversion(raw: [f64; 5]) -> ([f64; 5], f64) {
    let mut conv = [0.0; 5];
    let mut total = 0.0;
    for (i, c) in raw.iter().enumerate() {
        let c = c.max(0.0);
        conv[i] = c / 100.0;
        total += c;
    }
    if total > 100.0 {
        let factor = 100.0 / total;
        for v in conv.iter_mut() {
            *v *= factor;
        }
        total = 100.0;
    }
    (conv, total)
}

/// Conversion table of a skill: `table[from][to]` shares and `mult[from]` unconverted share.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ConversionTable {
    pub conv: [[f64; 5]; 5],
    pub mult: [f64; 5],
}

/// The conversion step of `calcs.offence`: skill conversion first, then global conversion of the
/// unconverted part and of every skill-converted destination, with each final destination
/// stored as a whole percent. `skill[from]` / `global[from]` are raw BASE sums per destination.
pub fn conversion_table(skill: &[[f64; 5]; 5], global: &[[f64; 5]; 5]) -> ConversionTable {
    let mut t = ConversionTable::default();
    for (from, row) in skill.iter().enumerate() {
        let (c, total) = scale_conversion(*row);
        t.conv[from] = c;
        t.mult[from] = 1.0 - f64::min(total / 100.0, 1.0);
    }
    let globals = [
        scale_conversion(global[0]),
        scale_conversion(global[1]),
        scale_conversion(global[2]),
        scale_conversion(global[3]),
        scale_conversion(global[4]),
    ];
    for from in 0..5 {
        // tempConversions[type] = (is_self, base_or_mult, conv)
        let mut temp: Vec<(usize, f64, [f64; 5])> = Vec::new();
        if t.mult[from] > 0.0 {
            let (gc, gt) = globals[from];
            if gt > 0.0 {
                let u = t.mult[from];
                let mut conv = [0.0; 5];
                for (k, v) in gc.iter().enumerate() {
                    conv[k] = u * v;
                }
                temp.push((from, u * (1.0 - gt / 100.0), conv));
            }
        }
        for (to, &(gc, gt)) in globals.iter().enumerate() {
            let amount = t.conv[from][to];
            if amount > 0.0 && gt > 0.0 {
                let mut conv = [0.0; 5];
                for (k, v) in gc.iter().enumerate() {
                    conv[k] = amount * v;
                }
                temp.push((to, amount * (1.0 - gt / 100.0), conv));
            }
        }
        // Every remaining share first, then every conversion, so an addition is never overwritten.
        for &(ty, base, _) in &temp {
            if ty == from {
                t.mult[from] = base;
            } else {
                t.conv[from][ty] = base;
            }
        }
        for (_, _, conv) in temp {
            for (k, v) in conv.iter().enumerate() {
                t.conv[from][k] += v;
            }
        }
        let mut total = 0.0;
        for slot in &mut t.conv[from] {
            let c = round0(*slot * 100.0);
            *slot = c / 100.0;
            total += c;
        }
        t.mult[from] = 1.0 - f64::min(total / 100.0, 1.0);
    }
    t
}

pub(super) fn corpse_explosion(off: &mut Off<'_, '_>) {
    let is_monster_explode = off.flag("monsterExplode");
    if !off.sd_true("explodeCorpse") && !is_monster_explode {
        return;
    }
    let corpse_life = off.sd("corpseLife");
    let level = off.env.enemy_level;
    if corpse_life.is_none() && level <= 0.0 {
        return;
    }
    let monster_life = corpse_life.unwrap_or_else(|| off.env.game.combat.monster_life.get((level as usize).wrapping_sub(1)).copied().unwrap_or(100.0));
    if is_monster_explode {
        for ti in 0..5 {
            let pct = off.sd(DMG_EFFECTIVE_EXPLODE_PCT[ti]).unwrap_or(0.0);
            let base = pct * monster_life / 100.0;
            off.data.insert(DMG_MIN[ti].to_string(), base);
            off.data.insert(DMG_MAX[ti].to_string(), base);
        }
    }
    let Some(mult) = off.sd("corpseExplosionLifeMultiplier").or_else(|| off.sd("selfFireExplosionLifeMultiplier")) else {
        return;
    };
    let t = off.skill.skill_data_str.get("corpseExplosionDamageType").cloned().unwrap_or_else(|| "Physical".to_string());
    let v = monster_life * mult;
    off.data.insert(format!("{t}BonusMin"), v);
    off.data.insert(format!("{t}BonusMax"), v);
}

fn calc_damage(off: &Off<'_, '_>, cfg: &OCfg, p: usize, ti: usize) -> (f64, f64) {
    let smin = off.o[p].num(DMG_SUMMED_MIN_BASE[ti]);
    let smax = off.o[p].num(DMG_SUMMED_MAX_BASE[ti]);
    if smin == 0.0 && smax == 0.0 {
        return (0.0, 0.0);
    }
    let names = DMG_MOD_NAMES[ti];
    bind_q!(q = cfg, Off::actors(off.env));
    let sdb = &off.skill.skill_mod_db;
    let inc = 1.0 + sdb.sum(ModKind::Inc, &q, names) / 100.0;
    let more = sdb.more(&q, names);
    let more_min = sdb.more(&q, &[DMG_MORE_MIN[ti]]);
    let more_max = sdb.more(&q, &[DMG_MORE_MAX[ti]]);
    (round0(smin * inc * more * more_min), round0(smax * inc * more * more_max))
}

/// Crit, double / triple damage, culling, base / converted / gained damage, per-type hit damage
/// with enemy mitigation, averages and DPS for every pass, then the hand combination.
pub(super) fn damage(off: &mut Off<'_, '_>) {
    let env = off.env;
    let scfg = off.skill_cfg();
    let is_attack = off.is_attack;
    let mut passes = std::mem::take(&mut off.passes);
    for pass in &mut passes {
        let cfg = &mut pass.cfg;
        let p = pass.idx;
        let source = &pass.source;
        off.o[p].set("FistOfWarDamageEffect", 1.0);
        off.o[p].set("AncestralCallDamageEffect", 1.0);
        off.o[p].set("AncestralEmpowermentDamageEffect", 1.0);
        off.o[p].set("AncestralEmpowermentCombinedDamageEffect", 1.0);
        if env.mode_combat {
            let (max_count, stun_mult, more_boost, fow_cd, ac_cd, has_anc_emp, max_boost_flag) = {
                bind_q!(q = &cfg, Off::actors(env));
                let sdb = &off.skill.skill_mod_db;
                (
                    sdb.sum(ModKind::Base, &q, &["RuthlessBlowMaxCount"]),
                    sdb.sum(ModKind::Base, &q, &["RuthlessBlowStunMultiplier"]) / 100.0,
                    sdb.sum(ModKind::Base, &q, &["AncestralBoostMoreDamage"]) / 100.0,
                    sdb.sum(ModKind::Base, &q, &["FistOfWarCooldown"]),
                    sdb.sum(ModKind::Base, &q, &["AncestralCallCooldown"]),
                    sdb.flag(&q, &["AncestralEmpowerment"]),
                    sdb.flag(&q, &["MaxBoostedUptimeRatio"]),
                )
            };
            let chance = if max_count > 0.0 && !cfg.skill_cond.get("usedByMirage").copied().unwrap_or(false) {
                match off.config_str("ruthlessSupportMode").as_deref().unwrap_or("AVERAGE") {
                    "MAX" => {
                        off.new_mod(Mod::num("DPS", ModKind::More, -100.0 + 100.0 / max_count), "Only Ruthless Blows");
                        100.0
                    }
                    _ => round0(100.0 / max_count),
                }
            } else {
                0.0
            };
            let eff = (chance / 100.0) * stun_mult;
            if eff != 0.0 || !off.skip_display {
                off.new_mod(Mod::num("EnemyHeavyStunBuildup", ModKind::More, eff * 100.0), "Ruthless Blows");
            }

            // Ancestral Empowerment, Fist of War, and Ancestral Call uptime & damage effect (CalcOffence.lua:3691-3795).
            let speed_g = off.o[0].num("Speed");
            let max_hit_mode = off.flag_nil(&["Condition:WarcryMaxHit"]);
            let is_slam = off.has_type("Slam");
            let eligible_base = !off.has_type("Vaal") && !off.has_type("OtherThingUsesSkill");
            let mut max_boost_uptime = if max_boost_flag { 100.0 } else { 0.0 };

            let calc_uptime = |cd: f64| -> f64 {
                if cd > 0.0 && speed_g > 0.0 {
                    f64::min((1.0 / speed_g) / cd, 1.0) * 100.0
                } else {
                    0.0
                }
            };
            if has_anc_emp && is_slam && eligible_base {
                if fow_cd > 0.0 {
                    let combined_uptime = f64::min(50.0 + calc_uptime(fow_cd), 100.0);
                    let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * combined_uptime / 100.0 };
                    off.o[0].set("AncestralEmpowermentCombinedUptimeRatio", combined_uptime);
                    off.o[p].set("AncestralEmpowermentCombinedDamageEffect", eff_dmg);
                    max_boost_uptime = f64::max(max_boost_uptime, combined_uptime);
                } else {
                    let uptime = 50.0;
                    let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * uptime / 100.0 };
                    off.o[0].set("AncestralEmpowermentUptimeRatio", uptime);
                    off.o[p].set("AncestralEmpowermentDamageEffect", eff_dmg);
                    max_boost_uptime = f64::max(max_boost_uptime, uptime);
                }
            } else if fow_cd > 0.0 && is_slam && eligible_base {
                let uptime = calc_uptime(fow_cd);
                let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * uptime / 100.0 };
                off.o[0].set("FistOfWarUptimeRatio", uptime);
                off.o[p].set("FistOfWarDamageEffect", eff_dmg);
                max_boost_uptime = f64::max(max_boost_uptime, uptime);
            }
            if ac_cd > 0.0 && eligible_base && !off.has_type("Channel") {
                let uptime = calc_uptime(ac_cd);
                let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * uptime / 100.0 };
                off.o[0].set("AncestralCallUptimeRatio", uptime);
                off.o[p].set("AncestralCallDamageEffect", eff_dmg);
                max_boost_uptime = f64::max(max_boost_uptime, uptime);
            }
            if max_boost_uptime > 0.0 && off.o[0].get("BoostedAttackUptimeRatio").is_none() {
                off.o[0].set("BoostedAttackUptimeRatio", max_boost_uptime);
                let inc_boost = off.sum(ModKind::Inc, cfg, &["AncestralBoostDamage"]);
                let scaled_inc = if max_hit_mode { inc_boost } else { inc_boost * max_boost_uptime / 100.0 };
                if scaled_inc != 0.0 {
                    let mut m = Mod::num("Damage", ModKind::Inc, scaled_inc);
                    m.flags = ModFlags::ATTACK;
                    off.new_mod(m, "Ancestrally Boosted Attacks");
                }
            }
        }
        // Crit chance.
        let mut inevitable_crits = false;
        let mut crit_chance;
        if off.flag_q(cfg, &["NeverCrit"]) {
            off.o[p].set("PreEffectiveCritChance", 0.0);
            crit_chance = 0.0;
            off.o[p].set("CritMultiplier", 0.0);
            off.o[p].set("BonusCritDotMultiplier", 0.0);
            off.o[p].set("CritEffect", 1.0);
        } else if off.flag_q(cfg, &["SpellSkillsCannotDealCriticalStrikesExceptOnFinalRepeat"]) {
            off.unsupported("SpellSkillsCannotDealCriticalStrikesExceptOnFinalRepeat", "final-repeat crit rule is not ported");
            crit_chance = 0.0;
        } else {
            let mut crit_override = off.override_q(cfg, &["CritChance"]);
            if off.flag_q(cfg, &["MainHandCritIsEqualToParent"]) && off.env.parent.is_some() {
                if let Some(c) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| w.get("CritChance")) {
                    crit_override = Some(c);
                }
            }
            let mut base_crit = crit_override.or(source.get("CritChance").copied()).unwrap_or(0.0);
            if let Some(b) = off.override_q(cfg, &["CritChanceBase"]) {
                base_crit = b;
            } else if off.flag_q(cfg, &["BaseCritFromMainHand"]) {
                base_crit = weapon_source(env, "Weapon 1", None).and_then(|w| w.get("CritChance").copied()).unwrap_or(0.0);
            }
            if crit_override == Some(100.0) {
                off.o[p].set("PreEffectiveCritChance", 100.0);
                crit_chance = 100.0;
                off.o[p].set("PreBifurcateCritChance", 100.0);
            } else {
                let (mut base, mut inc, mut more, mut enemy_crit) = (0.0, 0.0, 1.0, 0.0);
                let mut total_add = 0.0;
                if crit_override.is_none() {
                    base = off.sum(ModKind::Base, cfg, &["CritChance"]);
                    enemy_crit = if env.mode_effective { off.esum(ModKind::Base, None, &["SelfCritChance"]) } else { 0.0 };
                    inc = off.sum(ModKind::Inc, cfg, &["CritChance"]) + if env.mode_effective { off.esum(ModKind::Inc, None, &["SelfCritChance"]) } else { 0.0 };
                    more = off.more(cfg, &["CritChance"]);
                    total_add = off.sum(ModKind::Base, cfg, &["TotalCritChance"]) + if env.mode_effective { off.esum(ModKind::Base, None, &["SelfTotalCritChance"]) } else { 0.0 };
                }
                crit_chance = round0(((base_crit + base) * (1.0 + inc / 100.0) * more + enemy_crit) * 100.0) / 100.0 + total_add;
                let cap = off.override_nil(&["CritChanceCap"]).unwrap_or_else(|| off.sum(ModKind::Base, cfg, &["CritChanceCap"]));
                crit_chance = f64::min(crit_chance, cap);
                if base_crit + base + total_add > 0.0 {
                    crit_chance = f64::max(crit_chance, 0.0);
                }
                off.o[p].set("PreEffectiveCritChance", crit_chance);
                if env.mode_effective {
                    crit_chance = crit_chance * off.o[p].num("AccuracyHitChance") / 100.0;
                }
                if env.mode_effective && off.flag_q(cfg, &["CritChanceLucky"]) {
                    crit_chance = (1.0 - (1.0 - crit_chance / 100.0).powi(2)) * 100.0;
                }
                off.o[p].set("PreBifurcateCritChance", crit_chance);
                if env.mode_effective && off.flag_q(cfg, &["BifurcateCrit"]) {
                    crit_chance = (1.0 - (1.0 - crit_chance / 100.0).powi(2)) * 100.0;
                }
                if env.mode_effective && off.flag_q(cfg, &["InevitableCriticalHits"]) && crit_chance > 0.0 {
                    inevitable_crits = true;
                    let cc = crit_chance / 100.0;
                    let nc = 1.0 - cc;
                    // Each re-roll changes the Critical Damage Bonus by the same (negative) amount.
                    let per_reroll = env.game.inevitable_crit_bonus_per_reroll / 100.0;
                    let mut bonus_mult = 0.0;
                    for rerolls in 0..100 {
                        let bonus = 1.0 + per_reroll * f64::from(rerolls);
                        if bonus <= 0.0 {
                            break;
                        }
                        bonus_mult += bonus * libm::pow(nc, f64::from(rerolls)) * cc;
                    }
                    if off.flag_q(cfg, &["BifurcateCrit"]) {
                        let pre = off.o[p].num("PreBifurcateCritChance");
                        bonus_mult = bonus_mult * 2.0 * pre / crit_chance;
                        off.o[p].set("CritBifurcates", pre * pre / crit_chance);
                    }
                    let less_crit_bonus = round((1.0 - bonus_mult) * -100.0, 0);
                    off.new_mod(Mod::num("CritMultiplier", ModKind::More, less_crit_bonus), "Tree:55135");
                    crit_chance = 100.0;
                }
            }
        }
        off.o[p].set("CritChance", crit_chance);
        if off.o[p].get("CritEffect").is_none() {
            let multiplier = if off.flag_q(cfg, &["NoCritMultiplier"]) {
                1.0
            } else {
                let mut extra = off.sum(ModKind::Base, cfg, &["CritMultiplier"]) / 100.0;
                let extra_inc = 1.0 + off.sum(ModKind::Inc, cfg, &["CritMultiplier"]) / 100.0;
                let extra_more = off.more(cfg, &["CritMultiplier"]);
                extra = extra * extra_inc * extra_more;
                if let Some(o) = off.override_q(&scfg, &["CritMultiplier"]) {
                    extra = o / 100.0;
                }
                off.o[p].set("PreEffectiveCritMultiplier", 1.0 + extra);
                if env.mode_effective && !inevitable_crits && off.flag_q(cfg, &["BifurcateCrit"]) {
                    let pre = off.o[p].num("PreBifurcateCritChance");
                    let bifurcate_multi_chance = (pre * pre) / 100.0;
                    let cond = if crit_chance > 0.0 { bifurcate_multi_chance / crit_chance } else { 0.0 };
                    off.o[p].set("CritBifurcates", 1.0 + cond);
                    extra += cond * extra;
                    let more_val = ((cond * 100.0) * 100.0 + 0.0001).floor() / 100.0;
                    off.new_mod(Mod::num("CritMultiplier", ModKind::More, more_val), "Bifurcated Crit Damage Bonus");
                }
                if env.mode_effective {
                    let enemy_inc = 1.0 + off.esum(ModKind::Inc, None, &["SelfCritMultiplier"]) / 100.0;
                    extra += off.esum(ModKind::Base, None, &["SelfCritMultiplier"]) / 100.0;
                    extra = round(extra * enemy_inc, 2);
                }
                1.0 + f64::max(0.0, extra)
            };
            off.o[p].set("CritMultiplier", multiplier);
            let ccp = crit_chance / 100.0;
            off.o[p].set("CritEffect", 1.0 - ccp + ccp * multiplier);
            let bcdm = (off.sum(ModKind::Base, cfg, &["CritMultiplier"]) - 50.0) * off.sum(ModKind::Base, cfg, &["CritMultiplierAppliesToDegen"]) / 10000.0;
            off.o[p].set("BonusCritDotMultiplier", bcdm);
        }
        // Double / triple damage.
        let tdc_crit = f64::min(off.sum(ModKind::Base, cfg, &["TripleDamageChanceOnCrit"]), 100.0);
        off.o[p].set("TripleDamageChanceOnCrit", tdc_crit);
        // `Sum(...) or 0 + …`: Lua precedence keeps only the skill sum.
        let tdc = f64::min(off.sum(ModKind::Base, cfg, &["TripleDamageChance"]), 100.0);
        off.o[p].set("TripleDamageChance", tdc);
        let tde = 2.0 * tdc / 100.0;
        off.o[p].set("TripleDamageEffect", tde);
        let ddc_crit = f64::min(off.sum(ModKind::Base, cfg, &["DoubleDamageChanceOnCrit"]), 100.0);
        off.o[p].set("DoubleDamageChanceOnCrit", ddc_crit);
        let mut ddc = f64::min(off.sum(ModKind::Base, cfg, &["DoubleDamageChance"]) + if env.mode_effective { off.esum(ModKind::Base, Some(cfg), &["SelfDoubleDamageChance"]) } else { 0.0 } + ddc_crit * crit_chance / 100.0, 100.0);
        if tdc > 0.0 {
            ddc = f64::max(ddc - tdc * ddc / 100.0, 0.0);
        }
        off.o[p].set("DoubleDamageChance", ddc);
        let dde = ddc / 100.0;
        off.o[p].set("DoubleDamageEffect", dde);
        let scaled = 1.0 * (1.0 + dde + tde);
        off.o[p].set("ScaledDamageEffect", scaled);
        let mut aftershock = 1.0;
        if off.has_type("Slam") && !off.sd_true("cannotCauseAftershock") {
            let chance = off.sum(ModKind::Base, cfg, &["AftershockChance"]);
            let count = off.sum(ModKind::Base, cfg, &[crate::mechanics::supports::AFTERSHOCK_COUNT]);
            let per = off.more(cfg, &[crate::mechanics::supports::AFTERSHOCK_DAMAGE]);
            aftershock = crate::mechanics::poe2_stats::aftershock_effect(chance, count, per);
            off.o[p].set("AftershockChance", chance);
        }
        off.o[p].set("AftershockEffect", aftershock);
        let mut dps_mult = off.sd("dpsMultiplier").unwrap_or(1.0) * off.calc_mod(&scfg, &["DPS"]) * aftershock;
        if let (true, Some(rate), Some(duration)) = (off.sd_true("triggerOverlapsDuration"), off.sd("triggerRate"), off.o[0].get("Duration")) {
            off.o[0].set("TriggerOverlaps", rate * duration);
            dps_mult *= rate * duration;
        }
        off.o[p].set("DpsMultiplier", dps_mult);
        let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        let hit_rate = off.o[p].num("HitChance") / 100.0 * speed_g * dps_mult;
        // Culling.
        let threshold_key = if off.eflag(None, &["Condition:Unique"]) {
            "CullingStrikeUniqueThreshold"
        } else if off.eflag(None, &["Condition:RareOrUnique"]) {
            "CullingStrikeRareThreshold"
        } else {
            "CullingStrikeNormalThreshold"
        };
        let threshold = off.gc(threshold_key);
        let mut critical_cull = off.override_q(cfg, &["CriticalCullPercent"]).unwrap_or(if off.flag_q(cfg, &["CritCanCull"]) { threshold } else { 0.0 });
        if critical_cull > 0.0 {
            critical_cull = f64::min(critical_cull, critical_cull * (1.0 - libm::pow(1.0 - crit_chance / 100.0, hit_rate)));
        }
        let regular_cull = off.override_q(cfg, &["CullPercent"]).unwrap_or(if off.flag_q(cfg, &["CanCull"]) { threshold } else { 0.0 });
        let inc_cull = 1.0 + off.sum(ModKind::Inc, cfg, &["CullPercent"]) / 100.0;
        let cull = if off.flag("fakeHit") { 0.0 } else { f64::max(critical_cull, regular_cull) * inc_cull };
        off.o[0].set("CullPercent", cull);
        off.o[0].set("CullMultiplier", 100.0 / (100.0 - cull));
        let lrp = off.esum(ModKind::Base, None, &["LifeReservationPercent"]);
        off.o[0].set("ReservationDpsMultiplier", 100.0 / (100.0 - lrp));
        // Gain table.
        static DMG_GAIN_GROUP: OnceLock<StatGroup> = OnceLock::new();
        let dmg_gain_group = DMG_GAIN_GROUP.get_or_init(|| {
            StatGroup::from_names(
                DMG_GAIN_NAMES
                    .iter()
                    .flat_map(|r| r.iter().flat_map(|s| s.iter().copied()))
                    .chain(DMG_SKILL_GAIN_NAMES.iter().flat_map(|r| r.iter().flat_map(|s| s.iter().copied()))),
            )
        });
        if !ReadTrace::is_recording() && !off.skill.skill_mod_db.has_any_in_group(dmg_gain_group) {
            off.gain = [[0.0; 5]; 5];
        } else {
            let only_cold = off.flag_q(&scfg, &["DamageGainIsOnlyCold"]);
            bind_q!(sq = &scfg, Off::actors(env));
            let sdb = &off.skill.skill_mod_db;
            for f in 0..5 {
                off.gain[f] = [0.0; 5];
                for t in 0..5 {
                    let global = f64::max(sdb.sum(ModKind::Base, &sq, DMG_GAIN_NAMES[f][t]), 0.0);
                    let skill = f64::max(sdb.sum(ModKind::Base, &sq, DMG_SKILL_GAIN_NAMES[f][t]), 0.0);
                    if only_cold && t != 2 {
                        off.gain[f][2] += (global + skill) / 100.0;
                    } else {
                        off.gain[f][t] += (global + skill) / 100.0;
                    }
                }
            }
        }
        // Base hit damage.
        let base_mult = off.skill.level_row.as_ref().and_then(|r| r.get("baseMultiplier")).or(off.sd("baseMultiplier")).unwrap_or(1.0);
        for ti in 0..5 {
            let (tmin, tmax) = (DMG_MIN[ti], DMG_MAX[ti]);
            let added_min = off.sum(ModKind::Base, cfg, &[tmin]) + off.esum(ModKind::Base, Some(cfg), &[DMG_SELF_MIN[ti]]);
            let added_max = off.sum(ModKind::Base, cfg, &[tmax]) + off.esum(ModKind::Base, Some(cfg), &[DMG_SELF_MAX[ti]]);
            let added_mult = off.calc_mod(cfg, DMG_ADDED_NAMES[ti]);
            let g = |k: &str| source.get(k).copied().unwrap_or(0.0);
            let bmin = (g(tmin) + g(DMG_BONUS_MIN[ti]) + added_min * added_mult) * base_mult;
            let bmax = (g(tmax) + g(DMG_BONUS_MAX[ti]) + added_max * added_mult) * base_mult;
            off.o[p].set(DMG_MIN_BASE[ti], bmin);
            off.o[p].set(DMG_MAX_BASE[ti], bmax);
        }
        for ti in 0..5 {
            let (cmin, cmax) = converted(off, p, ti);
            let (gmin, gmax) = gained(off, p, ti);
            let bmin = off.o[p].num(DMG_MIN_BASE[ti]);
            let bmax = off.o[p].num(DMG_MAX_BASE[ti]);
            let m = off.conv.mult[ti];
            off.o[p].set(DMG_SUMMED_MIN_BASE[ti], bmin * m + cmin + gmin);
            off.o[p].set(DMG_SUMMED_MAX_BASE[ti], bmax * m + cmax + gmax);
            off.o[p].set(DMG_STORED_COMBINED_AVG[ti], 0.0);
        }
        // Hit damage per type.
        let (mut hit_min, mut hit_max, mut hit_avg) = (0.0, 0.0, 0.0);
        let (mut crit_min, mut crit_max, mut crit_avg) = (0.0, 0.0, 0.0);
        let hit_flag = off.flag("hit");
        // `unscalableDamage`: the skill's own damage range, untouched before enemy mitigation.
        let unscalable = off.sd_true("unscalableDamage");
        for pass_n in 1..=2 {
            cfg.skill_cond.insert("CriticalStrike".into(), pass_n == 1);
            for (ti, t) in DMG_TYPES.iter().enumerate() {
                let (mut dmin, mut dmax, mut davg) = (0.0, 0.0, 0.0);
                if hit_flag && off.can_deal[ti] {
                    let (a, b) = if unscalable {
                        (off.sd(DMG_MIN[ti]).unwrap_or(0.0), off.sd(DMG_MAX[ti]).unwrap_or(0.0))
                    } else {
                        calc_damage(off, cfg, p, ti)
                    };
                    dmin = a;
                    dmax = b;
                    let mut all = off.o[p].num("ScaledDamageEffect")
                        * off.o[p].num("FistOfWarDamageEffect")
                        * off.o[p].num("AncestralCallDamageEffect")
                        * off.o[p].num("AncestralEmpowermentDamageEffect")
                        * off.o[p].num("AncestralEmpowermentCombinedDamageEffect");
                    off.o[p].set("allMult", all);
                    if pass_n == 1 {
                        all *= off.o[p].num("CritMultiplier");
                    }
                    if !unscalable {
                        dmin *= all;
                        dmax *= all;
                    }
                    if dmin != 0.0 || dmax != 0.0 {
                        let lucky = if off.flag_q(&scfg, &["LuckyHits"])
                            || (pass_n == 2 && *t == "Lightning" && off.flag_q(&scfg, &["LightningNoCritLucky"]))
                            || (pass_n == 1 && off.flag_q(&scfg, &["CritLucky"]))
                            || (is_elemental(t) && off.flag_q(&scfg, &["ElementalLuckHits"]))
                        {
                            1.0
                        } else {
                            let base = f64::min(off.sum(ModKind::Base, &scfg, DMG_LUCKY_NAMES[ti]), 100.0) / 100.0;
                            // Phase 11: lucky spell crit damage (mechanics::poe2_stats).
                            if pass_n == 1 { f64::min(base + crate::mechanics::poe2_stats::lucky_spell_crit_chance(off, &scfg), 1.0) } else { base }
                        };
                        let not_lucky = dmin / 2.0 + dmax / 2.0;
                        let lucky_avg = dmin / 3.0 + 2.0 * dmax / 3.0;
                        davg = not_lucky * (1.0 - lucky) + lucky_avg * lucky;
                    }
                    let cc = off.o[p].num("CritChance");
                    if pass_n == 1 {
                        let v = off.o[p].num(DMG_STORED_COMBINED_AVG[ti]) + davg * (cc / 100.0);
                        off.o[p].set(DMG_STORED_COMBINED_AVG[ti], v);
                        off.o[p].set(DMG_STORED_CRIT_AVG[ti], davg);
                        off.o[p].set(DMG_STORED_CRIT_MIN[ti], dmin);
                        off.o[p].set(DMG_STORED_CRIT_MAX[ti], dmax);
                    } else {
                        let v = off.o[p].num(DMG_STORED_COMBINED_AVG[ti]) + davg * (1.0 - cc / 100.0);
                        off.o[p].set(DMG_STORED_COMBINED_AVG[ti], v);
                        off.o[p].set(DMG_STORED_HIT_AVG[ti], davg);
                        off.o[p].set(DMG_STORED_HIT_MIN[ti], dmin);
                        off.o[p].set(DMG_STORED_HIT_MAX[ti], dmax);
                    }
                    if (dmin != 0.0 || dmax != 0.0) && env.mode_effective {
                        let eff = mitigation(off, cfg, t, davg);
                        dmin *= eff;
                        dmax *= eff;
                        davg *= eff;
                        off.o[p].set(DMG_EFF_MULT[ti], eff);
                    }
                }
                if pass_n == 1 {
                    off.o[p].set(DMG_CRIT_AVG[ti], davg);
                    crit_avg += davg;
                    crit_min += dmin;
                    crit_max += dmax;
                } else {
                    off.o[p].set(DMG_MIN[ti], dmin);
                    off.o[p].set(DMG_MAX[ti], dmax);
                    off.o[p].set(DMG_HIT_AVG[ti], davg);
                    hit_avg += davg;
                    hit_min += dmin;
                    hit_max += dmax;
                }
            }
        }
        if !is_attack {
            off.skill.cfg.skill_cond.insert("CriticalStrike".into(), false);
        }
        off.o[p].set("TotalMin", hit_min);
        off.o[p].set("TotalMax", hit_max);
        let _ = crit_min + crit_max;
        let mut highest = 0usize;
        for ti in 0..5 {
            let v = off.o[p].num(DMG_HIT_AVG[ti]);
            if v > 0.0 {
                off.new_mod(Mod::flag(DMG_COND_HAS_DAMAGE[ti]), "Config");
                if v > off.o[p].num(DMG_HIT_AVG[highest]) {
                    highest = ti;
                }
            }
        }
        if !off.flag_nil(&["IsHighestDamageTypeOVERRIDE"]) {
            off.new_mod(Mod::flag(DMG_COND_IS_HIGHEST[highest]), "Config");
        }
        if !off.skip_display {
            // Gain on hit / leech outputs are not part of the parity surface; enemy regeneration rate
            // (CalcOffence.lua:4558-4561).
            off.o[p].set("EnemyLifeRegen", off.esum(ModKind::Inc, Some(cfg), &["LifeRegen"]));
            off.o[p].set("EnemyManaRegen", off.esum(ModKind::Inc, Some(cfg), &["ManaRegen"]));
            off.o[p].set("EnemyEnergyShieldRegen", off.esum(ModKind::Inc, Some(cfg), &["EnergyShieldRegen"]));
        }
        let cc = off.o[p].num("CritChance");
        let avg_hit = if off.flag("fakeHit") { 0.0 } else { hit_avg * (1.0 - cc / 100.0) + crit_avg * cc / 100.0 };
        off.o[p].set("AverageHit", avg_hit);
        if off.flag("monsterExplode") && off.sd_true("hitChanceIsExplodeChance") {
            let ec = off.o[0].num("ExplodeChance");
            off.o[p].set("HitChance", ec);
        }
        let avg_dmg = avg_hit * off.o[p].num("HitChance") / 100.0;
        off.o[p].set("AverageDamage", avg_dmg);
        let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        let total = avg_dmg * speed_g * off.o[p].num("DpsMultiplier") * off.quantity;
        off.o[p].set("TotalDPS", total);
    }
    off.passes = passes;
    if is_attack {
        for (s, m) in [
            ("PreEffectiveCritChance", "AVERAGE"),
            ("CritChance", "CRIT"),
            ("PreEffectiveCritMultiplier", "AVERAGE"),
            ("CritMultiplier", "AVERAGE"),
            ("CritBifurcates", "AVERAGE"),
            ("AverageDamage", "DPS"),
            ("DpsMultiplier", "DPS"),
            ("AftershockChance", "AVERAGE"),
            ("AftershockEffect", "AVERAGE"),
            ("TotalDPS", "DPS"),
        ] {
            off.combine(s, m, None);
        }
        for k in DMG_STORED_COMBINED_AVG {
            off.combine(k, "DPS", None);
        }
        if off.has_type("CrossbowSkill") && !off.has_type("Grenade") {
            for s in ["FiringRate", "ReloadTime", "EffectiveReloadTime", "ReloadRate", "BoltCount", "EffectiveBoltCount", "TotalFiringTime", "ChanceToNotConsumeAmmo", "ChanceToReloadInstantly"] {
                off.combine(s, "AVERAGE", None);
            }
            off.data.insert("showAverage".into(), 0.0);
            off.flags.remove("showAverage");
            off.flags.insert("notAverage".into());
        }
        // AverageHit and per-type averages are per hand in PoB; expose the main hand's at top level
        // the way the oracle's sidebar reads them is not part of `output`, so leave them per hand.
    }
    // Burst damage, after the hands are combined.
    let repeats = off.o[0].num("Repeats");
    let mut bursts = off.sd("averageBurstHits").unwrap_or(if repeats > 1.0 { repeats } else { 1.0 });
    if off.flag("bothWeaponAttack") && off.sd_true("doubleHitsWhenDualWielding") {
        bursts *= 2.0;
    }
    off.o[0].set("AverageBurstHits", bursts);
    let avg = off.o[0].num("AverageDamage");
    let scfg = off.skill_cfg();
    let burst_damage = avg + avg * (bursts - 1.0) * seal_repeat_penalty(off, &scfg);
    off.o[0].set("AverageBurstDamage", burst_damage);
}

fn converted(off: &Off<'_, '_>, p: usize, to: usize) -> (f64, f64) {
    let (mut mn, mut mx) = (0.0, 0.0);
    for f in 0..5 {
        let c = off.conv.conv[f][to];
        if c > 0.0 {
            mn += off.o[p].get(DMG_MIN_BASE[f]).unwrap_or(0.0) * c;
            mx += off.o[p].get(DMG_MAX_BASE[f]).unwrap_or(0.0) * c;
        }
    }
    (mn, mx)
}

/// Damage gained as extra `damageType` (`calcGainedDamage`).
fn gained(off: &Off<'_, '_>, p: usize, to: usize) -> (f64, f64) {
    let (mut mn, mut mx) = (0.0, 0.0);
    for f in 0..5 {
        let g = off.gain[f][to];
        if g > 0.0 {
            let bmin = off.o[p].num(DMG_MIN_BASE[f]) * off.conv.mult[f];
            let bmax = off.o[p].num(DMG_MAX_BASE[f]) * off.conv.mult[f];
            let (cmin, cmax) = converted(off, p, f);
            mn += (bmin + cmin) * g;
            mx += (bmax + cmax) * g;
        }
    }
    (mn, mx)
}
