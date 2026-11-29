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

/// Damaging ailments in PoB's evaluation order.
pub const DAMAGING: [&str; 3] = ["Bleed", "Poison", "Ignite"];

/// `KeywordFlag[<ailment>]`.
// @spec CAP-08#6.4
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
// @spec CAP-08#6.4
pub fn ailment_damage(chance_on_hit: f64, chance_on_crit: f64, crit_chance: f64, hit_dmg: f64, crit_dmg: f64) -> (f64, f64) {
    let from_hit = chance_on_hit * (1.0 - crit_chance / 100.0);
    let from_crit = chance_on_crit * crit_chance / 100.0;
    let chance = from_hit + from_crit;
    let base = hit_dmg * from_hit / (from_hit + from_crit) + crit_dmg * from_crit / (from_hit + from_crit);
    (chance, base)
}

/// Average roll of the strongest ailment (`ailmentRollAverage`): weighted towards the top of the
/// range when more ailments are applied than can be active.
// @spec CAP-08#6.4
pub fn roll_average(stacks: f64, max_stacks: f64) -> f64 {
    if stacks / max_stacks > 1.0 {
        (stacks - (max_stacks - 1.0) / 2.0) / (stacks + 1.0) * 100.0
    } else {
        50.0
    }
}

/// Chill magnitude for a hit (`ChillEffectMultiplier × damage / threshold × effectMod`).
// @spec CAP-08#6.4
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
    // @spec CAP-03#5
    fn max_nil(&self, names: &[&str]) -> Option<f64> {
        let q = QueryConfig { actors: Self::actors(self.env), ..QueryConfig::new() };
        self.skill.skill_mod_db.max_val(&q, names)
    }

    /// `enemyDB:Max(nil, names…)`.
    // @spec CAP-03#5
    fn emax_nil(&self, names: &[&str]) -> Option<f64> {
        self.env.enemy.max_val(&QueryConfig { actors: Self::enemy_actors(self.env), ..QueryConfig::new() }, names)
    }

    /// `env.modDB:Override(nil, name)` on the player.
    // @spec CAP-03#5
    fn poverride(&self, name: &str) -> Option<f64> {
        self.env.player.override_val(&self.env.q(), &[name]).and_then(|v| v.as_f64())
    }
}

/// `canDoAilment(ailmentType, damageType, defaultDamageTypes)`.
// @spec CAP-08#6.4
fn can_do(off: &Off<'_, '_>, cfg: &OCfg, ailment: &str, ti: usize, defaults: &[String]) -> bool {
    let t = DMG_TYPES[ti];
    if !off.can_deal[ti] {
        return false;
    }
    // A pseudo-hit (Infernal Legion) inflicts only the ailment it represents.
    if off.skill.skill_data_str.get("pseudoHitAilment").is_some_and(|a| a != ailment) {
        return false;
    }
    let assoc = off.env.game.combat.non_damaging.get(ailment).is_some_and(|a| a.associated_type == t);
    if defaults.iter().any(|d| d == t) || assoc {
        return !(off.flag_q(cfg, &[&format!("{t}Cannot{ailment}")]) || off.flag_q(cfg, &[&format!("Cannot{ailment}")]));
    }
    off.flag_q(cfg, &[&format!("{t}Can{ailment}")]) || off.flag_q(cfg, &[&format!("Can{ailment}")])
}

/// `calcAverageUnmitigatedSourceDamage`: summed `<Type>HitAverage` / `<Type>CritAverage`.
// @spec CAP-08#6.4
fn average_source(off: &Off<'_, '_>, pc: &PassCtx, ailment: &str, defaults: &[String]) -> (f64, f64) {
    let can_crit = !off.flag_q(&pc.cfg, &["AilmentsAreNeverFromCrit"]);
    let (mut hit, mut crit) = (0.0, 0.0);
    for (ti, t) in DMG_TYPES.iter().enumerate() {
        if can_do(off, &pc.cfg, ailment, ti, defaults) {
            hit += off.o[pc.p].num(&format!("{t}HitAverage"));
            if can_crit {
                crit += off.o[pc.p].num(&format!("{t}CritAverage"));
            }
        }
    }
    (hit, crit)
}

/// `calcMinMaxUnmitigatedAilmentSourceDamage`: stored hit / crit min and max per type scaled by
/// `More(<Type><Ailment>Buildup)`.
// @spec CAP-08#6.4
fn minmax_source(off: &mut Off<'_, '_>, pc: &PassCtx, ailment: &str, defaults: &[String]) -> (f64, f64, f64, f64) {
    let cfg = &pc.cfg;
    let can_crit = !off.flag_q(cfg, &["AilmentsAreNeverFromCrit"]);
    let (mut hmin, mut hmax, mut cmin, mut cmax) = (0.0, 0.0, 0.0, 0.0);
    for (ti, t) in DMG_TYPES.iter().enumerate() {
        if !can_do(off, cfg, ailment, ti, defaults) {
            continue;
        }
        let ov = off.override_q(cfg, &[&format!("{ailment}{t}HitDamage")]);
        let more = off.more(cfg, &[&format!("{t}{ailment}Buildup")]);
        let amin = ov.unwrap_or_else(|| off.o[pc.p].num(&format!("{t}StoredHitMin")));
        let amax = ov.unwrap_or_else(|| off.o[pc.p].num(&format!("{t}StoredHitMax")));
        hmin += amin * more;
        hmax += amax * more;
        off.o[pc.p].set(&format!("{ailment}{t}Min"), amin * more);
        off.o[pc.p].set(&format!("{ailment}{t}Max"), amax * more);
        if can_crit {
            let ov = off.override_q(cfg, &[&format!("{ailment}{t}CritDamage")]);
            cmin += ov.unwrap_or_else(|| off.o[pc.p].num(&format!("{t}StoredCritMin"))) * more;
            cmax += ov.unwrap_or_else(|| off.o[pc.p].num(&format!("{t}StoredCritMax"))) * more;
        }
    }
    (hmin, hmax, cmin, cmax)
}

/// `calcMinMaxPoiseSourceDamage`: the crit-weighted average hit for poise buildup.
// @spec CAP-08#6.4
fn poise_source(off: &Off<'_, '_>, pc: &PassCtx, ailment: &str, defaults: &[String]) -> f64 {
    let cfg = &pc.cfg;
    let can_crit = !off.flag_q(cfg, &["AilmentsAreNeverFromCrit"]);
    let cc = off.o[pc.p].num("CritChance");
    let (mut hit_avg, mut crit_avg) = (0.0, 0.0);
    for (ti, t) in DMG_TYPES.iter().enumerate() {
        if !can_do(off, cfg, ailment, ti, defaults) {
            continue;
        }
        let ov = off.override_q(cfg, &[&format!("{ailment}{t}HitDamage")]);
        let more = off.more(cfg, &[&format!("{t}{ailment}Buildup")]);
        hit_avg += ov.unwrap_or_else(|| off.o[pc.p].num(&format!("{t}HitAverage"))) * more;
        if can_crit {
            let ov = off.override_q(cfg, &[&format!("{ailment}{t}CritDamage")]);
            crit_avg += ov.unwrap_or_else(|| off.o[pc.p].num(&format!("{t}CritAverage"))) * more;
        }
    }
    if can_crit {
        hit_avg * (1.0 - cc / 100.0) + crit_avg * cc / 100.0
    } else {
        hit_avg
    }
}

/// `calcAilmentDamage` on a pass: writes `<ailment>Chance` and returns the base damage.
// @spec CAP-08#6.4
fn calc_ailment_damage(off: &mut Off<'_, '_>, pc: &PassCtx, ailment: &str, crit_chance: f64, hit: f64, crit: f64) -> f64 {
    let on_hit = off.o[pc.p].num(&format!("{ailment}ChanceOnHit"));
    let on_crit = off.o[pc.p].num(&format!("{ailment}ChanceOnCrit"));
    let (chance, base) = ailment_damage(on_hit, on_crit, crit_chance, hit, crit);
    off.o[pc.p].set(&format!("{ailment}Chance"), chance);
    base
}

/// The DoT cfg of a damaging ailment (`activeSkill.<ailment>Cfg`): Dot | Ailment flags with the
/// pass's weapon bits, the ailment / `<Type>Dot` keywords and `CriticalStrike` forced on.
// @spec CAP-08#6.4
fn ailment_dot_cfg(off: &Off<'_, '_>, pc: &PassCtx, ailment: &str, dtype: &str) -> OCfg {
    dot_cfg_of(&off.skill.cfg, &pc.cfg, ailment, dtype)
}

/// The DoT cfg of a damaging ailment from the skill cfg `scfg` and the hit pass cfg `cfg`
/// (shared by the ailment section and breakdown mode's `<ailment>Cfg` queries).
// @spec CAP-08#6.4, CAP-08#6.7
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
// @spec CAP-08#6.4, CAP-08#6.3
fn ailment_eff_mult(off: &Off<'_, '_>, dot_cfg: &OCfg, dtype: &str, elemental_taken: bool) -> f64 {
    let resist = off.resist_for_type(dtype, Some(dot_cfg));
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
// @spec CAP-08#6.4
fn damaging_ailment(off: &mut Off<'_, '_>, pc: &PassCtx, ailment: &str, dtype: &str, defaults: &[String]) {
    let ti = DMG_TYPES.iter().position(|t| *t == dtype).unwrap_or(0);
    if !off.can_deal[ti] {
        return;
    }
    let p = pc.p;
    let on_hit = off.o[p].num(&format!("{ailment}ChanceOnHit"));
    let on_crit = off.o[p].num(&format!("{ailment}ChanceOnCrit"));
    if on_hit + on_crit + off.o[p].num(&format!("{dtype}{ailment}Chance")) <= 0.0 {
        return;
    }
    let env = off.env;
    let cfg = pc.cfg.clone();
    let scfg = off.skill_cfg();
    let dot_cfg = ailment_dot_cfg(off, pc, ailment, dtype);
    let lower = ailment.to_lowercase();
    let cc = off.o[p].num("CritChance");
    off.o[0].set(&format!("{ailment}ChancePerHit"), on_hit * (1.0 - cc / 100.0) + on_crit * cc / 100.0);

    let mut max_stacks = 1.0;
    if off.flag_q(&scfg, &[&format!("{ailment}CanStack")]) {
        off.flags.insert(format!("{lower}CanStack"));
        let n = format!("{ailment}Stacks");
        max_stacks = off.override_q(&cfg, &[&n]).unwrap_or_else(|| (max_stacks + off.sum(ModKind::Base, &cfg, &[&n])) * off.more(&cfg, &[&n]));
    }
    off.o[0].set(&format!("{ailment}StacksMax"), max_stacks);

    // Duration.
    let type_mod = if dtype != "Physical" && dtype != "Chaos" { "Elemental" } else { dtype };
    let rate_mod = (off.calc_mod(&cfg, &[&format!("{ailment}Faster")]) + off.esum(ModKind::Inc, None, &[&format!("Self{ailment}Faster")]) / 100.0) / off.calc_mod(&cfg, &[&format!("{ailment}Slower")]);
    let is_skill_dur = off.sd_true(&format!("{lower}DurationIsSkillDuration"));
    let duration_base = if is_skill_dur { off.sd("duration").unwrap_or(0.0) } else { off.poverride(&format!("{ailment}DurationBase")).unwrap_or_else(|| off.misc(&format!("{ailment}DurationBase"))) };
    let (n1, n2, n3) = (format!("Enemy{ailment}Duration"), format!("Enemy{type_mod}AilmentDuration"), format!("Self{ailment}Duration"));
    let n4 = format!("Self{type_mod}AilmentDuration");
    let mut dnames = vec![n1.as_str(), "EnemyAilmentDuration", n2.as_str(), "DamagingAilmentDuration"];
    if is_skill_dur {
        dnames.push("Duration");
    }
    let duration_mod = f64::max(f64::max(off.calc_mod(&dot_cfg, &dnames) * off.ecalc_mod(None, &[n3.as_str(), "SelfAilmentDuration", n4.as_str()]), 0.0), 0.0);
    let duration = duration_base * duration_mod / rate_mod * off.debuff_duration_mult;
    off.o[0].set(&format!("{ailment}Duration"), duration);

    // Stacks.
    let chance = on_hit / 100.0 * (1.0 - cc / 100.0) + on_crit / 100.0 * cc / 100.0;
    let mut stacks = off.o[p].num("HitChance") / 100.0 * chance * off.o[p].num("DpsMultiplier");
    let config_stacks = off.esum(ModKind::Base, None, &[&format!("Multiplier:{ailment}Stacks")]);
    if !off.sd_true("triggeredOnDeath") {
        let g_speed = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        if let Some(cd) = off.o[p].get("Cooldown") {
            let t = off.o[p].get("HitTime").or(off.o[p].get("Time")).unwrap_or(0.0);
            stacks = stacks * duration / f64::max(cd, t);
        } else if g_speed > 0.0 {
            stacks = stacks * duration * g_speed;
        }
        let totems = off.poverride("TotemsSummoned").unwrap_or_else(|| off.sum(ModKind::Base, &scfg, &["ActiveTotemLimit", "ActiveBallistaLimit"]));
        if off.flag("totem") {
            stacks *= totems;
        }
        if config_stacks > 0.0 {
            stacks = config_stacks;
        }
        if stacks <= 1.0 {
            off.new_mod(pob2_mods::Mod::flag(&format!("Condition:Single{ailment}")), &lower);
        }
    }
    let potential = stacks / max_stacks;
    off.o[0].set(&format!("{ailment}StackPotential"), potential);
    off.o[0].set(&format!("{ailment}StackPotentialPercent"), potential * 100.0);
    let roll = roll_average(stacks, max_stacks);
    off.o[0].set(&format!("{ailment}RollAverage"), roll);

    let (hmin, hmax, cmin, cmax) = minmax_source(off, pc, ailment, defaults);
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
    off.o[0].set(&format!("{ailment}MagnitudeEffect"), magnitude);
    let percent_base = off.misc(&format!("{ailment}PercentBase")) * magnitude;
    let _base_min = calc_ailment_damage(off, pc, ailment, ailment_crit, hmin, 0.0) * percent_base;
    let _base_max = calc_ailment_damage(off, pc, ailment, 100.0, hmax, cmax) * percent_base;
    let base = calc_ailment_damage(off, pc, ailment, ailment_crit, hit_avg, crit_avg) * percent_base;
    if base.is_nan() || base <= 0.0 {
        return;
    }
    off.flags.insert(lower.clone());
    let mut eff = 1.0;
    if env.mode_effective {
        eff = if off.flag_q(&cfg, &[&format!("{ailment}ToChaos")]) {
            ailment_eff_mult(off, &dot_cfg, "Chaos", false)
        } else if off.flag_q(&cfg, &[&format!("{ailment}ToFire")]) {
            ailment_eff_mult(off, &dot_cfg, "Fire", false)
        } else {
            ailment_eff_mult(off, &dot_cfg, dtype, is_elemental(dtype))
        };
        off.o[0].set(&format!("{ailment}EffMult"), eff);
        if ailment == "Ignite" {
            // Stormfire: the strongest `IgniteAsExtraLightning` of any active skill (the main
            // skill's list here) adds Lightning-mitigated damage while the enemy is Shocked.
            let as_lightning = off.sum_nil(ModKind::Base, &["IgniteAsExtraLightning"]);
            if as_lightning > 0.0 && off.eflag(None, &["Condition:Shocked"]) {
                eff += as_lightning / 100.0 * ailment_eff_mult(off, &dot_cfg, "Lightning", true);
                off.o[0].set(&format!("{ailment}EffMult"), eff);
            }
        }
    }
    let effect_mod = off.calc_mod(&dot_cfg, &["AilmentEffect"]);
    let active = f64::min(stacks, max_stacks);
    let cap = off.misc("DotDpsCap");
    let dps = f64::min(base * effect_mod * rate_mod * active * eff, cap);
    off.o[p].set(&format!("{ailment}DPS"), dps);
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
    off.o[0].set(&format!("{ailment}Damage"), dps * duration);
    if off.flag(&format!("{lower}CanStack")) {
        off.o[p].set(&format!("{ailment}Damage"), dps * duration);
        off.o[p].set(&format!("{ailment}StacksMax"), max_stacks);
        off.o[p].set(&format!("Total{ailment}DPS"), dps);
    }
}

/// The ailment section of `calcs.offence` (after the hit damage of every pass).
// @spec CAP-08#6.4, CAP-08#6.9
pub fn ailments(off: &mut Off<'_, '_>) {
    for a in ["Bleed", "Poison", "Ignite", "Chill", "Freeze", "Shock"] {
        off.flags.remove(&a.to_lowercase());
    }
    off.flags.remove("impale");
    let level = off.env.enemy_level;
    let threshold = off.env.game.combat.monster_ailment_threshold.get((level as usize).wrapping_sub(1)).copied().unwrap_or(0.0) * off.ecalc_mod(None, &["EnemyAilmentThreshold"]);
    off.o[0].set("EnemyAilmentThreshold", threshold);
    for pi in 0..off.passes.len() {
        let pass = &off.passes[pi];
        let pc = PassCtx { p: pass.idx, label: pass.label, cfg: pass.cfg.clone(), threshold };
        pass_ailments(off, &pc);
    }
    if off.is_attack {
        for a in DAMAGING {
            off.combine(&format!("{a}Chance"), "AVERAGE", None);
            let ck = format!("{a}Chance");
            off.combine(&format!("{a}DPS"), "CHANCE_AILMENT", Some(&ck));
            if off.flag(&format!("{}CanStack", a.to_lowercase())) {
                off.combine(&format!("{a}Damage"), "CHANCE", Some(&ck));
                off.combine(&format!("Total{a}DPS"), "DPS", None);
                off.combine(&format!("{a}StacksMax"), "DPS", None);
            }
        }
        for (s, m, k) in [
            ("ChillEffectMod", "AVERAGE", None),
            ("ChillDuration", "AVERAGE", None),
            ("ShockChance", "AVERAGE", None),
            ("ShockDuration", "AVERAGE", None),
            ("ShockEffectMod", "AVERAGE", None),
            ("FreezeChance", "AVERAGE", None),
            ("FreezeDurationMod", "AVERAGE", None),
            ("ImpaleChance", "AVERAGE", None),
            ("ImpaleStoredDamage", "AVERAGE", None),
            ("ImpaleModifier", "CHANCE", Some("ImpaleChance")),
        ] {
            off.combine(s, m, k);
        }
    }
}

/// Default damage types of an ailment (`data.defaultAilmentDamageTypes[a].ScalesFrom`).
// @spec CAP-08#6.4
fn scales_from(off: &Off<'_, '_>, ailment: &str) -> Vec<String> {
    off.env.game.combat.ailment_scales_from.get(ailment).cloned().unwrap_or_default()
}

/// One pass of the ailment loop.
// @spec CAP-08#6.4, CAP-08#6.9
fn pass_ailments(off: &mut Off<'_, '_>, pc: &PassCtx) {
    let p = pc.p;
    let cfg = pc.cfg.clone();
    let threshold = pc.threshold;
    let _ = pc.label;
    for k in ["ImpaleChance", "ImpaleChanceOnCrit", "ScorchChance", "BrittleChance", "SappedChance", "ChaosPoisonChance"] {
        off.o[p].set(k, 0.0);
    }
    let knock = if off.flag_q(&cfg, &["Knockback"]) { 100.0 } else { 0.0 };
    off.o[p].set("KnockbackChanceOnHit", knock);
    off.o[p].set("KnockbackChanceOnCrit", knock);
    let hit = off.flag("hit");

    // Flat chance ailments.
    for a in ["Bleed", "Poison"] {
        if !hit || off.flag_q(&cfg, &[&format!("Cannot{a}")]) {
            off.o[p].set(&format!("{a}ChanceOnHit"), 0.0);
            off.o[p].set(&format!("{a}ChanceOnCrit"), 0.0);
            off.flags.remove(&format!("inflict{a}"));
            continue;
        }
        for (val, crit) in [("OnHit", false), ("OnCrit", true)] {
            let mut c = cfg.clone();
            c.skill_cond.insert("CriticalStrike".into(), crit);
            let n = format!("{a}Chance");
            let mut base = off.sum(ModKind::Base, &c, &[&n, "AilmentChance"]) + off.esum(ModKind::Base, None, &[&format!("Self{a}Chance")]);
            // Phase 11: Malady swaps the base Bleed / Poison chances (mechanics::supports).
            {
                use crate::mechanics::supports::{MALADY_BLEED_TO_POISON as B2P, MALADY_POISON_TO_BLEED as P2B};
                let (give, take, other) = if a == "Bleed" { (B2P, P2B, "PoisonChance") } else { (P2B, B2P, "BleedChance") };
                if off.flag_q(&c, &[give]) {
                    base -= off.sum(ModKind::Base, &c, &[&n]);
                }
                if off.flag_q(&c, &[take]) {
                    base += off.sum(ModKind::Base, &c, &[other]);
                }
            }
            let inc = off.sum(ModKind::Inc, &c, &[&n, "AilmentChance"]);
            let more = off.more(&c, &[&n, "AilmentChance"]);
            let chance = f64::min(100.0, off.override_q(&c, &[&n]).unwrap_or(base * (1.0 + inc / 100.0) * more));
            off.o[p].set(&format!("{a}Chance{val}"), chance);
        }
        off.flags.insert(format!("inflict{a}"));
    }

    // Chill threshold.
    let (cold, _) = average_source(off, pc, "Chill", &scales_from(off, "Chill"));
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
    for a in ["Freeze", "Electrocute", "HeavyStun", "Pin"] {
        let poise = off.env.game.combat.monster_poise_threshold.get((level as usize).wrapping_sub(1)).copied().unwrap_or(0.0);
        let th = format!("{a}Threshold");
        let mut tn = vec!["PoiseThreshold", th.as_str()];
        if a == "HeavyStun" {
            tn.push("EnemyStunThreshold");
        }
        if a == "Freeze" || a == "Electrocute" {
            tn.push("EnemyAilmentThreshold");
        }
        let enemy_poise = libm::floor(poise * off.ecalc_mod(None, &tn));
        let defaults = off.env.game.combat.buildup_scales_from.get(a).cloned().unwrap_or_default();
        let poise_avg = poise_source(off, pc, a, &defaults);
        let eb = format!("Enemy{a}Buildup");
        let mut inc_names = vec!["EnemyImmobilisationBuildup"];
        if !off.flag_q(&cfg, &[&format!("PinBuildupInsteadOf{a}Buildup")]) {
            inc_names.insert(0, eb.as_str());
        }
        let inc = off.sum(ModKind::Inc, &cfg, &inc_names);
        let ab = format!("{a}Buildup");
        let mut en = vec![ab.as_str(), "ImmobilisationBuildup"];
        if a == "HeavyStun" {
            en.push("StunBuildup");
        }
        let more = off.more(&cfg, &[&eb, "EnemyImmobilisationBuildup"]) * off.ecalc_mod(None, &en);
        let buildup = off.gc(&format!("{a}DamageScale")) / enemy_poise * (1.0 + inc / 100.0) * more * 100.0;
        let v = if hit && !off.flag_q(&cfg, &[&format!("Cannot{a}")]) { poise_avg * buildup } else { 0.0 };
        off.o[0].set(&format!("{a}BuildupAvg"), v);
    }

    // Threshold-scaled Ignite / Shock chance.
    for a in ["Ignite", "Shock"] {
        let (hmin, hmax, cmin, cmax) = minmax_source(off, pc, a, &scales_from(off, a));
        let hit_avg = hmin + (hmax - hmin) / 2.0;
        let crit_avg = cmin + (cmax - cmin) / 2.0;
        let en = format!("Enemy{a}Chance");
        let sn = format!("Self{a}Chance");
        let base = off.sum(ModKind::Base, &cfg, &[&en, "AilmentChance"]) + off.esum(ModKind::Base, None, &[&sn]);
        let inc = off.sum(ModKind::Inc, &cfg, &[&en, "AilmentChance"]) + off.esum(ModKind::Inc, None, &[&sn]);
        let more = off.more(&cfg, &[&en, "AilmentChance"]) * off.emore(None, &[&sn]);
        let mult = off.gc(&format!("{a}ChanceMultiplier"));
        let hit_chance = (hit_avg / threshold * mult + base) * (1.0 + inc / 100.0) * more;
        let crit_chance = (crit_avg / threshold * mult + base) * (1.0 + inc / 100.0) * more;
        if hit && !off.flag_q(&cfg, &[&format!("Cannot{a}")]) {
            off.o[p].set(&format!("{a}ChanceOnHit"), f64::min(100.0, hit_chance));
            off.o[p].set(&format!("{a}ChanceOnCrit"), f64::min(100.0, crit_chance));
        } else {
            off.o[p].set(&format!("{a}ChanceOnHit"), 0.0);
            off.o[p].set(&format!("{a}ChanceOnCrit"), 0.0);
        }
        let any = off.o[p].num(&format!("{a}ChanceOnHit")) + if off.flag_q(&cfg, &["NeverCrit"]) { 0.0 } else { off.o[p].num(&format!("{a}ChanceOnCrit")) };
        if any > 0.0 {
            off.flags.insert(format!("inflict{a}"));
        }
    }

    // Exposure flags from the skill.
    for e in ["Fire", "Cold", "Lightning"] {
        if off.sum(ModKind::Base, &cfg, &[&format!("{e}ExposureChance")]) > 0.0 || off.flag_q(&cfg, &["InflictExposure"]) {
            off.flags.insert(format!("apply{e}Exposure"));
        }
    }
    if off.config_str("ailmentMode").as_deref() == Some("CRIT") {
        for a in ["Bleed", "Poison", "Ignite", "Chill", "Freeze", "Shock"] {
            off.o[p].set(&format!("{a}ChanceOnHit"), 0.0);
        }
    }

    // Damaging ailments.
    let scfg = off.skill_cfg();
    for a in DAMAGING {
        let dtype = off.env.game.combat.ailment_damage_type.get(a).cloned().unwrap_or_default();
        let defaults = scales_from(off, a);
        let di = DMG_TYPES.iter().position(|t| *t == dtype).unwrap_or(0);
        if !off.can_deal[di] {
            for t in DMG_TYPES {
                if off.flag_q(&scfg, &[&format!("{t}Can{a}")]) {
                    damaging_ailment(off, pc, a, t, &defaults);
                }
            }
        } else {
            damaging_ailment(off, pc, a, &dtype, &defaults);
        }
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
    if off.o[p].num("FreezeChanceOnHit") + off.o[p].num("FreezeChanceOnCrit") > 0.0 {
        let cc = off.o[p].num("CritChance");
        let (h, c) = average_source(off, pc, "Freeze", &scales_from(off, "Freeze"));
        let base = calc_ailment_damage(off, pc, "Freeze", cc, h, c) * off.more(&cfg, &["FreezeAsThoughDealing"]);
        if base > 0.0 {
            off.flags.insert("freeze".into());
            let v = 1.0 + off.sum(ModKind::Inc, &cfg, &["EnemyFreezeDuration", "EnemyAilmentDuration", "EnemyElementalAilmentDuration"]) / 100.0
                + off.esum(ModKind::Inc, None, &["SelfFreezeDuration", "SelfElementalAilmentDuration", "SelfAilmentDuration", "HoarfrostFreezeDuration"]) / 100.0;
            off.o[p].set("FreezeDurationMod", v);
        }
    }
    for a in ["Chill", "Shock"] {
        if off.o[p].num(&format!("{a}ChanceOnHit")) + off.o[p].num(&format!("{a}ChanceOnCrit")) <= 0.0 {
            continue;
        }
        let cc = off.o[p].num("CritChance");
        let (h, c) = average_source(off, pc, a, &scales_from(off, a));
        let damage = calc_ailment_damage(off, pc, a, cc, h, c) * off.more(&cfg, &[&format!("{a}AsThoughDealing")]);
        if damage > 0.0 {
            off.flags.insert(a.to_lowercase());
            let (ed, sd) = (format!("Enemy{a}Duration"), format!("Self{a}Duration"));
            let inc = off.sum(ModKind::Inc, &cfg, &[&ed, "EnemyElementalAilmentDuration", "EnemyAilmentDuration"]) + off.esum(ModKind::Inc, None, &[&sd, "SelfElementalAilmentDuration", "SelfAilmentDuration"]);
            let more = off.more(&cfg, &[&ed, "EnemyElementalAilmentDuration", "EnemyAilmentDuration"]) * off.emore(None, &[&sd, "SelfElementalAilmentDuration", "SelfAilmentDuration"]);
            let base_dur = off.env.game.combat.non_damaging.get(a).map(|d| d.duration).unwrap_or(0.0);
            off.o[p].set(&format!("{a}Duration"), base_dur * (1.0 + inc / 100.0) * more * off.debuff_duration_mult);
            let (em, sm) = (format!("Enemy{a}Magnitude"), format!("Self{a}Magnitude"));
            let v = off.calc_mod(&cfg, &[&em, "AilmentMagnitude"]) * off.ecalc_mod(Some(&cfg), &[&sm, "AilmentMagnitude"]);
            off.o[p].set(&format!("{a}EffectMod"), v);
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
    if off.can_deal[0] && off.o[p].num("ImpaleChance") + off.o[p].num("ImpaleChanceOnCrit") > 0.0 {
        off.unsupported("Impale", "impale stored damage is not ported");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.4
    #[test]
    fn ailment_damage_weights_hit_and_crit_applications() {
        let (chance, base) = ailment_damage(10.0, 20.0, 25.0, 100.0, 200.0);
        assert!((chance - (7.5 + 5.0)).abs() < 1e-12);
        assert!((base - (100.0 * 7.5 / 12.5 + 200.0 * 5.0 / 12.5)).abs() < 1e-12);
        let (c0, b0) = ailment_damage(0.0, 0.0, 10.0, 1.0, 1.0);
        assert_eq!(c0, 0.0);
        assert!(b0.is_nan(), "0/0 like Lua: callers treat NaN as no damage");
    }

    // @spec CAP-08#6.4
    #[test]
    fn roll_average_and_magnitudes() {
        assert_eq!(roll_average(0.5, 1.0), 50.0);
        assert!((roll_average(3.0, 1.0) - 75.0).abs() < 1e-12);
        assert!((chill_effect(100.0, 500.0, 1000.0, 1.2) - 60.0).abs() < 1e-12);
        assert_eq!(ailment_keyword("Ignite"), KeywordFlags::IGNITE);
        assert_eq!(ailment_keyword("Chill"), KeywordFlags::NONE);
    }
}
