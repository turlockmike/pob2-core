//! DoT, ailment DPS roll-up, culling strike, and Combined DPS aggregation.

use pob2_data::Diagnostic;
use pob2_mods::{KeywordFlags, ModFlags, ModKind};

use super::speed_dps::cost_per_second;
use super::{is_elemental, or0, Off, DMG_TYPES};
use crate::stat_keys::{DMG_DOT, DMG_DOT_EFF_MULT, DMG_DOT_MULT, DMG_MOD_NAMES, DMG_TAKEN_DOT_NAMES};
use crate::CAP08;

const AILMENT_ROLLUP: [(&str, &str, &str, &str, &str, &str); 3] = [
    ("bleed", "bleedCanStack", "BleedDamage", "BleedDPS", "TotalBleedDPS", "WithBleedDPS"),
    ("poison", "poisonCanStack", "PoisonDamage", "PoisonDPS", "TotalPoisonDPS", "WithPoisonDPS"),
    ("ignite", "igniteCanStack", "IgniteDamage", "IgniteDPS", "TotalIgniteDPS", "WithIgniteDPS"),
];

pub(super) fn dot_and_combined(off: &mut Off<'_, '_>) {
    let env = off.env;
    let scfg = off.skill_cfg();
    let cannot_dot = off.flag_q(&scfg, &["CannotDealDamageOverTime"]) || off.flag_nil(&["CannotDealDamageOverTime"]);
    let mut dot_flags = ModFlags::DOT | scfg.flags;
    let dot_kw = KeywordFlags(scfg.keyword_flags.0 & !KeywordFlags::HIT.0);
    for (flag, key) in [(ModFlags::AREA, "dotIsArea"), (ModFlags::PROJECTILE, "dotIsProjectile"), (ModFlags::SPELL, "dotIsSpell"), (ModFlags::ATTACK, "dotIsAttack"), (ModFlags::HIT, "dotIsHit")] {
        if dot_flags.contains(flag) && !off.sd_true(key) {
            dot_flags = ModFlags(dot_flags.0 & !flag.0);
        }
    }
    let mut dot_opt: Option<crate::skills::SkillCfg> = None;
    let mut taken_opt: Option<crate::skills::SkillCfg> = None;
    let cap = off.misc("DotDpsCap");
    let mut instance = 0.0;
    if !cannot_dot {
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            let base = if off.can_deal[ti] { off.sd(DMG_DOT[ti]).unwrap_or(0.0) } else { 0.0 };
            let existing = off.o[0].get(DMG_DOT[ti]).unwrap_or(0.0);
            if base > 0.0 || existing > 0.0 {
                let dot = dot_opt.get_or_insert_with(|| {
                    let mut d = scfg.clone();
                    d.flags = dot_flags;
                    d.keyword_flags = dot_kw;
                    d
                });
                let taken = taken_opt.get_or_insert_with(|| {
                    let mut tk = dot.clone();
                    if off.sd_true("dotIsSpell") {
                        tk.flags = ModFlags(tk.flags.0 & !ModFlags::SPELL.0);
                    }
                    tk
                });
                let mut tcfg = dot.clone();
                tcfg.keyword_flags |= dot_keyword(t);
                off.flags.insert("dot".into());
                let mut eff = 1.0;
                if env.mode_effective {
                    let ele = is_elemental(t);
                    let taken_inc = off.esum(ModKind::Inc, Some(taken), DMG_TAKEN_DOT_NAMES[ti]) + if ele { off.esum(ModKind::Inc, Some(taken), &["ElementalDamageTaken"]) } else { 0.0 };
                    let taken_more = off.emore(Some(taken), DMG_TAKEN_DOT_NAMES[ti]) * if ele { off.emore(Some(taken), &["ElementalDamageTaken"]) } else { 1.0 };
                    let resist = if ti == 0 {
                        f64::max(0.0, f64::min(off.esum(ModKind::Base, None, &["PhysicalDamageReduction"]), off.misc("EnemyPhysicalDamageReductionCap")))
                    } else {
                        off.resist_for_type(t, Some(&tcfg))
                    };
                    eff = (1.0 - resist / 100.0) * (1.0 + taken_inc / 100.0) * taken_more;
                    off.o[0].set(DMG_DOT_EFF_MULT[ti], eff);
                }
                let names = DMG_MOD_NAMES[ti];
                let mut inc = off.sum(ModKind::Inc, &tcfg, names);
                if off.flag_nil(&["dotIsHeraldOfAsh"]) {
                    inc -= off.sum(ModKind::Inc, &scfg, names);
                }
                let more = off.more(&tcfg, names);
                let mult = off.override_q(&tcfg, &["DotMultiplier"]).unwrap_or_else(|| off.sum(ModKind::Base, &tcfg, &["DotMultiplier"]) + off.sum(ModKind::Base, &tcfg, &[DMG_DOT_MULT[ti]]));
                let aura = if off.has_type("Aura") && !off.has_type("RemoteMined") { off.calc_mod(&tcfg, &["AuraEffect"]) * off.calc_mod(&scfg, &["Magnitude"]) } else { 1.0 };
                let total = base * (1.0 + inc / 100.0) * more * (1.0 + mult / 100.0) * aura * eff;
                if existing == 0.0 {
                    off.o[0].set(DMG_DOT[ti], total);
                    instance = f64::min(instance + total, cap);
                } else {
                    instance = f64::min(instance + total + existing, cap);
                }
            }
        }
    }
    off.o[0].set("TotalDotInstance", instance);
    if off.flag_nil(&["DotCanStack"]) {
        off.flags.insert("DotCanStack".into());
        let mut speed = off.o[0].num("Speed");
        if dot_kw.contains(KeywordFlags::MINE) {
            speed = off.o[0].num("MineLayingSpeed");
        } else if dot_kw.contains(KeywordFlags::TRAP) {
            speed = off.o[0].num("TrapThrowingSpeed");
        }
        let total = f64::min(instance * speed * off.o[0].num("Duration") * off.o[0].num("DpsMultiplier") * off.quantity, cap);
        off.o[0].set("TotalDot", total);
    } else if off.flag_nil(&["dotIsBurningGround"]) || off.flag_nil(&["dotIsCausticGround"]) || off.flag_nil(&["dotIsCorruptingBlood"]) {
        off.o[0].set("TotalDot", 0.0);
        let key = if off.flag_nil(&["dotIsBurningGround"]) {
            "BurningGroundDPS"
        } else if off.flag_nil(&["dotIsCausticGround"]) {
            "CausticGroundDPS"
        } else {
            "CorruptingBloodDPS"
        };
        if off.o[0].get(key).is_none_or(|v| v < instance) {
            let v = f64::max(off.o[0].num(key), instance);
            off.o[0].set(key, v);
        }
    } else {
        if off.flag_nil(&["DotCanStackAsTotems"]) && off.flag("totem") {
            off.flags.insert("DotCanStack".into());
        }
        off.o[0].set("TotalDot", instance);
    }
    if !off.skip_display {
        cost_per_second(off, &scfg);
    }
    // `pseudoHitAilment`: the notional hit only seeds its ailment (already derived above).
    if off.skill.skill_data_str.contains_key("pseudoHitAilment") {
        for k in ["AverageDamage", "AverageHit", "TotalDPS"] {
            off.o[0].set(k, 0.0);
        }
    }
    // Combined DPS.
    let show_avg = off.sd_true("showAverage");
    let base_dps = if show_avg { off.o[0].num("AverageDamage") } else { off.o[0].num("TotalDPS") };
    off.o[0].set("CombinedDPS", base_dps);
    off.o[0].set("CombinedAvg", base_dps);
    if off.flag("dot") {
        let v = base_dps + off.o[0].num("TotalDot");
        off.o[0].set("WithDotDPS", v);
    }
    for (lower, can_stack, dmg_key, dps_key, total_dps_key, with_dps_key) in AILMENT_ROLLUP {
        if off.flag(lower) {
            if off.flag(can_stack) {
                if show_avg {
                    let v = off.o[0].num("CombinedDPS") + off.o[0].num(dmg_key);
                    off.o[0].set("CombinedAvg", v);
                } else {
                    let v = base_dps + off.o[0].num(total_dps_key);
                    off.o[0].set(with_dps_key, v);
                }
            } else if show_avg {
                let d = off.o[0].num(dmg_key);
                off.o[0].set(with_dps_key, base_dps + d);
                let v = off.o[0].num("CombinedAvg") + d;
                off.o[0].set("CombinedAvg", v);
            } else {
                let v = base_dps + off.o[0].num(dps_key);
                off.o[0].set(with_dps_key, v);
            }
        } else {
            off.o[0].set(with_dps_key, base_dps);
        }
    }
    if off.flag("impale") {
        let impale_dps = off.o[0].num("ImpaleDPS");
        off.o[0].set("WithImpaleDPS", base_dps + impale_dps);
        if !show_avg {
            let v = off.o[0].num("CombinedDPS") + impale_dps;
            off.o[0].set("CombinedDPS", v);
        }
    }
    let g = |k: &str| off.o[0].get(k);
    let total_dot = or0(g("TotalDot"))
        + g("TotalPoisonDPS").or(g("PoisonDPS")).unwrap_or(0.0)
        + or0(g("CausticGroundDPS"))
        + g("TotalIgniteDPS").or(g("IgniteDPS")).unwrap_or(0.0)
        + or0(g("BurningGroundDPS"))
        + g("TotalBleedDPS").or(g("BleedDPS")).unwrap_or(0.0)
        + or0(g("CorruptingBloodDPS"))
        + or0(g("DecayDPS"));
    let capped = f64::min(total_dot, cap);
    off.o[0].set("TotalDotDPS", capped);
    if capped != total_dot {
        off.diags.push(Diagnostic::info("calc.dot_cap_reached", CAP08, off.skill.effect.id.clone(), "TotalDotDPS reached DotDpsCap"));
    }
    if !show_avg {
        let v = off.o[0].num("CombinedDPS") + capped;
        off.o[0].set("CombinedDPS", v);
    }
    let best_cull = f64::max(1.0, off.o[0].get("CullMultiplier").unwrap_or(1.0));
    let combined = off.o[0].num("CombinedDPS");
    off.o[0].set("CullingDPS", combined * (best_cull - 1.0));
    let rdm = off.o[0].get("ReservationDpsMultiplier").unwrap_or(1.0);
    off.o[0].set("ReservationDPS", combined * (rdm - 1.0));
    off.o[0].set("CombinedDPS", combined * best_cull * rdm);
}

/// `KeywordFlag[<Type>Dot]`.
pub fn dot_keyword(t: &str) -> KeywordFlags {
    match t {
        "Physical" => KeywordFlags::PHYSICAL_DOT,
        "Lightning" => KeywordFlags::LIGHTNING_DOT,
        "Cold" => KeywordFlags::COLD_DOT,
        "Fire" => KeywordFlags::FIRE_DOT,
        _ => KeywordFlags::CHAOS_DOT,
    }
}
