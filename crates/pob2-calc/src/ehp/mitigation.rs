//! Armour reduction, enemy damage/penetration/crit placeholders, defence prerequisites, and hit mitigation.

use pob2_mods::round::round0;
use pob2_mods::{KeywordFlags, ModDB, ModFlags, ModKind, QueryConfig};

use super::max_hit::TakenCtx;
use super::{is_ele, out_bool, tonum, Misc, DMG_TYPES, PHYSICAL};
use crate::config::ConfigContext;
use crate::perform::Env;

/// `calcs.armourReductionF(armour, raw)`.
// @spec CAP-08#6.5
pub fn armour_reduction_f(armour: f64, raw: f64, ratio: f64) -> f64 {
    if armour == 0.0 && raw == 0.0 {
        0.0
    } else if armour < 0.0 {
        let a = -armour;
        -(a / (a + raw * ratio) * 100.0)
    } else {
        armour / (armour + raw * ratio) * 100.0
    }
}

/// `calcs.armourReduction(armour, raw)` (rounded).
// @spec CAP-08#6.5
pub fn armour_reduction(armour: f64, raw: f64, ratio: f64) -> f64 {
    round0(armour_reduction_f(armour, raw, ratio))
}

/// `calcs.actionSpeedMod(actor)` over any actor's ModDB.
// @spec CAP-08#6.5
pub(super) fn action_speed_of(db: &ModDB<'_>, q: &QueryConfig<'_>, chains_cap: f64) -> f64 {
    let minimum = db.max_val(q, &["MinimumActionSpeed"]).unwrap_or(0.0);
    let max_reduction = db.max_val(q, &["MaximumActionSpeedReduction"]);
    let positive = |name: &str| db.tabulate(Some(ModKind::Inc), q, &[name]).iter().filter_map(|r| r.value.as_f64()).filter(|v| *v > 0.0).sum::<f64>();
    let (action, chains) = if db.flag(q, &["UnaffectedBySlows"]) {
        (positive("ActionSpeed"), positive("TemporalChainsActionSpeed"))
    } else {
        (db.sum(ModKind::Inc, q, &["ActionSpeed"]), db.sum(ModKind::Inc, q, &["TemporalChainsActionSpeed"]))
    };
    let mut m = 1.0 + (f64::max(-chains_cap, chains) + action) / 100.0;
    m = f64::max(minimum / 100.0, m);
    if let Some(r) = max_reduction {
        m = f64::min((100.0 - r) / 100.0, m);
    }
    m
}

/// Enemy damage / pen / crit / speed placeholders the `enemyIsBoss` closure sets
/// (`ConfigOptions.lua`): `round(monsterDamageTable[level] × 1.5 × <preset>DPSMult)` per
/// non-chaos type, chaos `round(damage / 2.5)` (`/ 4` for Uber), elemental pen
/// `pinnacleBossPen` / `uberBossPen`, crit 5 / `base_critical_hit_damage_bonus`, speed 700.
// @spec CAP-10#6.4, CAP-08#6.5
pub fn enemy_damage_placeholder(env: &Env<'_>, config: &ConfigContext, var: &str) -> Option<f64> {
    let misc = |k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let boss = config.boss.as_str();
    match var {
        "enemySpeed" => return Some(700.0),
        "enemyCritChance" => return Some(5.0),
        "enemyCritDamage" => return Some(env.game.minion.monster_constants.get("base_critical_hit_damage_bonus").copied().unwrap_or(30.0)),
        _ => {}
    }
    let level = match boss {
        "Pinnacle" | "Uber" => f64::max(config.enemy_level, 82.0),
        _ => config.enemy_level,
    };
    let table = &env.game.minion.monster_damage;
    let base = crate::constants::CombatData::at(table, level);
    let mult = match boss {
        "Boss" => misc("stdBossDPSMult", 4.0 / 4.40),
        "Pinnacle" => misc("pinnacleBossDPSMult", 8.0 / 4.40),
        "Uber" => misc("uberBossDPSMult", 10.0 / 4.25),
        _ => misc("normalEnemyDPSMult", 1.0 / 4.40),
    };
    let damage = round0(base * 1.5 * mult);
    let pen = match boss {
        "Pinnacle" => Some(misc("pinnacleBossPen", 15.0 / 5.0)),
        "Uber" => Some(misc("uberBossPen", 40.0 / 5.0)),
        _ => None,
    };
    match var {
        "enemyPhysicalDamage" | "enemyLightningDamage" | "enemyColdDamage" | "enemyFireDamage" => Some(damage),
        "enemyChaosDamage" => Some(round0(damage / if boss == "Uber" { 4.0 } else { 2.5 })),
        "enemyLightningPen" | "enemyColdPen" | "enemyFirePen" => pen,
        "enemyPhysicalOverwhelm" => None,
        _ => tonum(config.placeholder.get(var)),
    }
}

/// `env.configInput[var] or env.configPlaceholder[var]` for the enemy options, the placeholder
/// coming from the boss preset.
// @spec CAP-10#6.4, CAP-08#6.5
pub(super) fn enemy_input(env: &Env<'_>, config: &ConfigContext, var: &str) -> Option<f64> {
    tonum(config.input.get(var)).or_else(|| enemy_damage_placeholder(env, config, var))
}

/// Outputs of the tail of `calcs.defence` the estimation reads and the Phase 1 port has not
/// produced yet (spell suppression, dodge, recoup, damage reduction caps, recovery on block /
/// suppress, avoidances, crit damage reduction). Keys already present are kept.
// @spec CAP-08#6.5
pub(super) fn defence_prerequisites(env: &mut Env<'_>) -> bool {
    let misc = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let set_missing = |env: &mut Env<'_>, k: &str, v: f64| {
        if env.output.get(k).is_none() {
            env.out(k, v);
        }
    };
    let qe = env.qe();
    let enemy_cannot_suppress = env.enemy.flag(&qe, &["CannotBeSuppressed"]);
    let enemy_cannot_dodge = env.enemy.flag(&qe, &["CannotBeDodged"]);
    let enemy_reduce_dodge = env.enemy.sum(ModKind::Base, &qe, &["reduceEnemyDodge"]);

    // Spell suppression.
    let supp = env.override_num(&["SpellSuppressionChance"]).unwrap_or_else(|| env.sum(ModKind::Base, &["SpellSuppressionChance"]));
    let supp_cap = misc(env, "SuppressionChanceCap", 100.0);
    set_missing(env, "SpellSuppressionChance", f64::min(supp, supp_cap));
    let supp_effect = f64::max(misc(env, "SuppressionEffect", 40.0) + env.sum(ModKind::Base, &["SpellSuppressionEffect"]), 0.0);
    set_missing(env, "SpellSuppressionEffect", supp_effect);
    if env.output.get("EffectiveSpellSuppressionChance").is_none() {
        let mut eff = if enemy_cannot_suppress { 0.0 } else { env.output.num("SpellSuppressionChance") };
        let mut luck = 1.0;
        if env.mode_effective {
            luck = luck * (if env.flag(&["SpellSuppressionChanceIsLucky"]) { 2.0 } else { 1.0 }) / (if env.flag(&["SpellSuppressionChanceIsUnlucky"]) { 2.0 } else { 1.0 });
        }
        luck /= env.unlucky_worst_of;
        let mut guard = 0;
        while luck != 1.0 && guard < 64 {
            guard += 1;
            if luck > 1.0 {
                luck /= 2.0;
                eff = (1.0 - (1.0 - eff / 100.0).powi(2)) * 100.0;
            } else {
                luck *= 2.0;
                eff = eff / 100.0 * eff;
            }
        }
        env.out("EffectiveSpellSuppressionChance", eff);
    }

    // Dodge.
    if env.output.get("EffectiveAttackDodgeChance").is_none() {
        let attack = env.sum(ModKind::Base, &["AttackDodgeChance"]);
        let spell = env.sum(ModKind::Base, &["SpellDodgeChance"]);
        let attack_max = misc(env, "DodgeChanceCap", 75.0);
        let spell_max = env.override_num(&["SpellDodgeChanceMax"]).unwrap_or_else(|| env.sum(ModKind::Base, &["SpellDodgeChanceMax"]));
        env.out("AttackDodgeChance", f64::min(attack, attack_max));
        let mut ea = if enemy_cannot_dodge { 0.0 } else { f64::min(f64::max(attack - enemy_reduce_dodge, 0.0), attack_max) };
        env.out("SpellDodgeChance", f64::min(spell, spell_max));
        let mut es = if enemy_cannot_dodge { 0.0 } else { f64::min(f64::max(spell - enemy_reduce_dodge, 0.0), spell_max) };
        if env.mode_effective && env.flag(&["DodgeChanceIsUnlucky"]) {
            ea = ea / 100.0 * ea;
            es = es / 100.0 * es;
        }
        env.out("EffectiveAttackDodgeChance", ea);
        env.out("EffectiveSpellDodgeChance", es);
    }

    // Recoup.
    if env.output.get("anyRecoup").is_none() {
        let mut any = 0.0;
        for rt in ["Life", "Mana", "EnergyShield"] {
            let rate = env.output.get(&format!("{rt}RecoveryRateMod")).unwrap_or(1.0);
            for dt in std::iter::once("").chain(DMG_TYPES) {
                let recoup = env.sum(ModKind::Base, &[&format!("{dt}{rt}Recoup")]);
                let v = recoup * rate;
                env.out(&format!("{dt}{rt}Recoup"), v);
                any += v;
            }
        }
        for rt in ["Life", "Mana", "EnergyShield"] {
            if env.flag(&[&format!("No{rt}Regen")]) || env.flag(&[&format!("CannotGain{rt}")]) {
                continue;
            }
            let base = env.sum(ModKind::Base, &[&format!("PhysicalDamageMitigated{rt}PseudoRecoup")]);
            if base > 0.0 {
                let mut dur = env.sum(ModKind::Base, &[&format!("PhysicalDamageMitigated{rt}PseudoRecoupDuration")]);
                if dur == 0.0 {
                    dur = 4.0;
                }
                env.out(&format!("PhysicalDamageMitigated{rt}PseudoRecoupDuration"), dur);
                let regen = format!("{rt}Regen");
                let v = base * (1.0 + env.sum(ModKind::Inc, &[&regen]) / 100.0) * env.more(&[&regen]) * env.output.get(&format!("{rt}RecoveryRateMod")).unwrap_or(1.0);
                env.out(&format!("PhysicalDamageMitigated{rt}PseudoRecoup"), v);
                any += v;
            }
        }
        env.out("anyRecoup", any);
    }

    // Damage reduction caps and base reductions.
    let cap = misc(env, "DamageReductionCap", 90.0);
    let global_max = env.max(&["DamageReductionMax"]).unwrap_or(cap);
    set_missing(env, "DamageReductionMax", global_max);
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let key_max = format!("{dt}DamageReductionMax");
        if env.output.get(&key_max).is_none() {
            let type_max = f64::min(env.max(&[&key_max]).unwrap_or(cap), global_max);
            env.out(&key_max, type_max);
        }
        let type_max = env.output.num(&key_max);
        let key_base = format!("Base{dt}DamageReduction");
        if env.output.get(&key_base).is_none() {
            let own = format!("{dt}DamageReduction");
            let base = if is_ele(i) { env.sum(ModKind::Base, &[&own, "ElementalDamageReduction"]) } else { env.sum(ModKind::Base, &[&own]) };
            let g = f64::min(f64::min(f64::max(0.0, base), type_max), type_max);
            env.out(&key_base, g);
            let when_hit = g + env.sum(ModKind::Base, &[&format!("{dt}DamageReductionWhenHit")]);
            env.out(&format!("Base{dt}DamageReductionWhenHit"), f64::min(f64::min(when_hit, type_max), type_max));
        }
    }

    // Recovery on block / suppress.
    if env.output.get("LifeOnBlock").is_none() {
        let cannot = env.flag(&["CannotRecoverLifeOutsideLeech"]);
        let lob = if cannot { 0.0 } else { env.sum(ModKind::Base, &["LifeOnBlock"]) };
        let los = if cannot { 0.0 } else { env.sum(ModKind::Base, &["LifeOnSuppress"]) };
        env.out("LifeOnBlock", lob);
        env.out("LifeOnSuppress", los);
        for k in ["ManaOnBlock", "WardOnBlock", "EnergyShieldOnBlock", "EnergyShieldOnSpellBlock", "EnergyShieldOnSuppress"] {
            let v = env.sum(ModKind::Base, &[k]);
            env.out(k, v);
        }
    }

    // Avoidances.
    let avoid_cap = misc(env, "AvoidChanceCap", 75.0);
    let mut specific = false;
    for dt in DMG_TYPES {
        let k = format!("Avoid{dt}DamageChance");
        if env.output.get(&k).is_none() {
            let v = f64::min(env.sum(ModKind::Base, &[&k]), avoid_cap);
            env.out(&k, v);
        }
        if env.output.num(&k) > 0.0 {
            specific = true;
        }
    }
    if env.output.get("AvoidProjectilesChance").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["AvoidProjectilesChance"]), avoid_cap);
        env.out("AvoidProjectilesChance", v);
    }
    if env.output.get("AvoidAllDamageFromHitsChance").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["AvoidAllDamageFromHitsChance"]), avoid_cap);
        env.out("AvoidAllDamageFromHitsChance", v);
    }
    if env.output.get("ImpaleAvoidChance").is_none() {
        let v = if env.flag(&["ImpaleImmune"]) { 100.0 } else { f64::min(env.sum(ModKind::Base, &["AvoidImpale"]), 100.0) };
        env.out("ImpaleAvoidChance", v);
    }
    if env.output.get("CritExtraDamageReduction").is_none() {
        let v = f64::min(env.sum(ModKind::Base, &["ReduceCritExtraDamage"]), 100.0);
        env.out("CritExtraDamageReduction", v);
    }
    specific
}

/// Intermediate hit-mitigation outputs handed to the pool, EHP, max-hit and degen stages.
pub(super) struct HitMitigationState {
    pub(super) tc: TakenCtx,
    pub(super) shift: [[f64; 5]; 5],
    pub(super) dot_shift: [[f64; 5]; 5],
    pub(super) taken_dot_mult: [f64; 5],
    pub(super) taken_hit: [f64; 5],
    pub(super) enemy_damage_mult: [f64; 5],
    pub(super) total_enemy_damage_in: f64,
}

/// Chance-not-hit, enemy damage/crit, damage-taken-as shifts, taken multipliers, hit mitigation
/// per type, and stun threshold / chance (CalcDefence.lua).
// @spec CAP-08#6.5
#[allow(clippy::manual_clamp)]
pub(super) fn compute_hit_mitigation(
    env: &mut Env<'_>,
    config: &ConfigContext,
    misc: &Misc,
    cat: &str,
    dot: bool,
    specific_avoid: bool,
) -> HitMitigationState {
    let gm = |env: &Env<'_>, k: &str, d: f64| env.game.misc.get(k).copied().unwrap_or(d);
    let o = |env: &Env<'_>, k: &str| env.output.num(k);

    // Chance to not be hit.
    if !dot {
        let worst_of = env.unlucky_worst_of;
        let avoid_all = 1.0 - o(env, "AvoidAllDamageFromHitsChance") / 100.0;
        let avoid_proj = 1.0 - (if specific_avoid { 0.0 } else { o(env, "AvoidProjectilesChance") }) / 100.0;
        let attack_dodge = 1.0 - o(env, "EffectiveAttackDodgeChance") / 100.0;
        let spell_dodge = 1.0 - o(env, "EffectiveSpellDodgeChance") / 100.0;
        let melee = 100.0 - (1.0 - o(env, "MeleeEvadeChance") / 100.0) * attack_dodge * avoid_all * 100.0;
        let proj = 100.0 - (1.0 - o(env, "ProjectileEvadeChance") / 100.0) * attack_dodge * avoid_all * avoid_proj * 100.0;
        let spell = 100.0 - (1.0 - o(env, "SpellEvadeChance") / 100.0) * spell_dodge * avoid_all * 100.0;
        let spell_proj = 100.0 - (1.0 - o(env, "SpellProjectileEvadeChance") / 100.0) * spell_dodge * avoid_all * avoid_proj * 100.0;
        let untyped = 100.0 - avoid_all * 100.0;
        env.out("MeleeNotHitChance", melee);
        env.out("ProjectileNotHitChance", proj);
        env.out("SpellNotHitChance", spell);
        env.out("SpellProjectileNotHitChance", spell_proj);
        env.out("UntypedNotHitChance", untyped);
        env.out("AverageNotHitChance", (melee + proj + spell + spell_proj) / 4.0);
        let avg_evade = (o(env, "MeleeEvadeChance") + o(env, "ProjectileEvadeChance") + spell + spell_proj) / 4.0;
        env.out("AverageEvadeChance", avg_evade);
        let mut not_hit = o(env, &format!("{cat}NotHitChance"));
        let mut evade = env.output.get(&format!("{cat}EvadeChance")).unwrap_or(0.0);
        if worst_of > 1.0 {
            not_hit = not_hit / 100.0 * not_hit;
            evade = evade / 100.0 * evade;
            if worst_of == 4.0 {
                not_hit = not_hit / 100.0 * not_hit;
                evade = evade / 100.0 * evade;
            }
        }
        env.out("ConfiguredNotHitChance", not_hit);
        env.out("ConfiguredEvadeChance", evade);
    }

    // Enemy damage input and modifications.
    let q = env.q();
    let qe = env.qe();
    let enemy_mod = |names: &[&str]| -> f64 { (1.0 + env.enemy.sum(ModKind::Inc, &qe, names) / 100.0) * env.enemy.more(&qe, names) };
    let mut enemy_damage = [0.0f64; 5];
    let mut enemy_pen = [0.0f64; 5];
    let mut enemy_overwhelm = [0.0f64; 5];
    let mut enemy_damage_mult = [0.0f64; 5];
    let mut total_enemy_damage = 0.0;
    let mut total_enemy_damage_in = 0.0;
    let mut crit_chance_out = None;
    let mut crit_effect_out = None;
    if dot {
        for (i, dt) in DMG_TYPES.iter().enumerate() {
            let own = format!("{dt}Damage");
            enemy_damage_mult[i] = if is_ele(i) { enemy_mod(&["Damage", &own, "ElementalDamage"]) } else { enemy_mod(&["Damage", &own]) };
        }
    } else {
        let never = env.enemy.flag(&qe, &["NeverCrit"]);
        let always = env.enemy.flag(&qe, &["AlwaysCrit"]);
        let mut crit = if never {
            0.0
        } else if always {
            100.0
        } else {
            let base = env.player.override_val(&q, &["enemyCritChance"]).and_then(|v| v.as_f64()).or_else(|| enemy_input(env, config, "enemyCritChance")).unwrap_or(0.0);
            let inc = 1.0 + env.player.sum(ModKind::Inc, &q, &["EnemyCritChance"]) / 100.0 + env.enemy.sum(ModKind::Inc, &qe, &["CritChance"]) / 100.0;
            f64::max(f64::min(base * inc * (1.0 - env.output.num("ConfiguredEvadeChance") / 100.0), 100.0), 0.0)
        };
        if env.player.flag(&q, &["EnemyUnluckyCrit"]) {
            crit = crit / 100.0 * crit;
        }
        let crit_base = enemy_input(env, config, "enemyCritDamage").unwrap_or(0.0);
        let hit_q = QueryConfig { flags: ModFlags::HIT, ..qe };
        let crit_damage = f64::max((crit_base + env.enemy.sum(ModKind::Base, &qe, &["CritMultiplier"])) * (1.0 + env.enemy.sum(ModKind::Inc, &hit_q, &["CritMultiplier"]) / 100.0), 0.0);
        let crit_effect = 1.0 + crit / 100.0 * (crit_damage / 100.0) * (1.0 - env.output.num("CritExtraDamageReduction") / 100.0);
        crit_chance_out = Some(crit);
        crit_effect_out = Some(crit_effect);
        let enemy_cfg = QueryConfig { keyword_flags: KeywordFlags(!KeywordFlags::MATCH_ALL.0), ..qe };
        let mut conversion: [[Option<f64>; 5]; 5] = [[None; 5]; 5]; // [to][from]
        for (i, dt) in DMG_TYPES.iter().enumerate() {
            let own = format!("{dt}Damage");
            let mult = if is_ele(i) { enemy_mod(&["Damage", &own, "ElementalDamage"]) } else { enemy_mod(&["Damage", &own]) };
            let var_d = format!("enemy{dt}Damage");
            let var_p = format!("enemy{dt}Pen");
            let var_o = format!("enemy{dt}Overwhelm");
            let mut damage = tonum(config.input.get(&var_d)).or_else(|| enemy_damage_placeholder(env, config, &var_d)).unwrap_or(0.0);
            let pen = tonum(config.input.get(&var_p)).or_else(|| enemy_damage_placeholder(env, config, &var_p)).unwrap_or(0.0);
            // PoB reads the placeholder under the misspelt key `enemy<Type>enemyOverwhelm`.
            let mut overwhelm = tonum(config.input.get(&var_o)).or_else(|| tonum(config.placeholder.get(&format!("enemy{dt}enemyOverwhelm")))).unwrap_or(0.0);
            damage += (env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}Min")]) + env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}Max")])) / 2.0;
            let mut conversion_total = 0.0;
            if i == PHYSICAL {
                let mut skill = [0.0f64; 5];
                let mut conv = [0.0f64; 5];
                let (mut total, mut total_skill) = (0.0, 0.0);
                for (j, to) in DMG_TYPES.iter().enumerate() {
                    skill[j] = env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}DamageSkillConvertTo{to}")]);
                    conv[j] = env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}DamageConvertTo{to}")]);
                    total_skill += skill[j];
                    total += conv[j];
                }
                if total_skill > 100.0 {
                    let m = 100.0 / total_skill;
                    total_skill *= m;
                    total = 0.0;
                    for j in 0..5 {
                        skill[j] *= m;
                        conv[j] = 0.0;
                    }
                } else if total + total_skill > 100.0 {
                    let m = (100.0 - total_skill) / total;
                    total *= m;
                    for c in conv.iter_mut() {
                        *c *= m;
                    }
                }
                conversion_total = total + total_skill;
                for (j, to) in DMG_TYPES.iter().enumerate() {
                    let gain = (env.enemy.sum(ModKind::Base, &enemy_cfg, &[&format!("{dt}DamageGainAs{to}"), &format!("DamageGainAs{to}")]) + skill[j] + conv[j]) / 100.0;
                    if gain > 0.0 {
                        conversion[j][i] = Some(damage * gain);
                    }
                }
            }
            overwhelm += env.enemy.sum(ModKind::Base, &qe, &["PhysicalOverwhelm"]) + env.player.sum(ModKind::Base, &q, &["EnemyPhysicalOverwhelm"]);
            enemy_pen[i] = pen;
            enemy_damage_mult[i] = mult;
            enemy_overwhelm[i] = overwhelm;
            total_enemy_damage_in += damage;
            let mut out = damage * (1.0 - conversion_total / 100.0) * mult * crit_effect;
            for (from, d) in conversion[i].iter().enumerate() {
                if let Some(d) = d {
                    let from_dt = DMG_TYPES[from];
                    let mut names: Vec<String> = vec!["Damage".into(), own.clone(), format!("{from_dt}Damage")];
                    if is_ele(i) {
                        names.push("ElementalDamage".into());
                    }
                    if is_ele(from) {
                        names.push("ElementalDamage".into());
                    }
                    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                    out += d * enemy_mod(&refs) * crit_effect;
                }
            }
            enemy_damage[i] = out;
            total_enemy_damage += out;
        }
    }
    if let (Some(c), Some(e)) = (crit_chance_out, crit_effect_out) {
        env.out("EnemyCritChance", c);
        env.out("EnemyCritEffect", e);
    }
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        env.out(&format!("{dt}EnemyPen"), enemy_pen[i]);
        env.out(&format!("{dt}EnemyDamageMult"), enemy_damage_mult[i]);
        env.out(&format!("{dt}EnemyOverwhelm"), enemy_overwhelm[i]);
        env.out(&format!("{dt}EnemyDamage"), enemy_damage[i]);
    }
    env.out("totalEnemyDamage", total_enemy_damage);
    env.out("totalEnemyDamageIn", total_enemy_damage_in);

    // Damage taken as.
    let mut shift = [[0.0f64; 5]; 5];
    let mut dot_shift = [[0.0f64; 5]; 5];
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let (mut dest_total, mut dot_total) = (0.0, 0.0);
        for (j, dest) in DMG_TYPES.iter().enumerate() {
            if j == i {
                continue;
            }
            let own = format!("{dt}DamageTakenAs{dest}");
            let d = if is_ele(i) { env.sum(ModKind::Base, &[&own, &format!("ElementalDamageTakenAs{dest}")]) } else { env.sum(ModKind::Base, &[&own]) };
            dot_shift[i][j] = d;
            dot_total += d;
            let own_hit = format!("{dt}DamageFromHitsTakenAs{dest}");
            let h = if is_ele(i) { env.sum(ModKind::Base, &[&own_hit, &format!("ElementalDamageFromHitsTakenAs{dest}")]) } else { env.sum(ModKind::Base, &[&own_hit]) };
            shift[i][j] = d + h;
            dest_total += shift[i][j];
        }
        dot_shift[i][i] = f64::max(100.0 - dot_total, 0.0);
        shift[i][i] = f64::max(100.0 - dest_total, 0.0);
    }
    let mut taken_damage = [0.0f64; 5];
    for i in 0..5 {
        taken_damage[i] = enemy_damage[i] * shift[i][i] / 100.0;
    }
    for i in 0..5 {
        for j in 0..5 {
            if i != j {
                taken_damage[j] += enemy_damage[i] * shift[i][j] / 100.0;
            }
        }
    }
    let mut total_taken = 0.0;
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        env.out(&format!("{dt}TakenDamage"), taken_damage[i]);
        total_taken += taken_damage[i];
    }
    env.out("totalTakenDamage", total_taken);

    // Taken multipliers (hit, per hit source, reflect, DoT). PoB pins `AnyTakenReflect` to
    // false ("needs a rework").
    out_bool(env, "AnyTakenReflect", false);
    let mut taken_reflect = [0.0f64; 5];
    let mut taken_dot_mult = [0.0f64; 5];
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let dmg_taken = format!("{dt}DamageTaken");
        let mut base_inc = env.sum(ModKind::Inc, &["DamageTaken", &dmg_taken]);
        let mut base_more = env.more(&["DamageTaken", &dmg_taken]);
        if is_ele(i) {
            base_inc += env.sum(ModKind::Inc, &["ElementalDamageTaken"]);
            base_more *= env.more(&["ElementalDamageTaken"]);
        }
        {
            let wh = format!("{dt}DamageTakenWhenHit");
            let mut inc = base_inc + env.sum(ModKind::Inc, &["DamageTakenWhenHit", &wh]);
            let mut more = base_more * env.more(&["DamageTakenWhenHit", &wh]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalDamageTakenWhenHit"]);
                more *= env.more(&["ElementalDamageTakenWhenHit"]);
            }
            env.out(&format!("{dt}TakenHitMult"), f64::max((1.0 + inc / 100.0) * more, 0.0));
            for hit in ["Attack", "Spell"] {
                let k = format!("{hit}DamageTaken");
                let ti = inc + env.sum(ModKind::Inc, &[&k]);
                let tm = more * env.more(&[&k]);
                let v = f64::max((1.0 + ti / 100.0) * tm, 0.0);
                env.out(&format!("{hit}TakenHitMult"), v);
                env.out(&format!("{dt}{hit}TakenHitMult"), v);
            }
            let rk = format!("{dt}ReflectedDamageTaken");
            inc += env.sum(ModKind::Inc, &["ReflectedDamageTaken", &rk]);
            more *= env.more(&["ReflectedDamageTaken", &rk]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalReflectedDamageTaken"]);
                more *= env.more(&["ElementalReflectedDamageTaken"]);
            }
            taken_reflect[i] = f64::max((1.0 + inc / 100.0) * more, 0.0);
            env.out(&format!("{dt}TakenReflect"), taken_reflect[i]);
        }
        {
            let ot = format!("{dt}DamageTakenOverTime");
            let mut inc = base_inc + env.sum(ModKind::Inc, &["DamageTakenOverTime", &ot]);
            let mut more = base_more * env.more(&["DamageTakenOverTime", &ot]);
            if is_ele(i) {
                inc += env.sum(ModKind::Inc, &["ElementalDamageTakenOverTime"]);
                more *= env.more(&["ElementalDamageTakenOverTime"]);
            }
            let resist = if env.flag(&[&format!("SelfIgnore{dt}Resistance")]) { 0.0 } else { env.output.get(&format!("{dt}ResistOverTime")).unwrap_or_else(|| env.output.num(&format!("{dt}Resist"))) };
            let reduction = if env.flag(&[&format!("SelfIgnoreBase{dt}DamageReduction")]) { 0.0 } else { env.output.num(&format!("Base{dt}DamageReduction")) };
            taken_dot_mult[i] = f64::max((1.0 - resist / 100.0) * (1.0 - reduction / 100.0) * (1.0 + inc / 100.0) * more, 0.0);
            env.out(&format!("{dt}TakenDotMult"), taken_dot_mult[i]);
        }
    }

    // Hit mitigation per type.
    let enemy_impale_chance = {
        let qe = env.qe();
        let flags = if matches!(cat, "Melee" | "Projectile" | "Average") { ModFlags::ATTACK } else { ModFlags::NONE };
        let qi = QueryConfig { flags, keyword_flags: KeywordFlags::NONE, ..qe };
        env.enemy.sum(ModKind::Base, &qi, &["ImpaleChance"]) * (if cat == "Average" { 0.5 } else { 1.0 }) * (1.0 - env.output.num("ImpaleAvoidChance"))
    };
    let mut tc = TakenCtx { shift, armour_ratio: misc.armour_ratio, ..Default::default() };
    let mut total_taken_hit = 0.0;
    let mut taken_hit = [0.0f64; 5];
    let armour = o(env, "Armour");
    let armour_defense = o(env, "ArmourDefense");
    let evasion = o(env, "Evasion");
    let energy_shield = o(env, "EnergyShield");
    for (i, dt) in DMG_TYPES.iter().enumerate() {
        let resist = if env.flag(&[&format!("SelfIgnore{dt}Resistance")]) { 0.0 } else { env.output.get(&format!("{dt}ResistWhenHit")).unwrap_or_else(|| env.output.num(&format!("{dt}Resist"))) };
        let reduction = if env.flag(&[&format!("SelfIgnoreBase{dt}DamageReduction")]) {
            0.0
        } else {
            env.output.get(&format!("Base{dt}DamageReductionWhenHit")).unwrap_or_else(|| env.output.num(&format!("Base{dt}DamageReduction")))
        };
        let pen = if env.flag(&[&format!("SelfIgnore{dt}Resistance"), &format!("EnemyCannotPen{dt}Resistance")]) { 0.0 } else { enemy_pen[i] };
        let overwhelm = if env.flag(&[&format!("SelfIgnore{dt}DamageReduction")]) { 0.0 } else { enemy_overwhelm[i] };
        let damage = taken_damage[i];
        let mut impale = if enemy_impale_chance > 0.0 && i == PHYSICAL { damage * gm(env, "ImpaleStoredDamageBase", 0.1) } else { 0.0 };
        let mut armour_reduct = 0.0;
        let mut impale_armour_reduct = 0.0;
        let mut pct_armour = 0.0;
        if !env.flag(&[&format!("ArmourDoesNotApplyTo{dt}DamageTaken")]) {
            // `calcs.defence` adds `ArmourAppliesToPhysicalDamageTaken BASE 100`.
            pct_armour = env.sum(ModKind::Base, &[&format!("ArmourAppliesTo{dt}DamageTaken")]) + if i == PHYSICAL { 100.0 } else { 0.0 };
        }
        if is_ele(i) && !env.flag(&["ArmourDoesNotApplyToElementalDamageTaken"]) {
            pct_armour += env.sum(ModKind::Base, &["ArmourAppliesToElementalDamageTaken"]);
        }
        let mut applied = (armour * pct_armour / 100.0) * (1.0 + armour_defense);
        let pct_evasion = if !env.flag(&[&format!("EvasionDoesNotApplyTo{dt}DamageTaken")]) { env.sum(ModKind::Base, &[&format!("EvasionAppliesTo{dt}DamageTaken")]) } else { 0.0 };
        let pct_es = if !env.flag(&[&format!("EnergyShieldDoesNotApplyTo{dt}DamageTaken")]) { env.sum(ModKind::Base, &[&format!("EnergyShieldAppliesTo{dt}DamageTaken")]) } else { 0.0 };
        if pct_evasion > 0.0 {
            applied += f64::max(evasion * pct_evasion / 100.0, 0.0);
        }
        if pct_es > 0.0 {
            applied += f64::max(energy_shield * pct_es / 100.0, 0.0);
        }
        let res_mult = 1.0 - (if resist > 0.0 { f64::max(resist - pen, 0.0) } else { resist }) / 100.0;
        let mut flat = env.sum(ModKind::Base, &["DamageTaken", &format!("{dt}DamageTaken"), "DamageTakenWhenHit", &format!("{dt}DamageTakenWhenHit")]);
        match cat {
            "Melee" | "Projectile" => flat += env.sum(ModKind::Base, &["DamageTakenFromAttacks", &format!("{dt}DamageTakenFromAttacks"), &format!("{dt}DamageTakenFrom{cat}Attacks")]),
            "Spell" | "SpellProjectile" => flat += env.sum(ModKind::Base, &["DamageTakenFromSpells", &format!("{dt}DamageTakenFromSpells"), &format!("{dt}DamageTakenFromSpellProjectiles")]),
            "Average" => {
                flat += env.sum(ModKind::Base, &["DamageTakenFromAttacks", &format!("{dt}DamageTakenFromAttacks")]) / 2.0
                    + env.sum(ModKind::Base, &[&format!("{dt}DamageTakenFromProjectileAttacks")]) / 4.0
                    + env.sum(ModKind::Base, &["DamageTakenFromSpells", &format!("{dt}DamageTakenFromSpells")]) / 2.0
                    + env.sum(ModKind::Base, &["DamageTakenFromSpellProjectiles", &format!("{dt}DamageTakenFromSpellProjectiles")]) / 4.0
            }
            _ => {}
        }
        env.out(&format!("{dt}takenFlat"), flat);
        let dr_max = o(env, &format!("{dt}DamageReductionMax"));
        if applied > 0.0 {
            armour_reduct = f64::min(dr_max, armour_reduction(applied, damage, misc.armour_ratio));
            if impale > 0.0 {
                impale_armour_reduct = f64::min(dr_max, armour_reduction(applied, impale, misc.armour_ratio));
            }
        }
        let total_reduct = f64::min(dr_max, armour_reduct + reduction);
        let reduct_mult = 1.0 - f64::max(f64::min(dr_max, total_reduct - overwhelm), 0.0) / 100.0;
        env.out(&format!("{dt}DamageReduction"), 100.0 - reduct_mult * 100.0);
        if impale > 0.0 {
            impale = impale * res_mult * (1.0 - f64::max(f64::min(dr_max, f64::min(dr_max, impale_armour_reduct + reduction) - overwhelm), 0.0) / 100.0);
            impale = impale * enemy_impale_chance / 100.0 * 5.0 * taken_reflect[i];
        }
        let supp_chance = o(env, "EffectiveSpellSuppressionChance");
        let supp_effect = o(env, "SpellSuppressionEffect");
        let (taken_mult, supp_mult) = match cat {
            "Melee" | "Projectile" => (o(env, &format!("{dt}AttackTakenHitMult")), 1.0),
            "Spell" | "SpellProjectile" => (o(env, &format!("{dt}SpellTakenHitMult")), if supp_chance == 100.0 { 1.0 - supp_effect / 100.0 } else { 1.0 }),
            "Average" => ((o(env, &format!("{dt}SpellTakenHitMult")) + o(env, &format!("{dt}AttackTakenHitMult"))) / 2.0, if supp_chance == 100.0 { 1.0 - supp_effect / 100.0 / 2.0 } else { 1.0 }),
            _ => (o(env, &format!("{dt}TakenHitMult")), 1.0),
        };
        let deflect_multi = if o(env, "DeflectChance") == 100.0 { 1.0 - o(env, "DeflectEffect") / 100.0 } else { 1.0 };
        env.out(&format!("{dt}EffectiveAppliedArmour"), applied);
        env.out(&format!("{dt}ResistTakenHitMulti"), res_mult);
        let after = taken_mult * supp_mult * deflect_multi;
        env.out(&format!("{dt}AfterReductionTakenHitMulti"), after);
        let base_mult = res_mult * reduct_mult;
        env.out(&format!("{dt}BaseTakenHitMult"), base_mult * after);
        taken_hit[i] = f64::max(damage * base_mult + flat, 0.0) * after + impale;
        env.out(&format!("{dt}TakenHit"), taken_hit[i]);
        env.out(&format!("{dt}TakenHitMult"), if damage > 0.0 { taken_hit[i] / damage } else { 0.0 });
        total_taken_hit += taken_hit[i];
        tc.taken_flat[i] = flat;
        tc.effective_applied_armour[i] = applied;
        tc.flat_dr[i] = reduction;
        tc.overwhelm[i] = overwhelm;
        tc.dr_max[i] = dr_max;
        tc.resist_mult[i] = res_mult;
        tc.after_reduction[i] = after;
    }
    env.out("totalTakenHit", total_taken_hit);

    // Stun.
    {
        let mut base = if env.flag(&["StunThresholdBasedOnEnergyShieldInsteadOfLife"]) {
            o(env, "EnergyShield") * env.sum(ModKind::Base, &["StunThresholdEnergyShieldPercent"]) / 100.0
        } else if env.flag(&["StunThresholdBasedOnManaInsteadOfLife"]) {
            o(env, "Mana") * env.sum(ModKind::Base, &["StunThresholdManaPercent"]) / 100.0
        } else if env.flag(&["ChaosInoculation"]) {
            env.sum(ModKind::Base, &["Life"])
        } else {
            o(env, "Life")
        };
        if env.flag(&["AddESToStunThreshold"]) {
            base += o(env, "EnergyShield") * env.sum(ModKind::Base, &["ESToStunThresholdPercent"]) / 100.0;
        }
        let inc = 1.0 + env.sum(ModKind::Inc, &["StunThreshold"]) / 100.0;
        let more = env.more(&["StunThreshold"]);
        let threshold = (base + env.sum(ModKind::Base, &["StunThreshold"])) * inc * more;
        env.out("StunThreshold", threshold);
        let mut not_avoid = if env.flag(&["StunImmune"]) { 0.0 } else { 100.0 - f64::min(env.sum(ModKind::Base, &["AvoidStun"]), 100.0) };
        if o(env, "EnergyShield") > total_taken_hit && !env.flag(&["EnergyShieldProtectsMana"]) {
            not_avoid *= 0.5;
        }
        env.out("StunAvoidChance", 100.0 - not_avoid);
        if 100.0 - not_avoid >= 100.0 {
            env.out("StunDuration", 0.0);
            env.out("BlockDuration", 0.0);
        } else {
            let dur = 1.0 + env.sum(ModKind::Inc, &["StunDuration"]) / 100.0;
            let base_dur = gm(env, "StunBaseDuration", 0.35);
            let rec = 1.0 + env.sum(ModKind::Inc, &["StunRecovery"]) / 100.0;
            let rec_block = 1.0 + env.sum(ModKind::Inc, &["StunRecovery", "BlockRecovery"]) / 100.0;
            let tick = gm(env, "ServerTickRate", 1.0 / 0.033);
            env.out("StunDuration", libm::ceil(base_dur * dur / rec * tick) / tick);
            env.out("BlockDuration", libm::ceil(base_dur * dur / rec_block * tick) / tick);
        }
        let v = f64::min(env.sum(ModKind::Base, &["AvoidInterruptStun"]), 100.0);
        env.out("InterruptStunAvoidChance", v);
        let mut eff = total_taken_hit + taken_hit[PHYSICAL] * 0.25;
        if cat != "Average" {
            eff = eff * gm(env, "PhysicalStunMult", 1.0) * (1.0 + gm(env, "MeleeStunMult", 0.0) * 3.0) / 4.0;
        } else if cat != "Melee" {
            eff *= gm(env, "PhysicalStunMult", 1.0);
        }
        let base_chance = f64::min(gm(env, "StunBaseMult", 1.0) * eff / threshold, 100.0);
        let min_needed = gm(env, "MinStunChanceNeeded", 0.0);
        env.out("SelfStunChance", (if base_chance > min_needed { base_chance } else { 0.0 }) * not_avoid / 100.0);
    }

    HitMitigationState {
        tc,
        shift,
        dot_shift,
        taken_dot_mult,
        taken_hit,
        enemy_damage_mult,
        total_enemy_damage_in,
    }
}
