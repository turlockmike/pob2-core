//! Cooldown formula, resource costs & cost-per-second, repeats, projectiles, channeling, crossbow ammo/reload, and skill hooks.

use std::sync::OnceLock;

use pob2_mods::round::{floor_to, round, round0};
use pob2_mods::{Mod, ModFlags, ModKind, ModValue, QueryConfig, ReadTrace, StatGroup};

use super::{OCfg, Off};
use crate::perform::Env;
use crate::skills::ActiveSkill;

/// `calcSkillCooldown`: `(base + added) / CooldownRecovery mod`, tick-rounded unless the skill
/// stores extra uses. Returns `(cooldown, added)`.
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
pub(crate) fn cost_per_second(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let eb = off.pflag(None, &["EnergyShieldProtectsMana"]);
    for c in COST_ORDER.iter() {
        if !c.upfront {
            continue;
        }
        let o = &off.o[0];
        let cost = o.num(c.out_cost);
        let speed = o.num("Speed");
        let cooldown = o.get("Cooldown");
        let has_per_second = o.num(c.per_sec_has_cost) != 0.0;
        if !(o.num(c.out_has_cost) != 0.0 && cost > 0.0 && (speed > 0.0 || cooldown.is_some())) {
            continue;
        }
        if has_per_second && !(eb && off.sum(ModKind::Base, scfg, &["ManaCostAsEnergyShieldCost"]) != 0.0) {
            continue;
        }
        let (per_sec_key, per_sec_has_key) = if eb && c.res == "Mana" {
            ("ESPerSecondCost", "ESPerSecondHasCost")
        } else {
            (c.per_sec_cost, c.per_sec_has_cost)
        };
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
        let v = off.o[0].num(per_sec_key) + cost * use_speed;
        off.o[0].set(per_sec_has_key, 1.0);
        off.o[0].set(per_sec_key, v);
    }
}

/// `output.ProjectileCount` of a projectile skill: 1 under `NoAdditionalProjectiles`, else
/// `(Σ BASE ProjectileCount + 2 × TwoAdditionalProjectilesChance/100 +
/// SurpassingProjectileChance/100) × MORE ProjectileCount`.
pub(super) fn projectile_count(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.flag("projectile") {
        return;
    }
    let n = if off.flag_q(scfg, &["NoAdditionalProjectiles"]) {
        1.0 + if off.sd_true("fixedProjectileCount") { off.sd("extraBaseProjectiles").unwrap_or(0.0) } else { 0.0 }
    } else {
        let base = off.sum(ModKind::Base, scfg, &["ProjectileCount"]) + 2.0 * off.sum(ModKind::Base, scfg, &["TwoAdditionalProjectilesChance"]) / 100.0 + off.sum(ModKind::Base, scfg, &["SurpassingProjectileChance"]) / 100.0;
        base * off.more(scfg, &["ProjectileCount"])
    };
    off.o[0].set("ProjectileCount", n);
}

/// `runSkillFunc(kind)`: run the skill's natively registered hooks of that kind
/// ([`crate::hooks`]); unported ones were reported at the top of [`run`].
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
/// `Multiplier:BoltsReloadedPast{Four,Eight}Seconds` the Fresh Clip mods read.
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
    for (stat, secs) in [("Multiplier:BoltsReloadedPastFourSeconds", 4.0), ("Multiplier:BoltsReloadedPastEightSeconds", 8.0)] {
        let mut q = QueryConfig::new();
        q.source = Some("Config");
        q.actors = Off::actors(off.env);
        let configured = off.skill.skill_mod_db.override_val(&q, &[stat]).and_then(|v| v.as_f64());
        let v = configured.unwrap_or(if not_consume >= 100.0 { 0.0 } else { bolts * secs / (firing_time + effective_reload) });
        if v > 0.0 {
            let mut m = Mod::num(stat, ModKind::Base, v);
            m.source_label = Some(name.clone());
            off.skill.skill_mod_db.replace_mod(m);
        }
    }
    out
}

/// One entry of the `costs` table of `calcs.offence`.
#[derive(Debug, Clone, Copy, Default)]
struct CostVal {
    base: f64,
    /// `baseCostRaw` (only Mana keeps it).
    raw: Option<f64>,
    total: f64,
    no_mult: f64,
    final_base: f64,
}

/// Static descriptor for one row of `costs.order` with precomputed stat/output keys.
struct CostSpec {
    res: &'static str,
    kind: &'static str,
    upfront: bool,
    percent: bool,
    unaffected: bool,
    mana_idx: Option<usize>,
    override_key: &'static str,
    no_mult_key: &'static str,
    cost_base_key: &'static str,
    cost_mod_key: &'static str,
    cost_mod_pair: &'static [&'static str],
    out_has_cost: &'static str,
    out_cost: &'static str,
    out_cost_raw: &'static str,
    per_sec_cost: &'static str,
    per_sec_has_cost: &'static str,
    kind_eff_pair: &'static [&'static str],
    kind_cost: &'static str,
    kind_cost_pair: &'static [&'static str],
}

/// `costs.order` with precomputed static keys (zero heap allocs in `costs` & `cost_per_second`).
const COST_ORDER: [CostSpec; 17] = [
    CostSpec { res: "Mana", kind: "Mana", upfront: true, percent: false, unaffected: false, mana_idx: None, override_key: "BaseManaCostOverride", no_mult_key: "ManaCostNoMult", cost_base_key: "ManaCostBase", cost_mod_key: "ManaCost", cost_mod_pair: &["ManaCost", "Cost"], out_has_cost: "ManaHasCost", out_cost: "ManaCost", out_cost_raw: "ManaCostRaw", per_sec_cost: "ManaPerSecondCost", per_sec_has_cost: "ManaPerSecondHasCost", kind_eff_pair: &["ManaCostEfficiency", "CostEfficiency"], kind_cost: "ManaCost", kind_cost_pair: &["ManaCost", "Cost"] },
    CostSpec { res: "Life", kind: "Life", upfront: true, percent: false, unaffected: false, mana_idx: Some(0), override_key: "BaseLifeCostOverride", no_mult_key: "LifeCostNoMult", cost_base_key: "LifeCostBase", cost_mod_key: "LifeCost", cost_mod_pair: &["LifeCost", "Cost"], out_has_cost: "LifeHasCost", out_cost: "LifeCost", out_cost_raw: "LifeCostRaw", per_sec_cost: "LifePerSecondCost", per_sec_has_cost: "LifePerSecondHasCost", kind_eff_pair: &["LifeCostEfficiency", "CostEfficiency"], kind_cost: "LifeCost", kind_cost_pair: &["LifeCost", "Cost"] },
    CostSpec { res: "ES", kind: "ES", upfront: true, percent: false, unaffected: false, mana_idx: Some(0), override_key: "BaseESCostOverride", no_mult_key: "ESCostNoMult", cost_base_key: "ESCostBase", cost_mod_key: "ESCost", cost_mod_pair: &["ESCost", "Cost"], out_has_cost: "ESHasCost", out_cost: "ESCost", out_cost_raw: "ESCostRaw", per_sec_cost: "ESPerSecondCost", per_sec_has_cost: "ESPerSecondHasCost", kind_eff_pair: &["ESCostEfficiency", "CostEfficiency"], kind_cost: "ESCost", kind_cost_pair: &["ESCost", "Cost"] },
    CostSpec { res: "Ward", kind: "Ward", upfront: true, percent: false, unaffected: false, mana_idx: None, override_key: "BaseWardCostOverride", no_mult_key: "WardCostNoMult", cost_base_key: "WardCostBase", cost_mod_key: "WardCost", cost_mod_pair: &["WardCost", "Cost"], out_has_cost: "WardHasCost", out_cost: "WardCost", out_cost_raw: "WardCostRaw", per_sec_cost: "WardPerSecondCost", per_sec_has_cost: "WardPerSecondHasCost", kind_eff_pair: &["WardCostEfficiency", "CostEfficiency"], kind_cost: "WardCost", kind_cost_pair: &["WardCost", "Cost"] },
    CostSpec { res: "Soul", kind: "Soul", upfront: true, percent: false, unaffected: true, mana_idx: None, override_key: "BaseSoulCostOverride", no_mult_key: "SoulCostNoMult", cost_base_key: "SoulCostBase", cost_mod_key: "SoulCost", cost_mod_pair: &["SoulCost", "Cost"], out_has_cost: "SoulHasCost", out_cost: "SoulCost", out_cost_raw: "SoulCostRaw", per_sec_cost: "SoulPerSecondCost", per_sec_has_cost: "SoulPerSecondHasCost", kind_eff_pair: &["SoulCostEfficiency", "CostEfficiency"], kind_cost: "SoulCost", kind_cost_pair: &["SoulCost", "Cost"] },
    CostSpec { res: "Rage", kind: "Rage", upfront: true, percent: false, unaffected: false, mana_idx: None, override_key: "BaseRageCostOverride", no_mult_key: "RageCostNoMult", cost_base_key: "RageCostBase", cost_mod_key: "RageCost", cost_mod_pair: &["RageCost", "Cost"], out_has_cost: "RageHasCost", out_cost: "RageCost", out_cost_raw: "RageCostRaw", per_sec_cost: "RagePerSecondCost", per_sec_has_cost: "RagePerSecondHasCost", kind_eff_pair: &["RageCostEfficiency", "CostEfficiency"], kind_cost: "RageCost", kind_cost_pair: &["RageCost", "Cost"] },
    CostSpec { res: "ManaPercent", kind: "Mana", upfront: true, percent: true, unaffected: false, mana_idx: None, override_key: "BaseManaPercentCostOverride", no_mult_key: "ManaPercentCostNoMult", cost_base_key: "ManaPercentCostBase", cost_mod_key: "ManaPercentCost", cost_mod_pair: &["ManaPercentCost", "Cost"], out_has_cost: "ManaPercentHasCost", out_cost: "ManaPercentCost", out_cost_raw: "ManaPercentCostRaw", per_sec_cost: "ManaPercentPerSecondCost", per_sec_has_cost: "ManaPercentPerSecondHasCost", kind_eff_pair: &["ManaCostEfficiency", "CostEfficiency"], kind_cost: "ManaCost", kind_cost_pair: &["ManaCost", "Cost"] },
    CostSpec { res: "ESPercent", kind: "ES", upfront: true, percent: true, unaffected: false, mana_idx: Some(6), override_key: "BaseESPercentCostOverride", no_mult_key: "ESPercentCostNoMult", cost_base_key: "ESPercentCostBase", cost_mod_key: "ESPercentCost", cost_mod_pair: &["ESPercentCost", "Cost"], out_has_cost: "ESPercentHasCost", out_cost: "ESPercentCost", out_cost_raw: "ESPercentCostRaw", per_sec_cost: "ESPercentPerSecondCost", per_sec_has_cost: "ESPercentPerSecondHasCost", kind_eff_pair: &["ESCostEfficiency", "CostEfficiency"], kind_cost: "ESCost", kind_cost_pair: &["ESCost", "Cost"] },
    CostSpec { res: "LifePercent", kind: "Life", upfront: true, percent: true, unaffected: false, mana_idx: Some(6), override_key: "BaseLifePercentCostOverride", no_mult_key: "LifePercentCostNoMult", cost_base_key: "LifePercentCostBase", cost_mod_key: "LifePercentCost", cost_mod_pair: &["LifePercentCost", "Cost"], out_has_cost: "LifePercentHasCost", out_cost: "LifePercentCost", out_cost_raw: "LifePercentCostRaw", per_sec_cost: "LifePercentPerSecondCost", per_sec_has_cost: "LifePercentPerSecondHasCost", kind_eff_pair: &["LifeCostEfficiency", "CostEfficiency"], kind_cost: "LifeCost", kind_cost_pair: &["LifeCost", "Cost"] },
    CostSpec { res: "WardPercent", kind: "Ward", upfront: true, percent: true, unaffected: false, mana_idx: None, override_key: "BaseWardPercentCostOverride", no_mult_key: "WardPercentCostNoMult", cost_base_key: "WardPercentCostBase", cost_mod_key: "WardPercentCost", cost_mod_pair: &["WardPercentCost", "Cost"], out_has_cost: "WardPercentHasCost", out_cost: "WardPercentCost", out_cost_raw: "WardPercentCostRaw", per_sec_cost: "WardPercentPerSecondCost", per_sec_has_cost: "WardPercentPerSecondHasCost", kind_eff_pair: &["WardCostEfficiency", "CostEfficiency"], kind_cost: "WardCost", kind_cost_pair: &["WardCost", "Cost"] },
    CostSpec { res: "ManaPerMinute", kind: "Mana", upfront: false, percent: false, unaffected: false, mana_idx: None, override_key: "BaseManaPerMinuteCostOverride", no_mult_key: "ManaPerMinuteCostNoMult", cost_base_key: "ManaPerMinuteCostBase", cost_mod_key: "ManaPerMinuteCost", cost_mod_pair: &["ManaPerMinuteCost", "Cost"], out_has_cost: "ManaPerSecondHasCost", out_cost: "ManaPerSecondCost", out_cost_raw: "ManaPerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["ManaCostEfficiency", "CostEfficiency"], kind_cost: "ManaCost", kind_cost_pair: &["ManaCost", "Cost"] },
    CostSpec { res: "ESPerMinute", kind: "ES", upfront: false, percent: false, unaffected: false, mana_idx: Some(10), override_key: "BaseESPerMinuteCostOverride", no_mult_key: "ESPerMinuteCostNoMult", cost_base_key: "ESPerMinuteCostBase", cost_mod_key: "ESPerMinuteCost", cost_mod_pair: &["ESPerMinuteCost", "Cost"], out_has_cost: "ESPerSecondHasCost", out_cost: "ESPerSecondCost", out_cost_raw: "ESPerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["ESCostEfficiency", "CostEfficiency"], kind_cost: "ESCost", kind_cost_pair: &["ESCost", "Cost"] },
    CostSpec { res: "LifePerMinute", kind: "Life", upfront: false, percent: false, unaffected: false, mana_idx: Some(10), override_key: "BaseLifePerMinuteCostOverride", no_mult_key: "LifePerMinuteCostNoMult", cost_base_key: "LifePerMinuteCostBase", cost_mod_key: "LifePerMinuteCost", cost_mod_pair: &["LifePerMinuteCost", "Cost"], out_has_cost: "LifePerSecondHasCost", out_cost: "LifePerSecondCost", out_cost_raw: "LifePerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["LifeCostEfficiency", "CostEfficiency"], kind_cost: "LifeCost", kind_cost_pair: &["LifeCost", "Cost"] },
    CostSpec { res: "WardPerMinute", kind: "Ward", upfront: false, percent: false, unaffected: false, mana_idx: None, override_key: "BaseWardPerMinuteCostOverride", no_mult_key: "WardPerMinuteCostNoMult", cost_base_key: "WardPerMinuteCostBase", cost_mod_key: "WardPerMinuteCost", cost_mod_pair: &["WardPerMinuteCost", "Cost"], out_has_cost: "WardPerSecondHasCost", out_cost: "WardPerSecondCost", out_cost_raw: "WardPerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["WardCostEfficiency", "CostEfficiency"], kind_cost: "WardCost", kind_cost_pair: &["WardCost", "Cost"] },
    CostSpec { res: "ManaPercentPerMinute", kind: "Mana", upfront: false, percent: true, unaffected: false, mana_idx: None, override_key: "BaseManaPercentPerMinuteCostOverride", no_mult_key: "ManaPercentPerMinuteCostNoMult", cost_base_key: "ManaPercentPerMinuteCostBase", cost_mod_key: "ManaPercentPerMinuteCost", cost_mod_pair: &["ManaPercentPerMinuteCost", "Cost"], out_has_cost: "ManaPercentPerSecondHasCost", out_cost: "ManaPercentPerSecondCost", out_cost_raw: "ManaPercentPerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["ManaCostEfficiency", "CostEfficiency"], kind_cost: "ManaCost", kind_cost_pair: &["ManaCost", "Cost"] },
    CostSpec { res: "ESPercentPerMinute", kind: "ES", upfront: false, percent: true, unaffected: false, mana_idx: Some(14), override_key: "BaseESPercentPerMinuteCostOverride", no_mult_key: "ESPercentPerMinuteCostNoMult", cost_base_key: "ESPercentPerMinuteCostBase", cost_mod_key: "ESPercentPerMinuteCost", cost_mod_pair: &["ESPercentPerMinuteCost", "Cost"], out_has_cost: "ESPercentPerSecondHasCost", out_cost: "ESPercentPerSecondCost", out_cost_raw: "ESPercentPerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["ESCostEfficiency", "CostEfficiency"], kind_cost: "ESCost", kind_cost_pair: &["ESCost", "Cost"] },
    CostSpec { res: "LifePercentPerMinute", kind: "Life", upfront: false, percent: true, unaffected: false, mana_idx: Some(14), override_key: "BaseLifePercentPerMinuteCostOverride", no_mult_key: "LifePercentPerMinuteCostNoMult", cost_base_key: "LifePercentPerMinuteCostBase", cost_mod_key: "LifePercentPerMinuteCost", cost_mod_pair: &["LifePercentPerMinuteCost", "Cost"], out_has_cost: "LifePercentPerSecondHasCost", out_cost: "LifePercentPerSecondCost", out_cost_raw: "LifePercentPerSecondCostRaw", per_sec_cost: "", per_sec_has_cost: "", kind_eff_pair: &["LifeCostEfficiency", "CostEfficiency"], kind_cost: "LifeCost", kind_cost_pair: &["LifeCost", "Cost"] },
];

/// Pre-hashed stat group covering every modifier that can introduce a non-zero skill cost when
/// `level_row.cost` is empty and `ReservationBecomesCost` is absent.
fn costs_base_group() -> &'static StatGroup {
    static GROUP: OnceLock<StatGroup> = OnceLock::new();
    GROUP.get_or_init(|| {
        StatGroup::from_names(COST_ORDER.iter().flat_map(|s| {
            [s.override_key, s.no_mult_key, s.cost_base_key, s.cost_mod_key]
                .into_iter()
                .chain(s.cost_mod_pair.iter().copied())
        }))
    })
}

/// The cost section of `calcs.offence`: per-resource base cost (level row / Divisor, support
/// multiplier floored to 4 places), Life / ES / Ward / Rage conversions, then INC / MORE /
/// efficiency with PoB's ceil-or-floor rounding into `<Res>Cost`, `<Res>CostRaw` and
/// `<Res>HasCost`. Each `<Res>Cost` is `actor.output[<Res>Cost]`, so it is also mirrored into
/// the skill's stat layer for the `PerStat` tags that run later in the damage pass (Atalui's
/// Bloodletting: `DamageGainAsPhysical` per 20 `LifeCost`).
pub(super) fn costs(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let reservation_cost = off.has_type("ReservationBecomesCost");
    if off.skip_display
        && !reservation_cost
        && !ReadTrace::is_recording()
        && off.skill.level_row.as_ref().is_none_or(|r| r.cost.is_empty())
        && !off.skill.skill_mod_db.has_any_in_group(costs_base_group())
    {
        return;
    }
    bind_q!(sq = scfg, Off::actors(off.env));
    let sdb = &off.skill.skill_mod_db;
    // Only a skill with a cost of its own pays anything (a reservation paid as a cost is one);
    // the others still report every cost as 0.
    let has_base_cost = reservation_cost || off.skill.level_row.as_ref().is_some_and(|r| !r.cost.is_empty());
    let pays = has_base_cost && !sdb.flag(&sq, &["HasNoCost"]);
    let mut mult = floor_to(sdb.more(&sq, &["SupportManaMultiplier"]), 4);
    let add_life = sdb.sum(ModKind::Base, &sq, &["BaseManaCostAsLifeCost"]) / 100.0;
    let add_es = sdb.sum(ModKind::Base, &sq, &["ManaCostAsEnergyShieldCost"]) / 100.0;
    let hybrid = f64::min(sdb.sum(ModKind::Base, &sq, &["HybridManaAndLifeCost_Life"]), 100.0) / 100.0;
    let ward_of_life = sdb.sum(ModKind::Base, &sq, &["WardCostAsPercentOfLifeCost"]) / 100.0;
    let ward_of_mana = sdb.sum(ModKind::Base, &sq, &["WardCostAsPercentOfManaCost"]) / 100.0;
    let mut vals = [CostVal::default(); 17];
    vals[0].raw = Some(0.0); // Mana
    let cost_life_instead = sdb.flag(&sq, &["CostLifeInsteadOfMana"]);
    // Mysticism: Spells cost Energy Shield instead of Mana.
    let spell_cost_es_instead = sdb.flag(&sq, &["SpellCostESInsteadOfMana"]) && off.has_type("Spell");
    let cost_rage_instead = sdb.flag(&sq, &["CostRageInsteadOfSouls"]);
    for (ci, spec) in COST_ORDER.iter().enumerate().filter(|_| pays) {
        let level_cost = sdb.override_val(&sq, &[spec.override_key]).and_then(|v| v.as_f64()).or_else(|| off.skill.level_row.as_ref().and_then(|r| r.cost.get(spec.res).copied()));
        let mut base = match level_cost {
            Some(c) => {
                let divisor = off.cat.costs.iter().find(|x| x.resource == spec.res).map(|x| x.divisor).unwrap_or(1.0);
                round(c / divisor, 2)
            }
            None => 0.0,
        };
        let no_mult = sdb.sum(ModKind::Base, &sq, &[spec.no_mult_key]);
        let mut correction = 0.0;
        let mut total = vals[ci].total;
        if spec.upfront {
            base += sdb.sum(ModKind::Base, &sq, &[spec.cost_base_key]);
            total = sdb.sum(ModKind::Base, &sq, spec.cost_mod_pair);
            if ci == 0 && reservation_cost && !spec.percent {
                let lr = |k: &str| off.sd(k).or_else(|| off.skill.level_row.as_ref().and_then(|r| r.get(k))).unwrap_or(0.0);
                base += lr("manaReservationFlat");
                let pct = lr("manaReservationPercent");
                let pool = off.env.output.num("Mana");
                base += libm::floor(pool * pct / 100.0);
                correction = round0(pool * pct / 100.0 * mult) - libm::floor(pool * pct / 100.0 * mult);
            }
        }
        vals[ci].total = total;
        vals[ci].base += base;
        vals[ci].no_mult += no_mult;
        let final_raw = vals[ci].base * mult + vals[ci].no_mult + correction;
        vals[ci].final_base = libm::floor(final_raw);
        if vals[ci].raw.is_some() {
            vals[ci].raw = Some(final_raw);
        }
        match spec.kind {
            "Life" => {
                let mi = spec.mana_idx.expect("mana idx");
                let m = vals[mi];
                if cost_life_instead {
                    let mut life = vals[ci];
                    life.base += m.base;
                    life.no_mult += m.no_mult;
                    life.final_base += m.final_base;
                    if spec.upfront {
                        let mt = sdb.sum(ModKind::Base, &sq, &[COST_ORDER[mi].cost_mod_key]);
                        life.total += f64::max(0.0, mt);
                        vals[mi].total -= mt;
                    }
                    vals[mi].base = 0.0;
                    if vals[mi].raw.is_some() {
                        vals[mi].raw = Some(0.0);
                    }
                    vals[mi].final_base = 0.0;
                    vals[mi].no_mult = 0.0;
                    vals[ci] = life;
                } else if add_life > 0.0 || hybrid > 0.0 {
                    let mut life = vals[ci];
                    life.base = m.base;
                    life.final_base = round0(final_raw + round0(m.final_base * hybrid) + libm::floor(life.base * mult) * add_life);
                    if spec.upfront && hybrid > 0.0 {
                        life.total += round0(f64::max(0.0, sdb.sum(ModKind::Base, &sq, &[COST_ORDER[mi].cost_mod_key])) * hybrid);
                    }
                    vals[ci] = life;
                }
            }
            "ES" => {
                if spell_cost_es_instead {
                    let mi = spec.mana_idx.expect("mana idx");
                    let m = vals[mi];
                    vals[ci].base += m.base;
                    vals[ci].no_mult += m.no_mult;
                    vals[ci].final_base += m.final_base;
                    if spec.upfront {
                        let mt = sdb.sum(ModKind::Base, &sq, &[COST_ORDER[mi].cost_mod_key]);
                        vals[ci].total += f64::max(0.0, mt);
                        vals[mi].total -= mt;
                    }
                    vals[mi].base = 0.0;
                    vals[mi].raw = vals[mi].raw.map(|_| 0.0);
                    vals[mi].final_base = 0.0;
                    vals[mi].no_mult = 0.0;
                } else if add_es > 0.0 {
                    let mi = spec.mana_idx.expect("mana idx");
                    let m = vals[mi];
                    vals[ci].base = m.base;
                    vals[ci].final_base = round0(final_raw + round0(m.final_base * add_es));
                }
            }
            "Ward" if ci == 3 => {
                let mut extra = 0.0;
                if ward_of_mana != 0.0 {
                    extra += round0(vals[0].final_base * ward_of_mana);
                }
                if ward_of_life != 0.0 {
                    extra += round0(vals[1].final_base * ward_of_life);
                }
                if extra > 0.0 {
                    vals[ci].base += extra;
                    vals[ci].final_base += extra;
                }
            }
            "Rage" if cost_rage_instead => {
                let soul = vals[4];
                vals[ci].base = soul.base;
                vals[ci].no_mult += soul.no_mult;
                vals[ci].final_base = soul.base;
                mult = 1.0;
                vals[4].base = 0.0;
                vals[4].no_mult = 0.0;
                vals[4].final_base = 0.0;
            }
            _ => {}
        }
    }
    let _ = mult;
    let mut final_costs: [Option<(f64, Option<f64>)>; 17] = [None; 17];
    for (ci, spec) in COST_ORDER.iter().enumerate() {
        let v = vals[ci];
        let has = v.base > 0.0 || v.total > 0.0 || v.no_mult > 0.0 || v.final_base > 0.0;
        if !has && v.total <= 0.0 && v.raw.is_none_or(|r| r == 0.0) {
            if !off.skip_display {
                final_costs[ci] = Some((0.0, v.raw.map(|_| 0.0)));
            }
            continue;
        }
        let eff = (1.0 + sdb.sum(ModKind::Inc, &sq, spec.kind_eff_pair) / 100.0) * sdb.more(&sq, spec.kind_eff_pair);
        if !spec.unaffected {
            let mut c = v.final_base;
            let more_type = sdb.more(&sq, &[spec.kind_cost]);
            let more_cost = sdb.more(&sq, &["Cost"]);
            let inc = sdb.sum(ModKind::Inc, &sq, spec.kind_cost_pair);
            let mut raw = v.raw.map(|r| f64::max(0.0, f64::max(0.0, (1.0 + inc / 100.0) * r * more_type * more_cost / eff) + v.total));
            c = if inc < 0.0 { f64::max(0.0, libm::ceil((1.0 + inc / 100.0) * c)) } else { f64::max(0.0, libm::floor((1.0 + inc / 100.0) * c)) };
            c = if more_type < 1.0 { f64::max(0.0, libm::ceil(more_type * c)) } else { f64::max(0.0, libm::floor(more_type * c)) };
            c = if more_cost < 1.0 { f64::max(0.0, libm::ceil(more_cost * c)) } else { f64::max(0.0, libm::floor(more_cost * c)) };
            c = f64::max(0.0, c / eff);
            if spec.upfront && !spec.percent {
                c = round0(c);
            }
            c = f64::max(0.0, c + v.total);
            if spec.kind == "Mana" && hybrid > 0.0 {
                c = f64::max(0.0, libm::floor((1.0 - hybrid) * c));
                raw = raw.map(|r| f64::max(0.0, (1.0 - hybrid) * r));
            }
            final_costs[ci] = Some((c, raw));
        } else {
            let more_type = sdb.more(&sq, &[spec.kind_cost]);
            let inc = sdb.sum(ModKind::Inc, &sq, &[spec.kind_cost]);
            let mut c = libm::floor(v.base + v.no_mult);
            c = f64::max(0.0, (1.0 + inc / 100.0) * c);
            c = f64::max(0.0, more_type * c);
            c = f64::max(0.0, c / eff);
            if spec.upfront && !spec.percent {
                c = round0(c);
            }
            c = f64::max(0.0, c + v.total);
            let raw = v.raw.map(|r| f64::max(0.0, f64::max(0.0, (1.0 + inc / 100.0) * (r + v.no_mult) * more_type / eff) + v.total));
            final_costs[ci] = Some((c, raw));
        }
    }
    let _ = sq;
    for (ci, spec) in COST_ORDER.iter().enumerate() {
        let v = vals[ci];
        let has = v.base > 0.0 || v.total > 0.0 || v.no_mult > 0.0 || v.final_base > 0.0;
        if let Some((c, raw)) = final_costs[ci] {
            off.o[0].set(spec.out_has_cost, if has { 1.0 } else { 0.0 });
            off.o[0].set(spec.out_cost, c);
            off.skill.skill_mod_db.set_stat(spec.out_cost, c);
            if let Some(r) = raw {
                off.o[0].set(spec.out_cost_raw, r);
            }
        }
    }
}

/// `GemLevel` / `GemQuality` of the main skill (`calcs.perform` after offence): the skill's
/// `GemLevel` plus support / item / corruption levels (only the base when it inherits its
/// level), and `GemQuality` plus support / global quality.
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
pub(super) fn base_mod_flags(off: &Off<'_, '_>) -> ModFlags {
    let f = off.skill.cfg.flags;
    ModFlags(f.0 & !(off.skill.weapon1_flags.0))
}

/// Repeats (`RepeatCount`) and the repeat damage / area multipliers of `calcs.offence`.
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
