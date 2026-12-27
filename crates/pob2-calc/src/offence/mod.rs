//! CAP-08 player offence for one active skill (docs/specs/CAP-08 §6.3, §6.9): a port of the PoE2
//! `calcs.offence` hit path — base damage (weapon or skill level row plus added damage scaled by
//! `AddedDamage`), the skill-then-global conversion table with whole-percent destinations and
//! gained-as-extra, per-type INC / MORE, crit chance (permyriad rounding) and multiplier,
//! accuracy vs enemy evasion, attack / cast rate with action speed, repeats and the
//! tick-rounded cooldown, enemy resistance / penetration / armour / DamageTaken, culling,
//! dual-wield hand passes and their combination, and the DoT / combined DPS roll-up. Ailments
//! live in [`crate::ailments`].
//!
//! Every number comes from the skill ModDB (CAP-06) layered over the player ModDB, the enemy
//! ModDB and the Data Pack; no skill or build is named. Skill-specific Lua hooks
//! (`preDamageFunc`, …) run only when registered natively in [`crate::hooks`]; an unregistered
//! hook, or one of the rarely used mechanics listed in [`UNMODELLED_FLAGS`], leaves a
//! `calc.unsupported_hook` warning on the result.

/// Bind `$q` to the [`pob2_mods::QueryConfig`] of a [`crate::skills::SkillCfg`] with the given actors,
/// using stack buffers for `gem_tags` / `base_flags` (`<= 24` entries, zero heap allocation).
macro_rules! bind_q {
    ($q:ident = $cfg:expr, $actors:expr) => {
        let __c: &crate::skills::SkillCfg = $cfg;
        let mut __tbuf = [""; 24];
        let __tvec: Vec<&str>;
        let __tags: &[&str] = if __c.gem_tags.len() <= __tbuf.len() {
            for (__i, __s) in __c.gem_tags.iter().enumerate() {
                __tbuf[__i] = __s.as_str();
            }
            &__tbuf[..__c.gem_tags.len()]
        } else {
            __tvec = __c.gem_tags.iter().map(String::as_str).collect();
            &__tvec
        };
        let mut __bbuf = [""; 24];
        let __bvec: Vec<&str>;
        let __bf: &[&str] = if __c.base_flags.len() <= __bbuf.len() {
            for (__i, __s) in __c.base_flags.iter().enumerate() {
                __bbuf[__i] = __s.as_str();
            }
            &__bbuf[..__c.base_flags.len()]
        } else {
            __bvec = __c.base_flags.iter().map(String::as_str).collect();
            &__bvec
        };
        let __gem = __c.gem_name.as_deref().map(|n| pob2_mods::GemInfo { name: n, tags: __tags, corrupted: __c.gem_corrupted, base_flags: Some(__bf) });
        let mut $q = pob2_mods::QueryConfig::new().with_flags(__c.flags).with_keywords(__c.keyword_flags);
        $q.skill_name = Some(&__c.skill_name);
        $q.summon_skill_name = __c.summon_skill_name.as_deref();
        $q.skill_id = Some(&__c.skill_id);
        $q.skill_types = &__c.skill_types;
        $q.skill_gem = __gem.as_ref();
        $q.base_flags = __bf;
        $q.skill_part = __c.skill_part;
        $q.slot_name = __c.slot_name.as_deref();
        $q.skill_cond = Some(&__c.skill_cond);
        $q.skill_dist = __c.skill_dist;
        $q.gem_game_ids = __c.gem_game_ids.as_deref();
        $q.actors = $actors;
        #[allow(unused_mut)]
        let mut $q = $q;
    };
}
pub(crate) use bind_q;

mod ailments;
mod conversions;
mod crit_hit;
mod damage;
mod mitigation;
mod speed_dps;
mod state;
#[cfg(test)]
mod tests;

pub use ailments::dot_keyword;
pub use crit_hit::{enemy_stun_duration, floor4, hit_chance, set_enemy_stun_duration, StunDurationInputs};
pub use damage::{conversion_table, scale_conversion, ConversionTable};
pub use mitigation::{armour_reduction_f, calc_hit_resist};
pub use speed_dps::{gem_level_quality, skill_cooldown};
pub use state::{Off, OffenceResult, Pass};

use std::collections::BTreeMap;
use std::sync::OnceLock;

use pob2_data::Diagnostic;
use pob2_mods::{Mod, ModFlags, ModKind, ModValue, ReadTrace, StatGroup};

use ailments::dot_and_combined;
use conversions::{apply_offence_conversions, projectile_speed_to_damage};
use crit_hit::hit_and_speed;
use damage::{corpse_explosion, damage};
use mitigation::{cooldown, durations, minion_and_totem_stats, random_gains, seals};
use speed_dps::{base_mod_flags, costs, crossbow_ammo_stats, projectile_count, repeats, run_hooks};

use crate::config::ConfigContext;
use crate::gem::SkillCatalog;
use crate::perform::{Env, Output};
use crate::skills::{ActiveSkill, SkillCfg};
use crate::CAP08;

/// Mod name for increased frequency of a skill's own repeated hits (its `hitTimeOverride`).
pub(crate) const HIT_FREQUENCY: &str = "HitFrequency";

/// Damage types in conversion order (`dmgTypeList`).
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];

/// `isElemental[type]`.
pub fn is_elemental(t: &str) -> bool {
    matches!(t, "Lightning" | "Cold" | "Fire")
}

/// Skill-mod flags whose CalcOffence branch is PoE1-legacy/party-only and not applicable in PoE2
/// (0 PoE2-active flags remain unmodelled; every active PoE2 flag is natively ported).
pub const UNMODELLED_FLAGS: &[&str] = &[
    "CritChanceIncreasedBySpellSuppressChance",
    "HasTrauma",
    "MainHandCritIsEqualToPartyMember",
];

/// Lua `a or b` on an optional output value.
fn or0(v: Option<f64>) -> f64 {
    v.unwrap_or(0.0)
}

/// `calcAreaMod`-free owned query cfg: a [`SkillCfg`] whose flags / conditions offence edits.
pub type OCfg = SkillCfg;

fn weapon_source(env: &Env<'_>, slot: &str, class_id: Option<u32>) -> Option<BTreeMap<String, f64>> {
    if let Some(aw) = &env.actor_weapons {
        return if slot == "Weapon 1" { aw.data1.clone() } else { None };
    }
    let item = env.item(slot);
    match item.and_then(|s| s.item.weapon_data.as_ref()) {
        Some(w) => {
            let mut m: BTreeMap<String, f64> = w.damage.clone();
            m.insert("AttackRate".into(), w.attack_rate);
            m.insert("CritChance".into(), w.crit_chance);
            m.insert("AttackSpeedInc".into(), w.attack_speed_inc);
            m.insert("Range".into(), w.range);
            Some(m)
        }
        None if slot == "Weapon 1" => {
            let u = env.game.combat.unarmed.get(&class_id.unwrap_or(0).to_string()).copied().unwrap_or_default();
            let mut m = BTreeMap::new();
            m.insert("AttackRate".into(), u.attack_rate);
            m.insert("CritChance".into(), u.crit_chance);
            m.insert("PhysicalMin".into(), u.physical_min);
            m.insert("PhysicalMax".into(), u.physical_max);
            Some(m)
        }
        None => None,
    }
}

/// `-- set flask scaling` of `calcs.offence`: `LifeFlaskRecovery` (largest Life flask total)
/// and `<Life|Mana>Flask<1|2>MaxCharges` from the item multipliers of the active flasks; a key
/// PoB leaves nil (no such flask) stays absent.
fn flask_scaling(off: &mut Off<'_, '_>) {
    for k in ["LifeFlaskRecovery", "LifeFlask1MaxCharges", "LifeFlask2MaxCharges", "ManaFlask1MaxCharges", "ManaFlask2MaxCharges"] {
        if let Some(v) = off.env.equipment.multipliers.get(k) {
            off.o[0].set(k, *v);
        }
    }
}

/// `SpiritReservedMod` of a reserving skill (`HasReservation`, not `ReservationBecomesCost`):
/// `mod(SpiritReserved, Reserved) × floor(mod(ReservationMultiplier), 4) / max(0,
/// mod(SpiritReservationEfficiency, ReservationEfficiency))`, 0 unless both the multiplier and
/// the reserved mod are positive; `CurseEffectMod = mod(CurseEffect)` of a curse skill.
fn reserved_and_curse_mods(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.has_type("HasReservation") && !off.has_type("ReservationBecomesCost") {
        let mult = off.calc_mod(scfg, &["ReservationMultiplier"]);
        let reserved = off.calc_mod(scfg, &["SpiritReserved", "Reserved"]);
        let mut v = 0.0;
        if mult > 0.0 && reserved > 0.0 {
            let eff = f64::max(0.0, off.calc_mod(scfg, &["SpiritReservationEfficiency", "ReservationEfficiency"]));
            v = reserved * pob2_mods::round::floor_to(mult, 4) / eff;
        }
        off.o[0].set("SpiritReservedMod", v);
    }
    if off.has_type("AppliesCurse") {
        let v = off.calc_mod(scfg, &["CurseEffect"]);
        off.o[0].set("CurseEffectMod", v);
    }
}

/// Port of `calcs.offence(env, env.player, mainSkill)` for one active skill.
pub fn offence<'a>(env: &Env<'a>, config: &ConfigContext, cat: &SkillCatalog, skill: &mut ActiveSkill<'a>, class_id: Option<u32>) -> OffenceResult {
    offence_on(env, config, cat, skill, class_id, Output::default())
}

/// `calcs.offence` run on an actor `output` table that already holds `prior` (not cleared
/// first), as `calcFullDPS` does for a minion's Infernal Legion derived actor: the top-level
/// fields PoB2 only computes when absent (`if not output.CritEffect`) keep their prior values.
pub fn offence_on<'a>(env: &Env<'a>, config: &ConfigContext, cat: &SkillCatalog, skill: &mut ActiveSkill<'a>, class_id: Option<u32>, prior: Output) -> OffenceResult {
    offence_on_ex(env, config, cat, skill, class_id, prior, false)
}

/// [`offence_on`] with `skip_display` for `offence_defence` sweeps.
pub(crate) fn offence_on_ex<'a>(env: &Env<'a>, config: &ConfigContext, cat: &SkillCatalog, skill: &mut ActiveSkill<'a>, class_id: Option<u32>, prior: Output, skip_display: bool) -> OffenceResult {
    let (flags, data) = if skip_display {
        (std::mem::take(&mut skill.skill_flags), std::mem::take(&mut skill.skill_data))
    } else {
        (skill.skill_flags.clone(), skill.skill_data.clone())
    };
    let mut off = Off {
        env,
        config,
        cat,
        skill,
        flags,
        data,
        o: [prior, Output::default(), Output::default()],
        passes: Vec::new(),
        conv: ConversionTable::default(),
        gain: [[0.0; 5]; 5],
        can_deal: [true; 5],
        is_attack: false,
        quantity: 1.0,
        debuff_duration_mult: 1.0,
        diags: Vec::new(),
        skip_display,
    };
    if off.sd_true("showAverage") {
        off.flags.insert("showAverage".into());
    } else {
        off.flags.insert("notAverage".into());
    }
    if off.flag("disable") || off.skill.disabled.is_some() {
        off.o[0].set("CombinedDPS", 0.0);
        return finish(off);
    }
    run(&mut off, class_id);
    finish(off)
}

/// Package the offence state.
fn finish(off: Off<'_, '_>) -> OffenceResult {
    let [output, mh, oh] = off.o;
    let has_mh = off.passes.iter().any(|p| p.idx == 1);
    let has_oh = off.passes.iter().any(|p| p.idx == 2);
    OffenceResult { output, main_hand: has_mh.then_some(mh), off_hand: has_oh.then_some(oh), skill_flags: off.flags, diagnostics: off.diags }
}

/// The body of `calcs.offence` after the disabled check.
fn run(off: &mut Off<'_, '_>, class_id: Option<u32>) {
    let env = off.env;
    if !off.skip_display {
        let scfg = off.skill_cfg();
        let abp = {
            let base = off.sum(ModKind::Base, &scfg, &["ArmourBreakPerHit"]);
            if base != 0.0 {
                base * off.calc_mod(&scfg, &["ArmourBreakPerHit"])
            } else {
                0.0
            }
        };
        off.o[0].set("ArmourBreakPerHit", abp);
    }
    if !off.skill.hooks.is_empty() {
        for h in off.skill.hooks.clone() {
            if matches!(crate::hooks::kind(&h), "initialFunc" | "preSkillTypeFunc" | "preDamageFunc" | "preDotFunc") && !off.cat.hook_implemented(&h) {
                off.unsupported(&h, "skill-specific Lua hook is not ported; outputs that depend on it may differ");
            }
        }
    }
    let triggered = off.sd_true("triggered");
    off.skill.cfg.skill_cond.insert("SkillIsTriggered".into(), triggered);
    if triggered {
        off.flags.insert("triggered".into());
    }
    let focused = off.sd_true("chanceToTriggerOnFocus");
    off.skill.cfg.skill_cond.insert("SkillIsFocused".into(), focused);
    if focused {
        off.flags.insert("focused".into());
    }
    let scfg = off.skill_cfg();
    // SkillData updates.
    {
        bind_q!(q = &scfg, Off::actors(env));
        for v in off.skill.skill_mod_db.list(&q, &["SkillData"]) {
            if let ModValue::List(pob2_mods::ListPayload::Custom(t)) = &v {
                let key = t.get("key").and_then(|k| k.as_str()).map(str::to_string);
                let val = match t.get("value") {
                    Some(pob2_mods::lit::Lit::Num(n)) => Some(*n),
                    Some(pob2_mods::lit::Lit::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
                    _ => None,
                };
                if let (Some(k), Some(n)) = (key.clone(), val) {
                    let merge_max = t.get("merge").and_then(|m| m.as_str()) == Some("MAX");
                    let cur = off.data.get(&k).copied();
                    off.data.insert(k, if merge_max { f64::max(n, cur.unwrap_or(0.0)) } else { n });
                } else if let (Some(k), Some(text)) = (key, crate::skills::payload_str(&v, "value")) {
                    off.skill.skill_data_str.insert(k, text);
                }
            }
        }
    }
    // Non-damaging skills (pure minion summons, curses, offerings, auras/buffs with no hit, dot,
    // attack, damage, corpse-explosion, decay, or hooks) always yield `CombinedDPS = TotalDPS =
    // TotalDot = 0.0` and `CullMultiplier = 1.0` unless culling/decay/ground-dot modifiers are
    // present; short-circuit when `skip_display` is set.
    static SHORT_CIRCUIT_GROUP: OnceLock<StatGroup> = OnceLock::new();
    let sc_group = SHORT_CIRCUIT_GROUP.get_or_init(|| {
        StatGroup::from_names([
            "CanCull",
            "CritCanCull",
            "CullPercent",
            "CriticalCullPercent",
            "Decay",
            "dotIsBurningGround",
            "dotIsCausticGround",
            "dotIsCorruptingBlood",
        ])
    });
    let no_special = if ReadTrace::is_recording() {
        !off.flag_nil(&["CanCull", "CritCanCull", "dotIsBurningGround", "dotIsCausticGround", "dotIsCorruptingBlood"])
            && off.override_nil(&["CullPercent", "CriticalCullPercent"]).is_none()
            && off.sum(ModKind::Base, &scfg, &["Decay"]) == 0.0
    } else {
        !off.skill.skill_mod_db.has_any_in_group(sc_group)
    };
    let no_dot_data = crate::stat_keys::DMG_DOT.iter().all(|k| off.sd(k).unwrap_or(0.0) == 0.0 && off.o[0].get(k).unwrap_or(0.0) == 0.0);
    if off.skip_display
        && !off.flag("hit")
        && !off.flag("dot")
        && !off.flag("attack")
        && !off.flag("damage")
        && !off.sd_true("corpseExplosionDamage")
        && !off.sd_true("showAverage")
        && off.skill.hooks.is_empty()
        && no_dot_data
        && no_special
    {
        off.o[0].set("CombinedDPS", 0.0);
        off.o[0].set("TotalDPS", 0.0);
        off.o[0].set("TotalDot", 0.0);
        off.o[0].set("CullMultiplier", 1.0);
        return;
    }
    if !off.skip_display {
        for f in UNMODELLED_FLAGS {
            if off.flag_nil(&[f]) {
                off.unsupported(f, "CalcOffence branch for this modifier is not ported");
            }
        }
    }
    apply_offence_conversions(off);
    projectile_speed_to_damage(off);
    if !off.skip_display {
        off.o[0].set("ActiveTrapLimit", off.sum(ModKind::Base, &scfg, &["ActiveTrapLimit"]));
        off.o[0].set("ActiveMineLimit", off.sum(ModKind::Base, &scfg, &["ActiveMineLimit"]));
        flask_scaling(off);
        reserved_and_curse_mods(off, &scfg);
    }

    repeats(off, &scfg);
    if off.flag("bothWeaponAttack") && off.sd_true("doubleHitsWhenDualWielding") {
        off.new_mod(Mod::num("DPS", ModKind::More, 100.0), "Hits with both weapons");
    }
    crossbow_ammo_stats(off);
    seals(off, &scfg);
    random_gains(off, &scfg);
    off.is_attack = off.flag("attack");

    // Skill duration and cooldown.
    if env.mode_effective {
        let m = off.ecalc_mod(Some(&scfg), &["BuffExpireFaster"]);
        off.debuff_duration_mult = 1.0 / f64::max(off.misc("BuffExpirationSlowCap"), m);
    }
    minion_and_totem_stats(off, &scfg);
    durations(off, &scfg);
    cooldown(off, &scfg);
    costs(off, &scfg);
    projectile_count(off, &scfg);
    crate::mechanics::chains_and_area::chains(off, &scfg);
    crate::mechanics::chains_and_area::area_of_effect(off, &scfg);
    // Each thrown grenade explodes in its own area, so several can hit the same target. PoB2 counts one.
    if !off.env.game.pob_model && off.has_type("Grenade") && off.flag("area") {
        let proj = off.o[0].get("ProjectileCount").unwrap_or(1.0);
        if proj > 1.0 {
            let aoe_radius_m = off.o[0].get("AreaOfEffectRadiusMetres").unwrap_or(2.2).max(0.5);
            let extra = (proj - 1.0) * crate::geometry::overlap_chance(aoe_radius_m, crate::geometry::TARGET_RADIUS_M, crate::geometry::EXPLOSION_SCATTER_M);
            off.new_mod(Mod::num("DPS", ModKind::More, extra * 100.0), "Grenade Projectile Overlap (estimate)");
            let msg = format!("DPS assumes {:.2} of {proj} grenades hit the target: an estimate from the area of effect, the game data does not say", 1.0 + extra);
            off.diags.push(Diagnostic::info("calc.grenade_overlap_estimate", CAP08, off.skill.effect.id.clone(), msg));
        }
    }
    crate::mechanics::skill_pre_damage(off, &scfg);
    run_hooks(off, "preDamageFunc");
    corpse_explosion(off);

    // Damage-type availability and conversion (single hoisted `bind_q!` for all 55 queries).
    const DEAL_NO_KEYS: [&str; 5] = ["DealNoPhysical", "DealNoLightning", "DealNoCold", "DealNoFire", "DealNoChaos"];
    const SKILL_CONV_KEYS: [[&[&str]; 5]; 5] = [
        [&["SkillDamageConvertToPhysical", "SkillPhysicalDamageConvertToPhysical"], &["SkillDamageConvertToLightning", "SkillPhysicalDamageConvertToLightning"], &["SkillDamageConvertToCold", "SkillPhysicalDamageConvertToCold"], &["SkillDamageConvertToFire", "SkillPhysicalDamageConvertToFire"], &["SkillDamageConvertToChaos", "SkillPhysicalDamageConvertToChaos"]],
        [&["SkillDamageConvertToPhysical", "SkillLightningDamageConvertToPhysical"], &["SkillDamageConvertToLightning", "SkillLightningDamageConvertToLightning"], &["SkillDamageConvertToCold", "SkillLightningDamageConvertToCold"], &["SkillDamageConvertToFire", "SkillLightningDamageConvertToFire"], &["SkillDamageConvertToChaos", "SkillLightningDamageConvertToChaos"]],
        [&["SkillDamageConvertToPhysical", "SkillColdDamageConvertToPhysical"], &["SkillDamageConvertToLightning", "SkillColdDamageConvertToLightning"], &["SkillDamageConvertToCold", "SkillColdDamageConvertToCold"], &["SkillDamageConvertToFire", "SkillColdDamageConvertToFire"], &["SkillDamageConvertToChaos", "SkillColdDamageConvertToChaos"]],
        [&["SkillDamageConvertToPhysical", "SkillFireDamageConvertToPhysical"], &["SkillDamageConvertToLightning", "SkillFireDamageConvertToLightning"], &["SkillDamageConvertToCold", "SkillFireDamageConvertToCold"], &["SkillDamageConvertToFire", "SkillFireDamageConvertToFire"], &["SkillDamageConvertToChaos", "SkillFireDamageConvertToChaos"]],
        [&["SkillDamageConvertToPhysical", "SkillChaosDamageConvertToPhysical"], &["SkillDamageConvertToLightning", "SkillChaosDamageConvertToLightning"], &["SkillDamageConvertToCold", "SkillChaosDamageConvertToCold"], &["SkillDamageConvertToFire", "SkillChaosDamageConvertToFire"], &["SkillDamageConvertToChaos", "SkillChaosDamageConvertToChaos"]],
    ];
    const GLOBAL_CONV_KEYS: [[&[&str]; 5]; 5] = [
        [
            &["DamageConvertToPhysical", "PhysicalDamageConvertToPhysical", "NonChaosDamageConvertToPhysical"],
            &["DamageConvertToLightning", "PhysicalDamageConvertToLightning", "NonChaosDamageConvertToLightning"],
            &["DamageConvertToCold", "PhysicalDamageConvertToCold", "NonChaosDamageConvertToCold"],
            &["DamageConvertToFire", "PhysicalDamageConvertToFire", "NonChaosDamageConvertToFire"],
            &["DamageConvertToChaos", "PhysicalDamageConvertToChaos", "NonChaosDamageConvertToChaos"],
        ],
        [
            &["DamageConvertToPhysical", "LightningDamageConvertToPhysical", "ElementalDamageConvertToPhysical", "NonChaosDamageConvertToPhysical"],
            &["DamageConvertToLightning", "LightningDamageConvertToLightning", "ElementalDamageConvertToLightning", "NonChaosDamageConvertToLightning"],
            &["DamageConvertToCold", "LightningDamageConvertToCold", "ElementalDamageConvertToCold", "NonChaosDamageConvertToCold"],
            &["DamageConvertToFire", "LightningDamageConvertToFire", "ElementalDamageConvertToFire", "NonChaosDamageConvertToFire"],
            &["DamageConvertToChaos", "LightningDamageConvertToChaos", "ElementalDamageConvertToChaos", "NonChaosDamageConvertToChaos"],
        ],
        [
            &["DamageConvertToPhysical", "ColdDamageConvertToPhysical", "ElementalDamageConvertToPhysical", "NonChaosDamageConvertToPhysical"],
            &["DamageConvertToLightning", "ColdDamageConvertToLightning", "ElementalDamageConvertToLightning", "NonChaosDamageConvertToLightning"],
            &["DamageConvertToCold", "ColdDamageConvertToCold", "ElementalDamageConvertToCold", "NonChaosDamageConvertToCold"],
            &["DamageConvertToFire", "ColdDamageConvertToFire", "ElementalDamageConvertToFire", "NonChaosDamageConvertToFire"],
            &["DamageConvertToChaos", "ColdDamageConvertToChaos", "ElementalDamageConvertToChaos", "NonChaosDamageConvertToChaos"],
        ],
        [
            &["DamageConvertToPhysical", "FireDamageConvertToPhysical", "ElementalDamageConvertToPhysical", "NonChaosDamageConvertToPhysical"],
            &["DamageConvertToLightning", "FireDamageConvertToLightning", "ElementalDamageConvertToLightning", "NonChaosDamageConvertToLightning"],
            &["DamageConvertToCold", "FireDamageConvertToCold", "ElementalDamageConvertToCold", "NonChaosDamageConvertToCold"],
            &["DamageConvertToFire", "FireDamageConvertToFire", "ElementalDamageConvertToFire", "NonChaosDamageConvertToFire"],
            &["DamageConvertToChaos", "FireDamageConvertToChaos", "ElementalDamageConvertToChaos", "NonChaosDamageConvertToChaos"],
        ],
        [
            &["DamageConvertToPhysical", "ChaosDamageConvertToPhysical"],
            &["DamageConvertToLightning", "ChaosDamageConvertToLightning"],
            &["DamageConvertToCold", "ChaosDamageConvertToCold"],
            &["DamageConvertToFire", "ChaosDamageConvertToFire"],
            &["DamageConvertToChaos", "ChaosDamageConvertToChaos"],
        ],
    ];
    static DEAL_NO_GROUP: OnceLock<StatGroup> = OnceLock::new();
    static SKILL_CONV_GROUP: OnceLock<StatGroup> = OnceLock::new();
    static GLOBAL_CONV_GROUP: OnceLock<StatGroup> = OnceLock::new();
    let deal_no_group = DEAL_NO_GROUP.get_or_init(|| StatGroup::from_names(DEAL_NO_KEYS.iter().copied().chain(std::iter::once("DealNoDamage"))));
    let skill_conv_group = SKILL_CONV_GROUP.get_or_init(|| StatGroup::from_names(SKILL_CONV_KEYS.iter().flat_map(|r| r.iter().flat_map(|s| s.iter().copied()))));
    let global_conv_group = GLOBAL_CONV_GROUP.get_or_init(|| StatGroup::from_names(GLOBAL_CONV_KEYS.iter().flat_map(|r| r.iter().flat_map(|s| s.iter().copied()))));

    let recording = ReadTrace::is_recording();
    let sdb = &off.skill.skill_mod_db;
    let check_deal_no = recording || sdb.has_any_in_group(deal_no_group);
    let check_skill_conv = recording || sdb.has_any_in_group(skill_conv_group);
    let check_global_conv = recording || sdb.has_any_in_group(global_conv_group);
    if !check_deal_no && !check_skill_conv && !check_global_conv {
        off.can_deal = [true; 5];
        off.conv = ConversionTable { conv: [[0.0; 5]; 5], mult: [1.0; 5] };
    } else {
        let mut skill_conv = [[0.0; 5]; 5];
        let mut global_conv = [[0.0; 5]; 5];
        {
            bind_q!(sq = &scfg, Off::actors(env));
            let sdb = &off.skill.skill_mod_db;
            if check_deal_no {
                for (i, &k) in DEAL_NO_KEYS.iter().enumerate() {
                    off.can_deal[i] = !sdb.flag(&sq, &[k, "DealNoDamage"]);
                }
            } else {
                off.can_deal = [true; 5];
            }
            if check_skill_conv {
                for f in 0..5 {
                    for t in 0..5 {
                        skill_conv[f][t] = sdb.sum(ModKind::Base, &sq, SKILL_CONV_KEYS[f][t]);
                    }
                }
            }
            if check_global_conv {
                for f in 0..5 {
                    for t in 0..5 {
                        global_conv[f][t] = sdb.sum(ModKind::Base, &sq, GLOBAL_CONV_KEYS[f][t]);
                    }
                }
            }
        }
        off.conv = if check_skill_conv || check_global_conv {
            conversion_table(&skill_conv, &global_conv)
        } else {
            ConversionTable { conv: [[0.0; 5]; 5], mult: [1.0; 5] }
        };
    }

    // Passes.
    let is_attack = off.is_attack;
    if is_attack {
        let crit_override = off.override_q(&scfg, &["WeaponBaseCritChance"]);
        for (flag, slot, idx, label, cond) in [("weapon1Attack", "Weapon 1", 1usize, "Main Hand", "MainHandAttack"), ("weapon2Attack", "Weapon 2", 2usize, "Off Hand", "OffHandAttack")] {
            if !off.flag(flag) {
                continue;
            }
            let mut source = weapon_source(env, slot, class_id).unwrap_or_default();
            if idx == 1 && off.flag("replaceUnarmed") {
                source = BTreeMap::from([("AttackRate".into(), 1000.0 / off.sd("attackTime").unwrap_or(f64::NAN))]);
            } else if off.flag("unarmed") {
                let u = env.game.combat.unarmed.get(&class_id.unwrap_or(0).to_string()).copied().unwrap_or_default();
                source = BTreeMap::from([("AttackRate".into(), u.attack_rate), ("CritChance".into(), u.crit_chance), ("PhysicalMin".into(), u.physical_min), ("PhysicalMax".into(), u.physical_max)]);
            }
            let has_type = match &env.actor_weapons {
                Some(aw) => slot == "Weapon 1" && aw.data1.is_some(),
                None => env.item(slot).and_then(|s| s.item.weapon_data.as_ref()).is_some(),
            };
            if let (Some(c), true) = (crit_override, has_type) {
                source.insert("CritChance".into(), c);
            }
            if let Some(c) = off.sd("CritChance") {
                source.insert("CritChance".into(), c);
            }
            if idx == 2 {
                for t in ["Physical", "Fire", "Cold"] {
                    if let (Some(mn), Some(mx)) = (off.sd(&format!("setOffHand{t}Min")), off.sd(&format!("setOffHand{t}Max"))) {
                        source.insert(format!("{t}Min"), mn);
                        source.insert(format!("{t}Max"), mx);
                    }
                }
                if let Some(at) = off.sd("attackTime") {
                    source.insert("AttackRate".into(), 1000.0 / at);
                }
            }
            let mut cfg = scfg.clone();
            cfg.skill_cond.insert(cond.into(), true);
            let wf = if idx == 1 { off.skill.weapon1_flags } else { off.skill.weapon2_flags };
            cfg.flags = (cfg.flags & ModFlags(!ModFlags::WEAPON_MASK.0 & !ModFlags::WEAPON.0 & !ModFlags::UNARMED.0)) | base_mod_flags(off) | wf;
            off.passes.push(Pass { label, idx, cfg, source });
        }
    } else {
        let source = off.data.clone();
        off.passes.push(Pass { label: "Skill", idx: 0, cfg: scfg, source });
    }

    hit_and_speed(off);
    damage(off);
    crate::ailments::ailments(off);
    dot_and_combined(off);
}
