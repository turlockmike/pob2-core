//! Accuracy, hit chance, attack/cast speed, crit chance/multiplier, and enemy stun duration.

use pob2_mods::round::{floor_to, round, round0};
use pob2_mods::{Mod, ModKind, Tag};

use super::speed_dps::{channel_time, crossbow_reload_speed};
use super::{OCfg, Off};

/// `calcs.hitChance(evasion, accuracy)`: `clamp(round(acc × 1.25 / (acc + eva × 0.3) × 100), 5, 100)`,
/// 5 when accuracy < 0.
pub fn hit_chance(evasion: f64, accuracy: f64) -> f64 {
    f64::min(uncapped_hit_chance(evasion, accuracy), 100.0)
}

/// [`hit_chance`] without the 100% cap.
fn uncapped_hit_chance(evasion: f64, accuracy: f64) -> f64 {
    if accuracy < 0.0 {
        return 5.0;
    }
    f64::max(round0((accuracy * 1.25) / (accuracy + evasion * 0.3) * 100.0), 5.0)
}

/// Shortest time between hits of a patch that hits once when it detonates and is not replaced
/// while the limit of patches is reached (Earthquake's Aftershock): `DetonationTime / limit`.
fn detonation_hit_time(off: &Off<'_, '_>) -> Option<f64> {
    if !off.sd_true("hitRateLimitedByDetonation") {
        return None;
    }
    let (time, limit) = (off.o[0].num("DetonationTime"), off.o[0].num("ActiveEarthquakeLimit"));
    (time > 0.0 && limit > 0.0).then_some(time / limit)
}

pub(super) fn hit_and_speed(off: &mut Off<'_, '_>) {
    let env = off.env;
    let is_attack = off.is_attack;
    let scfg = off.skill_cfg();
    let mut passes = std::mem::take(&mut off.passes);
    // A higher hit frequency (Firestorm's Fire Infusion) shortens the time between hits. The per-enemy
    // hit rate limit below still applies.
    let frequency = off.sum(ModKind::Inc, &scfg, &[super::HIT_FREQUENCY]);
    if let (true, Some(t)) = (frequency != 0.0, off.sd("hitTimeOverride")) {
        off.data.insert("hitTimeOverride".into(), t / (1.0 + frequency / 100.0));
    }
    for pass in &mut passes {
        let cfg = &pass.cfg;
        let p = pass.idx;
        // Accuracy (single hoisted `bind_q!` for all `cfg` queries in this pass).
        let (base, base_vs, inc, inc_vs, acc_pen_mod, no_dist_pen, hit_mod, cannot_evade_q, enemy_block, reduce_enemy_block) = {
            let actors = Off::actors(env);
            bind_q!(q = cfg, actors);
            let sdb = &off.skill.skill_mod_db;
            let base = sdb.sum(ModKind::Base, &q, &["Accuracy"]);
            let base_vs = sdb.sum(ModKind::Base, &q, &["Accuracy", "AccuracyVsEnemy"]);
            let inc = sdb.sum(ModKind::Inc, &q, &["Accuracy"]);
            let inc_vs = sdb.sum(ModKind::Inc, &q, &["Accuracy", "AccuracyVsEnemy"]);
            let acc_pen_mod = (1.0 + sdb.sum(ModKind::Inc, &q, &["AccuracyPenalty"]) / 100.0) * sdb.more(&q, &["AccuracyPenalty"]);
            let no_dist_pen = env.player.flag(&q, &["NoAccuracyDistancePenalty"]);
            let hit_mod = if is_attack { (1.0 + sdb.sum(ModKind::Inc, &q, &["HitChance"]) / 100.0) * sdb.more(&q, &["HitChance"]) } else { 1.0 };
            let cannot_evade_q = is_attack && sdb.flag(&q, &["CannotBeEvaded"]);
            let enemy_block = env.enemy.sum(ModKind::Base, &q, &["BlockChance"]);
            let reduce_enemy_block = sdb.sum(ModKind::Base, &q, &["reduceEnemyBlock"]);
            (base, base_vs, inc, inc_vs, acc_pen_mod, no_dist_pen, hit_mod, cannot_evade_q, enemy_block, reduce_enemy_block)
        };
        let more = off.more(cfg, &["Accuracy"]);
        let more_vs = off.more(cfg, &["Accuracy", "AccuracyVsEnemy"]);
        let enemy_distance = off.psum(ModKind::Base, None, &["Multiplier:enemyDistance"]) / 10.0;
        let (fs, fe) = (off.misc("AccuracyFalloffStart"), off.misc("AccuracyFalloffEnd"));
        let capped = f64::max(f64::min(enemy_distance * 10.0, fe), fs);
        let mod_value = libm::floor(off.misc("MaxAccuracyRangePenalty") * acc_pen_mod);
        let penalty = 1.0 - ((capped - fs) / (fe - fs)) * mod_value / 100.0;
        let accuracy = f64::max(0.0, libm::floor(base * (1.0 + inc / 100.0) * more));
        off.o[p].set("Accuracy", accuracy);
        let mut acc_vs = f64::max(0.0, libm::floor(base_vs * (1.0 + inc_vs / 100.0) * more_vs));
        if !no_dist_pen {
            acc_vs = libm::floor(acc_vs * penalty);
        }
        let fake_hit = off.flag("fakeHit");
        if !is_attack || fake_hit {
            off.o[p].set("AccuracyHitChance", 100.0);
        } else {
            let eva = f64::max(round0(off.eval("Evasion")), 0.0);
            let cannot = cannot_evade_q || off.sd_true("cannotBeEvaded") || (env.mode_effective && off.eflag(None, &["CannotEvade"]));
            let hc = if cannot { 100.0 } else { hit_chance(eva, acc_vs) * hit_mod };
            off.o[p].set("AccuracyHitChance", hc);
            // "Chance to Hit with Attacks can exceed 100%": the excess is a multiplier of its hand.
            if off.flag_q(cfg, &["Condition:HitChanceCanExceed100"]) {
                let uncapped = f64::max(uncapped_hit_chance(eva, acc_vs) * hit_mod, hc);
                off.o[p].set("AccuracyHitChanceUncapped", uncapped);
                if uncapped > 100.0 {
                    let hand = if pass.label == "Off Hand" { "OffHandAttack" } else { "MainHandAttack" };
                    let excess = round(uncapped - 100.0, 2);
                    off.skill.skill_mod_db.add_mod(Mod::num("Multiplier:ExcessHitChance", ModKind::Base, excess).tag(Tag::condition(hand)));
                }
            }
        }
        let mut block = f64::max(f64::min(enemy_block, 100.0) - reduce_enemy_block, 0.0);
        if (off.eflag(None, &["CannotBlockAttacks"]) && is_attack) || fake_hit {
            block = 0.0;
        }
        off.o[p].set("enemyBlockChance", block);
        let hc = off.o[p].num("AccuracyHitChance") * (1.0 - block / 100.0);
        off.o[p].set("HitChance", hc);
        let cond = match pass.label {
            "Main Hand" => "MainHandAccRatingHigherThanMaxLife",
            "Off Hand" => "OffHandAccRatingHigherThanMaxLife",
            _ => "SkillAccRatingHigherThanMaxLife",
        };
        let life = env.output.num("Life");
        off.skill.skill_mod_db.set_condition(cond, accuracy > life);

        // Attack / cast rate.
        // `grantedEffect.castTime == 0`: an effect without a cast time (Lua `nil`, e.g. Infernal
        // Legion) is not 0 and falls through to `timeOverride`.
        let cast_time = off.skill.effect.cast_time.unwrap_or(0.0);
        let reps = off.o[0].get("Repeats").unwrap_or(1.0);
        if off.skill.effect.cast_time == Some(0.0) && off.sd("castTimeOverride").is_none() && !off.sd_true("triggered") {
            off.o[p].set("Time", 0.0);
            off.o[p].set("Speed", 0.0);
        } else if let Some(t) = off.sd("timeOverride") {
            off.o[p].set("Time", t);
            off.o[p].set("Speed", 1.0 / t);
        } else if off.sd_true("fixedCastTime") {
            off.o[p].set("Time", cast_time);
            off.o[p].set("Speed", 1.0 / cast_time);
        } else if off.sd("triggerTime").is_some() && off.sd_true("triggered") {
            let tt = off.sd("triggerTime").unwrap_or(0.0);
            let linked = off.sum(ModKind::Base, cfg, &["ActiveSkillsLinkedToTrigger"]);
            let inc_cd = off.sum(ModKind::Inc, cfg, &["CooldownRecovery"]);
            let t = tt / (1.0 + inc_cd / 100.0) * if linked > 0.0 { linked } else { 1.0 };
            off.o[p].set("Time", t);
            off.o[p].set("TriggerTime", t);
            off.o[p].set("Speed", 1.0 / t);
        } else if off.sd("triggerRate").is_some() && off.sd_true("triggered") {
            let r = off.sd("triggerRate").unwrap_or(0.0);
            off.o[p].set("Time", 1.0 / r);
            off.o[p].set("TriggerTime", 1.0 / r);
            off.o[p].set("Speed", r);
            off.data.insert("showAverage".into(), 0.0);
        } else {
            let (speed_base, more, inc, total_atk_time, total_cast_time) = {
                let actors = Off::actors(env);
                bind_q!(q = cfg, actors);
                let sdb = &off.skill.skill_mod_db;
                (
                    sdb.sum(ModKind::Base, &q, &["Speed"]),
                    sdb.more(&q, &["Speed"]),
                    sdb.sum(ModKind::Inc, &q, &["Speed"]),
                    sdb.sum(ModKind::Base, &q, &["TotalAttackTime"]),
                    sdb.sum(ModKind::Base, &q, &["TotalCastTime"]),
                )
            };
            let base_time = if is_attack {
                let mut rate = pass.source.get("AttackRate").copied();
                let speed_mult = off.sd("attackSpeedMultiplier").unwrap_or(0.0) + off.sd("attackSpeedFinal").unwrap_or(0.0);
                if let (true, Some(r)) = (speed_mult != 0.0, rate) {
                    rate = Some(r * (1.0 + speed_mult / 100.0));
                    pass.source.insert("AttackRate".into(), r * (1.0 + speed_mult / 100.0));
                }
                let additional = off.sd("additionalAttackTime").unwrap_or(0.0) / (1.0 + speed_mult / 100.0);
                if off.sd_true("castTimeOverridesAttackTime") {
                    off.sd("castTimeOverride").unwrap_or(cast_time / (1.0 + pass.source.get("AttackSpeedInc").copied().unwrap_or(0.0) / 100.0))
                } else {
                    let sat = off.calc_mod(&scfg, &["SkillAttackTime"]);
                    let b = 1.0 / rate.unwrap_or(1.0) + additional + speed_base;
                    if sat > 0.0 {
                        b * sat
                    } else {
                        b
                    }
                }
            } else {
                off.sd("castTimeOverride").or(off.skill.effect.cast_time).unwrap_or(1.0) + speed_base
            };
            off.o[p].set("Repeats", reps);
            let mut speed = if off.flag("warcry") {
                off.unsupported("WarcryCastTime", "warcry cast time is not ported");
                0.0
            } else {
                1.0 / (base_time / round((1.0 + inc / 100.0) * more, 2) + total_atk_time + total_cast_time)
            };
            off.o[p].set("CastRate", speed);
            if off.flag("selfCast") {
                speed *= env.output.num("ActionSpeedMod");
                off.o[p].set("CastRate", speed);
            }
            channel_time(off, p, speed);
            if off.flag("totem") {
                let tas = 1.0 + off.psum(ModKind::Inc, None, &["TotemActionSpeed"]) / 100.0;
                off.o[p].set("TotemActionSpeed", tas);
                speed *= tas;
                off.o[p].set("CastRate", speed);
            }
            if let Some(cd) = off.o[0].get("Cooldown") {
                off.o[p].set("Cooldown", cd);
                if !off.flag_q(&scfg, &["CooldownDoesNotLimitSkillSpeed"]) {
                    speed = f64::min(speed, 1.0 / cd * reps);
                }
            }
            if (off.o[p].get("Cooldown").is_some() && off.flag("selfCast")) || off.sd("maxHitRatePerEnemy").is_some() || off.sd("hitTimeOverride").is_some() || off.sd_true("hitRateLimitedByDetonation") {
                off.flags.insert("notAverage".into());
                off.flags.remove("showAverage");
                off.data.insert("showAverage".into(), 0.0);
            }
            if !off.has_type("Channel") {
                speed = f64::min(speed, off.misc("ServerTickRate") * reps);
            }
            speed = crossbow_reload_speed(off, p, speed);
            off.o[p].set("Speed", speed);
            off.o[p].set("Time", if speed == 0.0 { 0.0 } else { 1.0 / speed });
        }
        // Hit rate overrides.
        let triggered_on_death = off.sd_true("triggeredOnDeath");
        if (off.sd("hitTimeOverride").is_some() && !triggered_on_death) || off.sd("maxHitRatePerEnemy").is_some() {
            let mut hto = off.sd("hitTimeOverride");
            if let Some(m) = off.sd("maxHitRatePerEnemy") {
                if hto.is_none_or(|h| h < m) {
                    hto = Some(m);
                    off.data.insert("hitTimeOverride".into(), m);
                }
            }
            let ht = hto.unwrap_or(0.0);
            off.o[p].set("HitTime", ht);
            off.o[p].set("HitSpeed", 1.0 / ht);
        } else if let (Some(limit), Some(time), false) = (detonation_hit_time(off), off.o[p].get("Time"), triggered_on_death) {
            let ht = f64::max(time, limit);
            off.o[p].set("HitTime", ht);
            off.o[p].set("HitSpeed", 1.0 / ht);
        } else if let (Some(mult), Some(time), false) = (off.sd("hitTimeMultiplier"), off.o[p].get("Time"), triggered_on_death) {
            let mut ht = time * mult;
            if off.flag("channelRelease") {
                if let Some(m) = off.sd("minChannelTime") {
                    ht = f64::max(ht, m);
                }
            }
            off.o[p].set("HitTime", ht);
            let hs = match off.o[p].get("Cooldown") {
                Some(cd) if off.sd_true("triggered") => 1.0 / f64::max(ht, cd),
                Some(cd) if !off.flag("channelRelease") => 1.0 / (ht + cd),
                _ => 1.0 / ht,
            };
            off.o[p].set("HitSpeed", hs);
        }
    }
    off.passes = passes;
    let scfg = off.skill_cfg();
    if off.config_str("repeatMode").as_deref() == Some("FINAL") || off.flag_nil(&["OnlyFinalRepeat"]) {
        let r = off.o[0].get("Repeats").unwrap_or(1.0);
        off.new_mod(Mod::num("DPS", ModKind::More, -100.0 / r), "Only Final Repeat");
    }
    if off.flag_nil(&["TriggeredBySnipe"]) {
        off.flags.insert("channelRelease".into());
    }
    if is_attack {
        off.combine("AccuracyHitChance", "AVERAGE", None);
        off.combine("HitChance", "AVERAGE", None);
        off.combine("AccuracyHitChanceUncapped", "AVERAGE", None);
        off.combine("Speed", "HARMONICMEAN", None);
        off.combine("HitSpeed", "OR", None);
        off.combine("HitTime", "OR", None);
        off.combine("TriggerTime", "OR", None);
        let s = off.o[0].num("Speed");
        off.o[0].set("Time", if s == 0.0 { 0.0 } else { 1.0 / s });
        if off.flag_nil(&["UseOffhandAttackSpeed"]) {
            let (s, t) = (off.o[2].num("Speed"), off.o[2].num("Time"));
            off.o[0].set("Speed", s);
            off.o[0].set("Time", t);
        }
        let s = off.o[0].num("Speed");
        channel_time(off, 0, s);
        let triggered_on_death = off.sd_true("triggeredOnDeath");
        if let (Some(h), false) = (off.sd("hitTimeOverride"), triggered_on_death) {
            off.o[0].set("HitTime", h);
            off.o[0].set("HitSpeed", 1.0 / h);
        } else if let (Some(limit), Some(time), false) = (detonation_hit_time(off), off.o[0].get("Time"), triggered_on_death) {
            let ht = f64::max(time, limit);
            off.o[0].set("HitTime", ht);
            off.o[0].set("HitSpeed", 1.0 / ht);
        } else if let (Some(t), false) = (off.sd("timeOverride"), triggered_on_death) {
            off.o[0].set("Time", t);
        } else if let (Some(mult), Some(time), false) = (off.sd("hitTimeMultiplier"), off.o[0].get("Time"), triggered_on_death) {
            let mut ht = time * mult;
            if off.flag("channelRelease") {
                if let Some(m) = off.sd("minChannelTime") {
                    ht = f64::max(ht, m);
                }
            }
            off.o[0].set("HitTime", ht);
            let hs = match off.o[0].get("Cooldown") {
                Some(cd) if off.sd_true("triggered") => 1.0 / f64::max(ht, cd),
                Some(cd) => 1.0 / (ht + cd),
                None => f64::min(1.0 / ht, off.misc("ServerTickRate")),
            };
            off.o[0].set("HitSpeed", hs);
        }
    }
    let qm = f64::max(off.sum(ModKind::Base, &scfg, &["QuantityMultiplier"]), 1.0);
    off.quantity = qm;
    if qm > 1.0 {
        off.o[0].set("QuantityMultiplier", qm);
    }
}

/// `calcDamage`: `round(summed × (1 + INC/100) × MORE × MoreMin|Max)` over `Damage`,
/// `<Type>Damage` and `ElementalDamage` for elements.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StunDurationInputs {
    pub base: f64,
    pub inc_dur: f64,
    pub inc_dur_crit: f64,
    pub more_dur: f64,
    pub chance_to_double: f64,
    pub inc_recov: f64,
}

/// `output.EnemyStunDuration` (CalcOffence.lua:5873-5896): the crit-weighted average duration.
/// The `(minimum, maximum)` pair only feeds the breakdown, so only the average is returned.
pub fn enemy_stun_duration(i: StunDurationInputs, crit_chance: f64) -> f64 {
    let min = i.base * i.more_dur / (1.0 + i.inc_recov / 100.0);
    let mut dur = if i.inc_dur_crit != 0.0 && crit_chance != 0.0 {
        if crit_chance == 100.0 {
            min * (1.0 + (i.inc_dur + i.inc_dur_crit) / 100.0)
        } else {
            min * (1.0 + (i.inc_dur + i.inc_dur_crit * crit_chance / 100.0) / 100.0)
        }
    } else {
        min * (1.0 + i.inc_dur / 100.0)
    };
    if i.chance_to_double != 0.0 {
        dur *= 1.0 + i.chance_to_double / 100.0;
    }
    dur
}

/// Gather [`StunDurationInputs`] for pass `cfg` and set `EnemyStunDuration` on output `p`
/// (CalcOffence.lua:5867-5896).
pub fn set_enemy_stun_duration(off: &mut Off<'_, '_>, cfg: &OCfg, p: usize) {
    let i = StunDurationInputs {
        base: off.sd("baseStunDuration").unwrap_or(0.35),
        inc_dur: off.sum(ModKind::Inc, cfg, &["EnemyStunDuration"]),
        inc_dur_crit: off.sum(ModKind::Inc, cfg, &["EnemyStunDurationOnCrit"]),
        more_dur: off.more(cfg, &["EnemyStunDuration"]),
        chance_to_double: f64::min(off.sum(ModKind::Base, cfg, &["DoubleEnemyStunDurationChance"]) + off.esum(ModKind::Base, Some(cfg), &["SelfDoubleStunDurationChance"]), 100.0),
        inc_recov: off.esum(ModKind::Inc, None, &["StunRecovery"]),
    };
    let cc = off.o[p].num("CritChance");
    off.o[p].set("EnemyStunDuration", enemy_stun_duration(i, cc));
}

pub fn floor4(v: f64) -> f64 {
    floor_to(v, 4)
}

