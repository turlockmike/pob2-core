//! Player recovery (docs/specs/CAP-08 §6.1 stages 4 and 18, CAP-05 §6.5): the recovery step of
//! `mergeFlasks(env.flasks, true, …)` (`calcFlaskRecovery`: gradual Life / Mana flask recovery
//! for flasks whose effect is not removed at full) and the part of `calcs.defence` after the
//! pools — Darkness, Arcane Surge, recovery rate modifiers, leech caps and per-resource
//! regeneration (`<Resource>Regen`, `<Resource>Degen`, `<Resource>Recovery` and
//! `<Resource>RegenRecovery` for Mana, Life, Energy Shield, Rage and Ward).

use std::sync::OnceLock;

use pob2_mods::round::round;
use pob2_mods::{Mod, ModKind, ReadTrace, StatGroup};

use crate::perform::{merge_buff, Env};
use crate::stat_keys::with_concat;

struct RegenKeys {
    r: &'static str,
    regen: &'static str,
    regen_pair: &'static [&'static str],
    rate_mod: &'static str,
    no_cannot_pair: &'static [&'static str],
    regen_pct: &'static str,
    regen_inc: &'static str,
    degen: &'static str,
    degen_pct: &'static str,
    recovery: &'static str,
    overflow: &'static str,
    unaffected: &'static str,
    regen_recovery: &'static str,
    cond_can_gain: &'static str,
    cond_src: &'static str,
}

const REGEN_KEYS: [RegenKeys; 5] = [
    RegenKeys { r: "Mana", regen: "ManaRegen", regen_pair: &["ManaRegen", "ManaRecoveryRate"], rate_mod: "ManaRecoveryRateMod", no_cannot_pair: &["NoManaRegen", "CannotGainMana"], regen_pct: "ManaRegenPercent", regen_inc: "ManaRegenInc", degen: "ManaDegen", degen_pct: "ManaDegenPercent", recovery: "ManaRecovery", overflow: "OverflowManaRecovery", unaffected: "UnaffectedByManaRegen", regen_recovery: "ManaRegenRecovery", cond_can_gain: "Condition:CanGainMana", cond_src: "ManaRegen" },
    RegenKeys { r: "Life", regen: "LifeRegen", regen_pair: &["LifeRegen", "LifeRecoveryRate"], rate_mod: "LifeRecoveryRateMod", no_cannot_pair: &["NoLifeRegen", "CannotGainLife"], regen_pct: "LifeRegenPercent", regen_inc: "LifeRegenInc", degen: "LifeDegen", degen_pct: "LifeDegenPercent", recovery: "LifeRecovery", overflow: "OverflowLifeRecovery", unaffected: "UnaffectedByLifeRegen", regen_recovery: "LifeRegenRecovery", cond_can_gain: "Condition:CanGainLife", cond_src: "LifeRegen" },
    RegenKeys { r: "EnergyShield", regen: "EnergyShieldRegen", regen_pair: &["EnergyShieldRegen", "EnergyShieldRecoveryRate"], rate_mod: "EnergyShieldRecoveryRateMod", no_cannot_pair: &["NoEnergyShieldRegen", "CannotGainEnergyShield"], regen_pct: "EnergyShieldRegenPercent", regen_inc: "EnergyShieldRegenInc", degen: "EnergyShieldDegen", degen_pct: "EnergyShieldDegenPercent", recovery: "EnergyShieldRecovery", overflow: "OverflowEnergyShieldRecovery", unaffected: "UnaffectedByEnergyShieldRegen", regen_recovery: "EnergyShieldRegenRecovery", cond_can_gain: "Condition:CanGainEnergyShield", cond_src: "Energy ShieldRegen" },
    RegenKeys { r: "Rage", regen: "RageRegen", regen_pair: &["RageRegen", "RageRecoveryRate"], rate_mod: "RageRecoveryRateMod", no_cannot_pair: &["NoRageRegen", "CannotGainRage"], regen_pct: "RageRegenPercent", regen_inc: "RageRegenInc", degen: "RageDegen", degen_pct: "RageDegenPercent", recovery: "RageRecovery", overflow: "OverflowRageRecovery", unaffected: "UnaffectedByRageRegen", regen_recovery: "RageRegenRecovery", cond_can_gain: "Condition:CanGainRage", cond_src: "RageRegen" },
    RegenKeys { r: "Ward", regen: "WardRegen", regen_pair: &["WardRegen", "WardRecoveryRate"], rate_mod: "WardRecoveryRateMod", no_cannot_pair: &["NoWardRegen", "CannotGainWard"], regen_pct: "WardRegenPercent", regen_inc: "WardRegenInc", degen: "WardDegen", degen_pct: "WardDegenPercent", recovery: "WardRecovery", overflow: "OverflowWardRecovery", unaffected: "UnaffectedByWardRegen", regen_recovery: "WardRegenRecovery", cond_can_gain: "Condition:CanGainWard", cond_src: "WardRegen" },
];

/// Regeneration resources in PoB's order (`resources` of `calcs.defence`).
pub const REGEN_RESOURCES: [&str; 5] = ["Mana", "Life", "Energy Shield", "Rage", "Ward"];

/// `calcFlaskRecovery(type, item)` inputs of one flask.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FlaskRecoveryIn {
    /// `flaskData.<type>Base`.
    pub base: f64,
    /// `flaskData.duration`.
    pub duration: f64,
    /// `flaskData.instantPerc`.
    pub instant_perc: f64,
}

/// `flaskTotal / flaskDur` of `calcFlaskRecovery`: total = `base × (1 − instant/100) × (1 +
/// Flask<Type>Recovery INC/100) × MORE × (1 + FlaskDuration INC/100)` (with the low-life MORE
/// counter-scaled by flask effect for Life), duration = `dur × (1 + FlaskDuration INC/100) / (1 +
/// FlaskRecoveryRate INC/100) / (1 + Flask<Type>RecoveryRate INC/100)`.
// @spec CAP-05#6.5
#[allow(clippy::too_many_arguments)]
pub fn flask_recovery_rate(f: FlaskRecoveryIn, rec_inc: f64, rec_more: f64, rate_inc: f64, dur_inc: f64, total_rate_inc: f64, low_life_more: f64, effect_inc: f64, life: bool) -> f64 {
    let mut total = f.base * (1.0 - f.instant_perc / 100.0) * (1.0 + rec_inc / 100.0) * rec_more * (1.0 + dur_inc / 100.0);
    let dur = f.duration * (1.0 + dur_inc / 100.0) / (1.0 + total_rate_inc / 100.0) / (1.0 + rate_inc / 100.0);
    if low_life_more > 1.0 && life {
        total *= (low_life_more - 1.0) / (1.0 + effect_inc / 100.0) + 1.0;
    }
    total / dur
}

/// `mergeFlasks(env.flasks, true, …)` for the player (combat mode, after buff collection and
/// before charges): each Life / Mana flask whose effect is not removed at full yields
/// `<Type>Recovery` BASE (rerouted by `<Type>FlaskAppliesToEnergyShield|Life`,
/// `LifeFlaskRecoveryAppliesToWard`, suppressed by `<Type>FlaskDoesNotApply`), scaled by flask
/// effect and merged per `LifeFlask` / `ManaFlask` key so the largest value wins.
// @spec CAP-05#6.5, CAP-08#6.1
pub fn merge_flask_recovery(env: &mut Env<'_>) {
    if !env.mode_combat {
        return;
    }
    let q_player = pob2_mods::QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["FlaskEffect"]);
    let total_rate_inc = env.sum(ModKind::Inc, &["FlaskRecoveryRate"]);
    let dur_inc = env.sum(ModKind::Inc, &["FlaskDuration"]);
    let no_life = env.flag(&["CannotRecoverLifeOutsideLeech"]);
    let mut life_buff: Vec<Mod> = Vec::new();
    let mut mana_buff: Vec<Mod> = Vec::new();
    let flasks = env.flasks.clone();
    for slot in &flasks {
        let it = &slot.item;
        let (Some(fd), Some(base)) = (it.flask_data.as_ref(), slot.parsed.base.flask.as_ref()) else { continue };
        for (is_life, present, dest) in [(true, base.life.is_some() && !no_life, &mut life_buff), (false, base.mana.is_some(), &mut mana_buff)] {
            if !present {
                continue;
            }
            let (b, not_removed, k_not_rem, k_rec, k_rate, k_no_app, k_rec_stat, k_to_es, k_to_life) = if is_life {
                (fd.life_base, fd.life_effect_not_removed, "LifeFlaskEffectNotRemoved", "FlaskLifeRecovery", "FlaskLifeRecoveryRate", "LifeFlaskDoesNotApply", "LifeRecovery", "LifeFlaskAppliesToEnergyShield", "LifeFlaskAppliesToLife")
            } else {
                (fd.mana_base, fd.mana_effect_not_removed, "ManaFlaskEffectNotRemoved", "FlaskManaRecovery", "FlaskManaRecoveryRate", "ManaFlaskDoesNotApply", "ManaRecovery", "ManaFlaskAppliesToEnergyShield", "ManaFlaskAppliesToLife")
            };
            if !(not_removed || env.flag(&[k_not_rem])) {
                continue;
            }
            let input = FlaskRecoveryIn { base: b.unwrap_or(0.0), duration: fd.duration, instant_perc: fd.instant_perc };
            let rate = flask_recovery_rate(input, env.sum(ModKind::Inc, &[k_rec]), env.more(&[k_rec]), env.sum(ModKind::Inc, &[k_rate]), dur_inc, total_rate_inc, env.more(&["FlaskLifeRecoveryLowLife"]), effect_inc, is_life);
            let name = it.title.clone().unwrap_or_else(|| it.name.clone());
            let mut out: Vec<Mod> = Vec::new();
            let m = |stat: &str, v: f64| crate::perform::sourced(Mod::num(stat, ModKind::Base, v), &name);
            if !env.flag(&[k_no_app]) {
                out.push(m(k_rec_stat, rate));
            }
            if env.flag(&[k_to_es]) {
                out.push(m("EnergyShieldRecovery", rate));
            }
            if env.flag(&[k_to_life]) {
                out.push(m("LifeRecovery", rate));
            }
            let ward = if is_life { env.sum(ModKind::Base, &["LifeFlaskRecoveryAppliesToWard"]) } else { 0.0 };
            if ward > 0.0 {
                out.push(m("WardRecovery", rate * ward / 100.0));
            }
            let mut effect = effect_inc + fd.effect_inc;
            if it.rarity == pob2_model::Rarity::Magic && !(base.life.is_some() || base.mana.is_some()) {
                effect += env.player.sum(ModKind::Inc, &q_player, &["MagicUtilityFlaskEffect"]);
            }
            let scaled = if effect == 0.0 { out } else { crate::item::scale_mods(&out, 1.0 + effect / 100.0) };
            merge_buff(dest, scaled);
        }
    }
    if !env.flag(&["FlasksDoNotApplyToPlayer"]) {
        env.player.add_list(life_buff);
        env.player.add_list(mana_buff);
    }
}

/// `calcs.doActorDarkness`: `Darkness = BASE × (1 + INC/100)`, reserved capped by it.
// @spec CAP-08#6.2
pub fn darkness(env: &mut Env<'_>) {
    let d = env.sum(ModKind::Base, &["Darkness"]) * (1.0 + env.sum(ModKind::Inc, &["Darkness"]) / 100.0);
    env.out("Darkness", d);
    let reserved = f64::min(env.sum(ModKind::Base, &["ReservedDarkness"]), d);
    env.out("ReservedDarkness", reserved);
    env.out("UnreservedDarkness", d - reserved);
}

/// Arcane Surge (`AffectedByArcaneSurge` / `Condition:ArcaneSurge`): Mana (or Life) regeneration
/// MORE and cast speed INC scaled by `ArcaneSurgeEffect` + `BuffEffectOnSelf`.
// @spec CAP-08#6.5
pub(crate) fn arcane_surge(env: &mut Env<'_>) {
    let q = env.q();
    if !(env.player.get_condition("AffectedByArcaneSurge", &q) || env.flag(&["Condition:ArcaneSurge"])) {
        return;
    }
    env.player.set_condition("AffectedByArcaneSurge", true);
    let effect = 1.0 + env.sum(ModKind::Inc, &["ArcaneSurgeEffect", "BuffEffectOnSelf"]) / 100.0;
    let regen = env.max(&["ArcaneSurgeManaRegen"]).unwrap_or(20.0) * effect;
    let stat = if env.flag(&["ArcaneSurgeLifeRegen"]) { "LifeRegen" } else { "ManaRegen" };
    env.new_mod(Mod::num(stat, ModKind::More, regen), "Arcane Surge");
    let cast = env.max(&["ArcaneSurgeCastSpeed"]).unwrap_or(15.0) * effect;
    let mut m = Mod::num("Speed", ModKind::Inc, cast);
    m.flags = pob2_mods::ModFlags::CAST;
    env.new_mod(m, "Arcane Surge");
    let dmg = env.max(&["ArcaneSurgeDamage"]).unwrap_or(0.0);
    if dmg != 0.0 {
        let mut m = Mod::num("Damage", ModKind::More, dmg * effect);
        m.flags = pob2_mods::ModFlags::SPELL;
        env.new_mod(m, "Arcane Surge");
    }
}

/// Recovery rate modifiers and leech caps of `calcs.defence`.
// @spec CAP-08#6.5
fn recovery_rates_and_leech(env: &mut Env<'_>) {
    let life_rate = if env.flag(&["CannotRecoverLifeOutsideLeech"]) { 1.0 } else { env.calc_mod(&["LifeRecoveryRate"]) };
    env.out("LifeRecoveryRateMod", life_rate);
    let mana_rate = env.calc_mod(&["ManaRecoveryRate"]);
    env.out("ManaRecoveryRateMod", mana_rate);
    let es_rate = env.calc_mod(&["EnergyShieldRecoveryRate"]);
    env.out("EnergyShieldRecoveryRateMod", es_rate);
    let (life, es, mana) = (env.output.num("Life"), env.output.num("EnergyShield"), env.output.num("Mana"));
    let v = |env: &Env<'_>, n: &str| env.val(n);
    let life_inst = life * v(env, "MaxLifeLeechInstance") / 100.0;
    env.out("MaxLifeLeechInstance", life_inst);
    let life_rate_pct = v(env, "MaxLifeLeechRate");
    env.out("MaxLifeLeechRatePercent", life_rate_pct);
    env.out("MaxLifeLeechRate", life * life_rate_pct / 100.0);
    let es_inst = es * v(env, "MaxEnergyShieldLeechInstance") / 100.0;
    env.out("MaxEnergyShieldLeechInstance", es_inst);
    let es_leech = es * v(env, "MaxEnergyShieldLeechRate") / 100.0;
    env.out("MaxEnergyShieldLeechRate", es_leech);
    let mana_inst = mana * v(env, "MaxManaLeechInstance") / 100.0;
    env.out("MaxManaLeechInstance", mana_inst);
    let mana_leech = mana * v(env, "MaxManaLeechRate") / 100.0;
    env.out("MaxManaLeechRate", mana_leech);
}

/// Pre-hashed stat group of every modifier that can produce non-zero regeneration, degen,
/// recovery, or overflow for resource `i`.
// @spec CAP-08#6.5, CAP-09#6.2
fn regen_group(i: usize) -> &'static StatGroup {
    static GROUPS: OnceLock<[StatGroup; 5]> = OnceLock::new();
    &GROUPS.get_or_init(|| {
        std::array::from_fn(|idx| {
            let rk = &REGEN_KEYS[idx];
            StatGroup::from_names(
                rk.regen_pair
                    .iter()
                    .copied()
                    .chain([rk.regen, rk.regen_pct, rk.degen, rk.degen_pct, rk.recovery, rk.overflow]),
            )
        })
    })[i]
}

/// Regeneration of one resource index `i` in [`REGEN_RESOURCES`].
// @spec CAP-08#6.5, CAP-05#6.5
fn regeneration_one(env: &mut Env<'_>, i: usize) {
    let rk = &REGEN_KEYS[i];
    if !ReadTrace::is_recording() && !env.player.has_any_in_group(regen_group(i)) {
        env.out(rk.regen, 0.0);
        env.out(rk.regen_inc, 0.0);
        env.out(rk.degen, 0.0);
        env.out(rk.recovery, 0.0);
        env.out(rk.regen_recovery, 0.0);
        env.out(rk.regen_pct, 0.0);
        return;
    }
    let resource_name = REGEN_RESOURCES[i];
    let pool = env.output.get(rk.r).unwrap_or(0.0);
    let mut inc = env.sum(ModKind::Inc, rk.regen_pair);
    let more = env.more(rk.regen_pair);
    let mut regen_rate = 0.0;
    let rate_mod = env.output.get(rk.rate_mod).unwrap_or(1.0);
    if env.flag(rk.no_cannot_pair) {
        env.out(rk.regen, 0.0);
    } else {
        if inc != 0.0 {
            for (j, next) in REGEN_RESOURCES.iter().enumerate().skip(i + 1) {
                let nk = &REGEN_KEYS[j];
                if with_concat(&[rk.r, "RegenTo", nk.r, "Regen"], |k| env.flag(&[k])) {
                    env.new_mod(Mod::num(nk.regen, ModKind::Inc, inc), &format!("{resource_name} instead applies to {next}"));
                    inc = 0.0;
                }
            }
        }
        let base_regen = env.sum(ModKind::Base, &[rk.regen]) + pool * env.sum(ModKind::Base, &[rk.regen_pct]) / 100.0;
        let regen = base_regen * (1.0 + inc / 100.0) * more;
        if regen != 0.0 {
            for (j, next) in REGEN_RESOURCES.iter().enumerate().skip(i + 1) {
                let nk = &REGEN_KEYS[j];
                if with_concat(&[rk.r, "RegenerationRecovers", nk.r], |k| env.flag(&[k])) {
                    env.new_mod(Mod::num(nk.recovery, ModKind::Base, regen), &format!("{resource_name} Regeneration Recovers {next}"));
                }
            }
        }
        regen_rate = round(regen, 1);
        env.out(rk.regen, regen_rate);
    }
    env.out(rk.regen_inc, inc);
    let base_degen = env.sum(ModKind::Base, &[rk.degen]) + pool * env.sum(ModKind::Base, &[rk.degen_pct]) / 100.0;
    let degen = if base_degen > 0.0 { base_degen * env.calc_mod(&[rk.degen]) } else { 0.0 };
    env.out(rk.degen, degen);
    let recovery = env.sum(ModKind::Base, &[rk.recovery]) * rate_mod;
    env.out(rk.recovery, recovery);
    let overflow = env.sum(ModKind::Base, &[rk.overflow]);
    let unaffected = env.flag(&[rk.unaffected]);
    let mut total = if unaffected { 0.0 } else { regen_rate } - degen + recovery + overflow;
    if i == 1 && env.flag(&["ZealotsOath"]) && total > 0.0 {
        env.new_mod(Mod::num("OverflowEnergyShieldRecovery", ModKind::Base, total - recovery), "Zealot's Oath");
        total = 0.0;
    }
    env.out(rk.regen_recovery, total);
    if total > 0.0 {
        env.new_mod(Mod::flag(rk.cond_can_gain), rk.cond_src);
    }
    env.out(rk.regen_pct, if pool > 0.0 { round(total / pool * 100.0, 1) } else { 0.0 });
}

/// Regeneration of `calcs.defence` per resource: `regen = (BASE + pool × RegenPercent/100) ×
/// (1 + INC/100) × MORE` rounded to 0.1 (zero with `No<R>Regen` / `CannotGain<R>`), the legacy
/// INC redirect `<R>RegenTo<Next>Regen`, Pious Path `<R>RegenerationRecovers<Next>`, degen,
/// `<R>Recovery × <R>RecoveryRateMod`, overflow recovery, Zealot's Oath and `CanGain<R>`;
/// `<R>RegenRecovery = regen (0 if UnaffectedBy<R>Regen) − degen + recovery + overflow`.
// @spec CAP-08#6.5, CAP-05#6.5
pub fn regeneration(env: &mut Env<'_>) {
    for i in 0..REGEN_RESOURCES.len() {
        regeneration_one(env, i);
    }
}

/// `calcLib.getConvertedModTags(mod, multiplier)`: tag copies with a `limitTotal` tag's
/// `limit` scaled by the conversion multiplier.
// @spec CAP-08#6.5, CAP-03#4.2
fn converted_tags(m: &Mod, mult: f64) -> Vec<pob2_mods::Tag> {
    m.tags
        .iter()
        .map(|t| match (t.flag("limitTotal"), t.num("limit")) {
            (true, Some(l)) => t.clone().with("limit", l * mult),
            _ => t.clone(),
        })
        .collect()
}

/// Energy Shield recharge conversions of `calcs.defence`: Armour (`ArmourAppliesToEnergyShieldRecharge`,
/// floored by the `ImprovedArmourAppliesToEnergyShieldRecharge` multiplier), Movement Speed
/// and Mana Regeneration INC mods also become `EnergyShieldRecharge` INC.
// @spec CAP-08#6.5
fn energy_shield_recharge_conversions(env: &mut Env<'_>) {
    let mut add: Vec<Mod> = Vec::new();
    if env.flag(&["ArmourAppliesToEnergyShieldRecharge"]) {
        let mult = env.max(&["ImprovedArmourAppliesToEnergyShieldRecharge"]).unwrap_or(100.0) / 100.0;
        for r in env.player.tabulate(Some(ModKind::Inc), &env.q(), &["Armour", "ArmourAndEvasion", "Defences"]) {
            let mut m = r.modifier.clone();
            m.name = "EnergyShieldRecharge".into();
            m.value = pob2_mods::ModValue::Number(libm::floor(r.modifier.number().unwrap_or(0.0) * mult));
            m.tags = converted_tags(r.modifier, mult);
            add.push(m);
        }
    }
    for (flag, stat) in [("MovementSpeedAppliesToEnergyShieldRecharge", "MovementSpeed"), ("ManaRegenAppliesToEnergyShieldRecharge", "ManaRegen")] {
        if env.flag(&[flag]) {
            for r in env.player.tabulate(Some(ModKind::Inc), &env.q(), &[stat]) {
                let mut m = r.modifier.clone();
                m.name = "EnergyShieldRecharge".into();
                add.push(m);
            }
        }
    }
    env.player.add_list(add);
}

/// Energy Shield recharge of `calcs.defence`: `pool × EnergyShieldRechargeBase × (1 + INC/100)
/// × MORE × <pool>RecoveryRateMod` rounded to 0.1 — as `LifeRecharge` when
/// `EnergyShieldRechargeAppliesToLife`, else `EnergyShieldRecharge` (0 with
/// `NoEnergyShieldRecharge` / `CannotGainEnergyShield`) — and the recharge delay
/// `(override or 4 + BASE EnergyShieldRechargeFaster) / (1 + INC EnergyShieldRechargeFaster/100)`.
// @spec CAP-08#6.5
pub fn energy_shield_recharge(env: &mut Env<'_>) {
    let to_life = env.flag(&["EnergyShieldRechargeAppliesToLife"]) && !env.flag(&["CannotRecoverLifeOutsideLeech"]);
    let to_es = !(env.flag(&["NoEnergyShieldRecharge"]) || env.flag(&["CannotGainEnergyShield"]) || to_life);
    if !(to_life || to_es) {
        env.out("EnergyShieldRecharge", 0.0);
        return;
    }
    let inc = env.sum(ModKind::Inc, &["EnergyShieldRecharge"]);
    let more = env.more(&["EnergyShieldRecharge"]);
    let base = env.game.misc("EnergyShieldRechargeBase");
    let (pool, rate, key) = if to_life { ("Life", "LifeRecoveryRateMod", "LifeRecharge") } else { ("EnergyShield", "EnergyShieldRecoveryRateMod", "EnergyShieldRecharge") };
    let recharge = env.output.num(pool) * base * (1.0 + inc / 100.0) * more;
    let v = round(recharge * env.output.num(rate), 1);
    env.out(key, v);
    let delay_base = env.override_num(&["EnergyShieldRechargeBase"]).unwrap_or_else(|| env.game.misc("EnergyShieldRechargeDelay") + env.sum(ModKind::Base, &["EnergyShieldRechargeFaster"]));
    let delay = delay_base / (1.0 + env.sum(ModKind::Inc, &["EnergyShieldRechargeFaster"]) / 100.0);
    env.out("EnergyShieldRechargeDelay", delay);
}

/// `-- Life Recoverable` of `calcs.defence`: the unreserved Life, capped at `Life ×
/// LowLifePercentage / 100` when configured on Low Life, the cancellable reservation share
/// with `DamageInsteadReservesLife`, and at least 1.
// @spec CAP-08#6.2, CAP-08#6.5
pub fn life_recoverable(env: &mut Env<'_>) {
    let unreserved = env.output.num("LifeUnreserved");
    let mut v = unreserved;
    if env.config_low_life {
        let pct = env.output.get("LowLifePercentage").unwrap_or_else(|| env.game.misc("LowPoolThreshold"));
        v = f64::min(env.output.num("Life") * pct / 100.0, unreserved);
    }
    if env.flag(&["DamageInsteadReservesLife"]) {
        v = env.output.num("LifeCancellableReservation") / 100.0 * env.output.num("Life");
    }
    env.out("LifeRecoverable", f64::max(v, 1.0));
}

/// The recovery block of `calcs.defence` after the pools and reservation.
// @spec CAP-08#6.5, CAP-08#6.2
pub fn recovery(env: &mut Env<'_>) {
    darkness(env);
    arcane_surge(env);
    recovery_rates_and_leech(env);
    energy_shield_recharge_conversions(env);
    regeneration(env);
    energy_shield_recharge(env);
    life_recoverable(env);
}

/// Core recovery needed for `offence_defence` (`ArcaneSurge`, Life/ES recovery rates, and Life/ES
/// regeneration). Returns `true` when Mana regeneration can redirect into Life or ES.
// @spec CAP-08#6.5, CAP-09#6.2
pub(crate) fn mana_regen_feeds_life_or_es(env: &Env<'_>) -> bool {
    env.flag(&["ManaRegenToLifeRegen", "ManaRegenToEnergyShieldRegen", "ManaRegenerationRecoversLife", "ManaRegenerationRecoversEnergyShield"])
}

/// Core recovery block for `offence_defence` sweeps: skips darkness, leech caps, ES recharge,
/// and Mana/Rage/Ward regeneration unless Mana regeneration redirects into Life or ES.
// @spec CAP-08#6.5, CAP-08#6.2, CAP-09#6.2
pub(crate) fn recovery_offdef(env: &mut Env<'_>) {
    arcane_surge(env);
    recovery_offdef_after_arcane_surge(env);
}

/// [`recovery_offdef`] after [`arcane_surge`] (so traced snapshot analysis can attach Arcane
/// Surge's cast-speed/spell-damage reads directly to player offence).
// @spec CAP-08#6.5, CAP-08#6.2, CAP-09#6.2
pub(crate) fn recovery_offdef_after_arcane_surge(env: &mut Env<'_>) {
    let life_rate = if env.flag(&["CannotRecoverLifeOutsideLeech"]) { 1.0 } else { env.calc_mod(&["LifeRecoveryRate"]) };
    env.out("LifeRecoveryRateMod", life_rate);
    let es_rate = env.calc_mod(&["EnergyShieldRecoveryRate"]);
    env.out("EnergyShieldRecoveryRateMod", es_rate);
    if mana_regen_feeds_life_or_es(env) {
        let mana_rate = env.calc_mod(&["ManaRecoveryRate"]);
        env.out("ManaRecoveryRateMod", mana_rate);
        regeneration_one(env, 0);
    }
    regeneration_one(env, 1);
    regeneration_one(env, 2);
}

/// Extra recovery outputs omitted by [`recovery_offdef`] (for separate tracing during snapshot
/// backward-dataflow analysis).
// @spec CAP-08#6.5, CAP-08#6.2, CAP-09#6.2
pub(crate) fn recovery_extra_after_offdef(env: &mut Env<'_>, ran_mana: bool) {
    darkness(env);
    if !ran_mana {
        let mana_rate = env.calc_mod(&["ManaRecoveryRate"]);
        env.out("ManaRecoveryRateMod", mana_rate);
    }
    let (life, es, mana) = (env.output.num("Life"), env.output.num("EnergyShield"), env.output.num("Mana"));
    let v = |env: &Env<'_>, n: &str| env.val(n);
    env.out("MaxLifeLeechInstance", life * v(env, "MaxLifeLeechInstance") / 100.0);
    let life_rate_pct = v(env, "MaxLifeLeechRate");
    env.out("MaxLifeLeechRatePercent", life_rate_pct);
    env.out("MaxLifeLeechRate", life * life_rate_pct / 100.0);
    env.out("MaxEnergyShieldLeechInstance", es * v(env, "MaxEnergyShieldLeechInstance") / 100.0);
    env.out("MaxEnergyShieldLeechRate", es * v(env, "MaxEnergyShieldLeechRate") / 100.0);
    env.out("MaxManaLeechInstance", mana * v(env, "MaxManaLeechInstance") / 100.0);
    env.out("MaxManaLeechRate", mana * v(env, "MaxManaLeechRate") / 100.0);
    energy_shield_recharge_conversions(env);
    if !ran_mana {
        regeneration_one(env, 0);
    }
    regeneration_one(env, 3);
    regeneration_one(env, 4);
    energy_shield_recharge(env);
    life_recoverable(env);
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-05#6.5
    #[test]
    fn flask_recovery_rate_matches_calc_flask_recovery() {
        let f = FlaskRecoveryIn { base: 1000.0, duration: 4.0, instant_perc: 25.0 };
        // 1000 × 0.75 × 1.5 × 1 × 1.2 / (4 × 1.2 / 1.25 / 1.0) = 1350 / 3.84.
        let r = flask_recovery_rate(f, 50.0, 1.0, 0.0, 20.0, 25.0, 1.0, 0.0, true);
        assert!((r - 1350.0 / 3.84).abs() < 1e-9);
        // Low-life MORE 1.6 with 30% flask effect: total × ((0.6 / 1.3) + 1).
        let low = flask_recovery_rate(f, 0.0, 1.0, 0.0, 0.0, 0.0, 1.6, 30.0, true);
        assert!((low - 750.0 * (0.6 / 1.3 + 1.0) / 4.0).abs() < 1e-9);
        assert_eq!(flask_recovery_rate(f, 0.0, 1.0, 0.0, 0.0, 0.0, 1.6, 30.0, false), 750.0 / 4.0);
        assert_eq!(REGEN_RESOURCES[2], "Energy Shield");
    }
}
