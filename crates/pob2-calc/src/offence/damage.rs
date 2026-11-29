//! Damage conversion tables, base/added/converted/gained damage, corpse explosion, and per-pass hit damage calculation.

use pob2_mods::round::{round, round0};
use pob2_mods::{Mod, ModFlags, ModKind};

use super::mitigation::{mitigation, seal_repeat_penalty};
use super::{is_elemental, weapon_source, OCfg, Off, DMG_TYPES};

/// `processDamageConversion`: per destination share (0..1) and the total percent, scaled to
/// 100 % when over.
// @spec CAP-08#6.3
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
// @spec CAP-08#6.3
pub fn conversion_table(skill: &[[f64; 5]; 5], global: &[[f64; 5]; 5]) -> ConversionTable {
    let mut t = ConversionTable::default();
    for (from, row) in skill.iter().enumerate() {
        let (c, total) = scale_conversion(*row);
        t.conv[from] = c;
        t.mult[from] = 1.0 - f64::min(total / 100.0, 1.0);
    }
    let globals: Vec<([f64; 5], f64)> = (0..5).map(|i| scale_conversion(global[i])).collect();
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
        for (ty, base, conv) in temp {
            if ty == from {
                t.mult[from] = base;
            } else {
                t.conv[from][ty] = base;
            }
            for (k, v) in conv.iter().enumerate() {
                t.conv[from][k] += v;
            }
        }
        let mut total = 0.0;
        for to in 0..5 {
            let c = round0(t.conv[from][to] * 100.0);
            t.conv[from][to] = c / 100.0;
            total += c;
        }
        t.mult[from] = 1.0 - f64::min(total / 100.0, 1.0);
    }
    t
}

// @spec CAP-08#6.3, CAP-06#6.5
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
        for t in DMG_TYPES {
            let pct = off.sd(&format!("{t}EffectiveExplodePercentage")).unwrap_or(0.0);
            let base = pct * monster_life / 100.0;
            off.data.insert(format!("{t}Min"), base);
            off.data.insert(format!("{t}Max"), base);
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

// @spec CAP-08#6.3, CAP-08#6.9
fn calc_damage(off: &Off<'_, '_>, cfg: &OCfg, p: usize, t: &str) -> (f64, f64) {
    let smin = off.o[p].num(&format!("{t}SummedMinBase"));
    let smax = off.o[p].num(&format!("{t}SummedMaxBase"));
    if smin == 0.0 && smax == 0.0 {
        return (0.0, 0.0);
    }
    let td = format!("{t}Damage");
    let names: Vec<&str> = if is_elemental(t) { vec!["Damage", &td, "ElementalDamage"] } else { vec!["Damage", &td] };
    let inc = 1.0 + off.sum(ModKind::Inc, cfg, &names) / 100.0;
    let more = off.more(cfg, &names);
    let more_min = off.more(cfg, &[&format!("Min{t}Damage")]);
    let more_max = off.more(cfg, &[&format!("Max{t}Damage")]);
    (round0(smin * inc * more * more_min), round0(smax * inc * more * more_max))
}

/// Crit, double / triple damage, culling, base / converted / gained damage, per-type hit damage
/// with enemy mitigation, averages and DPS for every pass, then the hand combination.
// @spec CAP-08#6.3, CAP-08#6.9
pub(super) fn damage(off: &mut Off<'_, '_>) {
    let env = off.env;
    let scfg = off.skill_cfg();
    let is_attack = off.is_attack;
    for pi in 0..off.passes.len() {
        let pass = off.passes[pi].clone();
        let mut cfg = pass.cfg.clone();
        let p = pass.idx;
        let source = &pass.source;
        off.o[p].set("FistOfWarDamageEffect", 1.0);
        off.o[p].set("AncestralCallDamageEffect", 1.0);
        off.o[p].set("AncestralEmpowermentDamageEffect", 1.0);
        off.o[p].set("AncestralEmpowermentCombinedDamageEffect", 1.0);
        if env.mode_combat {
            let max_count = off.sum(ModKind::Base, &cfg, &["RuthlessBlowMaxCount"]);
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
            let stun_mult = off.sum(ModKind::Base, &cfg, &["RuthlessBlowStunMultiplier"]) / 100.0;
            let eff = (chance / 100.0) * stun_mult;
            off.new_mod(Mod::num("EnemyHeavyStunBuildup", ModKind::More, eff * 100.0), "Ruthless Blows");

            // Ancestral Empowerment, Fist of War, and Ancestral Call uptime & damage effect (CalcOffence.lua:3691-3795).
            let speed_g = off.o[0].num("Speed");
            let more_boost = off.sum(ModKind::Base, &cfg, &["AncestralBoostMoreDamage"]) / 100.0;
            let max_hit_mode = off.flag_nil(&["Condition:WarcryMaxHit"]);
            let fow_cd = off.sum(ModKind::Base, &cfg, &["FistOfWarCooldown"]);
            let ac_cd = off.sum(ModKind::Base, &cfg, &["AncestralCallCooldown"]);
            let is_slam = off.has_type("Slam");
            let eligible_base = !off.has_type("Vaal") && !off.has_type("OtherThingUsesSkill");
            let has_anc_emp = off.flag_q(&cfg, &["AncestralEmpowerment"]);
            let mut max_boost_uptime = if off.flag_q(&cfg, &["MaxBoostedUptimeRatio"]) { 100.0 } else { 0.0 };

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
                let inc_boost = off.sum(ModKind::Inc, &cfg, &["AncestralBoostDamage"]);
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
        if off.flag_q(&cfg, &["NeverCrit"]) {
            off.o[p].set("PreEffectiveCritChance", 0.0);
            crit_chance = 0.0;
            off.o[p].set("CritMultiplier", 0.0);
            off.o[p].set("BonusCritDotMultiplier", 0.0);
            off.o[p].set("CritEffect", 1.0);
        } else if off.flag_q(&cfg, &["SpellSkillsCannotDealCriticalStrikesExceptOnFinalRepeat"]) {
            off.unsupported("SpellSkillsCannotDealCriticalStrikesExceptOnFinalRepeat", "final-repeat crit rule is not ported");
            crit_chance = 0.0;
        } else {
            let mut crit_override = off.override_q(&cfg, &["CritChance"]);
            if off.flag_q(&cfg, &["MainHandCritIsEqualToParent"]) && off.env.parent.is_some() {
                if let Some(c) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| w.get("CritChance")) {
                    crit_override = Some(c);
                }
            }
            let mut base_crit = crit_override.or(source.get("CritChance").copied()).unwrap_or(0.0);
            if let Some(b) = off.override_q(&cfg, &["CritChanceBase"]) {
                base_crit = b;
            } else if off.flag_q(&cfg, &["BaseCritFromMainHand"]) {
                base_crit = weapon_source(env, "Weapon 1", None).and_then(|w| w.get("CritChance").copied()).unwrap_or(0.0);
            }
            if crit_override == Some(100.0) {
                off.o[p].set("PreEffectiveCritChance", 100.0);
                crit_chance = 100.0;
                off.o[p].set("PreBifurcateCritChance", 100.0);
            } else {
                let (mut base, mut inc, mut more) = (0.0, 0.0, 1.0);
                if crit_override.is_none() {
                    base = off.sum(ModKind::Base, &cfg, &["CritChance"]) + if env.mode_effective { off.esum(ModKind::Base, None, &["SelfCritChance"]) } else { 0.0 };
                    inc = off.sum(ModKind::Inc, &cfg, &["CritChance"]) + if env.mode_effective { off.esum(ModKind::Inc, None, &["SelfCritChance"]) } else { 0.0 };
                    more = off.more(&cfg, &["CritChance"]);
                }
                crit_chance = round0((base_crit + base) * (1.0 + inc / 100.0) * more * 100.0) / 100.0;
                let cap = off.override_nil(&["CritChanceCap"]).unwrap_or_else(|| off.sum(ModKind::Base, &cfg, &["CritChanceCap"]));
                crit_chance = f64::min(crit_chance, cap);
                if base_crit + base > 0.0 {
                    crit_chance = f64::max(crit_chance, 0.0);
                }
                off.o[p].set("PreEffectiveCritChance", crit_chance);
                if env.mode_effective {
                    crit_chance = crit_chance * off.o[p].num("AccuracyHitChance") / 100.0;
                }
                if env.mode_effective && off.flag_q(&cfg, &["CritChanceLucky"]) {
                    crit_chance = (1.0 - (1.0 - crit_chance / 100.0).powi(2)) * 100.0;
                }
                off.o[p].set("PreBifurcateCritChance", crit_chance);
                if env.mode_effective && off.flag_q(&cfg, &["BifurcateCrit"]) {
                    crit_chance = (1.0 - (1.0 - crit_chance / 100.0).powi(2)) * 100.0;
                }
                if env.mode_effective && off.flag_q(&cfg, &["InevitableCriticalHits"]) && crit_chance > 0.0 {
                    inevitable_crits = true;
                    let cc = crit_chance / 100.0;
                    let nc = 1.0 - cc;
                    let mut bonus_mult = cc + 0.7 * nc * cc + 0.4 * nc * nc * cc + 0.1 * nc * nc * nc * cc;
                    if off.flag_q(&cfg, &["BifurcateCrit"]) {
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
            let multiplier = if off.flag_q(&cfg, &["NoCritMultiplier"]) {
                1.0
            } else {
                let mut extra = off.sum(ModKind::Base, &cfg, &["CritMultiplier"]) / 100.0;
                let extra_inc = 1.0 + off.sum(ModKind::Inc, &cfg, &["CritMultiplier"]) / 100.0;
                let extra_more = off.more_quirk(&["CritMultiplier"]);
                extra = extra * extra_inc * extra_more;
                if let Some(o) = off.override_q(&scfg, &["CritMultiplier"]) {
                    extra = o / 100.0;
                }
                off.o[p].set("PreEffectiveCritMultiplier", 1.0 + extra);
                if env.mode_effective && !inevitable_crits && off.flag_q(&cfg, &["BifurcateCrit"]) {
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
            let bcdm = (off.sum(ModKind::Base, &cfg, &["CritMultiplier"]) - 50.0) * off.sum(ModKind::Base, &cfg, &["CritMultiplierAppliesToDegen"]) / 10000.0;
            off.o[p].set("BonusCritDotMultiplier", bcdm);
        }
        // Double / triple damage.
        let tdc_crit = f64::min(off.sum(ModKind::Base, &cfg, &["TripleDamageChanceOnCrit"]), 100.0);
        off.o[p].set("TripleDamageChanceOnCrit", tdc_crit);
        // `Sum(...) or 0 + …`: Lua precedence keeps only the skill sum.
        let tdc = f64::min(off.sum(ModKind::Base, &cfg, &["TripleDamageChance"]), 100.0);
        off.o[p].set("TripleDamageChance", tdc);
        let tde = 2.0 * tdc / 100.0;
        off.o[p].set("TripleDamageEffect", tde);
        let ddc_crit = f64::min(off.sum(ModKind::Base, &cfg, &["DoubleDamageChanceOnCrit"]), 100.0);
        off.o[p].set("DoubleDamageChanceOnCrit", ddc_crit);
        let mut ddc = f64::min(off.sum(ModKind::Base, &cfg, &["DoubleDamageChance"]) + if env.mode_effective { off.esum(ModKind::Base, Some(&cfg), &["SelfDoubleDamageChance"]) } else { 0.0 } + ddc_crit * crit_chance / 100.0, 100.0);
        if tdc > 0.0 {
            ddc = f64::max(ddc - tdc * ddc / 100.0, 0.0);
        }
        off.o[p].set("DoubleDamageChance", ddc);
        let dde = ddc / 100.0;
        off.o[p].set("DoubleDamageEffect", dde);
        let scaled = 1.0 * (1.0 + dde + tde);
        off.o[p].set("ScaledDamageEffect", scaled);
        let dps_mult = off.sd("dpsMultiplier").unwrap_or(1.0) * off.calc_mod(&scfg, &["DPS"]);
        off.o[p].set("DpsMultiplier", dps_mult);
        let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        let hit_rate = off.o[p].num("HitChance") / 100.0 * speed_g * dps_mult;
        // Culling.
        let rarity = if off.eflag(None, &["Condition:Unique"]) {
            "Unique"
        } else if off.eflag(None, &["Condition:RareOrUnique"]) {
            "Rare"
        } else {
            "Normal"
        };
        let threshold = off.gc(&format!("CullingStrike{rarity}Threshold"));
        let mut critical_cull = off.override_q(&cfg, &["CriticalCullPercent"]).unwrap_or(if off.flag_q(&cfg, &["CritCanCull"]) { threshold } else { 0.0 });
        if critical_cull > 0.0 {
            critical_cull = f64::min(critical_cull, critical_cull * (1.0 - libm::pow(1.0 - crit_chance / 100.0, hit_rate)));
        }
        let regular_cull = off.override_q(&cfg, &["CullPercent"]).unwrap_or(if off.flag_q(&cfg, &["CanCull"]) { threshold } else { 0.0 });
        let inc_cull = 1.0 + off.sum(ModKind::Inc, &cfg, &["CullPercent"]) / 100.0;
        let cull = f64::max(critical_cull, regular_cull) * inc_cull;
        off.o[0].set("CullPercent", cull);
        off.o[0].set("CullMultiplier", 100.0 / (100.0 - cull));
        let lrp = off.esum(ModKind::Base, None, &["LifeReservationPercent"]);
        off.o[0].set("ReservationDpsMultiplier", 100.0 / (100.0 - lrp));
        // Gain table.
        let only_cold = off.flag_q(&scfg, &["DamageGainIsOnlyCold"]);
        for (f, from) in DMG_TYPES.iter().enumerate() {
            off.gain[f] = [0.0; 5];
            for (t, to) in DMG_TYPES.iter().enumerate() {
                let mut gn = vec![format!("DamageAs{to}"), format!("DamageGainAs{to}"), format!("{from}DamageAs{to}"), format!("{from}DamageGainAs{to}")];
                if is_elemental(from) {
                    gn.push(format!("ElementalDamageAs{to}"));
                    gn.push(format!("ElementalDamageGainAs{to}"));
                }
                if *from != "Chaos" {
                    gn.push(format!("NonChaosDamageAs{to}"));
                    gn.push(format!("NonChaosDamageGainAs{to}"));
                }
                let n: Vec<&str> = gn.iter().map(String::as_str).collect();
                let global = f64::max(off.sum(ModKind::Base, &scfg, &n), 0.0);
                let mut sn = vec![format!("SkillDamageGainAs{to}"), format!("Skill{from}DamageGainAs{to}")];
                if is_elemental(from) {
                    sn.push(format!("SkillElementalDamageGainAs{to}"));
                }
                if *from != "Chaos" {
                    sn.push(format!("SkillNonChaosDamageGainAs{to}"));
                }
                let n: Vec<&str> = sn.iter().map(String::as_str).collect();
                let skill = f64::max(off.sum(ModKind::Base, &scfg, &n), 0.0);
                if only_cold && *to != "Cold" {
                    off.gain[f][2] += (global + skill) / 100.0;
                } else {
                    off.gain[f][t] += (global + skill) / 100.0;
                }
            }
        }
        // Base hit damage.
        let base_mult = off.skill.level_row.as_ref().and_then(|r| r.get("baseMultiplier")).or(off.sd("baseMultiplier")).unwrap_or(1.0);
        for t in DMG_TYPES {
            let (tmin, tmax) = (format!("{t}Min"), format!("{t}Max"));
            let added_min = off.sum(ModKind::Base, &cfg, &[&tmin]) + off.esum(ModKind::Base, Some(&cfg), &[&format!("Self{tmin}")]);
            let added_max = off.sum(ModKind::Base, &cfg, &[&tmax]) + off.esum(ModKind::Base, Some(&cfg), &[&format!("Self{tmax}")]);
            let added_mult = off.calc_mod(&cfg, &[&format!("Added{t}Damage"), "AddedDamage"]);
            let g = |k: &str| source.get(k).copied().unwrap_or(0.0);
            let bmin = (g(&tmin) + g(&format!("{t}BonusMin")) + added_min * added_mult) * base_mult;
            let bmax = (g(&tmax) + g(&format!("{t}BonusMax")) + added_max * added_mult) * base_mult;
            off.o[p].set(&format!("{tmin}Base"), bmin);
            off.o[p].set(&format!("{tmax}Base"), bmax);
        }
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            let (cmin, cmax) = converted(off, p, ti);
            let (gmin, gmax) = gained(off, p, ti);
            let bmin = off.o[p].num(&format!("{t}MinBase"));
            let bmax = off.o[p].num(&format!("{t}MaxBase"));
            let m = off.conv.mult[ti];
            off.o[p].set(&format!("{t}SummedMinBase"), bmin * m + cmin + gmin);
            off.o[p].set(&format!("{t}SummedMaxBase"), bmax * m + cmax + gmax);
            off.o[p].set(&format!("{t}StoredCombinedAvg"), 0.0);
        }
        // Hit damage per type.
        let (mut hit_min, mut hit_max, mut hit_avg) = (0.0, 0.0, 0.0);
        let (mut crit_min, mut crit_max, mut crit_avg) = (0.0, 0.0, 0.0);
        let hit_flag = off.flag("hit");
        for pass_n in 1..=2 {
            cfg.skill_cond.insert("CriticalStrike".into(), pass_n == 1);
            for (ti, t) in DMG_TYPES.iter().enumerate() {
                let (mut dmin, mut dmax, mut davg) = (0.0, 0.0, 0.0);
                if hit_flag && off.can_deal[ti] {
                    let (a, b) = calc_damage(off, &cfg, p, t);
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
                    dmin *= all;
                    dmax *= all;
                    let lucky = if off.flag_q(&scfg, &["LuckyHits"])
                        || (pass_n == 2 && *t == "Lightning" && off.flag_q(&scfg, &["LightningNoCritLucky"]))
                        || (pass_n == 1 && off.flag_q(&scfg, &["CritLucky"]))
                        || (is_elemental(t) && off.flag_q(&scfg, &["ElementalLuckHits"]))
                    {
                        1.0
                    } else {
                        let base = f64::min(off.sum(ModKind::Base, &scfg, &[&format!("{t}LuckyHitsChance"), "LuckyHitsChance"]), 100.0) / 100.0;
                        // Phase 11: lucky spell crit damage (mechanics::poe2_stats).
                        if pass_n == 1 { f64::min(base + crate::mechanics::poe2_stats::lucky_spell_crit_chance(off, &scfg), 1.0) } else { base }
                    };
                    let not_lucky = dmin / 2.0 + dmax / 2.0;
                    let lucky_avg = dmin / 3.0 + 2.0 * dmax / 3.0;
                    davg = not_lucky * (1.0 - lucky) + lucky_avg * lucky;
                    let cc = off.o[p].num("CritChance");
                    if pass_n == 1 {
                        let v = off.o[p].num(&format!("{t}StoredCombinedAvg")) + davg * (cc / 100.0);
                        off.o[p].set(&format!("{t}StoredCombinedAvg"), v);
                        off.o[p].set(&format!("{t}StoredCritAvg"), davg);
                        off.o[p].set(&format!("{t}StoredCritMin"), dmin);
                        off.o[p].set(&format!("{t}StoredCritMax"), dmax);
                    } else {
                        let v = off.o[p].num(&format!("{t}StoredCombinedAvg")) + davg * (1.0 - cc / 100.0);
                        off.o[p].set(&format!("{t}StoredCombinedAvg"), v);
                        off.o[p].set(&format!("{t}StoredHitAvg"), davg);
                        off.o[p].set(&format!("{t}StoredHitMin"), dmin);
                        off.o[p].set(&format!("{t}StoredHitMax"), dmax);
                    }
                    if (dmin != 0.0 || dmax != 0.0) && env.mode_effective {
                        let eff = mitigation(off, &cfg, t, davg);
                        dmin *= eff;
                        dmax *= eff;
                        davg *= eff;
                        off.o[p].set(&format!("{t}EffMult"), eff);
                    }
                }
                if pass_n == 1 {
                    off.o[p].set(&format!("{t}CritAverage"), davg);
                    crit_avg += davg;
                    crit_min += dmin;
                    crit_max += dmax;
                } else {
                    off.o[p].set(&format!("{t}Min"), dmin);
                    off.o[p].set(&format!("{t}Max"), dmax);
                    off.o[p].set(&format!("{t}HitAverage"), davg);
                    hit_avg += davg;
                    hit_min += dmin;
                    hit_max += dmax;
                }
            }
        }
        if !is_attack {
            off.skill.cfg.skill_cond.insert("CriticalStrike".into(), false);
        }
        off.passes[pi].cfg = cfg.clone();
        off.o[p].set("TotalMin", hit_min);
        off.o[p].set("TotalMax", hit_max);
        let _ = crit_min + crit_max;
        let mut highest = 0usize;
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            let v = off.o[p].num(&format!("{t}HitAverage"));
            if v > 0.0 {
                off.new_mod(Mod::flag(&format!("Condition:{t}HasDamage")), "Config");
                if v > off.o[p].num(&format!("{}HitAverage", DMG_TYPES[highest])) {
                    highest = ti;
                }
            }
        }
        if !off.flag_nil(&["IsHighestDamageTypeOVERRIDE"]) {
            off.new_mod(Mod::flag(&format!("Condition:{}IsHighestDamageType", DMG_TYPES[highest])), "Config");
        }
        // Gain on hit / leech outputs are not part of the parity surface; enemy regeneration rate
        // (CalcOffence.lua:4558-4561).
        off.o[p].set("EnemyLifeRegen", off.esum(ModKind::Inc, Some(&cfg), &["LifeRegen"]));
        off.o[p].set("EnemyManaRegen", off.esum(ModKind::Inc, Some(&cfg), &["ManaRegen"]));
        off.o[p].set("EnemyEnergyShieldRegen", off.esum(ModKind::Inc, Some(&cfg), &["EnergyShieldRegen"]));
        let cc = off.o[p].num("CritChance");
        let avg_hit = hit_avg * (1.0 - cc / 100.0) + crit_avg * cc / 100.0;
        off.o[p].set("AverageHit", avg_hit);
        if off.flag("monsterExplode") && off.sd_true("hitChanceIsExplodeChance") {
            let ec = off.o[0].num("ExplodeChance");
            off.o[p].set("HitChance", ec);
        }
        let avg_dmg = avg_hit * off.o[p].num("HitChance") / 100.0;
        off.o[p].set("AverageDamage", avg_dmg);
        let bursts = off.o[p].get("AverageBurstHits").unwrap_or(1.0);
        off.o[0].set("AverageBurstHits", bursts);
        let abd = avg_dmg + avg_dmg * (bursts - 1.0) * seal_repeat_penalty(off, &scfg);
        off.o[0].set("AverageBurstDamage", abd);
        let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        let total = avg_dmg * speed_g * off.o[p].num("DpsMultiplier") * off.quantity;
        off.o[p].set("TotalDPS", total);
    }
    if is_attack {
        for (s, m) in [
            ("PreEffectiveCritChance", "AVERAGE"),
            ("CritChance", "CRIT"),
            ("PreEffectiveCritMultiplier", "AVERAGE"),
            ("CritMultiplier", "AVERAGE"),
            ("CritBifurcates", "AVERAGE"),
            ("AverageDamage", "DPS"),
            ("DpsMultiplier", "DPS"),
            ("TotalDPS", "DPS"),
        ] {
            off.combine(s, m, None);
        }
        for t in DMG_TYPES {
            off.combine(&format!("{t}StoredCombinedAvg"), "DPS", None);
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
}

// @spec CAP-08#6.3
fn converted(off: &Off<'_, '_>, p: usize, to: usize) -> (f64, f64) {
    let (mut mn, mut mx) = (0.0, 0.0);
    for (f, from) in DMG_TYPES.iter().enumerate() {
        let c = off.conv.conv[f][to];
        if c > 0.0 {
            mn += off.o[p].get(&format!("{from}MinBase")).unwrap_or(0.0) * c;
            mx += off.o[p].get(&format!("{from}MaxBase")).unwrap_or(0.0) * c;
        }
    }
    (mn, mx)
}

/// Damage gained as extra `damageType` (`calcGainedDamage`).
// @spec CAP-08#6.3
fn gained(off: &Off<'_, '_>, p: usize, to: usize) -> (f64, f64) {
    let (mut mn, mut mx) = (0.0, 0.0);
    for (f, from) in DMG_TYPES.iter().enumerate() {
        let bmin = off.o[p].num(&format!("{from}MinBase")) * off.conv.mult[f];
        let bmax = off.o[p].num(&format!("{from}MaxBase")) * off.conv.mult[f];
        let g = off.gain[f][to];
        if g > 0.0 {
            let (cmin, cmax) = converted(off, p, f);
            mn += (bmin + cmin) * g;
            mx += (bmax + cmax) * g;
        }
    }
    (mn, mx)
}
