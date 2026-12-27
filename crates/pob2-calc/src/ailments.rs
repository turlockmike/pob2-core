//! CAP-08 ailments of one active skill (docs/specs/CAP-08 §6.4): a port of the ailment section of
//! PoE2 `calcs.offence` — the enemy ailment threshold, flat Bleed / Poison chances, the Chill
//! threshold, poise buildup (Freeze, Electrocute, Heavy Stun, Pin), the threshold-scaled Ignite /
//! Shock chances, the damaging ailments (Bleed, Poison, Ignite: stacks, duration, roll average,
//! magnitude, enemy mitigation and DPS), non-damaging Chill / Shock / Freeze effect and duration
//! modifiers, and the dual-wield combination of the secondary effect stats.
//!
//! Each pass of [`Off`] (Main Hand / Off Hand / Skill) writes its own output table; values PoB
//! writes to `globalOutput` go to the skill output (`off.o[0]`). Every rounding and every query
//! cfg follow PoB2; nothing is skill- or build-specific.

use pob2_mods::{KeywordFlags, ModFlags, ModKind, QueryConfig};

use crate::offence::{is_elemental, OCfg, Off, DMG_TYPES};
use crate::stat_keys::{dmg_type_index, with_concat, DMG_TAKEN_DOT_NAMES};

const DMG_HIT_AVG: [&str; 5] = ["PhysicalHitAverage", "LightningHitAverage", "ColdHitAverage", "FireHitAverage", "ChaosHitAverage"];
const DMG_CRIT_AVG: [&str; 5] = ["PhysicalCritAverage", "LightningCritAverage", "ColdCritAverage", "FireCritAverage", "ChaosCritAverage"];
const DMG_STORED_HIT_MIN: [&str; 5] = ["PhysicalStoredHitMin", "LightningStoredHitMin", "ColdStoredHitMin", "FireStoredHitMin", "ChaosStoredHitMin"];
const DMG_STORED_HIT_MAX: [&str; 5] = ["PhysicalStoredHitMax", "LightningStoredHitMax", "ColdStoredHitMax", "FireStoredHitMax", "ChaosStoredHitMax"];
const DMG_STORED_CRIT_MIN: [&str; 5] = ["PhysicalStoredCritMin", "LightningStoredCritMin", "ColdStoredCritMin", "FireStoredCritMin", "ChaosStoredCritMin"];
const DMG_STORED_CRIT_MAX: [&str; 5] = ["PhysicalStoredCritMax", "LightningStoredCritMax", "ColdStoredCritMax", "FireStoredCritMax", "ChaosStoredCritMax"];
const DMG_TAKEN_DOT_ELE_NAMES: [&[&str]; 5] = [
    &["DamageTaken", "DamageTakenOverTime", "PhysicalDamageTaken", "PhysicalDamageTakenOverTime", "ElementalDamageTaken"],
    &["DamageTaken", "DamageTakenOverTime", "LightningDamageTaken", "LightningDamageTakenOverTime", "ElementalDamageTaken"],
    &["DamageTaken", "DamageTakenOverTime", "ColdDamageTaken", "ColdDamageTakenOverTime", "ElementalDamageTaken"],
    &["DamageTaken", "DamageTakenOverTime", "FireDamageTaken", "FireDamageTakenOverTime", "ElementalDamageTaken"],
    &["DamageTaken", "DamageTakenOverTime", "ChaosDamageTaken", "ChaosDamageTakenOverTime", "ElementalDamageTaken"],
];

/// Share of the pre-mitigation Physical Hit damage an Impale stores. Client text (KeywordPopups
/// `Impale`, 1.0.1): "stores 30% of the Pre-mitigation Physical Hit damage of the Impaling hit as its
/// Magnitude". PathOfBuilding-PoE2 0.28.1 still uses the 10% of Path of Exile 1.
const IMPALE_STORED_PCT: f64 = 0.30;

/// Damaging ailments in PoB's evaluation order.
pub const DAMAGING: [&str; 3] = ["Bleed", "Poison", "Ignite"];

/// `KeywordFlag[<ailment>]`.
pub fn ailment_keyword(ailment: &str) -> KeywordFlags {
    match ailment {
        "Poison" => KeywordFlags::POISON,
        "Bleed" => KeywordFlags::BLEED,
        "Ignite" => KeywordFlags::IGNITE,
        _ => KeywordFlags::NONE,
    }
}

/// `calcAilmentDamage` without the breakdown: the inflict chance (written to
/// `<ailment>Chance`) and the chance-weighted base damage of hit vs crit applications.
pub fn ailment_damage(chance_on_hit: f64, chance_on_crit: f64, crit_chance: f64, hit_dmg: f64, crit_dmg: f64) -> (f64, f64) {
    let from_hit = chance_on_hit * (1.0 - crit_chance / 100.0);
    let from_crit = chance_on_crit * crit_chance / 100.0;
    let chance = from_hit + from_crit;
    let base = hit_dmg * from_hit / (from_hit + from_crit) + crit_dmg * from_crit / (from_hit + from_crit);
    (chance, base)
}

/// Average roll of the strongest ailment (`ailmentRollAverage`): weighted towards the top of the
/// range when more ailments are applied than can be active.
pub fn roll_average(stacks: f64, max_stacks: f64) -> f64 {
    if stacks / max_stacks > 1.0 {
        (stacks - (max_stacks - 1.0) / 2.0) / (stacks + 1.0) * 100.0
    } else {
        50.0
    }
}

/// Chill magnitude for a hit (`ChillEffectMultiplier × damage / threshold × effectMod`).
pub fn chill_effect(multiplier: f64, damage: f64, threshold: f64, effect_mod: f64) -> f64 {
    multiplier * (damage / threshold) * effect_mod
}

/// Per-pass state of the ailment section (`pass.output`, `pass.cfg`, …).
struct PassCtx {
    /// Output slot of the pass (0 = skill / global, 1 = Main Hand, 2 = Off Hand).
    p: usize,
    label: &'static str,
    cfg: OCfg,
    threshold: f64,
}

/// `skillModList:Sum(kind, nil, names…)`-style query helpers bound to an [`Off`].
impl Off<'_, '_> {
    /// `skillModList:Max(nil, names…)`.
    fn max_nil(&self, names: &[&str]) -> Option<f64> {
        let q = QueryConfig { actors: Self::actors(self.env), ..QueryConfig::new() };
        self.skill.skill_mod_db.max_val(&q, names)
    }

    /// `enemyDB:Max(nil, names…)`.
    fn emax_nil(&self, names: &[&str]) -> Option<f64> {
        self.env.enemy.max_val(&QueryConfig { actors: Self::enemy_actors(self.env), ..QueryConfig::new() }, names)
    }

    /// `env.modDB:Override(nil, name)` on the player.
    fn poverride(&self, name: &str) -> Option<f64> {
        self.env.player.override_val(&self.env.q(), &[name]).and_then(|v| v.as_f64())
    }
}

/// `allowsAilment`: a skill that never hits (`fakeHit`) inflicts only its one declared ailment.
fn allows_ailment(off: &Off<'_, '_>, ailment: &str) -> bool {
    !off.flag("fakeHit") || off.skill.skill_data_str.get(crate::skills::FAKE_HIT_AILMENT).is_some_and(|a| a == ailment)
}

/// `canDoAilment(ailmentType, damageType, defaultDamageTypes)` using a pre-bound [`QueryConfig`].
fn can_do_q(off: &Off<'_, '_>, q: &QueryConfig<'_>, ailment: &str, ti: usize, defaults: &[String]) -> bool {
    let t = DMG_TYPES[ti];
    if !off.can_deal[ti] {
        return false;
    }
    if !allows_ailment(off, ailment) {
        return false;
    }
    let sdb = &off.skill.skill_mod_db;
    let assoc = off.env.game.combat.non_damaging.get(ailment).is_some_and(|a| a.associated_type == t);
    // Unbound: every damage type contributes to the elemental ailments.
    let unbound = matches!(ailment, "Shock" | "Ignite" | "Chill" | "Freeze") && sdb.flag(q, &["AllDamageContributesToElementalAilments"]);
    if unbound || defaults.iter().any(|d| d == t) || assoc {
        return !(with_concat(&[t, "Cannot", ailment], |k| sdb.flag(q, &[k]))
            || with_concat(&["Cannot", ailment], |k| sdb.flag(q, &[k])));
    }
    with_concat(&[t, "Can", ailment], |k| sdb.flag(q, &[k]))
        || with_concat(&["Can", ailment], |k| sdb.flag(q, &[k]))
}

/// `canDoAilment(ailmentType, damageType, defaultDamageTypes)`.
fn can_do(off: &Off<'_, '_>, cfg: &OCfg, ailment: &str, ti: usize, defaults: &[String]) -> bool {
    crate::offence::bind_q!(q = cfg, Off::actors(off.env));
    can_do_q(off, &q, ailment, ti, defaults)
}

/// `calcAverageUnmitigatedSourceDamage`: summed `<Type>HitAverage` / `<Type>CritAverage`.
fn average_source(off: &Off<'_, '_>, pc: &PassCtx, ailment: &str, defaults: &[String]) -> (f64, f64) {
    crate::offence::bind_q!(q = &pc.cfg, Off::actors(off.env));
    let can_crit = !off.skill.skill_mod_db.flag(&q, &["AilmentsAreNeverFromCrit"]);
    let (mut hit, mut crit) = (0.0, 0.0);
    for ti in 0..5 {
        if can_do_q(off, &q, ailment, ti, defaults) {
            hit += off.o[pc.p].num(DMG_HIT_AVG[ti]);
            if can_crit {
                crit += off.o[pc.p].num(DMG_CRIT_AVG[ti]);
            }
        }
    }
    (hit, crit)
}

/// `calcMinMaxUnmitigatedAilmentSourceDamage`: stored hit / crit min and max per type scaled by
/// `More(<Type><Ailment>Buildup)`, and by the enemy mitigation of the type when
/// `after_mitigation` (Shock).
fn minmax_source(off: &mut Off<'_, '_>, pc: &PassCtx, ailment: &str, defaults: &[String], after_mitigation: bool) -> (f64, f64, f64, f64) {
    let mut mins = [None; 5];
    let (hmin, hmax, cmin, cmax) = {
        crate::offence::bind_q!(q = &pc.cfg, Off::actors(off.env));
        let sdb = &off.skill.skill_mod_db;
        let can_crit = !sdb.flag(&q, &["AilmentsAreNeverFromCrit"]);
        let (mut hmin, mut hmax, mut cmin, mut cmax) = (0.0, 0.0, 0.0, 0.0);
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            if !can_do_q(off, &q, ailment, ti, defaults) {
                continue;
            }
            let ov = with_concat(&[ailment, t, "HitDamage"], |k| sdb.override_val(&q, &[k]).and_then(|v| v.as_f64()));
            let eff = if after_mitigation { off.o[pc.p].get(crate::stat_keys::DMG_EFF_MULT[ti]).unwrap_or(1.0) } else { 1.0 };
            let more = with_concat(&[t, ailment, "Buildup"], |k| sdb.more(&q, &[k])) * eff;
            let amin = ov.unwrap_or_else(|| off.o[pc.p].num(DMG_STORED_HIT_MIN[ti]));
            let amax = ov.unwrap_or_else(|| off.o[pc.p].num(DMG_STORED_HIT_MAX[ti]));
            hmin += amin * more;
            hmax += amax * more;
            if !off.skip_display {
                mins[ti] = Some((amin * more, amax * more));
            }
            if can_crit {
                let ov = with_concat(&[ailment, t, "CritDamage"], |k| sdb.override_val(&q, &[k]).and_then(|v| v.as_f64()));
                cmin += ov.unwrap_or_else(|| off.o[pc.p].num(DMG_STORED_CRIT_MIN[ti])) * more;
                cmax += ov.unwrap_or_else(|| off.o[pc.p].num(DMG_STORED_CRIT_MAX[ti])) * more;
            }
        }
        (hmin, hmax, cmin, cmax)
    };
    if !off.skip_display {
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            if let Some((mn, mx)) = mins[ti] {
                with_concat(&[ailment, t, "Min"], |k| off.o[pc.p].set_str(k, mn));
                with_concat(&[ailment, t, "Max"], |k| off.o[pc.p].set_str(k, mx));
            }
        }
    }
    (hmin, hmax, cmin, cmax)
}

/// `calcMinMaxPoiseSourceDamage`: the crit-weighted average hit for poise buildup.
fn poise_source(off: &Off<'_, '_>, pc: &PassCtx, ailment: &str, defaults: &[String]) -> f64 {
    let cfg = &pc.cfg;
    let can_crit = !off.flag_q(cfg, &["AilmentsAreNeverFromCrit"]);
    let cc = off.o[pc.p].num("CritChance");
    let (mut hit_avg, mut crit_avg) = (0.0, 0.0);
    for (ti, t) in DMG_TYPES.iter().enumerate() {
        if !can_do(off, cfg, ailment, ti, defaults) {
            continue;
        }
        let ov = with_concat(&[ailment, t, "HitDamage"], |k| off.override_q(cfg, &[k]));
        let more = with_concat(&[t, ailment, "Buildup"], |k| off.more(cfg, &[k]));
        hit_avg += ov.unwrap_or_else(|| off.o[pc.p].num(DMG_HIT_AVG[ti])) * more;
        if can_crit {
            let ov = with_concat(&[ailment, t, "CritDamage"], |k| off.override_q(cfg, &[k]));
            crit_avg += ov.unwrap_or_else(|| off.o[pc.p].num(DMG_CRIT_AVG[ti])) * more;
        }
    }
    if can_crit {
        hit_avg * (1.0 - cc / 100.0) + crit_avg * cc / 100.0
    } else {
        hit_avg
    }
}

/// `calcAilmentDamage` on a pass: writes `<ailment>Chance` and returns the base damage.
fn calc_ailment_damage(off: &mut Off<'_, '_>, pc: &PassCtx, ailment: &str, crit_chance: f64, hit: f64, crit: f64) -> f64 {
    let on_hit = with_concat(&[ailment, "ChanceOnHit"], |k| off.o[pc.p].num(k));
    let on_crit = with_concat(&[ailment, "ChanceOnCrit"], |k| off.o[pc.p].num(k));
    let (chance, base) = ailment_damage(on_hit, on_crit, crit_chance, hit, crit);
    with_concat(&[ailment, "Chance"], |k| off.o[pc.p].set_str(k, chance));
    base
}

/// The DoT cfg of a damaging ailment (`activeSkill.<ailment>Cfg`): Dot | Ailment flags with the
/// pass's weapon bits, the ailment / `<Type>Dot` keywords and `CriticalStrike` forced on.
fn ailment_dot_cfg(off: &Off<'_, '_>, pc: &PassCtx, ailment: &str, dtype: &str) -> OCfg {
    dot_cfg_of(&off.skill.cfg, &pc.cfg, ailment, dtype)
}

/// The DoT cfg of a damaging ailment from the skill cfg `scfg` and the hit pass cfg `cfg`
/// (shared by the ailment section and breakdown mode's `<ailment>Cfg` queries).
pub(crate) fn dot_cfg_of(scfg: &OCfg, cfg: &OCfg, ailment: &str, dtype: &str) -> OCfg {
    let mut flags = ModFlags::DOT | ModFlags::AILMENT | ModFlags(cfg.flags.0 & ModFlags::WEAPON_MASK.0);
    if cfg.flags.0 & ModFlags::MELEE.0 != 0 {
        flags |= ModFlags::MELEE_HIT;
    }
    flags |= ModFlags(cfg.flags.0 & ModFlags::WEAPON_1H.0);
    let keywords = KeywordFlags(cfg.keyword_flags.0 & !KeywordFlags::HIT.0) | ailment_keyword(ailment) | KeywordFlags::AILMENT | crate::offence::dot_keyword(dtype);
    let mut cond = cfg.skill_cond.clone();
    for (k, v) in &scfg.skill_cond {
        let e = cond.entry(k.clone()).or_insert(false);
        *e = *v || *e;
    }
    cond.insert("CriticalStrike".into(), true);
    OCfg {
        flags,
        keyword_flags: keywords,
        skill_name: scfg.skill_name.clone(),
        summon_skill_name: scfg.summon_skill_name.clone(),
        skill_id: String::new(),
        skill_types: scfg.skill_types.clone(),
        gem_name: None,
        gem_tags: Vec::new(),
        gem_corrupted: false,
        base_flags: Vec::new(),
        skill_part: scfg.skill_part,
        slot_name: scfg.slot_name.clone(),
        skill_cond: cond,
        skill_dist: scfg.skill_dist,
        gem_game_ids: scfg.gem_game_ids.clone(),
    }
}

/// Enemy-side multiplier of an ailment of `dtype` (`effMult`): resistance, DamageTaken and
/// DamageTakenOverTime INC / MORE.
fn ailment_eff_mult(off: &Off<'_, '_>, dot_cfg: &OCfg, dtype: &str, elemental_taken: bool) -> f64 {
    let resist = off.resist_for_type(dtype, Some(dot_cfg));
    if let Some(ti) = dmg_type_index(dtype) {
        let names = if elemental_taken { DMG_TAKEN_DOT_ELE_NAMES[ti] } else { DMG_TAKEN_DOT_NAMES[ti] };
        let inc = off.esum(ModKind::Inc, Some(dot_cfg), names);
        let more = off.emore(Some(dot_cfg), names);
        return (1.0 - resist / 100.0) * (1.0 + inc / 100.0) * more;
    }
    let a = format!("{dtype}DamageTaken");
    let b = format!("{dtype}DamageTakenOverTime");
    let mut names = vec!["DamageTaken", "DamageTakenOverTime", a.as_str(), b.as_str()];
    if elemental_taken {
        names.push("ElementalDamageTaken");
    }
    let inc = off.esum(ModKind::Inc, Some(dot_cfg), &names);
    let more = off.emore(Some(dot_cfg), &names);
    (1.0 - resist / 100.0) * (1.0 + inc / 100.0) * more
}

/// `calcDamagingAilmentOutputs(ailment, ailmentDamageType, defaultDamageTypes)`.
fn damaging_ailment(off: &mut Off<'_, '_>, pc: &PassCtx, ailment: &str, dtype: &str, defaults: &[String]) {
    if off.flag_q(&off.skill.cfg, &["DealNoDamageOverTime"]) {
        return;
    }
    let ti = DMG_TYPES.iter().position(|t| *t == dtype).unwrap_or(0);
    if !off.can_deal[ti] {
        return;
    }
    let p = pc.p;
    let on_hit = with_concat(&[ailment, "ChanceOnHit"], |k| off.o[p].num(k));
    let on_crit = with_concat(&[ailment, "ChanceOnCrit"], |k| off.o[p].num(k));
    let type_chance = with_concat(&[dtype, ailment, "Chance"], |k| off.o[p].num(k));
    if on_hit + on_crit + type_chance <= 0.0 {
        return;
    }
    let env = off.env;
    let cfg = pc.cfg.clone();
    let scfg = off.skill_cfg();
    let dot_cfg = ailment_dot_cfg(off, pc, ailment, dtype);
    let lower = ailment.to_lowercase();
    let cc = off.o[p].num("CritChance");
    with_concat(&[ailment, "ChancePerHit"], |k| off.o[0].set_str(k, on_hit * (1.0 - cc / 100.0) + on_crit * cc / 100.0));

    // A poison cloud and a poison that stacks without limit are tracked apart from the poisons of
    // hits, so the configured stack count never applies to them.
    let gas_cloud = ailment == "Poison" && off.flag("gasCloudPoison");
    let necrotic = ailment == "Poison" && !gas_cloud && off.flag("necroticPoison");
    let mut max_stacks = 1.0;
    if gas_cloud {
        off.o[0].set("GasCloudPoison", 1.0);
    } else if necrotic {
        off.o[0].set("NecroticPoison", 1.0);
        off.flags.insert("poisonCanStack".into());
        max_stacks = f64::INFINITY;
    } else if with_concat(&[ailment, "CanStack"], |k| off.flag_q(&scfg, &[k])) {
        off.flags.insert(format!("{lower}CanStack"));
        max_stacks = with_concat(&[ailment, "Stacks"], |n| {
            off.override_q(&cfg, &[n]).unwrap_or_else(|| (max_stacks + off.sum(ModKind::Base, &cfg, &[n])) * off.more(&cfg, &[n]))
        });
    }
    with_concat(&[ailment, "StacksMax"], |k| off.o[0].set_str(k, max_stacks));

    // Duration.
    let type_mod = if dtype != "Physical" && dtype != "Chaos" { "Elemental" } else { dtype };
    let rate_mod = (with_concat(&[ailment, "Faster"], |k| off.calc_mod(&cfg, &[k]))
        + with_concat(&["Self", ailment, "Faster"], |k| off.esum(ModKind::Inc, None, &[k])) / 100.0)
        / with_concat(&[ailment, "Slower"], |k| off.calc_mod(&cfg, &[k]));
    let is_skill_dur = with_concat(&[&lower, "DurationIsSkillDuration"], |k| off.sd_true(k));
    let duration_base = if is_skill_dur {
        off.sd("duration").unwrap_or(0.0)
    } else {
        with_concat(&[ailment, "DurationBase"], |k| off.poverride(k).unwrap_or_else(|| off.misc(k)))
    };
    let enemy_type_dur = match type_mod {
        "Physical" => "EnemyPhysicalAilmentDuration",
        "Chaos" => "EnemyChaosAilmentDuration",
        _ => "EnemyElementalAilmentDuration",
    };
    let self_type_dur = match type_mod {
        "Physical" => "SelfPhysicalAilmentDuration",
        "Chaos" => "SelfChaosAilmentDuration",
        _ => "SelfElementalAilmentDuration",
    };
    let duration_mod = with_concat(&["Enemy", ailment, "Duration"], |n1| {
        with_concat(&["Self", ailment, "Duration"], |n3| {
            let dnames_arr = [n1, "EnemyAilmentDuration", enemy_type_dur, "DamagingAilmentDuration", "Duration"];
            let dnames = if is_skill_dur { &dnames_arr[..] } else { &dnames_arr[..4] };
            f64::max(f64::max(off.calc_mod(&dot_cfg, dnames) * off.ecalc_mod(None, &[n3, "SelfAilmentDuration", self_type_dur]), 0.0), 0.0)
        })
    });
    let duration = duration_base * duration_mod / rate_mod * off.debuff_duration_mult;
    with_concat(&[ailment, "Duration"], |k| off.o[0].set_str(k, duration));

    // Stacks.
    let chance = on_hit / 100.0 * (1.0 - cc / 100.0) + on_crit / 100.0 * cc / 100.0;
    let mut stacks = off.o[p].num("HitChance") / 100.0 * chance * off.o[p].num("DpsMultiplier");
    let config_stacks = if gas_cloud || necrotic { 0.0 } else { with_concat(&["Multiplier:", ailment, "Stacks"], |k| off.esum(ModKind::Base, None, &[k])) };
    if gas_cloud {
        stacks = 1.0;
    } else if !off.sd_true("triggeredOnDeath") {
        let g_speed = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        if let Some(cd) = off.o[p].get("Cooldown") {
            let t = off.o[p].get("HitTime").or(off.o[p].get("Time")).unwrap_or(0.0);
            stacks = stacks * duration / f64::max(cd, t);
        } else if g_speed > 0.0 {
            stacks = stacks * duration * g_speed;
        }
        let totems = off.poverride("TotemsSummoned").unwrap_or_else(|| off.sum(ModKind::Base, &scfg, &["ActiveTotemLimit", "ActiveBallistaLimit"]) * off.calc_mod(&scfg, &["ActiveTotemLimit"]));
        if off.flag("totem") {
            stacks *= totems;
        }
        if config_stacks > 0.0 {
            stacks = config_stacks;
        }
    }
    if stacks <= 1.0 && !off.sd_true("triggeredOnDeath") {
        with_concat(&["Condition:Single", ailment], |k| off.new_mod(pob2_mods::Mod::flag(k), &lower));
    }
    with_concat(&[ailment, "Stacks"], |k| off.o[0].set_str(k, stacks));
    let potential = stacks / max_stacks;
    with_concat(&[ailment, "StackPotential"], |k| off.o[0].set_str(k, potential));
    with_concat(&[ailment, "StackPotentialPercent"], |k| off.o[0].set_str(k, potential * 100.0));
    let roll = roll_average(stacks, max_stacks);
    with_concat(&[ailment, "RollAverage"], |k| off.o[0].set_str(k, roll));

    let (hmin, hmax, cmin, cmax) = minmax_source(off, pc, ailment, defaults, false);
    let hit_avg = hmin + (hmax - hmin) * roll / 100.0;
    let crit_avg = cmin + (cmax - cmin) * roll / 100.0;
    let ailment_crit = 100.0 * (1.0 - libm::pow(1.0 - cc / 100.0, f64::max(potential, 1.0)));
    let mut magnitude = off.calc_mod(&dot_cfg, &["AilmentMagnitude"]);
    if ailment == "Ignite" && off.eflag(None, &["Condition:IgniteAggravated"]) {
        magnitude *= 2.0;
    }
    if ailment == "Bleed" {
        // Phase 11: chance to Aggravate Bleeding, read on the hit (mechanics::poe2_stats).
        magnitude *= crate::mechanics::poe2_stats::bleed_aggravation(off, &cfg);
    }
    with_concat(&[ailment, "MagnitudeEffect"], |k| off.o[0].set_str(k, magnitude));
    let percent_base = with_concat(&[ailment, "PercentBase"], |k| off.misc(k)) * magnitude;
    let _base_min = calc_ailment_damage(off, pc, ailment, ailment_crit, hmin, 0.0) * percent_base;
    let _base_max = calc_ailment_damage(off, pc, ailment, 100.0, hmax, cmax) * percent_base;
    let base = calc_ailment_damage(off, pc, ailment, ailment_crit, hit_avg, crit_avg) * percent_base;
    if base.is_nan() || base <= 0.0 {
        return;
    }
    off.flags.insert(lower.clone());
    let mut eff = 1.0;
    if env.mode_effective {
        eff = if with_concat(&[ailment, "ToChaos"], |k| off.flag_q(&cfg, &[k])) {
            ailment_eff_mult(off, &dot_cfg, "Chaos", false)
        } else if with_concat(&[ailment, "ToFire"], |k| off.flag_q(&cfg, &[k])) {
            ailment_eff_mult(off, &dot_cfg, "Fire", false)
        } else {
            ailment_eff_mult(off, &dot_cfg, dtype, is_elemental(dtype))
        };
        with_concat(&[ailment, "EffMult"], |k| off.o[0].set_str(k, eff));
        if ailment == "Ignite" {
            // Stormfire: the strongest `IgniteAsExtraLightning` of any active skill (the main
            // skill's list here) adds Lightning-mitigated damage while the enemy is Shocked.
            let as_lightning = off.sum_nil(ModKind::Base, &["IgniteAsExtraLightning"]);
            if as_lightning > 0.0 && off.eflag(None, &["Condition:Shocked"]) {
                eff += as_lightning / 100.0 * ailment_eff_mult(off, &dot_cfg, "Lightning", true);
                off.o[0].set("IgniteEffMult", eff);
            }
        }
    }
    let effect_mod = off.calc_mod(&dot_cfg, &["AilmentEffect"]);
    let active = f64::min(stacks, max_stacks);
    let cap = off.misc("DotDpsCap");
    let dps = f64::min(base * effect_mod * rate_mod * active * eff, cap);
    with_concat(&[ailment, "DPS"], |k| off.o[p].set_str(k, dps));
    let ground = match ailment {
        "Ignite" => Some(("IgniteDpsAsBurningGround", "BurningGroundDPS")),
        "Poison" => Some(("PoisonDpsAsCausticGround", "CausticGroundDPS")),
        _ => None,
    };
    if let Some((stat, key)) = ground {
        let mult = f64::max(off.max_nil(&[stat]).unwrap_or(0.0), off.emax_nil(&[stat]).unwrap_or(0.0));
        if mult > 0.0 {
            off.o[0].set(key, f64::min(base * effect_mod * rate_mod * eff * mult / 100.0, cap));
        }
    }
    with_concat(&[ailment, "Damage"], |k| off.o[0].set_str(k, dps * duration));
    if with_concat(&[&lower, "CanStack"], |k| off.flag(k)) {
        with_concat(&[ailment, "Damage"], |k| off.o[p].set_str(k, dps * duration));
        with_concat(&[ailment, "StacksMax"], |k| off.o[p].set_str(k, max_stacks));
        with_concat(&["Total", ailment, "DPS"], |k| off.o[p].set_str(k, dps));
    }
}

/// The ailment section of `calcs.offence` (after the hit damage of every pass).
pub fn ailments(off: &mut Off<'_, '_>) {
    for a in ["bleed", "poison", "ignite", "chill", "freeze", "shock", "impale"] {
        off.flags.remove(a);
    }
    let level = off.env.enemy_level;
    let threshold = off.env.game.combat.monster_ailment_threshold.get((level as usize).wrapping_sub(1)).copied().unwrap_or(0.0) * off.ecalc_mod(None, &["EnemyAilmentThreshold"]);
    off.o[0].set("EnemyAilmentThreshold", threshold);
    for pi in 0..off.passes.len() {
        let pass = &off.passes[pi];
        let pc = PassCtx { p: pass.idx, label: pass.label, cfg: pass.cfg.clone(), threshold };
        pass_ailments(off, &pc);
    }
    if off.is_attack {
        const DAMAGING_COMBINE: [(&str, &str, &str, &str, &str, &str, &str); 3] = [
            ("BleedChance", "BleedDPS", "BleedStacks", "bleedCanStack", "BleedDamage", "TotalBleedDPS", "BleedStacksMax"),
            ("PoisonChance", "PoisonDPS", "PoisonStacks", "poisonCanStack", "PoisonDamage", "TotalPoisonDPS", "PoisonStacksMax"),
            ("IgniteChance", "IgniteDPS", "IgniteStacks", "igniteCanStack", "IgniteDamage", "TotalIgniteDPS", "IgniteStacksMax"),
        ];
        for (ck, dps, stacks, stack_flag, dmg, total_dps, stacks_max) in DAMAGING_COMBINE {
            off.combine(ck, "AVERAGE", None);
            off.combine(dps, "CHANCE_AILMENT", Some(stacks));
            if off.flag(stack_flag) {
                off.combine(dmg, "CHANCE", Some(ck));
                off.combine(total_dps, "DPS", None);
                off.combine(stacks_max, "DPS", None);
            }
        }
        if off.flag("impale") {
            off.combine("ImpaleChance", "AVERAGE", None);
            off.combine("ImpaleStoredDamage", "AVERAGE", None);
            off.combine("ImpaleModifier", "CHANCE", Some("ImpaleChance"));
            off.combine("ImpaleDamage", "CHANCE", Some("ImpaleChance"));
            off.combine("ImpaleDPS", "DPS", None);
        }
        if !off.skip_display {
            for (s, m, k) in [
                ("ChillEffectMod", "AVERAGE", None),
                ("ChillDuration", "AVERAGE", None),
                ("ShockChance", "AVERAGE", None),
                ("ShockDuration", "AVERAGE", None),
                ("ShockEffectMod", "AVERAGE", None),
                ("FreezeChance", "AVERAGE", None),
                ("FreezeDurationMod", "AVERAGE", None),
            ] {
                off.combine(s, m, k);
            }
            if !off.flag("impale") {
                for (s, m, k) in [
                    ("ImpaleChance", "AVERAGE", None),
                    ("ImpaleStoredDamage", "AVERAGE", None),
                    ("ImpaleModifier", "CHANCE", Some("ImpaleChance")),
                ] {
                    off.combine(s, m, k);
                }
            }
        }
    }
}

/// Default damage types of an ailment (`data.defaultAilmentDamageTypes[a].ScalesFrom`).
fn scales_from<'a>(off: &Off<'_, 'a>, ailment: &str) -> &'a [String] {
    off.env.game.combat.ailment_scales_from.get(ailment).map(Vec::as_slice).unwrap_or(&[])
}

/// One pass of the ailment loop.
fn pass_ailments(off: &mut Off<'_, '_>, pc: &PassCtx) {
    let p = pc.p;
    let cfg = pc.cfg.clone();
    let threshold = pc.threshold;
    let _ = pc.label;
    if !off.skip_display {
        for k in ["ImpaleChance", "ImpaleChanceOnCrit", "ScorchChance", "BrittleChance", "SappedChance", "ChaosPoisonChance"] {
            off.o[p].set(k, 0.0);
        }
        let knock = if off.flag_q(&cfg, &["Knockback"]) { 100.0 } else { 0.0 };
        off.o[p].set("KnockbackChanceOnHit", knock);
        off.o[p].set("KnockbackChanceOnCrit", knock);
    }
    let hit = off.flag("hit");

    // Flat chance ailments.
    struct FlatAilmentSpec {
        name: &'static str,
        cannot: &'static str,
        on_hit: &'static str,
        on_crit: &'static str,
        inflict: &'static str,
        chance: &'static str,
        self_chance: &'static str,
        other: &'static str,
    }
    const FLAT_AILMENTS: [FlatAilmentSpec; 2] = [
        FlatAilmentSpec { name: "Bleed", cannot: "CannotBleed", on_hit: "BleedChanceOnHit", on_crit: "BleedChanceOnCrit", inflict: "inflictBleed", chance: "BleedChance", self_chance: "SelfBleedChance", other: "PoisonChance" },
        FlatAilmentSpec { name: "Poison", cannot: "CannotPoison", on_hit: "PoisonChanceOnHit", on_crit: "PoisonChanceOnCrit", inflict: "inflictPoison", chance: "PoisonChance", self_chance: "SelfPoisonChance", other: "BleedChance" },
    ];
    let mut flat_cfg = if hit {
        let mut c = cfg.clone();
        c.skill_cond.insert("CriticalStrike".into(), false);
        Some(c)
    } else {
        None
    };
    let eq_nil = QueryConfig { actors: Off::enemy_actors(off.env), ..QueryConfig::new() };
    for fa in FLAT_AILMENTS {
        if !hit || !allows_ailment(off, fa.name) || off.flag_q(&cfg, &[fa.cannot]) {
            off.o[p].set(fa.on_hit, 0.0);
            off.o[p].set(fa.on_crit, 0.0);
            off.flags.remove(fa.inflict);
            continue;
        }
        let pair = [fa.chance, "AilmentChance"];
        let self_base = off.env.enemy.sum(ModKind::Base, &eq_nil, &[fa.self_chance]);
        let (give, take) = {
            use crate::mechanics::supports::{MALADY_BLEED_TO_POISON as B2P, MALADY_POISON_TO_BLEED as P2B};
            if fa.name == "Bleed" { (B2P, P2B) } else { (P2B, B2P) }
        };
        let c = flat_cfg.as_mut().expect("hit");
        for (out_k, crit) in [(fa.on_hit, false), (fa.on_crit, true)] {
            if let Some(slot) = c.skill_cond.get_mut("CriticalStrike") {
                *slot = crit;
            }
            let chance = {
                crate::offence::bind_q!(cq = &*c, Off::actors(off.env));
                let sdb = &off.skill.skill_mod_db;
                let mut base = sdb.sum(ModKind::Base, &cq, &pair) + self_base;
                if sdb.flag(&cq, &[give]) {
                    base -= sdb.sum(ModKind::Base, &cq, &[fa.chance]);
                }
                if sdb.flag(&cq, &[take]) {
                    base += sdb.sum(ModKind::Base, &cq, &[fa.other]);
                }
                match sdb.override_val(&cq, &[fa.chance]).and_then(|v| v.as_f64()) {
                    Some(v) => f64::min(100.0, v),
                    None if base == 0.0 => 0.0,
                    None => {
                        let inc = sdb.sum(ModKind::Inc, &cq, &pair);
                        let more = sdb.more(&cq, &pair);
                        f64::min(100.0, base * (1.0 + inc / 100.0) * more)
                    }
                }
            };
            off.o[p].set(out_k, chance);
        }
        off.flags.insert(fa.inflict.to_string());
    }

    if !off.skip_display {
        // Chill threshold.
        let (cold, _) = average_source(off, pc, "Chill", scales_from(off, "Chill"));
        let chill_min = threshold / off.gc("ChillEffectMultiplier");
        off.o[p].set("chillMinimumThreshold", chill_min);
        let chill = if cold > chill_min { 100.0 } else { 0.0 };
        off.o[p].set("ChillChanceOnHit", chill);
        off.o[p].set("ChillChanceOnCrit", chill);
        if chill > 0.0 {
            off.flags.insert("inflictChill".into());
        } else {
            off.flags.remove("inflictChill");
        }
        off.o[p].set("FreezeChanceOnHit", 0.0);
        off.o[p].set("FreezeChanceOnCrit", 0.0);
        off.flags.remove("inflictFreeze");
        off.flags.remove("inflictElectrocute");

        // Poise buildup.
        let level = off.env.enemy_level;
        struct PoiseSpec {
            name: &'static str,
            th_names: &'static [&'static str],
            eb: &'static str,
            pin_instead: &'static str,
            en_names: &'static [&'static str],
            dmg_scale: &'static str,
            cannot: &'static str,
            out_avg: &'static str,
        }
        const POISE_SPECS: [PoiseSpec; 4] = [
            PoiseSpec { name: "Freeze", th_names: &["PoiseThreshold", "FreezeThreshold", "EnemyAilmentThreshold"], eb: "EnemyFreezeBuildup", pin_instead: "PinBuildupInsteadOfFreezeBuildup", en_names: &["FreezeBuildup", "ImmobilisationBuildup"], dmg_scale: "FreezeDamageScale", cannot: "CannotFreeze", out_avg: "FreezeBuildupAvg" },
            PoiseSpec { name: "Electrocute", th_names: &["PoiseThreshold", "ElectrocuteThreshold", "EnemyAilmentThreshold"], eb: "EnemyElectrocuteBuildup", pin_instead: "PinBuildupInsteadOfElectrocuteBuildup", en_names: &["ElectrocuteBuildup", "ImmobilisationBuildup"], dmg_scale: "ElectrocuteDamageScale", cannot: "CannotElectrocute", out_avg: "ElectrocuteBuildupAvg" },
            PoiseSpec { name: "HeavyStun", th_names: &["PoiseThreshold", "HeavyStunThreshold", "EnemyStunThreshold"], eb: "EnemyHeavyStunBuildup", pin_instead: "PinBuildupInsteadOfHeavyStunBuildup", en_names: &["HeavyStunBuildup", "ImmobilisationBuildup", "StunBuildup"], dmg_scale: "HeavyStunDamageScale", cannot: "CannotHeavyStun", out_avg: "HeavyStunBuildupAvg" },
            PoiseSpec { name: "Pin", th_names: &["PoiseThreshold", "PinThreshold"], eb: "EnemyPinBuildup", pin_instead: "PinBuildupInsteadOfPinBuildup", en_names: &["PinBuildup", "ImmobilisationBuildup"], dmg_scale: "PinDamageScale", cannot: "CannotPin", out_avg: "PinBuildupAvg" },
        ];
        let poise = off.env.game.combat.monster_poise_threshold.get((level as usize).wrapping_sub(1)).copied().unwrap_or(0.0);
        for ps in POISE_SPECS {
            let enemy_poise = libm::floor(poise * off.ecalc_mod(None, ps.th_names));
            let defaults = off.env.game.combat.buildup_scales_from.get(ps.name).map(Vec::as_slice).unwrap_or(&[]);
            let poise_avg = poise_source(off, pc, ps.name, defaults);
            let inc_pair = [ps.eb, "EnemyImmobilisationBuildup"];
            let inc_names = if off.flag_q(&cfg, &[ps.pin_instead]) { &inc_pair[1..] } else { &inc_pair[..] };
            let inc = off.sum(ModKind::Inc, &cfg, inc_names);
            let more = off.more(&cfg, &inc_pair) * off.ecalc_mod(None, ps.en_names);
            let buildup = off.gc(ps.dmg_scale) / enemy_poise * (1.0 + inc / 100.0) * more * 100.0;
            let v = if hit && !off.flag("fakeHit") && !off.flag_q(&cfg, &[ps.cannot]) { poise_avg * buildup } else { 0.0 };
            off.o[0].set(ps.out_avg, v);
        }
    }

    // Threshold-scaled Ignite / Shock chance (only Ignite feeds damaging-ailment DPS when `skip_display`).
    struct ThresholdAilmentSpec {
        name: &'static str,
        en: &'static str,
        sn: &'static str,
        mult: &'static str,
        cannot: &'static str,
        on_hit: &'static str,
        on_crit: &'static str,
        inflict: &'static str,
    }
    const THRESHOLD_AILMENTS: [ThresholdAilmentSpec; 2] = [
        ThresholdAilmentSpec { name: "Ignite", en: "EnemyIgniteChance", sn: "SelfIgniteChance", mult: "IgniteChanceMultiplier", cannot: "CannotIgnite", on_hit: "IgniteChanceOnHit", on_crit: "IgniteChanceOnCrit", inflict: "inflictIgnite" },
        ThresholdAilmentSpec { name: "Shock", en: "EnemyShockChance", sn: "SelfShockChance", mult: "ShockChanceMultiplier", cannot: "CannotShock", on_hit: "ShockChanceOnHit", on_crit: "ShockChanceOnCrit", inflict: "inflictShock" },
    ];
    let ta_slice = if off.skip_display { &THRESHOLD_AILMENTS[..1] } else { &THRESHOLD_AILMENTS[..] };
    for ta in ta_slice {
        let defaults = scales_from(off, ta.name);
        let (hmin, hmax, cmin, cmax) = minmax_source(off, pc, ta.name, defaults, ta.name == "Shock");
        let hit_avg = hmin + (hmax - hmin) / 2.0;
        let crit_avg = cmin + (cmax - cmin) / 2.0;
        let en_pair = [ta.en, "AilmentChance"];
        let (hit_chance, crit_chance, cannot, never_crit) = {
            crate::offence::bind_q!(q = &cfg, Off::actors(off.env));
            let sdb = &off.skill.skill_mod_db;
            let base = sdb.sum(ModKind::Base, &q, &en_pair) + off.env.enemy.sum(ModKind::Base, &eq_nil, &[ta.sn]);
            let (hit_c, crit_c) = if hit_avg == 0.0 && crit_avg == 0.0 && base == 0.0 {
                (0.0, 0.0)
            } else {
                let inc = sdb.sum(ModKind::Inc, &q, &en_pair) + off.env.enemy.sum(ModKind::Inc, &eq_nil, &[ta.sn]);
                let more = sdb.more(&q, &en_pair) * off.env.enemy.more(&eq_nil, &[ta.sn]);
                let mult = off.gc(ta.mult);
                (
                    (hit_avg / threshold * mult + base) * (1.0 + inc / 100.0) * more,
                    (crit_avg / threshold * mult + base) * (1.0 + inc / 100.0) * more,
                )
            };
            (hit_c, crit_c, sdb.flag(&q, &[ta.cannot]), sdb.flag(&q, &["NeverCrit"]))
        };
        // Flammability: the other hits within its base duration add to an Ignite's chance.
        let (hit_chance, crit_chance) = if ta.name == "Ignite" {
            let cc = off.o[p].num("CritChance") / 100.0;
            let hit_rate = off.o[p].num("HitChance") / 100.0 * off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0) * off.o[p].num("DpsMultiplier");
            let average = hit_chance * (1.0 - cc) + crit_chance * cc;
            let other = average * f64::max(hit_rate * off.gc("BaseFlammabilityDuration") - 1.0, 0.0);
            (hit_chance + other, crit_chance + other)
        } else {
            (hit_chance, crit_chance)
        };
        if hit && !cannot && allows_ailment(off, ta.name) {
            off.o[p].set(ta.on_hit, f64::min(100.0, hit_chance));
            off.o[p].set(ta.on_crit, f64::min(100.0, crit_chance));
        } else {
            off.o[p].set(ta.on_hit, 0.0);
            off.o[p].set(ta.on_crit, 0.0);
        }
        let any = off.o[p].num(ta.on_hit) + if never_crit { 0.0 } else { off.o[p].num(ta.on_crit) };
        if any > 0.0 {
            off.flags.insert(ta.inflict.to_string());
        }
    }

    if !off.skip_display {
        // Exposure flags from the skill.
        for (chance_k, flag_k) in [
            ("FireExposureChance", "applyFireExposure"),
            ("ColdExposureChance", "applyColdExposure"),
            ("LightningExposureChance", "applyLightningExposure"),
        ] {
            if off.sum(ModKind::Base, &cfg, &[chance_k]) > 0.0 || off.flag_q(&cfg, &["InflictExposure"]) {
                off.flags.insert(flag_k.to_string());
            }
        }
    }
    if off.config_str("ailmentMode").as_deref() == Some("CRIT") {
        for k in ["BleedChanceOnHit", "PoisonChanceOnHit", "IgniteChanceOnHit", "ChillChanceOnHit", "FreezeChanceOnHit", "ShockChanceOnHit"] {
            off.o[p].set(k, 0.0);
        }
    }

    // Damaging ailments.
    let scfg = off.skill_cfg();
    for a in DAMAGING {
        let dtype = off.env.game.combat.ailment_damage_type.get(a).map(String::as_str).unwrap_or("");
        let defaults = scales_from(off, a);
        let di = DMG_TYPES.iter().position(|t| *t == dtype).unwrap_or(0);
        if !off.can_deal[di] {
            for t in DMG_TYPES {
                if with_concat(&[t, "Can", a], |k| off.flag_q(&scfg, &[k])) {
                    damaging_ailment(off, pc, a, t, defaults);
                }
            }
        } else {
            damaging_ailment(off, pc, a, dtype, defaults);
        }
    }

    if off.skip_display {
        return;
    }

    // Non-damaging ailments.
    if off.has_type("ChillingArea") || off.has_type("NonHitChill") {
        off.flags.insert("chill".into());
        let inc = off.sum(ModKind::Inc, &cfg, &["EnemyChillMagnitude", "AilmentMagnitude"]);
        let more = off.more(&cfg, &["EnemyChillMagnitude"]);
        let effect_mod = (1.0 + inc / 100.0) * more;
        off.o[p].set("ChillEffectMod", effect_mod);
        off.o[p].set("ChillDurationMod", 1.0 + off.sum(ModKind::Inc, &cfg, &["EnemyChillDuration", "EnemyAilmentDuration", "EnemyElementalAilmentDuration"]) / 100.0);
        let data = off.env.game.combat.non_damaging.get("Chill").cloned().unwrap_or_default();
        let max = off.override_nil(&["ChillMax"]).unwrap_or(data.max);
        off.o[p].set("ChillSourceEffect", f64::min(max, libm::floor(data.default.unwrap_or(0.0) * effect_mod)));
    }
    let freeze_duration = 1.0
        + off.sum(ModKind::Inc, &cfg, &["EnemyFreezeDuration", "EnemyAilmentDuration", "EnemyElementalAilmentDuration"]) / 100.0
        + off.esum(ModKind::Inc, None, &["SelfFreezeDuration", "SelfElementalAilmentDuration", "SelfAilmentDuration", "HoarfrostFreezeDuration"]) / 100.0;
    off.o[p].set("FreezeDurationMod", freeze_duration);
    struct NonDmgSpec {
        name: &'static str,
        lower: &'static str,
        on_hit: &'static str,
        on_crit: &'static str,
        atd: &'static str,
        ed: &'static str,
        sd: &'static str,
        dur_out: &'static str,
        em: &'static str,
        sm: &'static str,
        eff_out: &'static str,
    }
    const NON_DMG_SPECS: [NonDmgSpec; 2] = [
        NonDmgSpec { name: "Chill", lower: "chill", on_hit: "ChillChanceOnHit", on_crit: "ChillChanceOnCrit", atd: "ChillAsThoughDealing", ed: "EnemyChillDuration", sd: "SelfChillDuration", dur_out: "ChillDuration", em: "EnemyChillMagnitude", sm: "SelfChillMagnitude", eff_out: "ChillEffectMod" },
        NonDmgSpec { name: "Shock", lower: "shock", on_hit: "ShockChanceOnHit", on_crit: "ShockChanceOnCrit", atd: "ShockAsThoughDealing", ed: "EnemyShockDuration", sd: "SelfShockDuration", dur_out: "ShockDuration", em: "EnemyShockMagnitude", sm: "SelfShockMagnitude", eff_out: "ShockEffectMod" },
    ];
    for ns in NON_DMG_SPECS {
        if off.o[p].num(ns.on_hit) + off.o[p].num(ns.on_crit) <= 0.0 {
            continue;
        }
        let cc = off.o[p].num("CritChance");
        let (h, c) = average_source(off, pc, ns.name, scales_from(off, ns.name));
        let damage = calc_ailment_damage(off, pc, ns.name, cc, h, c) * off.more(&cfg, &[ns.atd]);
        if damage > 0.0 {
            off.flags.insert(ns.lower.to_string());
            let e_dur = [ns.ed, "EnemyElementalAilmentDuration", "EnemyAilmentDuration"];
            let s_dur = [ns.sd, "SelfElementalAilmentDuration", "SelfAilmentDuration"];
            let inc = off.sum(ModKind::Inc, &cfg, &e_dur) + off.esum(ModKind::Inc, None, &s_dur);
            let more = off.more(&cfg, &e_dur) * off.emore(None, &s_dur);
            let base_dur = off.env.game.combat.non_damaging.get(ns.name).map(|d| d.duration).unwrap_or(0.0);
            off.o[p].set(ns.dur_out, base_dur * (1.0 + inc / 100.0) * more * off.debuff_duration_mult);
            let v = off.calc_mod(&cfg, &[ns.em, "AilmentMagnitude"]) * off.ecalc_mod(Some(&cfg), &[ns.sm, "AilmentMagnitude"]);
            off.o[p].set(ns.eff_out, v);
        }
    }

    // Knockback and enemy stun.
    let cc = off.o[p].num("CritChance");
    let kc = f64::min(100.0, off.o[p].num("KnockbackChanceOnHit") * (1.0 - cc / 100.0) + off.o[p].num("KnockbackChanceOnCrit") * cc / 100.0 + off.esum(ModKind::Base, None, &["SelfKnockbackChance"]));
    off.o[p].set("KnockbackChance", kc);
    if kc > 0.0 {
        off.o[p].set("KnockbackDistance", pob2_mods::round::round0(4.0 * off.calc_mod(&cfg, &["EnemyKnockbackDistance"])));
    }
    let red = -off.sum(ModKind::Inc, &cfg, &["EnemyStunThreshold"]);
    let stm = if red > 75.0 { 1.0 - (75.0 + (red - 75.0) * 25.0 / (red - 50.0)) / 100.0 } else { 1.0 - red / 100.0 };
    off.o[p].set("EnemyStunThresholdMod", stm);
    crate::offence::set_enemy_stun_duration(off, &cfg, p);
    // Impale: each hit stores `IMPALE_STORED_PCT` of its pre-mitigation Physical damage (scaled by
    // Impale Magnitude), dealt as Physical damage when a later Attack hit extracts it.
    // Computed regardless of `skip_display` so `CombinedDPS` and `FullDPS` match across paths.
    if off.env.rules.is_1_0() && !off.env.game.pob_model && hit && off.can_deal[0] && !off.flag_q(&cfg, &["CannotImpale"]) {
        let self_impale = off.env.enemy.sum(ModKind::Base, &eq_nil, &["SelfImpaleChance"]);
        let mut ic = cfg.clone();
        let mut chance_on_hit = 0.0;
        let mut chance_on_crit = 0.0;
        for (slot_out, crit) in [(&mut chance_on_hit, false), (&mut chance_on_crit, true)] {
            ic.skill_cond.insert("CriticalStrike".into(), crit);
            crate::offence::bind_q!(iq = &ic, Off::actors(off.env));
            let sdb = &off.skill.skill_mod_db;
            let base = sdb.sum(ModKind::Base, &iq, &["ImpaleChance"]) + self_impale;
            *slot_out = if base <= 0.0 {
                0.0
            } else {
                let inc = sdb.sum(ModKind::Inc, &iq, &["ImpaleChance"]);
                let more = sdb.more(&iq, &["ImpaleChance"]);
                f64::min(100.0, base * (1.0 + inc / 100.0) * more)
            };
        }
        off.o[p].set("ImpaleChanceOnHit", chance_on_hit);
        off.o[p].set("ImpaleChanceOnCrit", chance_on_crit);
        if chance_on_hit > 0.0 || chance_on_crit > 0.0 {
            let phys_hit_pre = off.o[p].num("PhysicalStoredHitAvg");
            let phys_crit_pre = off.o[p].num("PhysicalStoredCritAvg");
            let (impale_chance, phys_base_pre) = ailment_damage(chance_on_hit, chance_on_crit, cc, phys_hit_pre, phys_crit_pre);
            off.o[p].set("ImpaleChance", impale_chance);
            if impale_chance > 0.0 && phys_base_pre > 0.0 && !phys_base_pre.is_nan() {
                off.flags.insert("impale".into());
                let impale_effect = off.calc_mod(&cfg, &["ImpaleEffect"]);
                let stored = phys_base_pre * IMPALE_STORED_PCT * impale_effect;
                let phys_eff = if off.env.mode_effective { off.o[p].get("PhysicalEffMult").unwrap_or(1.0) } else { 1.0 };
                let impale_dmg = stored * phys_eff;
                let hit_chance = off.o[p].num("HitChance") / 100.0;
                let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
                let dps_mult = off.o[p].num("DpsMultiplier");
                let impale_dps = impale_dmg * (impale_chance / 100.0) * hit_chance * speed_g * dps_mult * off.quantity;
                off.o[p].set("ImpaleStoredDamage", stored);
                off.o[p].set("ImpaleModifier", impale_effect);
                off.o[p].set("ImpaleDamage", impale_dmg);
                off.o[p].set("ImpaleDPS", impale_dps);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ailment_damage_weights_hit_and_crit_applications() {
        let (chance, base) = ailment_damage(10.0, 20.0, 25.0, 100.0, 200.0);
        assert!((chance - (7.5 + 5.0)).abs() < 1e-12);
        assert!((base - (100.0 * 7.5 / 12.5 + 200.0 * 5.0 / 12.5)).abs() < 1e-12);
        let (c0, b0) = ailment_damage(0.0, 0.0, 10.0, 1.0, 1.0);
        assert_eq!(c0, 0.0);
        assert!(b0.is_nan(), "0/0 like Lua: callers treat NaN as no damage");
    }

    #[test]
    fn roll_average_and_magnitudes() {
        assert_eq!(roll_average(0.5, 1.0), 50.0);
        assert!((roll_average(3.0, 1.0) - 75.0).abs() < 1e-12);
        assert!((chill_effect(100.0, 500.0, 1000.0, 1.2) - 60.0).abs() < 1e-12);
        assert_eq!(ailment_keyword("Ignite"), KeywordFlags::IGNITE);
        assert_eq!(ailment_keyword("Chill"), KeywordFlags::NONE);
    }
}
