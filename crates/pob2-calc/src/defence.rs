//! CAP-08 Phase 1 player defence (docs/specs/CAP-08 §6.1 stages 15 and 18, §6.2, §6.5, §6.9):
//! a port of PoB2 `calcs.doActorLifeManaSpirit`, the skill-free part of
//! `calcs.doActorLifeManaSpiritReservation` and the Phase 1 outputs of `calcs.defence` —
//! action speed, per-slot defence bases, resistance conversion / caps / overcap (truncated with
//! `math.modf`), block and spell block, the Armour / Evasion / Energy Shield / Life / Mana / Ward
//! conversion table (Eldritch Battery is `EnergyShieldConvertToMana 100`), evade and deflect
//! chances, and movement speed.

use std::sync::OnceLock;

use pob2_mods::round::{round, round0, trunc};
use pob2_mods::{Mod, ModKind, QueryConfig, ReadTrace, StatGroup, TagKind};

use crate::perform::{sourced, Env};
use crate::stat_keys::{
    DEF_CANNOT_CONVERT, DEF_CONVERT_TO, DEF_EXTRA, DEF_GAIN_AS, DEF_TOTAL, POOLS, POOL_CONV_NAMES,
    POOL_EXTRA, POOL_HAS_OVERRIDE, POOL_TOTAL, RES_CONVERT_TO, RES_KEY, RES_MAX_CONVERT_TO,
    RES_MAX_KEY, RES_MAX_NAMES, RES_MISSING_KEY, RES_NAMES, RES_OVER75_KEY, RES_OVERCAP_KEY,
    RES_OVER_TIME_KEY, RES_TOTEM_KEY, RES_TOTEM_MAX_KEY, RES_TOTEM_MAX_NAMES,
    RES_TOTEM_MISSING_KEY, RES_TOTEM_NAMES, RES_TOTEM_OVERCAP_KEY, RES_TOTEM_TOTAL_KEY,
    RES_TOTAL_KEY,
};

const BLOCK_KEYS: [(&str, &str, &str, &str); 4] = [
    ("BlockChance", "BlockChanceIsLucky", "BlockChanceIsUnlucky", "EffectiveBlockChance"),
    ("ProjectileBlockChance", "ProjectileBlockChanceIsLucky", "ProjectileBlockChanceIsUnlucky", "EffectiveProjectileBlockChance"),
    ("SpellBlockChance", "SpellBlockChanceIsLucky", "SpellBlockChanceIsUnlucky", "EffectiveSpellBlockChance"),
    ("SpellProjectileBlockChance", "SpellProjectileBlockChanceIsLucky", "SpellProjectileBlockChanceIsUnlucky", "EffectiveSpellProjectileBlockChance"),
];

const ARMOUR_ON_ALL: [&str; 4] = [
    "WardOnAllArmourItems",
    "EnergyShieldOnAllArmourItems",
    "ArmourOnAllArmourItems",
    "EvasionOnAllArmourItems",
];

const ARMOUR_ON_SLOT: [[&str; 6]; 4] = [
    ["WardOnHelmet", "WardOnGloves", "WardOnBoots", "WardOnBody Armour", "WardOnWeapon 2", "WardOnWeapon 3"],
    ["EnergyShieldOnHelmet", "EnergyShieldOnGloves", "EnergyShieldOnBoots", "EnergyShieldOnBody Armour", "EnergyShieldOnWeapon 2", "EnergyShieldOnWeapon 3"],
    ["ArmourOnHelmet", "ArmourOnGloves", "ArmourOnBoots", "ArmourOnBody Armour", "ArmourOnWeapon 2", "ArmourOnWeapon 3"],
    ["EvasionOnHelmet", "EvasionOnGloves", "EvasionOnBoots", "EvasionOnBody Armour", "EvasionOnWeapon 2", "EvasionOnWeapon 3"],
];

const LOWEST_AR_EV_ON_SLOT: [&str; 6] = [
    "LowestOfArmourAndEvasionOnHelmet",
    "LowestOfArmourAndEvasionOnGloves",
    "LowestOfArmourAndEvasionOnBoots",
    "LowestOfArmourAndEvasionOnBody Armour",
    "LowestOfArmourAndEvasionOnWeapon 2",
    "LowestOfArmourAndEvasionOnWeapon 3",
];

/// Resistance types in PoB's order (`resistTypeList`).
pub const RESIST_TYPES: [&str; 4] = ["Fire", "Cold", "Lightning", "Chaos"];

/// Armour slots scanned for defence bases, in PoB's order.
pub const ARMOUR_SLOTS: [&str; 6] = ["Helmet", "Gloves", "Boots", "Body Armour", "Weapon 2", "Weapon 3"];

/// `isElemental[elem]`.
fn is_elemental(elem: &str) -> bool {
    matches!(elem, "Fire" | "Cold" | "Lightning")
}

/// `calcs.monsterHitChance(evasion, accuracy)`.
pub fn monster_hit_chance(evasion: f64, accuracy: f64) -> f64 {
    if accuracy < 0.0 {
        return 5.0;
    }
    let raw = (1.0 - (0.95 * evasion) / (evasion + 4.0 * accuracy)) * 100.0;
    clamp_nan_to(round0(raw), 5.0, 100.0, 100.0)
}

/// `x` clamped to `[lo, hi]`; NaN maps to `nan_to`, matching the nested `min` / `max` it
/// replaces (`max(min(NaN, hi), lo) = hi`, `min(max(NaN, lo), hi) = lo`).
fn clamp_nan_to(x: f64, lo: f64, hi: f64, nan_to: f64) -> f64 {
    if x.is_nan() {
        nan_to
    } else {
        x.clamp(lo, hi)
    }
}

/// `calcs.deflectChance(deflection, accuracy)` with `data.misc.DeflectionChanceCap`.
pub fn deflect_chance(deflection: f64, accuracy: f64, cap: f64) -> f64 {
    if deflection < 1.0 {
        return 0.0;
    }
    let not_deflect = accuracy / (accuracy + deflection * 0.12) * 150.0 - 50.0;
    f64::max(f64::min(100.0 - round0(not_deflect), cap), 0.0)
}

/// `calcs.actionSpeedMod(actor)`.
pub fn action_speed_mod(env: &Env<'_>) -> f64 {
    let minimum = env.max(&["MinimumActionSpeed"]).unwrap_or(0.0);
    let max_reduction = env.max(&["MaximumActionSpeedReduction"]);
    let positive = |name: &str| {
        let q = env.q();
        env.player.tabulate(Some(ModKind::Inc), &q, &[name]).iter().filter_map(|r| r.value.as_f64()).filter(|v| *v > 0.0).sum::<f64>()
    };
    let (action, chains) = if env.flag(&["UnaffectedBySlows"]) {
        (positive("ActionSpeed"), positive("TemporalChainsActionSpeed"))
    } else {
        (env.sum(ModKind::Inc, &["ActionSpeed"]), env.sum(ModKind::Inc, &["TemporalChainsActionSpeed"]))
    };
    let cap = env.game.misc("TemporalChainsEffectCap");
    let mut m = 1.0 + (f64::max(-cap, chains) + action) / 100.0;
    m = f64::max(minimum / 100.0, m);
    if let Some(r) = max_reduction {
        m = f64::min((100.0 - r) / 100.0, m);
    }
    m
}

/// `calcs.doActorLifeManaSpirit(actor)`: Life / Mana / Spirit with conversion, `Extra`, `Total`
/// and override; `max(round(…), 1)`; Chaos Inoculation forces Life = 1.
pub fn life_mana_spirit(env: &mut Env<'_>) {
    life_mana_spirit_pools(env, [true, true, true]);
}

/// [`life_mana_spirit`] restricted to the pools marked `true` in `[Life, Mana, Spirit]`.
pub(crate) fn life_mana_spirit_pools(env: &mut Env<'_>, pools: [bool; 3]) {
    let ci = if pools[0] {
        let low = env.sum(ModKind::Base, &["LowLifePercentage"]);
        let low_pool = env.game.misc("LowPoolThreshold");
        env.out("LowLifePercentage", 100.0 * if low > 0.0 { low } else { low_pool });
        let full = env.sum(ModKind::Base, &["FullLifePercentage"]);
        env.out("FullLifePercentage", 100.0 * if full > 0.0 { full } else { 1.0 });
        let ci = env.flag(&["ChaosInoculation"]);
        env.out("ChaosInoculation", if ci { 1.0 } else { 0.0 });
        ci
    } else {
        false
    };
    for (pi, res) in POOLS.iter().enumerate() {
        if !pools[pi] {
            continue;
        }
        let base = env.sum(ModKind::Base, &[res]);
        let extra = env.sum(ModKind::Base, &[POOL_EXTRA[pi]]);
        let total = env.sum(ModKind::Base, &[POOL_TOTAL[pi]]);
        let inc = env.sum(ModKind::Inc, &[res]);
        let more = env.more(&[res]);
        let conv = f64::min(env.sum(ModKind::Base, POOL_CONV_NAMES[pi]), 100.0);
        let ov = env.override_num(&[res]);
        env.out(POOL_HAS_OVERRIDE[pi], if ov.is_some() { 1.0 } else { 0.0 });
        // Life and Mana never drop below 1; Spirit can be 0.
        let min = if *res == "Spirit" { 0.0 } else { 1.0 };
        let v = ov.unwrap_or_else(|| f64::max(round0((base * (1.0 - conv / 100.0) + extra) * (1.0 + inc / 100.0) * more + total), min));
        env.out(*res, v);
    }
    if ci {
        env.out("Life", 1.0);
        env.player.set_condition("FullLife", true);
    }
    if pools[0] && pools[1] {
        let lowest = f64::min(env.output.num("Life"), env.output.num("Mana"));
        env.out("LowestOfMaximumLifeAndMaximumMana", lowest);
    }
}

/// `calcs.doActorLifeManaSpiritReservation`: `Extra<Pool>Reserved` percentages plus the skill
/// reservations of the env ([`crate::reservation::apply_reservation`]), reserved / unreserved
/// and the low pool conditions.
pub fn reservation(env: &mut Env<'_>) {
    crate::reservation::apply_reservation(env);
}

/// Pre-hashed stat group covering all resistance conversion keys (`RES_MAX_CONVERT_TO` + `RES_CONVERT_TO`).
fn res_conv_group() -> &'static StatGroup {
    static GROUP: OnceLock<StatGroup> = OnceLock::new();
    GROUP.get_or_init(|| {
        StatGroup::from_names(
            RES_MAX_CONVERT_TO
                .iter()
                .flat_map(|r| r.iter().copied())
                .chain(RES_CONVERT_TO.iter().flat_map(|r| r.iter().copied())),
        )
    })
}

/// Pre-hashed stat group covering all defence conversion / gain-as keys (`DEF_CONVERT_TO` + `DEF_GAIN_AS`).
fn def_conv_group() -> &'static StatGroup {
    static GROUP: OnceLock<StatGroup> = OnceLock::new();
    GROUP.get_or_init(|| {
        StatGroup::from_names(
            DEF_CONVERT_TO
                .iter()
                .flat_map(|r| r.iter().copied())
                .chain(DEF_GAIN_AS.iter().flat_map(|r| r.iter().copied())),
        )
    })
}

/// Pre-hashed stat group covering all 9 resist-to-defence flags (`RESIST_TO_DEFENCE_RULES`).
fn resist_to_def_group() -> &'static StatGroup {
    static GROUP: OnceLock<StatGroup> = OnceLock::new();
    GROUP.get_or_init(|| StatGroup::from_names(RESIST_TO_DEFENCE_RULES.iter().map(|&(f, _, _)| f)))
}

/// Resistance conversion mods (`<From>MaxResConvertTo<To>`, `<From>ResConvertTo<To>`).
fn resist_conversions(env: &mut Env<'_>) {
    if !ReadTrace::is_recording() && !env.player.has_any_in_group(res_conv_group()) {
        return;
    }
    let non_base_sum = |env: &Env<'_>, stat: &str| {
        let q = env.q();
        env.player.tabulate(Some(ModKind::Base), &q, &[stat]).iter().filter(|r| r.modifier.source_label.as_deref() != Some("Base")).filter_map(|r| r.value.as_f64()).sum::<f64>()
    };
    for (fi, from) in RESIST_TYPES.iter().enumerate() {
        let mut max_res: Option<f64> = None;
        for (ti, to) in RESIST_TYPES.iter().enumerate() {
            let rate = env.sum(ModKind::Base, &[RES_MAX_CONVERT_TO[fi][ti]]) / 100.0;
            if rate != 0.0 {
                let m = *max_res.get_or_insert_with(|| non_base_sum(env, RES_MAX_KEY[fi]));
                if m != 0.0 {
                    env.new_mod(Mod::num(RES_MAX_KEY[ti], ModKind::Base, m * rate), &format!("{from} To {to} Max Resistance Conversion"));
                }
            }
        }
    }
    for (fi, from) in RESIST_TYPES.iter().enumerate() {
        let mut res: Option<f64> = None;
        for (ti, to) in RESIST_TYPES.iter().enumerate() {
            let rate = env.sum(ModKind::Base, &[RES_CONVERT_TO[fi][ti]]) / 100.0;
            if rate == 0.0 {
                continue;
            }
            let r = *res.get_or_insert_with(|| non_base_sum(env, RES_KEY[fi]));
            if r != 0.0 {
                env.new_mod(Mod::num(RES_KEY[ti], ModKind::Base, r * rate), &format!("{from} To {to} Resistance Conversion"));
            }
            let q = env.q();
            let rows: Vec<(ModKind, f64, Option<String>)> = env
                .player
                .tabulate(Some(ModKind::Inc), &q, &[RES_KEY[fi]])
                .iter()
                .chain(env.player.tabulate(Some(ModKind::More), &q, &[RES_KEY[fi]]).iter())
                .map(|r| (r.modifier.kind.clone(), r.value.as_f64().unwrap_or(0.0), r.modifier.source_label.clone()))
                .collect();
            for (kind, v, src) in rows {
                let m = Mod::num(RES_KEY[ti], kind, v * rate);
                env.player.add_mod(match src {
                    Some(s) => sourced(m, &s),
                    None => m,
                });
            }
        }
    }
}

/// Resistances: `total = modf(Σ BASE × max(calcLib.mod, 0))`, max = Override or
/// `min(MaxResistCap, Σ <Elem>ResistMax [+ ElementalResistMax])`, final clamped to
/// `[ResistFloor, max]`; overcap, missing, DoT and totem variants.
pub fn resistances(env: &mut Env<'_>) {
    env.out("PhysicalResist", 0.0);
    resist_conversions(env);
    let cap = env.game.misc("MaxResistCap");
    if env.flag(&["ElementalResistMaxIsHighestResistMax"]) {
        let mut highest = 0.0;
        let mut highest_type = "";
        for (ei, elem) in RESIST_TYPES.iter().enumerate() {
            let rm = env.override_num(&[RES_MAX_KEY[ei]]).unwrap_or_else(|| f64::min(cap, env.sum(ModKind::Base, RES_MAX_NAMES[ei])));
            if rm > highest && is_elemental(elem) {
                highest = rm;
                highest_type = elem;
            }
        }
        let label = format!("{highest_type} Melding of the Flesh");
        for (ei, elem) in RESIST_TYPES.iter().enumerate() {
            if is_elemental(elem) {
                env.new_mod(Mod::num(RES_MAX_KEY[ei], ModKind::Override, highest), &label);
            }
        }
    }
    let floor = env.game.misc("ResistFloor");
    for ei in 0..RESIST_TYPES.len() {
        let res_key = RES_KEY[ei];
        let max_key = RES_MAX_KEY[ei];
        let totem_key = RES_TOTEM_KEY[ei];
        let totem_max_key = RES_TOTEM_MAX_KEY[ei];
        let res_names = RES_NAMES[ei];
        let max_names = RES_MAX_NAMES[ei];
        let totem_names = RES_TOTEM_NAMES[ei];
        let totem_max_names = RES_TOTEM_MAX_NAMES[ei];

        let mut total = env.override_num(&[res_key]);
        let totem_max = env.override_num(&[totem_max_key]).unwrap_or_else(|| f64::min(cap, env.sum(ModKind::Base, totem_max_names)));
        let mut totem_total = env.override_num(&[totem_key]);
        let mut dot_total = None;
        if total.is_none() {
            let base = env.sum(ModKind::Base, res_names);
            let inc = f64::max(env.calc_mod(res_names), 0.0);
            total = Some(base * inc);
            let q = QueryConfig { flags: pob2_mods::ModFlags::DOT, ..env.q() };
            let dot_base = env.player.sum(ModKind::Base, &q, res_names);
            dot_total = Some(dot_base * inc);
        }
        if totem_total.is_none() {
            let base = env.sum(ModKind::Base, totem_names);
            totem_total = Some(base * f64::max(env.calc_mod(totem_names), 0.0));
        }
        let total = trunc(total.unwrap_or(0.0));
        env.out(RES_TOTAL_KEY[ei], total);
        let max = if env.flag(&["MaxBlockChanceModsApplyMaxResist"]) {
            let block_bonus = if env.override_num(&["BlockChanceMax"]).is_some() { 0.0 } else { env.sum(ModKind::Base, &["BlockChanceMax"]) };
            env.override_num(&[max_key]).unwrap_or_else(|| f64::min(cap, env.sum(ModKind::Base, max_names) + block_bonus))
        } else {
            env.override_num(&[max_key]).unwrap_or_else(|| f64::min(cap, env.sum(ModKind::Base, max_names)))
        };
        let dot_total = dot_total.map(trunc).unwrap_or(total);
        let totem_total = trunc(totem_total.unwrap_or(0.0));
        let min = trunc(floor);
        let max = trunc(max);
        let totem_max = trunc(totem_max);
        let fin = f64::max(f64::min(total, max), min);
        let dot_fin = f64::max(f64::min(dot_total, max), min);
        let totem_fin = f64::max(f64::min(totem_total, totem_max), min);
        env.out(res_key, fin);
        env.out(RES_OVERCAP_KEY[ei], f64::max(0.0, total - max));
        env.out(RES_OVER75_KEY[ei], f64::max(0.0, fin - 75.0));
        env.out(RES_MISSING_KEY[ei], f64::max(0.0, max - fin));
        env.out(RES_OVER_TIME_KEY[ei], dot_fin);
        env.out(totem_key, totem_fin);
        env.out(RES_TOTEM_TOTAL_KEY[ei], totem_total);
        env.out(RES_TOTEM_OVERCAP_KEY[ei], f64::max(0.0, totem_total - totem_max));
        env.out(RES_TOTEM_MISSING_KEY[ei], f64::max(0.0, totem_max - totem_fin));
    }
}

/// Block and spell block: max = `min(Override or base + mods, BlockChanceCap)`, chance =
/// `round((shield base + Σ BASE) × (1 + INC/100) × MORE)` capped at max.
pub fn block(env: &mut Env<'_>) {
    let cap = env.game.misc("BlockChanceCap");
    let block_max = if env.flag(&["MaxBlockChanceModsApplyMaxResist"]) {
        env.override_num(&["BlockChanceMax"]).unwrap_or_else(|| env.sum(ModKind::Base, &["BaseBlockChanceMax"]))
    } else {
        f64::min(env.override_num(&["BlockChanceMax"]).unwrap_or_else(|| env.sum(ModKind::Base, &["BaseBlockChanceMax"]) + env.sum(ModKind::Base, &["BlockChanceMax"])), cap)
    };
    env.out("BlockChanceMax", block_max);
    env.out("BlockChanceOverCap", 0.0);
    env.out("SpellBlockChanceOverCap", 0.0);
    let mut shield = 0.0;
    for slot in ["Weapon 2", "Weapon 3"] {
        if let Some(a) = env.item(slot).and_then(|s| s.item.armour_data.as_ref()) {
            shield += a.block_chance.unwrap_or(0.0);
        }
    }
    env.out("ShieldBlockChance", shield);
    let base_block = env.override_num(&["ReplaceShieldBlock"]).unwrap_or(shield);
    let inc = env.sum(ModKind::Inc, &["BlockChance"]);
    let more = env.more(&["BlockChance"]);
    let block_mod = env.calc_mod(&["BlockChance"]);
    if env.flag(&["MaxBlockIfNotBlockedRecently"]) {
        env.out("BlockChance", block_max);
    } else {
        let total = round0((base_block + env.sum(ModKind::Base, &["BlockChance"])) * (1.0 + inc / 100.0) * more);
        env.out("BlockChance", f64::min(total, block_max));
        env.out("BlockChanceOverCap", f64::max(0.0, total - block_max));
    }
    let proj = f64::min(env.output.num("BlockChance") + env.sum(ModKind::Base, &["ProjectileBlockChance"]) * block_mod, block_max);
    env.out("ProjectileBlockChance", proj);
    let spell_max = if env.flag(&["SpellBlockChanceMaxIsBlockChanceMax"]) {
        block_max
    } else {
        f64::min(
            env.override_num(&["BlockChanceMax"]).unwrap_or_else(|| {
                env.sum(ModKind::Base, &["BaseSpellBlockChanceMax"])
                    + env.sum(ModKind::Base, &["SpellBlockChanceMax"])
                    + env.sum(ModKind::Base, &["BlockChanceMax"])
            }),
            cap,
        )
    };
    env.out("SpellBlockChanceMax", spell_max);
    if env.flag(&["MaxSpellBlockIfNotBlockedRecently"]) {
        env.out("SpellBlockChance", spell_max);
        env.out("SpellProjectileBlockChance", spell_max);
    } else if env.flag(&["SpellBlockChanceIsBlockChance"]) {
        let (b, p, o) = (env.output.num("BlockChance"), env.output.num("ProjectileBlockChance"), env.output.num("BlockChanceOverCap"));
        env.out("SpellBlockChance", b);
        env.out("SpellProjectileBlockChance", p);
        env.out("SpellBlockChanceOverCap", o);
    } else {
        let total = round0(env.output.num("BlockChance") + env.sum(ModKind::Base, &["SpellBlockChance"]) * (1.0 + inc / 100.0) * more);
        let sb = f64::min(total, spell_max);
        env.out("SpellBlockChance", sb);
        env.out("SpellBlockChanceOverCap", f64::max(0.0, total - spell_max));
        let spb = f64::min(sb + env.sum(ModKind::Base, &["ProjectileSpellBlockChance"]) * env.calc_mod(&["SpellBlockChance"]), spell_max);
        env.out("SpellProjectileBlockChance", f64::max(f64::max(spb, proj), 0.0));
    }
    let enemy_cannot = env.enemy.flag(&env.qe(), &["CannotBeBlocked"]);
    if env.flag(&["CannotBlockAttacks"]) || enemy_cannot {
        env.out("BlockChance", 0.0);
        env.out("ProjectileBlockChance", 0.0);
    }
    if env.flag(&["CannotBlockSpells"]) || enemy_cannot {
        env.out("SpellBlockChance", 0.0);
        env.out("SpellProjectileBlockChance", 0.0);
    }
    let reduce = env.enemy.sum(ModKind::Base, &env.qe(), &["reduceEnemyBlock"]);
    for (bt, lucky_key, unlucky_key, eff_key) in BLOCK_KEYS {
        let mut eff = if env.mode_effective { f64::max(env.output.num(bt) - reduce, 0.0) } else { env.output.num(bt) };
        let mut luck = 1.0;
        if env.mode_effective {
            luck = luck * (if env.flag(&[lucky_key]) { 2.0 } else { 1.0 }) / (if env.flag(&[unlucky_key]) { 2.0 } else { 1.0 });
        }
        luck /= env.unlucky_worst_of;
        let mut guard = 0;
        while luck != 1.0 && guard < 64 {
            guard += 1;
            if luck > 1.0 {
                luck /= 2.0;
                eff = (1.0 - libm::pow(1.0 - eff / 100.0, 2.0)) * 100.0;
            } else {
                luck *= 2.0;
                eff = eff / 100.0 * eff;
            }
        }
        env.out(eff_key, eff);
    }
    let avg = (env.output.num("EffectiveBlockChance") + env.output.num("EffectiveProjectileBlockChance") + env.output.num("EffectiveSpellBlockChance") + env.output.num("EffectiveSpellProjectileBlockChance")) / 4.0;
    env.out("EffectiveAverageBlockChance", avg);
    let effect = 100.0 - env.sum(ModKind::Base, &["BlockEffect"]);
    env.out("BlockEffect", effect);
    if effect != 0.0 {
        env.out("DamageTakenOnBlock", 100.0 - effect);
    }
}

/// One row of PoB's defence conversion table (`resourceList`), after the conversion / gain-as
/// pass: per-[`ARMOUR_SLOTS`] item bases, the global base and the `<Name>Total` base.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Resource {
    pub(crate) name: &'static str,
    pub(crate) mods: &'static [&'static str],
    pub(crate) total: &'static str,
    pub(crate) inc_extra: Option<&'static str>,
    pub(crate) defence: bool,
    pub(crate) base_per_slot: [f64; 6],
    pub(crate) global_base: f64,
    pub(crate) total_base: f64,
    pub(crate) rates: [f64; 6],
    pub(crate) total_conversion: f64,
}

/// The defence conversion table of `calcs.defence` (Armour, Evasion, ES, Life, Mana, Ward):
/// conversion rates capped at 100 % in total, per-slot item bases, then the conversion / gain-as
/// transfers between resources. [`primary_defences`] turns it into outputs; breakdown mode reads
/// it to explain a defence pool.
pub(crate) fn defence_resources(env: &Env<'_>, double_body: bool, es_to_ward: bool) -> [Resource; 6] {
    defence_resources_scoped(env, double_body, es_to_ward, true, None)
}

/// [`defence_resources`] that avoids reading `Mana`/`ManaTotal` when `compute_mana` is `false`
/// and reuses pre-scanned per-slot raw armour values from [`defence_prelude_armour`] when given.
fn defence_resources_scoped(env: &Env<'_>, double_body: bool, es_to_ward: bool, compute_mana: bool, raw_armour: Option<&[[f64; 4]; 6]>) -> [Resource; 6] {
    const AR_SLOT_COL: [Option<usize>; 6] = [Some(2), Some(3), Some(1), None, None, Some(0)];
    let level = env.level;
    let mut res = [
        Resource { name: "Armour", mods: &["Armour", "ArmourAndEvasion", "Defences"], total: "ArmourTotal", inc_extra: None, defence: true, base_per_slot: [0.0; 6], global_base: 0.0, total_base: 0.0, rates: [0.0; 6], total_conversion: 0.0 },
        Resource { name: "Evasion", mods: &["Evasion", "ArmourAndEvasion", "Defences"], total: "EvasionTotal", inc_extra: None, defence: true, base_per_slot: [0.0; 6], global_base: 0.0, total_base: 0.0, rates: [0.0; 6], total_conversion: 0.0 },
        Resource { name: "EnergyShield", mods: &["EnergyShield", "Defences"], total: "EnergyShieldTotal", inc_extra: None, defence: true, base_per_slot: [0.0; 6], global_base: 0.0, total_base: 0.0, rates: [0.0; 6], total_conversion: 0.0 },
        Resource { name: "Life", mods: &["Life"], total: "LifeTotal", inc_extra: None, defence: false, base_per_slot: [0.0; 6], global_base: 0.0, total_base: 0.0, rates: [0.0; 6], total_conversion: 0.0 },
        Resource { name: "Mana", mods: &["Mana"], total: "ManaTotal", inc_extra: None, defence: false, base_per_slot: [0.0; 6], global_base: 0.0, total_base: 0.0, rates: [0.0; 6], total_conversion: 0.0 },
        Resource { name: "Ward", mods: &["Ward", "Defences"], total: "WardTotal", inc_extra: if es_to_ward { Some("EnergyShield") } else { None }, defence: true, base_per_slot: [0.0; 6], global_base: 0.0, total_base: 0.0, rates: [0.0; 6], total_conversion: 0.0 },
    ];
    let check_conv = ReadTrace::is_recording() || env.player.has_any_in_group(def_conv_group());
    for (ri, r) in res.iter_mut().enumerate() {
        if check_conv {
            let mut total_conv = 0.0;
            let cannot_convert = env.flag(&[DEF_CANNOT_CONVERT[ri]]);
            for (ti, &conv_key) in DEF_CONVERT_TO[ri].iter().enumerate() {
                let rate = if cannot_convert { 0.0 } else { env.sum(ModKind::Base, &[conv_key]) };
                r.rates[ti] = f64::min(rate, 100.0);
                total_conv += r.rates[ti];
            }
            // PoB rescales with `ipairs` over a string-keyed table, which visits nothing: rates
            // stay as they are and only the total is capped.
            if total_conv > 100.0 {
                total_conv = 100.0;
            }
            r.total_conversion = total_conv;
        }
        if let Some(ar) = raw_armour {
            if let Some(col) = AR_SLOT_COL[ri] {
                for (si, slot) in ARMOUR_SLOTS.iter().enumerate() {
                    let mut v = ar[si][col];
                    if ri == 5 && *slot == "Body Armour" && double_body {
                        v *= 2.0;
                    }
                    r.base_per_slot[si] = v;
                }
            }
        } else {
            for (si, slot) in ARMOUR_SLOTS.iter().enumerate() {
                let item = env.item(slot);
                let mut v = item.filter(|s| s.item.armour_data.is_some()).map_or(0.0, |s| s.item.armour_value(r.name, level));
                if r.name == "Ward" && *slot == "Body Armour" && double_body {
                    v *= 2.0;
                }
                r.base_per_slot[si] = v;
            }
        }
        if ri != 4 || compute_mana {
            r.total_base = env.sum(ModKind::Base, &[r.total]);
        }
    }
    if !check_conv {
        for r in &mut res {
            if !r.defence {
                continue;
            }
            let mut global = env.sum(ModKind::Base, r.mods) + r.global_base;
            if let Some(o) = env.override_num(r.mods) {
                global = o;
            }
            r.global_base = global * 100.0 / 100.0;
            r.total_base = r.total_base * 100.0 / 100.0;
        }
        return res;
    }
    for si in 0..res.len() {
        let mut eff_rates = [0.0f64; 6];
        let mut any_out = false;
        for ti in 0..res.len() {
            if si == ti {
                continue;
            }
            let gain = env.sum(ModKind::Base, &[DEF_GAIN_AS[si][ti]]);
            let rate = res[si].rates[ti] + gain;
            if rate > 0.0 {
                eff_rates[ti] = rate;
                any_out = true;
            }
        }
        if !res[si].defence && !any_out {
            continue;
        }
        let mods = res[si].mods;
        let mut global = env.sum(ModKind::Base, mods) + res[si].global_base;
        if let Some(o) = env.override_num(mods) {
            global = o;
        }
        let total_base = if si == 4 && !compute_mana { env.sum(ModKind::Base, &[res[si].total]) } else { res[si].total_base };
        for (ti, &rate) in eff_rates.iter().enumerate() {
            if rate <= 0.0 {
                continue;
            }
            if res[si].defence {
                for slot_i in 0..ARMOUR_SLOTS.len() {
                    if res[si].base_per_slot[slot_i] > 0.0 {
                        let t = res[si].base_per_slot[slot_i] * rate / 100.0;
                        if res[ti].defence {
                            res[ti].base_per_slot[slot_i] += t;
                        } else {
                            res[ti].global_base += t;
                        }
                        res[si].base_per_slot[slot_i] = res[si].base_per_slot[slot_i] * (100.0 - res[si].total_conversion) / 100.0;
                    }
                }
                res[ti].global_base += global * rate / 100.0;
                res[ti].total_base += total_base * rate / 100.0;
            } else {
                res[ti].global_base += round0(global * rate / 100.0);
                res[ti].total_base += round0(total_base * rate / 100.0);
            }
        }
        if res[si].defence {
            res[si].global_base = global * (100.0 - res[si].total_conversion) / 100.0;
            res[si].total_base = total_base * (100.0 - res[si].total_conversion) / 100.0;
        }
    }
    res
}

/// `calcs.defence` "primary defences": per-slot bases, global bases, the conversion / gain-as
/// table across Armour, Evasion, ES, Life, Mana and Ward, then `max(round(x), 0)` per output.
pub fn primary_defences(env: &mut Env<'_>) {
    primary_defences_core(env, [true, true, true]);
    evade_and_deflect(env);
}

/// [`primary_defences`] without [`evade_and_deflect`] and scoped to `pools`.
pub(crate) fn primary_defences_core(env: &mut Env<'_>, pools: [bool; 3]) {
    let _ = primary_defences_core_with_armour(env, pools, None, false, false);
}

/// [`primary_defences_core`] reusing optional pre-scanned per-slot raw armour values from
/// [`defence_prelude_armour`] and optionally skipping the redundant leading `life_mana_spirit_pools`
/// pass and unused non-scorecard outputs (`Gear:*`, `ArmourDefense`, `*Evasion` variants, `Ward`);
/// returns `true` if any `Life`/`Mana` `Conversion` mod was inserted.
pub(crate) fn primary_defences_core_with_armour(
    env: &mut Env<'_>,
    pools: [bool; 3],
    raw_armour: Option<&[[f64; 4]; 6]>,
    skip_leading_pools: bool,
    skip_extra_outputs: bool,
) -> bool {
    if !skip_leading_pools {
        life_mana_spirit_pools(env, pools);
    }
    let level = env.level;
    let double_body = env.flag(&["DoubleBodyArmourDefence"]);
    let es_to_ward = env.flag(&["EnergyShieldToWard"]);
    let mut gear = [0.0f64; 4]; // ward, es, armour, evasion
    if !skip_extra_outputs {
        for (slot_i, slot) in ARMOUR_SLOTS.iter().enumerate() {
            let vals = if let Some(ar) = raw_armour {
                ar[slot_i]
            } else {
                let Some(s) = env.item(slot) else { continue };
                if s.item.armour_data.is_none() {
                    continue;
                }
                let it = &s.item;
                [it.armour_value("Ward", level), it.armour_value("EnergyShield", level), it.armour_value("Armour", level), it.armour_value("Evasion", level)]
            };
            let body = *slot == "Body Armour";
            let mut ward = vals[0];
            if ward > 0.0 {
                if body && double_body {
                    ward *= 2.0;
                }
                gear[0] += ward;
            }
            let mut es = vals[1];
            if es > 0.0 {
                if body && double_body {
                    es *= 2.0;
                }
                if es_to_ward || !env.flag(&["ConvertArmourESToLife"]) {
                    gear[1] += es;
                }
            }
            let mut ar = vals[2];
            if ar > 0.0 {
                if body {
                    if double_body {
                        ar *= 2.0;
                    }
                    if env.flag(&["Unbreakable"]) {
                        ar *= 2.0;
                    }
                    if env.flag(&["ConvertBodyArmourArmourEvasionToWard"]) {
                        ar *= 1.0 - env.sum(ModKind::Base, &["BodyArmourArmourEvasionToWardPercent"]) / 100.0;
                    }
                }
                gear[2] += ar;
            }
            let mut ev = vals[3];
            if ev > 0.0 {
                if body {
                    if double_body {
                        ev *= 2.0;
                    }
                    if env.flag(&["Unbreakable"]) && env.flag(&["IronReflexes"]) {
                        ev *= 2.0;
                    }
                    if env.flag(&["ConvertBodyArmourArmourEvasionToWard"]) {
                        ev *= 1.0 - env.sum(ModKind::Base, &["BodyArmourArmourEvasionToWardPercent"]) / 100.0;
                    }
                }
                gear[3] += ev;
            }
        }
    }
    let res = defence_resources_scoped(env, double_body, es_to_ward, pools[1], raw_armour);
    let mut values = [0.0f64; 6];
    let mut wrote_pool_mods = false;
    for (ri, r) in res.iter().enumerate() {
        if r.defence {
            let mut v = 0.0;
            for (slot_i, slot) in ARMOUR_SLOTS.iter().enumerate() {
                if r.base_per_slot[slot_i] == 0.0 {
                    continue;
                }
                let q = env.q().with_slot(slot);
                let inc = 1.0 + env.player.sum(ModKind::Inc, &q, r.mods) / 100.0 + r.inc_extra.map_or(0.0, |x| env.player.sum(ModKind::Inc, &q, &[x]) / 100.0);
                let more = env.player.more(&q, r.mods);
                v += r.base_per_slot[slot_i] * inc * more;
            }
            if r.global_base != 0.0 {
                let inc = 1.0 + env.sum(ModKind::Inc, r.mods) / 100.0 + r.inc_extra.map_or(0.0, |x| env.sum(ModKind::Inc, &[x]) / 100.0);
                let more = env.more(r.mods);
                v += r.global_base * inc * more;
            }
            v += r.total_base;
            values[ri] = v;
        } else if ri != 4 || pools[1] {
            if r.global_base != 0.0 {
                env.new_mod(Mod::num(DEF_EXTRA[ri], ModKind::Base, r.global_base), "Conversion");
                wrote_pool_mods = true;
            }
            if r.total_base != 0.0 {
                env.new_mod(Mod::num(DEF_TOTAL[ri], ModKind::Base, r.total_base), "Conversion");
                wrote_pool_mods = true;
            }
        }
    }
    let max_es = env.override_num(&["EnergyShield"]).unwrap_or_else(|| f64::max(round0(values[2]), 0.0));
    env.out("MaximumEnergyShield", max_es);
    env.out("EnergyShield", if env.flag(&["CannotHaveES"]) { 0.0 } else { max_es });
    let armour = f64::max(round0(values[0]), 0.0);
    env.out("Armour", armour);
    let evasion = f64::max(round0(values[1]), 0.0);
    env.out("Evasion", evasion);
    if !skip_extra_outputs {
        let armour_def = env.max(&["ArmourDefense"]).unwrap_or(0.0) / 100.0;
        env.out("ArmourDefense", armour_def);
        for (k, names) in [
            ("MeleeEvasion", &["MeleeEvasion"][..]),
            ("ProjectileEvasion", &["ProjectileEvasion"][..]),
            ("SpellEvasion", &["SpellEvasion"][..]),
            ("SpellProjectileEvasion", &["SpellProjectileEvasion"][..]),
        ] {
            let v = if evasion == 0.0 { 0.0 } else { f64::max(round0(evasion * env.calc_mod(names)), 0.0) };
            env.out(k, v);
        }
        env.out("LowestOfArmourAndEvasion", f64::min(armour, evasion));
        env.out("Ward", f64::max(round0(values[5]), 0.0));
        env.out("Gear:Ward", gear[0]);
        env.out("Gear:EnergyShield", gear[1]);
        env.out("Gear:Armour", gear[2]);
        env.out("Gear:Evasion", gear[3]);
    }
    if env.flag(&["EmbraceTheNight"]) || env.sum(ModKind::Base, &["Nightguard"]) > 0.0 {
        let base_ng = env.sum(ModKind::Base, &["Nightguard"]);
        let pct_ev = env.sum(ModKind::Base, &["EvasionGainAsNightguardPercent"]);
        let ev_part = if pct_ev > 0.0 {
            evasion * pct_ev / 100.0
        } else {
            0.0
        };
        let ng = round0((base_ng + ev_part) * env.calc_mod(&["Nightguard", "Defences"]));
        env.out("Nightguard", f64::max(ng, 0.0));
    }
    let es = env.output.num("EnergyShield");
    let armour_cap = env.flag(&["ArmourESRecoveryCap"]);
    let evasion_cap = env.flag(&["EvasionESRecoveryCap"]);
    let capping = (armour_cap && armour < es) || (evasion_cap && evasion < es) || env.config_low_es;
    let recovery_cap = if capping {
        let c = if armour_cap && evasion_cap {
            f64::min(armour, evasion)
        } else if armour_cap {
            armour
        } else if evasion_cap {
            evasion
        } else {
            es
        };
        if env.config_low_es {
            f64::min(es * env.game.misc("LowPoolThreshold"), c)
        } else {
            c
        }
    } else {
        es
    };
    env.out("EnergyShieldRecoveryCap", recovery_cap);
    wrote_pool_mods
}

/// Evade chances against the enemy's accuracy (`round(calcLib.val(enemyDB, "Accuracy"))`) and
/// deflection.
pub(crate) fn evade_and_deflect(env: &mut Env<'_>) {
    let qe = env.qe();
    let mut enemy_acc = round0(env.enemy.val(&qe, "Accuracy"));
    let enemy_cannot_evade = env.enemy.flag(&qe, &["CannotBeEvaded"]);
    let hit_chance = env.enemy.mod_mult(&qe, &["HitChance"]);
    if env.flag(&["EnemyAccuracyDistancePenalty"]) {
        let d = clamp_nan_to(env.sum(ModKind::Base, &["Multiplier:enemyDistance"]), 20.0, 120.0, 120.0);
        enemy_acc = libm::floor(enemy_acc * (1.0 - ((d - 20.0) / 100.0) * (1.0 - 0.1)));
    }
    let keys = ["EvadeChance", "MeleeEvadeChance", "ProjectileEvadeChance", "SpellEvadeChance", "SpellProjectileEvadeChance"];
    if env.flag(&["CannotEvade"]) || enemy_cannot_evade {
        for k in keys {
            env.out(k, 0.0);
        }
    } else if env.flag(&["AlwaysEvade"]) {
        for k in keys {
            env.out(k, 100.0);
        }
    } else {
        let evade = env.sum(ModKind::Base, &["EvadeChance"]);
        let evade_max = env.max(&["EvadeChanceMax"]).unwrap_or_else(|| env.game.misc("EvadeChanceCap"));
        let o = |k: &str| env.output.num(k);
        let chance = |ev: f64| 100.0 - (monster_hit_chance(ev, enemy_acc) - evade) * hit_chance;
        let mut total = chance(o("Evasion"));
        let clamp = |v: f64| f64::max(0.0, f64::min(evade_max, v));
        let melee = clamp(chance(o("MeleeEvasion")) * env.calc_mod(&["EvadeChance", "MeleeEvadeChance"]));
        let proj = clamp(chance(o("ProjectileEvasion")) * env.calc_mod(&["EvadeChance", "ProjectileEvadeChance"]));
        let spell = clamp(chance(o("SpellEvasion")) * env.calc_mod(&["EvadeChance", "SpellEvadeChance"]));
        let spell_proj = clamp(chance(o("SpellProjectileEvasion")) * env.calc_mod(&["EvadeChance", "ProjectileEvadeChance", "SpellProjectileEvadeChance"]));
        if !(melee != proj && melee != spell && melee != spell_proj) {
            total = melee;
        }
        let mut vals = [f64::min(total, evade_max), melee, proj, spell, spell_proj];
        if env.flag(&["UnluckyEvade"]) {
            for v in vals.iter_mut() {
                *v = *v * *v / 100.0;
            }
        }
        for (&k, v) in keys.iter().zip(vals) {
            env.out(k, v);
        }
    }
    let defl_mod = env.calc_mod(&["DeflectionRating"]);
    let rating = env.sum(ModKind::Base, &["DeflectionRating"]) + (env.output.num("Evasion") * env.sum(ModKind::Base, &["EvasionGainAsDeflection"]) / 100.0 + env.output.num("Armour") * env.sum(ModKind::Base, &["ArmourGainAsDeflection"]) / 100.0) * defl_mod;
    env.out("DeflectionRating", rating);
    let mut dc = deflect_chance(rating, enemy_acc, env.game.misc("DeflectionChanceCap"));
    if env.flag(&["DeflectIsLucky"]) {
        let n = 1.0 - dc / 100.0;
        dc = (1.0 - n * n) * 100.0;
    }
    env.out("DeflectChance", dc);
    let de = clamp_nan_to(env.game.misc("DeflectEffect") + env.sum(ModKind::Base, &["DeflectEffect"]), 0.0, 100.0, 0.0);
    env.out("DeflectEffect", de);
}

/// `MovementSpeedMod = Override or round((1 + Σ BASE) × calcLib.mod, 3)` and the effective
/// value with action speed (`round(…, 3)`).
pub fn movement_speed(env: &mut Env<'_>) {
    let mut ms = env.override_num(&["MovementSpeed"]).unwrap_or_else(|| round((1.0 + env.sum(ModKind::Base, &["MovementSpeed"])) * env.calc_mod(&["MovementSpeed"]), 3));
    if env.flag(&["MovementSpeedCannotBeBelowBase"]) {
        ms = f64::max(ms, 1.0);
    }
    env.out("MovementSpeedMod", ms);
    let eff = round(ms * env.output.num("ActionSpeedMod"), 3);
    env.out("EffectiveMovementSpeedMod", eff);
}

/// Resist-to-defence conversion flags of `calcs.defence`.
pub(crate) const RESIST_TO_DEFENCE_RULES: [(&str, &str, &str); 9] = [
    ("EnergyShieldIncreasedByOvercappedColdRes", "EnergyShield", "ColdResistOverCap"),
    ("EnergyShieldIncreasedByUncappedColdRes", "EnergyShield", "ColdResistTotal"),
    ("ArmourIncreasedByUncappedFireRes", "Armour", "FireResistTotal"),
    ("ArmourIncreasedByOvercappedFireRes", "Armour", "FireResistOverCap"),
    ("EvasionRatingIncreasedByUncappedColdRes", "Evasion", "ColdResistTotal"),
    ("EvasionRatingIncreasedByUncappedLightningRes", "Evasion", "LightningResistTotal"),
    ("EvasionRatingIncreasedByOvercappedColdRes", "Evasion", "ColdResistOverCap"),
    ("EvasionRatingIncreasedByOvercappedLightningRes", "Evasion", "LightningResistOverCap"),
    ("AilmentThresholdIncreasedByUncappedChaosRes", "AilmentThreshold", "ChaosResistTotal"),
];

/// `ActionSpeedMod` and per-armour-slot base defence outputs of `calcs.defence`.
pub(crate) fn defence_prelude(env: &mut Env<'_>) {
    let _ = defence_prelude_armour(env);
}

/// [`defence_prelude`] returning the raw per-slot `[Ward, EnergyShield, Armour, Evasion]` values
/// for reuse by [`primary_defences_core_with_armour`] without re-scanning equipped items.
pub(crate) fn defence_prelude_armour(env: &mut Env<'_>) -> [[f64; 4]; 6] {
    defence_prelude_armour_scoped(env, false, false)
}

/// [`defence_prelude_armour`] with optional skipping of `ActionSpeedMod` and per-slot `*On*`
/// output writes when [`crate::perform::OffDefPlan`] proves they are unobserved.
pub(crate) fn defence_prelude_armour_scoped(env: &mut Env<'_>, skip_action_speed: bool, skip_slot_outputs: bool) -> [[f64; 4]; 6] {
    if !skip_action_speed {
        let asm = action_speed_mod(env);
        env.out("ActionSpeedMod", asm);
    }
    let level = env.level;
    let mut raw_armour = [[0.0f64; 4]; 6];
    if skip_slot_outputs {
        for (slot_i, slot) in ARMOUR_SLOTS.iter().enumerate() {
            let Some(s) = env.item(slot) else { continue };
            if s.item.armour_data.is_none() {
                continue;
            }
            let it = &s.item;
            raw_armour[slot_i] = [
                it.armour_value("Ward", level),
                it.armour_value("EnergyShield", level),
                it.armour_value("Armour", level),
                it.armour_value("Evasion", level),
            ];
        }
        return raw_armour;
    }
    let double_body = env.flag(&["DoubleBodyArmourDefence"]);
    let unbreakable = env.flag(&["Unbreakable"]);
    let iron_reflexes = env.flag(&["IronReflexes"]);
    for (slot_i, slot) in ARMOUR_SLOTS.iter().enumerate() {
        let Some(s) = env.item(slot) else { continue };
        if s.item.armour_data.is_none() {
            continue;
        }
        let it = &s.item;
        let body = *slot == "Body Armour";
        let mut parts = [0.0f64; 4];
        for (i, name) in ["Ward", "EnergyShield", "Armour", "Evasion"].iter().enumerate() {
            let mut v = it.armour_value(name, level);
            raw_armour[slot_i][i] = v;
            if v > 0.0 {
                let all = ARMOUR_ON_ALL[i];
                let prev = env.output.num(all);
                env.out(all, prev + v);
                if body && double_body {
                    v *= 2.0;
                }
                if body && *name == "Armour" && unbreakable {
                    v *= 2.0;
                }
                if body && *name == "Evasion" && unbreakable && iron_reflexes {
                    v *= 2.0;
                }
                env.out(ARMOUR_ON_SLOT[i][slot_i], v);
            }
            parts[i] = v;
        }
        env.out(LOWEST_AR_EV_ON_SLOT[slot_i], f64::min(parts[2], parts[3]));
    }
    raw_armour
}

/// Apply the 9 resist-to-defence INC mods (returning `true` if any flag was active).
pub(crate) fn apply_resist_to_defence(env: &mut Env<'_>) -> bool {
    if !ReadTrace::is_recording() && !env.player.has_any_in_group(resist_to_def_group()) {
        return false;
    }
    let mut any = false;
    for (flag, stat, kind) in RESIST_TO_DEFENCE_RULES {
        if env.flag(&[flag]) {
            any = true;
            let src = env.player.tabulate(Some(ModKind::Flag), &env.q(), &[flag]).first().and_then(|r| r.modifier.source_label.clone()).unwrap_or_default();
            let v = env.output.num(kind);
            env.new_mod(Mod::num(stat, ModKind::Inc, v), &src);
        }
    }
    any
}

/// Phase 1 part of `calcs.defence(env, env.player)`.
pub fn defence(env: &mut Env<'_>) {
    let raw_armour = defence_prelude_armour(env);
    resistances(env);
    life_mana_spirit(env);
    reservation(env);
    block(env);
    apply_resist_to_defence(env);
    let _ = primary_defences_core_with_armour(env, [true, true, true], Some(&raw_armour), false, false);
    evade_and_deflect(env);
    life_mana_spirit(env);
    reservation(env);
    apply_indomitable_will(env);
    crate::recovery::recovery(env);
    movement_speed(env);
    env.out("LootRarity", env.sum(ModKind::Inc, &["LootRarity"]));
    electrocute_avoidance(env);
    allies_taken_before_you(env);
}

/// Selector-scoped `calcs.defence` driven by [`crate::perform::OffDefPlan`].
pub(crate) fn defence_plan(env: &mut Env<'_>, plan: &crate::perform::OffDefPlan) {
    if plan.is_full() {
        defence(env);
        return;
    }
    if plan.skip_defence_core {
        if !plan.skip_action_speed {
            let asm = action_speed_mod(env);
            env.out("ActionSpeedMod", asm);
        }
        if !plan.skip_arcane_surge {
            crate::recovery::arcane_surge(env);
        }
        return;
    }
    let pools = [true, !plan.skip_mana_pool, !plan.skip_spirit_pool];
    let raw_armour = defence_prelude_armour_scoped(env, plan.skip_action_speed, plan.skip_prelude_slot_outputs);
    if !plan.skip_resistances {
        resistances(env);
    }
    life_mana_spirit_pools(env, pools);
    crate::reservation::apply_reservation_pools(env, pools);
    if !plan.skip_block {
        block(env);
    }
    let mut ran_extra_res = false;
    if !plan.skip_resistances {
        apply_resist_to_defence(env);
    } else if (ReadTrace::is_recording() || env.player.has_any_in_group(resist_to_def_group()))
        && RESIST_TO_DEFENCE_RULES.iter().any(|(f, _, _)| env.flag(&[*f]))
    {
        // Still check the 9 flags in case an overlay added one (if so, compute resistances now).
        resistances(env);
        apply_resist_to_defence(env);
        ran_extra_res = true;
    }
    let wrote_pool_mods = primary_defences_core_with_armour(
        env,
        pools,
        Some(&raw_armour),
        plan.skip_redundant_life_passes && !ran_extra_res,
        plan.skip_extra_def_outputs && !ran_extra_res,
    );
    if !plan.skip_evade_deflect {
        evade_and_deflect(env);
    }
    if !plan.skip_redundant_life_passes || wrote_pool_mods || ran_extra_res {
        life_mana_spirit_pools(env, pools);
        crate::reservation::apply_reservation_pools(env, pools);
    }
    apply_indomitable_will(env);
    if plan.skip_recovery_extra {
        crate::recovery::recovery_offdef(env);
    } else {
        crate::recovery::recovery(env);
    }
    if !plan.skip_movement_speed {
        movement_speed(env);
    }
    env.out("LootRarity", env.sum(ModKind::Inc, &["LootRarity"]));
    electrocute_avoidance(env);
    if !plan.skip_allies_taken {
        allies_taken_before_you(env);
    }
}

/// Electrocute avoidance / immunity (PoE2 1.0 `ElectrocuteImmune` passive/item flag).
fn electrocute_avoidance(env: &mut Env<'_>) {
    let electrocute_avoid = if env.flag(&["ElectrocuteImmune", "ElementalAilmentImmune"]) {
        100.0
    } else {
        libm::floor(f64::min(env.sum(ModKind::Base, &["AvoidElectrocute", "AvoidAilments", "AvoidElementalAilments"]), 100.0))
    };
    if electrocute_avoid > 0.0 {
        env.out("ElectrocuteAvoidChance", electrocute_avoid);
    }
}

/// Indomitable Will (1.0): modifiers adding a percentage of maximum Energy Shield to Stun or
/// Ailment Threshold add that percentage of maximum Mana instead.
fn apply_indomitable_will(env: &mut Env<'_>) {
    if !env.rules.is_1_0() || !env.flag(&["IndomitableWill"]) {
        return;
    }
    let mana = env.output.num("Mana");
    let orig_es = env.output.num("EnergyShield");
    let probed_es = orig_es == 0.0;
    if probed_es {
        env.player.set_stat("EnergyShield", 100.0);
    }
    let q = env.q();
    let mut additions: Vec<Mod> = Vec::new();
    for stat in ["StunThreshold", "AilmentThreshold"] {
        for row in env.player.tabulate(Some(ModKind::Base), &q, &[stat]) {
            if row.modifier.source_label.as_deref() == Some("Indomitable Will") {
                continue;
            }
            let Some(es_tag) = row.modifier.tags.iter().find(|t| t.kind == Some(TagKind::PercentStat) && t.str("stat") == Some("EnergyShield")) else {
                continue;
            };
            let es_val = if probed_es {
                libm::ceil(es_tag.num("base").unwrap_or(0.0))
            } else {
                row.value.as_f64().unwrap_or(0.0)
            };
            let base_val = row.modifier.number().unwrap_or(0.0);
            let pct = es_tag.num("percent").or_else(|| es_tag.str("percentVar").map(|v| env.player.get_multiplier(v, &q)));
            let mut mult = mana * pct.map_or(1.0, |p| p / 100.0);
            if es_tag.flag("floor") {
                mult = libm::floor(mult);
            }
            let mana_val = libm::ceil(base_val * mult + es_tag.num("base").unwrap_or(0.0));
            let delta = mana_val - es_val;
            if delta != 0.0 {
                additions.push(Mod::num(stat, ModKind::Base, delta));
            }
        }
    }
    if probed_es {
        env.player.set_stat("EnergyShield", orig_es);
    }
    for m in additions {
        env.new_mod(m, "Indomitable Will");
    }
}

/// Ally pools taken before the actor (CalcDefence "from spectres" … "from companions"): the
/// `*AllyDamageMitigation` percentages and, when non-zero, the `Total*Life` pools (the spectre
/// / companion totals of `calcMinionLifePool`, or their config overrides).
pub fn allies_taken_before_you(env: &mut Env<'_>) {
    let spectre = env.sum(ModKind::Base, &["TakenFromSpectresBeforeYou"]);
    env.out("SpectreAllyDamageMitigation", spectre);
    if spectre != 0.0 {
        let v = env.override_num(&["TotalSpectreLife"]).unwrap_or_else(|| env.sum(ModKind::Base, &["TotalSpectreLife"]));
        env.out("TotalSpectreLife", v);
    }
    let totem = env.sum(ModKind::Base, &["TakenFromTotemsBeforeYou"]);
    env.out("TotemAllyDamageMitigation", totem);
    if totem != 0.0 {
        let v = env.sum(ModKind::Base, &["TotalTotemLife"]);
        env.out("TotalTotemLife", v);
    }
    let vaal = env.sum(ModKind::Base, &["takenFromVaalRejuvenationTotemsBeforeYou"]) + totem;
    env.out("VaalRejuvenationTotemAllyDamageMitigation", vaal);
    if vaal != totem {
        let v = env.sum(ModKind::Base, &["TotalVaalRejuvenationTotemLife"]);
        env.out("TotalVaalRejuvenationTotemLife", v);
    }
    let radiance = env.sum(ModKind::Base, &["takenFromRadianceSentinelBeforeYou"]);
    env.out("RadianceSentinelAllyDamageMitigation", radiance);
    if radiance != 0.0 {
        let v = env.sum(ModKind::Base, &["TotalRadianceSentinelLife"]);
        env.out("TotalRadianceSentinelLife", v);
    }
    let companion = env.sum(ModKind::Base, &["TakenFromCompanionBeforeYou"]);
    let deflected = env.sum(ModKind::Base, &["TakenFromCompanionBeforeYouFromDeflected"]);
    let mitigation = companion + deflected * env.output.num("DeflectChance") / 100.0;
    env.out("CompanionAllyDamageMitigation", mitigation);
    if mitigation != 0.0 {
        let v = env.override_num(&["TotalCompanionLife"]).unwrap_or_else(|| env.sum(ModKind::Base, &["TotalCompanionLife"]));
        env.out("TotalCompanionLife", v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_and_deflect_formulas_round_like_pob() {
        assert_eq!(monster_hit_chance(0.0, 100.0), 100.0);
        assert_eq!(monster_hit_chance(229.0, -1.0), 5.0);
        // 1 - 0.95*229/(229+4*621.33) ≈ 0.920 -> 92
        assert_eq!(monster_hit_chance(229.0, 621.0), 92.0);
        assert_eq!(monster_hit_chance(1e9, 1.0), 5.0);
        assert_eq!(deflect_chance(0.5, 100.0, 95.0), 0.0);
        assert_eq!(deflect_chance(1e9, 1.0, 95.0), 95.0);
        assert!(is_elemental("Cold") && !is_elemental("Chaos"));
        assert_eq!(RESIST_TYPES.len(), 4);
        assert_eq!(ARMOUR_SLOTS[3], "Body Armour");
    }
}
