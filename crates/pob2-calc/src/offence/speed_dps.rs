//! Cooldown formula, resource costs & cost-per-second, repeats, projectiles, channeling, crossbow ammo/reload, and skill hooks.

use std::collections::BTreeMap;

use pob2_mods::round::{floor_to, round, round0};
use pob2_mods::{Mod, ModFlags, ModKind, ModValue, QueryConfig};

use super::{OCfg, Off};
use crate::perform::Env;
use crate::skills::ActiveSkill;

/// `calcSkillCooldown`: `(base + added) / CooldownRecovery mod`, tick-rounded unless the skill
/// stores extra uses. Returns `(cooldown, added)`.
// @spec CAP-08#6.3, CAP-06#6.7, CAP-08#6.9
pub fn skill_cooldown(override_cd: Option<f64>, base: Option<f64>, added: f64, recovery_mod: f64, stores_uses: bool, tick_rate: f64) -> f64 {
    let cd_base = base.unwrap_or(0.0) + added;
    let cd = override_cd.unwrap_or(cd_base / f64::max(0.0, recovery_mod));
    if stores_uses {
        cd
    } else {
        libm::ceil(cd * tick_rate) / tick_rate
    }
}

/// The "cost per second for skills that don't already have one" pass of `calcs.offence`: for
/// every upfront resource with a positive `<Res>Cost` (and no `<Res>PerSecondHasCost` unless
/// Eldritch Battery converts it) on a skill with `Speed > 0` or a cooldown, adds
/// `<Res>Cost × useSpeed` to `<Res>PerSecondCost` (Mana → ES under `EnergyShieldProtectsMana`),
/// where `useSpeed` is the trap/mine, totem, full-unleash, crossbow-reload or plain
/// `(Speed or 1/Cooldown) / Repeats` rate.
// @spec CAP-06#6.7, CAP-08#6.3
pub(crate) fn cost_per_second(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let eb = off.pflag(None, &["EnergyShieldProtectsMana"]);
    for &(res, _, upfront, ..) in COST_ORDER.iter() {
        let o = &off.o[0];
        let cost = o.num(&format!("{res}Cost"));
        let speed = o.num("Speed");
        let cooldown = o.get("Cooldown");
        let has_per_second = o.num(&format!("{res}PerSecondHasCost")) != 0.0;
        if !(upfront && o.num(&format!("{res}HasCost")) != 0.0 && cost > 0.0 && (speed > 0.0 || cooldown.is_some())) {
            continue;
        }
        if has_per_second && !(eb && off.sum(ModKind::Base, scfg, &["ManaCostAsEnergyShieldCost"]) != 0.0) {
            continue;
        }
        let used = if eb && res == "Mana" { "ES" } else { res };
        let repeats = o.get("Repeats").unwrap_or(1.0);
        let cd_pos = cooldown.filter(|c| *c > 0.0);
        let use_speed = if off.flag("trap") || off.flag("mine") {
            let pre = o.get("TrapThrowingSpeed").or(o.get("MineLayingSpeed")).unwrap_or(0.0);
            match o.get("TrapCooldown").or(cooldown) {
                Some(c) if c > 0.0 => 1.0 / c,
                _ => pre,
            }
        } else if off.flag("totem") {
            let tps = o.num("TotemPlacementSpeed");
            (match cd_pos {
                Some(c) => {
                    if tps > 0.0 {
                        tps
                    } else {
                        1.0 / c
                    }
                }
                None => tps,
            }) / repeats
        } else if off.flag_nil(&["HasSeals"]) && off.flag_nil(&["DamageSeal"]) && off.flag_nil(&["UseMaxUnleash"]) {
            off.sd("hitTimeOverride").unwrap_or(0.0) / repeats
        } else if o.get("EffectiveReloadTime").is_some() {
            match o.get("EffectiveBoltCount") {
                None => 0.0,
                Some(_) => 1.0 / (o.num("TotalFiringTime") + o.num("EffectiveReloadTime")),
            }
        } else {
            (match cd_pos {
                Some(c) => {
                    if speed > 0.0 {
                        speed
                    } else {
                        1.0 / c
                    }
                }
                None => speed,
            }) / repeats
        };
        let key = format!("{used}PerSecondCost");
        let v = off.o[0].num(&key) + cost * use_speed;
        off.o[0].set(&format!("{used}PerSecondHasCost"), 1.0);
        off.o[0].set(&key, v);
    }
}

/// `output.ProjectileCount` of a projectile skill: 1 under `NoAdditionalProjectiles`, else
/// `(Σ BASE ProjectileCount + 2 × TwoAdditionalProjectilesChance/100 +
/// SurpassingProjectileChance/100) × MORE ProjectileCount`.
// @spec CAP-08#6.3
pub(super) fn projectile_count(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.flag("projectile") {
        return;
    }
    let n = if off.flag_q(scfg, &["NoAdditionalProjectiles"]) {
        1.0
    } else {
        let base = off.sum(ModKind::Base, scfg, &["ProjectileCount"]) + 2.0 * off.sum(ModKind::Base, scfg, &["TwoAdditionalProjectilesChance"]) / 100.0 + off.sum(ModKind::Base, scfg, &["SurpassingProjectileChance"]) / 100.0;
        base * off.more(scfg, &["ProjectileCount"])
    };
    off.o[0].set("ProjectileCount", n);
}

/// `runSkillFunc(kind)`: run the skill's natively registered hooks of that kind
/// ([`crate::hooks`]); unported ones were reported at the top of [`run`].
// @spec CAP-06#4.1, CAP-08#6.3
pub(super) fn run_hooks(off: &mut Off<'_, '_>, kind: &str) {
    for h in off.skill.hooks.clone() {
        if crate::hooks::kind(&h) == kind {
            if let Some(f) = crate::hooks::native(&h) {
                f(off);
            }
        }
    }
}

/// `skillData.channelTimeMultiplier`: `ChannelTime = max(mult / rate, minChannelTime)` with
/// `rate = Speed` (or `1 / channelTimeOverride`), and `ChannelSpeed = Speed`.
// @spec CAP-08#6.3
pub(super) fn channel_time(off: &mut Off<'_, '_>, p: usize, speed: f64) {
    let Some(mult) = off.sd("channelTimeMultiplier") else { return };
    let min_time = off.sd("minChannelTime").unwrap_or(0.0);
    let rate = match off.sd("channelTimeOverride") {
        Some(o) => 1.0 / o,
        None => speed,
    };
    off.o[p].set("ChannelTime", f64::max(mult / rate, min_time));
    off.o[p].set("ChannelSpeed", speed);
}

/// Crossbow calculations of `calcs.offence` (`calcCrossbowAmmoStats` +
/// `calcCrossbowReloadTime`): `ReplaceMod` the parent ammo skill's bolt-count / reload mods
/// into the bolt skill, inherit the ammo skill's base cost, and set `skillData.boltCount` /
/// `skillData.reloadTime` (weapon 1 `ReloadTime` / `calcLib.mod(ReloadSpeed, Speed)`).
// @spec CAP-08#6.3
pub(super) fn crossbow_ammo_stats(off: &mut Off<'_, '_>) {
    let Some(ammo) = off.skill.crossbow_ammo.clone() else { return };
    for m in ammo.mods {
        off.skill.skill_mod_db.replace_mod(m);
    }
    if let (Some(cost), Some(row)) = (ammo.cost, off.skill.level_row.as_mut()) {
        row.cost = cost;
    }
    let scfg = off.skill_cfg();
    let bolts = off.sum(ModKind::Base, &scfg, &["CrossbowBoltCount"]);
    off.data.insert("boltCount".into(), if ammo.from_ammo { bolts } else { f64::max(bolts, 1.0) });
    let base_reload = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| w.reload_time);
    match base_reload {
        Some(r) => {
            let reload = r / off.calc_mod(&scfg, &["ReloadSpeed", "Speed"]);
            off.data.insert("reloadTime".into(), reload);
        }
        None => {
            off.data.remove("reloadTime");
        }
    }
}

/// Crossbow reload adjustment of one pass's speed (after the server-tick clamp): firing rate,
/// effective bolt count, firing / reload times and the reload-averaged `Speed`; also the
/// `Multiplier:BoltsReloadedPast{Six,Eight}Seconds` the Fresh Clip mods read.
// @spec CAP-08#6.3
pub(super) fn crossbow_reload_speed(off: &mut Off<'_, '_>, p: usize, speed: f64) -> f64 {
    let reload = match off.sd("reloadTime") {
        Some(r) if r > 0.0 => r,
        _ => return speed,
    };
    let scfg = off.skill_cfg();
    let bolts = off.sd("boltCount").unwrap_or(0.0);
    let not_consume = off.sum(ModKind::Base, &scfg, &["ChanceToNotConsumeAmmo"]);
    let instant = f64::min(off.sum(ModKind::Base, &scfg, &["InstantReloadChance"]), 100.0);
    let effective_bolts = if not_consume > 0.0 {
        if not_consume < 100.0 {
            bolts / (1.0 - not_consume / 100.0)
        } else {
            f64::INFINITY
        }
    } else {
        bolts
    };
    let firing_time = 1.0 / speed * if not_consume >= 100.0 { 0.0 } else { effective_bolts };
    let effective_reload = reload * (1.0 - instant / 100.0);
    let o = &mut off.o[p];
    o.set("FiringRate", speed);
    o.set("BoltCount", bolts);
    o.set("EffectiveBoltCount", effective_bolts);
    o.set("ChanceToNotConsumeAmmo", not_consume);
    o.set("ChanceToReloadInstantly", instant);
    o.set("TotalFiringTime", firing_time);
    o.set("ReloadRate", 1.0 / reload);
    o.set("ReloadTime", reload);
    o.set("EffectiveReloadTime", effective_reload);
    let out = if not_consume >= 100.0 { speed } else { 1.0 / ((firing_time + effective_reload) / effective_bolts) };
    let name = off.skill.effect.name.clone();
    for (stat, secs) in [("Multiplier:BoltsReloadedPastSixSeconds", 6.0), ("Multiplier:BoltsReloadedPastEightSeconds", 8.0)] {
        let mut q = QueryConfig::new();
        q.source = Some("Config");
        q.actors = Off::actors(off.env);
        let configured = off.skill.skill_mod_db.override_val(&q, &[stat]).and_then(|v| v.as_f64());
        let v = configured.unwrap_or(if not_consume > 100.0 { 0.0 } else { bolts * secs / (firing_time + effective_reload) });
        if v > 0.0 {
            let mut m = Mod::num(stat, ModKind::Base, v);
            m.source_label = Some(name.clone());
            off.skill.skill_mod_db.replace_mod(m);
        }
    }
    out
}

/// One entry of the `costs` table of `calcs.offence`.
#[derive(Debug, Clone, Default)]
struct CostVal {
    kind: &'static str,
    upfront: bool,
    percent: bool,
    unaffected: bool,
    base: f64,
    /// `baseCostRaw` (only Mana keeps it).
    raw: Option<f64>,
    total: f64,
    no_mult: f64,
    final_base: f64,
}

/// `costs.order` with `(resource, type, upfront, percent, unaffectedByGenericCostMults)`.
const COST_ORDER: [(&str, &str, bool, bool, bool); 16] = [
    ("Mana", "Mana", true, false, false),
    ("Life", "Life", true, false, false),
    ("ES", "ES", true, false, false),
    ("Ward", "Ward", true, false, false),
    ("Soul", "Soul", true, false, true),
    ("Rage", "Rage", true, false, false),
    ("ManaPercent", "Mana", true, true, false),
    ("LifePercent", "Life", true, true, false),
    ("WardPercent", "Ward", true, true, false),
    ("ManaPerMinute", "Mana", false, false, false),
    ("LifePerMinute", "Life", false, false, false),
    ("WardPerMinute", "Ward", false, false, false),
    ("ManaPercentPerMinute", "Mana", false, true, false),
    ("LifePercentPerMinute", "Life", false, true, false),
    ("ESPerMinute", "ES", false, false, false),
    ("ESPercentPerMinute", "ES", false, true, false),
];

/// The cost section of `calcs.offence`: per-resource base cost (level row / Divisor, support
/// multiplier floored to 4 places), Life / ES / Ward / Rage conversions, then INC / MORE /
/// efficiency with PoB's ceil-or-floor rounding into `<Res>Cost`, `<Res>CostRaw` and
/// `<Res>HasCost`. Each `<Res>Cost` is `actor.output[<Res>Cost]`, so it is also mirrored into
/// the skill's stat layer for the `PerStat` tags that run later in the damage pass (Atalui's
/// Bloodletting: `DamageGainAsPhysical` per 20 `LifeCost`).
// @spec CAP-06#6.7, CAP-08#6.3, CAP-08#6.9, CAP-03#4.2
pub(super) fn costs(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.flag_q(scfg, &["HasNoCost"]) {
        return;
    }
    let mut mult = floor_to(off.more(scfg, &["SupportManaMultiplier"]), 4);
    let add_life = off.sum(ModKind::Base, scfg, &["BaseManaCostAsLifeCost"]) / 100.0;
    let add_es = off.sum(ModKind::Base, scfg, &["ManaCostAsEnergyShieldCost"]) / 100.0;
    let hybrid = f64::min(off.sum(ModKind::Base, scfg, &["HybridManaAndLifeCost_Life"]), 100.0) / 100.0;
    let ward_of_life = off.sum(ModKind::Base, scfg, &["WardCostAsPercentOfLifeCost"]) / 100.0;
    let ward_of_mana = off.sum(ModKind::Base, scfg, &["WardCostAsPercentOfManaCost"]) / 100.0;
    let mut vals: BTreeMap<&str, CostVal> = COST_ORDER
        .iter()
        .map(|&(r, kind, upfront, percent, unaffected)| (r, CostVal { kind, upfront, percent, unaffected, raw: (r == "Mana").then_some(0.0), ..Default::default() }))
        .collect();
    let reservation_cost = off.has_type("ReservationBecomesCost");
    for &(res, ..) in COST_ORDER.iter() {
        let v = vals[res].clone();
        let level_cost = off.override_q(scfg, &[&format!("Base{res}CostOverride")]).or_else(|| off.skill.level_row.as_ref().and_then(|r| r.cost.get(res).copied()));
        let divisor = off.cat.costs.iter().find(|c| c.resource == res).map(|c| c.divisor).unwrap_or(1.0);
        let mut base = round(level_cost.map(|c| c / divisor).unwrap_or(0.0), 2);
        let no_mult = off.sum(ModKind::Base, scfg, &[&format!("{res}CostNoMult")]);
        let mut correction = 0.0;
        let mut total = v.total;
        if v.upfront {
            base += off.sum(ModKind::Base, scfg, &[&format!("{res}CostBase")]);
            total = off.sum(ModKind::Base, scfg, &[&format!("{res}Cost"), "Cost"]);
            if res == "Mana" && reservation_cost && !v.percent {
                let lr = |k: &str| off.sd(k).or_else(|| off.skill.level_row.as_ref().and_then(|r| r.get(k))).unwrap_or(0.0);
                base += lr("manaReservationFlat");
                let pct = lr("manaReservationPercent");
                let pool = off.env.output.num("Mana");
                base += libm::floor(pool * pct / 100.0);
                correction = round0(pool * pct / 100.0 * mult) - libm::floor(pool * pct / 100.0 * mult);
            }
        }
        let e = vals.get_mut(res).expect("cost row");
        e.total = total;
        e.base += base;
        e.no_mult += no_mult;
        let final_raw = e.base * mult + e.no_mult + correction;
        e.final_base = libm::floor(final_raw);
        e.raw = e.raw.map(|_| e.base * mult + e.no_mult + correction);
        let e = e.clone();
        match e.kind {
            "Life" => {
                let mana = res.replacen("Life", "Mana", 1);
                let m = vals[mana.as_str()].clone();
                if off.flag_q(scfg, &["CostLifeInsteadOfMana"]) {
                    let mut life = e.clone();
                    life.base += m.base;
                    life.no_mult += m.no_mult;
                    life.final_base += m.final_base;
                    if life.upfront {
                        let mt = off.sum(ModKind::Base, scfg, &[&format!("{mana}Cost")]);
                        life.total += f64::max(0.0, mt);
                        vals.get_mut(mana.as_str()).expect("mana").total -= mt;
                    }
                    let mm = vals.get_mut(mana.as_str()).expect("mana");
                    mm.base = 0.0;
                    mm.raw = mm.raw.map(|_| 0.0);
                    mm.final_base = 0.0;
                    mm.no_mult = 0.0;
                    vals.insert(res, life);
                } else if add_life > 0.0 || hybrid > 0.0 {
                    let mut life = e.clone();
                    life.base = m.base;
                    life.final_base = round0(final_raw + round0(m.final_base * hybrid) + libm::floor(life.base * mult) * add_life);
                    if life.upfront && hybrid > 0.0 {
                        life.total += round0(f64::max(0.0, off.sum(ModKind::Base, scfg, &[&format!("{mana}Cost")])) * hybrid);
                    }
                    vals.insert(res, life);
                }
            }
            "ES" => {
                let mana = res.replacen("ES", "Mana", 1);
                if add_es > 0.0 {
                    let m = vals[mana.as_str()].clone();
                    let es = vals.get_mut(res).expect("es");
                    es.base = m.base;
                    es.final_base = round0(final_raw + round0(m.final_base * add_es));
                }
            }
            "Ward" if res == "Ward" => {
                let mut extra = 0.0;
                if ward_of_mana != 0.0 {
                    extra += round0(vals["Mana"].final_base * ward_of_mana);
                }
                if ward_of_life != 0.0 {
                    extra += round0(vals["Life"].final_base * ward_of_life);
                }
                if extra > 0.0 {
                    let w = vals.get_mut(res).expect("ward");
                    w.base += extra;
                    w.final_base += extra;
                }
            }
            "Rage" if off.flag_q(scfg, &["CostRageInsteadOfSouls"]) => {
                let soul = vals["Soul"].clone();
                let r = vals.get_mut(res).expect("rage");
                r.base = soul.base;
                r.no_mult += soul.no_mult;
                r.final_base = soul.base;
                mult = 1.0;
                let s = vals.get_mut("Soul").expect("soul");
                s.base = 0.0;
                s.no_mult = 0.0;
                s.final_base = 0.0;
            }
            _ => {}
        }
    }
    let _ = mult;
    for &(res, ..) in COST_ORDER.iter() {
        let v = vals[res].clone();
        let name = if v.upfront { res.to_string() } else { res.replace("Minute", "Second") };
        let has = v.base > 0.0 || v.total > 0.0 || v.no_mult > 0.0 || v.final_base > 0.0;
        off.o[0].set(&format!("{name}HasCost"), if has { 1.0 } else { 0.0 });
        let cost = format!("{name}Cost");
        let raw_name = format!("{cost}Raw");
        let (ke, kt) = (format!("{}CostEfficiency", v.kind), format!("{}Cost", v.kind));
        let eff = off.calc_mod(scfg, &[&ke, "CostEfficiency"]);
        if !v.unaffected {
            let mut c = v.final_base;
            let more_type = off.more(scfg, &[&kt]);
            let more_cost = off.more(scfg, &["Cost"]);
            let inc = off.sum(ModKind::Inc, scfg, &[&kt, "Cost"]);
            let mut raw = v.raw.map(|r| f64::max(0.0, f64::max(0.0, (1.0 + inc / 100.0) * r * more_type * more_cost / eff) + v.total));
            c = if inc < 0.0 { f64::max(0.0, libm::ceil((1.0 + inc / 100.0) * c)) } else { f64::max(0.0, libm::floor((1.0 + inc / 100.0) * c)) };
            c = if more_type < 1.0 { f64::max(0.0, libm::ceil(more_type * c)) } else { f64::max(0.0, libm::floor(more_type * c)) };
            c = if more_cost < 1.0 { f64::max(0.0, libm::ceil(more_cost * c)) } else { f64::max(0.0, libm::floor(more_cost * c)) };
            c = f64::max(0.0, c / eff);
            if v.upfront && !v.percent {
                c = round0(c);
            }
            c = f64::max(0.0, c + v.total);
            if v.kind == "Mana" && hybrid > 0.0 {
                c = f64::max(0.0, libm::floor((1.0 - hybrid) * c));
                raw = raw.map(|r| f64::max(0.0, (1.0 - hybrid) * r));
            }
            off.o[0].set(&cost, c);
            off.skill.skill_mod_db.set_stat(&cost, c);
            if let Some(r) = raw {
                off.o[0].set(&raw_name, r);
            }
        } else {
            let more_type = off.more(scfg, &[&kt]);
            let inc = off.sum(ModKind::Inc, scfg, &[&kt]);
            let mut c = libm::floor(v.base + v.no_mult);
            c = f64::max(0.0, (1.0 + inc / 100.0) * c);
            c = f64::max(0.0, more_type * c);
            c = f64::max(0.0, c / eff);
            if v.upfront && !v.percent {
                c = round0(c);
            }
            c = f64::max(0.0, c + v.total);
            off.o[0].set(&cost, c);
            off.skill.skill_mod_db.set_stat(&cost, c);
            if let Some(r) = v.raw {
                off.o[0].set(&raw_name, f64::max(0.0, f64::max(0.0, (1.0 + inc / 100.0) * (r + v.no_mult) * more_type / eff) + v.total));
            }
        }
    }
}

/// `GemLevel` / `GemQuality` of the main skill (`calcs.perform` after offence): the skill's
/// `GemLevel` plus support / item / corruption levels (only the base when it inherits its
/// level), and `GemQuality` plus support / global quality.
// @spec CAP-06#6.2, CAP-08#5
pub fn gem_level_quality(env: &Env<'_>, skill: &ActiveSkill<'_>) -> (f64, f64) {
    bind_q!(q = &skill.cfg, Off::actors(env));
    let s = |n: &str| skill.skill_mod_db.sum(ModKind::Base, &q, &[n]);
    let base = s("GemLevel");
    let inherits = skill.skill_data.get("inheritsGemLevel").is_some_and(|v| *v != 0.0);
    let level = f64::max(if inherits { base } else { base + s("GemSupportLevel") + s("GemGlobalLevel") + s("GemCorruptionLevel") }, 1.0);
    let quality = s("GemQuality") + s("GemSupportQuality") + s("GemGlobalQuality");
    (level, quality)
}

/// `skillModFlags` without the weapon bits (the cfg flags minus `weapon1Flags`).
// @spec CAP-06#4.3
pub(super) fn base_mod_flags(off: &Off<'_, '_>) -> ModFlags {
    let f = off.skill.cfg.flags;
    ModFlags(f.0 & !(off.skill.weapon1_flags.0))
}

/// Repeats (`RepeatCount`) and the repeat damage / area multipliers of `calcs.offence`.
// @spec CAP-08#6.3
pub(super) fn repeats(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let excluded = ["Instant", "Channel", "Triggered", "Retaliation", "NonRepeatable"].iter().any(|t| off.has_type(t));
    let can = !excluded && !off.flag_nil(&["CannotRepeat"]) && (off.has_type("Attack") || off.has_type("Spell"));
    let reps = 1.0 + if can { off.sum(ModKind::Base, scfg, &["RepeatCount"]) } else { 0.0 };
    off.o[0].set("Repeats", reps);
    if reps <= 1.0 {
        return;
    }
    off.o[0].set("RepeatCount", reps);
    let mode = off.config_str("repeatMode");
    if mode.as_deref() == Some("NONE") {
        return;
    }
    let avg = mode.as_deref() == Some("AVERAGE");
    let rows = |off: &Off<'_, '_>, kind: ModKind, name: &str| -> Vec<Mod> {
        bind_q!(q = scfg, Off::actors(off.env));
        off.skill
            .skill_mod_db
            .tabulate(Some(kind), &q, &[name])
            .into_iter()
            .map(|r| {
                let mut m = r.modifier.clone();
                m.value = r.value.clone();
                m
            })
            .collect()
    };
    let re = |m: &Mod, name: &str, kind: ModKind, v: f64| -> Mod {
        let mut n = m.clone();
        n.name = name.to_string();
        n.kind = kind;
        n.value = ModValue::Number(v);
        n
    };
    for m in rows(off, ModKind::Inc, "RepeatAreaOfEffect") {
        let mut v = m.number().unwrap_or(0.0);
        if avg {
            v = v * (reps - 1.0) / reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "AreaOfEffect", ModKind::Inc, v));
    }
    for m in rows(off, ModKind::Inc, "RepeatFinalAreaOfEffect") {
        let mut v = m.number().unwrap_or(0.0);
        if avg {
            v /= reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "AreaOfEffect", ModKind::Inc, v));
    }
    for m in rows(off, ModKind::Inc, "RepeatPerRepeatAreaOfEffect") {
        let mut v = m.number().unwrap_or(0.0) * (reps - 1.0);
        if avg {
            v /= 2.0;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "AreaOfEffect", ModKind::Inc, v));
    }
    for m in rows(off, ModKind::Base, "RepeatFinalDoubleDamageChance") {
        let mut v = m.number().unwrap_or(0.0);
        if avg {
            v /= reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "DoubleDamageChance", ModKind::Base, v));
    }
    let mut final_total = 1.0;
    let mut more_total = 0.0;
    let only_final = off.flag_nil(&["OnlyFinalRepeat"]);
    for m in rows(off, ModKind::More, "RepeatFinalDamage") {
        let mut v = m.number().unwrap_or(0.0);
        final_total *= 1.0 + v / 100.0;
        more_total += v;
        if avg && !only_final {
            v /= reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
    }
    for m in rows(off, ModKind::More, "RepeatPerRepeatDamage") {
        let mv = m.number().unwrap_or(0.0);
        let mut v = mv * (reps - 1.0);
        if avg {
            if final_total != 1.0 {
                v = ((100.0 + mv * (reps - 2.0) / 2.0) * (reps - 1.0) + (100.0 + mv * (reps - 1.0)) * final_total) / (reps + more_total / 100.0) - 100.0;
            } else {
                v /= 2.0;
            }
        }
        off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
    }
    let final_more = more_total;
    let mut last: Option<Mod> = None;
    for (n, word) in [(2.0, "One"), (3.0, "Two"), (4.0, "Three")] {
        if n > reps {
            break;
        }
        let rs = rows(off, ModKind::More, &format!("Repeat{word}Damage"));
        if avg {
            for m in rs {
                more_total += m.number().unwrap_or(0.0);
                last = Some(m);
            }
        } else if n == reps {
            for m in rs {
                let v = m.number().unwrap_or(0.0);
                off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
            }
        }
    }
    if avg {
        if let Some(m) = last {
            let v = (more_total / reps + 100.0) / (1.0 + final_more / reps / 100.0) - 100.0;
            off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
        }
    }
    if off.flag_nil(&["FinalRepeatSumsDamage"]) {
        let ms: Vec<Mod> = {
            bind_q!(q = scfg, Off::actors(off.env));
            off.skill.skill_mod_db.tabulate(Some(ModKind::Flag), &q, &["FinalRepeatSumsDamage"]).into_iter().map(|r| r.modifier.clone()).collect()
        };
        for m in ms {
            let v = (100.0 * reps + final_more) / (1.0 + final_more / 100.0) - 100.0;
            off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
        }
    }
    if off.flag("trap") || off.flag("mine") {
        off.new_mod(Mod::num("DPS", ModKind::More, (reps - 1.0) * 100.0), "Repeat Count");
    }
}
