//! Attributes, weapon & combat conditions, and equipment/gem stat requirements.

use pob2_data::Diagnostic;
use pob2_mods::round::round0;
use pob2_mods::{Lit, Mod, ModKind};

use super::init::{mult, sourced};
use super::{ActorWeapons, Env};
use crate::constants::GameData;
use crate::stat_keys::with_concat;
use crate::CAP08;

// @spec CAP-08#6.2, CAP-08#6.9
pub fn calculate_attributes(env: &mut Env<'_>) {
    for _ in 0..2 {
        for stat in ["Str", "Dex", "Int"] {
            let v = f64::max(round0(env.val(stat)), 0.0);
            env.out(stat, v);
        }
        let (s, d, i) = (env.output.num("Str"), env.output.num("Dex"), env.output.num("Int"));
        let mut sorted = [s, d, i];
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        env.out("LowestAttribute", sorted[0]);
        let c = &mut env.player;
        c.set_condition("TwoHighestAttributesEqual", sorted[1] == sorted[2]);
        c.set_condition("DexHigherThanInt", d > i);
        c.set_condition("StrHigherThanInt", s > i);
        c.set_condition("IntHigherThanDex", i > d);
        c.set_condition("StrHigherThanDex", s > d);
        c.set_condition("IntHigherThanStr", i > s);
        c.set_condition("DexHigherThanStr", d > s);
        c.set_condition("StrHighestAttribute", s >= d && s >= i);
        c.set_condition("IntHighestAttribute", i >= s && i >= d);
        c.set_condition("DexHighestAttribute", d >= s && d >= i);
        c.set_condition("IntSingleHighestAttribute", i > s && i > d);
        c.set_condition("DexSingleHighestAttribute", d > s && d > i);
    }
}

/// `calcBuffRadius(actor, key)` for `Presence` / `Surrounded`.
// @spec CAP-08#6.2
fn calc_buff_radius(env: &mut Env<'_>, radius_key: &'static str, area_key: &'static str, metres_key: &'static str, mod_key: &'static str) {
    let base = env.sum(ModKind::Base, &[radius_key]);
    let inc = env.sum(ModKind::Inc, &[radius_key]);
    let more = env.more(&[radius_key]);
    let scaled_radius = env.override_num(&[radius_key]).unwrap_or(base * (1.0 + inc / 100.0) * more);
    let base_area = std::f64::consts::PI * (scaled_radius * scaled_radius);
    let inc_area = env.sum(ModKind::Inc, &[area_key]);
    let more_area = env.more(&[area_key]);
    let scaled_area = env.override_num(&[area_key]).unwrap_or(base_area * (1.0 + inc_area / 100.0) * more_area);
    let final_radius = libm::floor(libm::sqrt(scaled_area / std::f64::consts::PI));
    env.out(radius_key, final_radius);
    env.out(metres_key, final_radius / 10.0);
    if scaled_radius / base != 1.0 {
        env.out(mod_key, scaled_radius / base);
    }
}

/// `doActorAttribsConditions(env, env.player)`.
// @spec CAP-08#6.1, CAP-08#6.2
pub fn attribs_conditions(env: &mut Env<'_>) {
    attribs_conditions_pre(env);
    attribs_bonuses(env);
    buff_radii(env);
}

/// Weapon and combat condition half of [`attribs_conditions`] (before `calculate_attributes`).
// @spec CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn attribs_conditions_pre(env: &mut Env<'_>) {
    let (set, owned) = match env.actor_weapons.clone() {
        Some(aw) => actor_weapon_conditions(env.game, &aw),
        None => item_weapon_conditions(env),
    };
    for (k, v) in set {
        env.player.set_condition(k, v);
    }
    for k in owned {
        env.player.set_condition(&k, true);
    }
    attribs_conditions_rest(env);
}

/// Weapon conditions of an actor without items (`doActorAttribsConditions` for a minion: no
/// item slots, so `OffHandIsEmpty`, no martial-weapon / armour-slot conditions, and
/// `weaponData2` only when it has a type).
// @spec CAP-07#6.7, CAP-08#6.1
pub fn actor_weapon_conditions(game: &GameData, aw: &ActorWeapons) -> (Vec<(&'static str, bool)>, Vec<String>) {
    let mut set: Vec<(&'static str, bool)> = vec![("OffHandIsEmpty", true)];
    let mut owned: Vec<String> = Vec::new();
    let hand = |t: &str, set: &mut Vec<(&'static str, bool)>, owned: &mut Vec<String>| {
        if let Some(info) = game.weapon_types.get(t) {
            owned.push(format!("Using{}", info.flag));
            if info.melee {
                set.push(("UsingMeleeWeapon", true));
            }
            set.push((if info.one_hand { "UsingOneHandedWeapon" } else { "UsingTwoHandedWeapon" }, true));
        }
    };
    if aw.weapon1 == "None" {
        set.push(("Unarmed", true));
        set.push(("Unencumbered", true));
    } else {
        hand(&aw.weapon1, &mut set, &mut owned);
    }
    if let Some(w2) = aw.weapon2.as_deref() {
        if w2 != "None" {
            hand(w2, &mut set, &mut owned);
        }
        set.push(("DualWielding", true));
        let a = aw.weapon1.as_str();
        if a == "Claw" && w2 == "Claw" {
            set.push(("DualWieldingClaws", true));
        }
        if a == "Dagger" && w2 == "Dagger" {
            set.push(("DualWieldingDaggers", true));
        }
        let (ia, ib) = (game.weapon_types.get(a), game.weapon_types.get(w2));
        let label = |t: &str, i: Option<&crate::constants::WeaponTypeInfo>| i.and_then(|i| i.label.clone()).unwrap_or_else(|| t.to_string());
        if label(a, ia) != label(w2, ib) && ia.is_some_and(|i| i.one_hand) && ib.is_some_and(|i| i.one_hand) {
            set.push(("WieldingDifferentWeaponTypes", true));
        }
    }
    (set, owned)
}

/// Weapon / armour-slot conditions of the player from its item slots.
// @spec CAP-08#6.1, CAP-08#6.2
fn item_weapon_conditions(env: &Env<'_>) -> (Vec<(&'static str, bool)>, Vec<String>) {
    let mut set: Vec<(&'static str, bool)> = Vec::new();
    let w1 = env.item("Weapon 1");
    let w2 = env.item("Weapon 2");
    match w2.map(|s| s.item.item_type.as_str()) {
        Some(t) if crate::item::is_shield_type(t) => set.push(("UsingShield", true)),
        Some("Focus") => set.push(("UsingFocus", true)),
        None => set.push(("OffHandIsEmpty", true)),
        _ => {}
    }
    let mut owned: Vec<String> = Vec::new();
    let wd1 = w1.and_then(|s| s.item.weapon_data.as_ref());
    match wd1 {
        None => {
            set.push(("Unarmed", true));
            if w2.is_none() && env.item("Gloves").is_none() {
                set.push(("Unencumbered", true));
            }
        }
        Some(wd) => {
            if let Some(info) = env.game.weapon_types.get(&wd.weapon_type) {
                owned.push(format!("Using{}", info.flag));
                if info.melee {
                    set.push(("UsingMeleeWeapon", true));
                }
                set.push((if info.one_hand { "UsingOneHandedWeapon" } else { "UsingTwoHandedWeapon" }, true));
            }
            set.push(("UsingMartialWeapon", true));
        }
    }
    for (slot, cond) in [
        ("Helmet", "UsingHelmet"),
        ("Body Armour", "UsingBody Armour"),
        ("Gloves", "UsingGloves"),
        ("Boots", "UsingBoots"),
    ] {
        if env.item(slot).is_some() {
            set.push((cond, true));
        }
    }
    let wd2 = w2.and_then(|s| s.item.weapon_data.as_ref());
    if let Some(wd) = wd2 {
        if let Some(info) = env.game.weapon_types.get(&wd.weapon_type) {
            owned.push(format!("Using{}", info.flag));
            if info.melee {
                set.push(("UsingMeleeWeapon", true));
            }
            set.push((if info.one_hand { "UsingOneHandedWeapon" } else { "UsingTwoHandedWeapon" }, true));
        }
    }
    if let (Some(a), Some(b)) = (wd1, wd2) {
        set.push(("DualWielding", true));
        if a.weapon_type == "Claw" && b.weapon_type == "Claw" {
            set.push(("DualWieldingClaws", true));
        }
        if a.weapon_type == "Dagger" && b.weapon_type == "Dagger" {
            set.push(("DualWieldingDaggers", true));
        }
        let (ia, ib) = (env.game.weapon_types.get(&a.weapon_type), env.game.weapon_types.get(&b.weapon_type));
        let label = |t: &str, i: Option<&crate::constants::WeaponTypeInfo>| i.and_then(|i| i.label.clone()).unwrap_or_else(|| t.to_string());
        if label(&a.weapon_type, ia) != label(&b.weapon_type, ib) && ia.is_some_and(|i| i.one_hand) && ib.is_some_and(|i| i.one_hand) {
            set.push(("WieldingDifferentWeaponTypes", true));
        }
    }
    (set, owned)
}

/// `doActorAttribsConditions` after the weapon conditions: combat conditions of the main skill,
/// shrines, exposure, attributes and their bonuses, Presence / Surrounded radii.
// @spec CAP-08#6.1, CAP-08#6.2
fn attribs_conditions_rest(env: &mut Env<'_>) {
    if env.mode_combat {
        if let Some(ms) = env.main_skill {
            let c = &mut env.player;
            if !ms.triggered && !ms.trap && !ms.mine && !ms.totem {
                if ms.attack {
                    c.set_condition("AttackedRecently", true);
                } else if ms.spell {
                    c.set_condition("CastSpellRecently", true);
                }
                if ms.movement {
                    c.set_condition("UsedMovementSkillRecently", true);
                }
                if ms.minion && !ms.duration {
                    c.set_condition("UsedMinionSkillRecently", true);
                }
                if ms.vaal {
                    c.set_condition("UsedVaalSkillRecently", true);
                }
                if ms.channel {
                    c.set_condition("Channelling", true);
                }
            }
            if ms.bear {
                c.set_condition("Shapeshifted", true);
                c.set_condition("BearForm", true);
                for stat in ["ArmourAppliesToFireDamageTaken", "ArmourAppliesToColdDamageTaken", "ArmourAppliesToLightningDamageTaken"] {
                    c.add_mod(sourced(Mod::num(stat, ModKind::Base, 30.0), "Bear Form"));
                }
                c.add_mod(sourced(Mod::num("Armour", ModKind::Base, 10.0).tag(mult("Level", &[("base", Lit::Num(10.0))])), "Bear Form"));
            }
            if ms.wolf {
                c.set_condition("Shapeshifted", true);
                c.set_condition("WolfForm", true);
                c.add_mod(sourced(Mod::num("MovementSpeed", ModKind::Inc, 30.0), "Wolf Form"));
            }
            if ms.wyvern {
                c.set_condition("Shapeshifted", true);
                c.set_condition("WyvernForm", true);
                for n in ["EnergyShieldRechargeFaster", "StunThreshold", "AilmentThreshold"] {
                    c.add_mod(sourced(Mod::num(n, ModKind::Inc, 50.0), "Wyvern Form"));
                }
            }
            if ms.hit && !ms.trap && !ms.mine && !ms.totem {
                c.set_condition("HitRecently", true);
                if ms.spell {
                    c.set_condition("HitSpellRecently", true);
                }
            }
            if ms.totem {
                c.set_condition("HaveTotem", true);
                c.set_condition("SummonedTotemRecently", true);
                if ms.hit {
                    c.set_condition("TotemsHitRecently", true);
                    if ms.spell {
                        c.set_condition("TotemsSpellHitRecently", true);
                    }
                }
            }
            if ms.mine {
                c.set_condition("DetonatedMinesRecently", true);
            }
            if ms.trap {
                c.set_condition("TriggeredTrapsRecently", true);
            }
        }
        let crit_alt = env.flag(&["CritAlwaysAltAilments"]) && !env.flag(&["NeverCrit"]);
        if env.sum(ModKind::Base, &["EnemyScorchChance"]) > 0.0 || crit_alt || env.flag(&["IgniteCanScorch"]) {
            env.player.set_condition("CanInflictScorch", true);
        }
        if env.sum(ModKind::Base, &["EnemyBrittleChance"]) > 0.0 || crit_alt {
            env.player.set_condition("CanInflictBrittle", true);
        }
        if env.sum(ModKind::Base, &["EnemySapChance"]) > 0.0 || crit_alt {
            env.player.set_condition("CanInflictSap", true);
        }
        let shrine = 1.0 + env.sum(ModKind::Inc, &["BuffEffectOnSelf", "ShrineBuffEffect"]) / 100.0;
        if env.flag(&["LesserMassiveShrine"]) {
            let v = libm::floor(20.0 * shrine);
            env.new_mod(Mod::num("Life", ModKind::Inc, v), "Lesser Massive Shrine");
            env.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, v), "Lesser Massive Shrine");
        }
        if env.flag(&["LesserBrutalShrine"]) {
            let v = libm::floor(20.0 * shrine);
            env.new_mod(Mod::num("Damage", ModKind::Inc, v), "Lesser Brutal Shrine");
            env.new_mod(Mod::num("EnemyStunDuration", ModKind::Inc, v), "Lesser Brutal Shrine");
            env.new_mod(Mod::num("EnemyKnockbackChance", ModKind::Inc, 100.0), "Lesser Brutal Shrine");
        }
        if env.flag(&["DiamondShrine"]) {
            env.new_mod(Mod::num("CritChance", ModKind::Override, 100.0), "Diamond Shrine");
        }
        if env.flag(&["MassiveShrine"]) {
            let v = libm::floor(40.0 * shrine);
            env.new_mod(Mod::num("Life", ModKind::Inc, v), "Massive Shrine");
            env.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, v), "Massive Shrine");
        }
        if env.flag(&["Gigantic"]) {
            env.new_mod(Mod::num("Life", ModKind::More, 20.0), "Gigantic");
            env.new_mod(Mod::num("Damage", ModKind::More, 20.0), "Gigantic");
        }
    }
    if env.mode_effective {
        const EXPOSURE_KEYS: [(&str, &str, &str); 3] = [
            ("FireExposureChance", "CanApplyFireExposure", "Condition:CanApplyFireExposure"),
            ("ColdExposureChance", "CanApplyColdExposure", "Condition:CanApplyColdExposure"),
            ("LightningExposureChance", "CanApplyLightningExposure", "Condition:CanApplyLightningExposure"),
        ];
        for (i, (chance, cond_name, cond_mod)) in EXPOSURE_KEYS.into_iter().enumerate() {
            if env.sum(ModKind::Base, &[chance]) > 0.0 || env.player.has_mod(ModKind::Flag, &env.q(), &["InflictExposure"]) || env.skill_exposure[i] {
                env.player.set_condition(cond_name, true);
                env.new_mod(Mod::flag(cond_mod), "Exposure");
            }
        }
    }
}

/// Attribute calculation and inherent Str/Dex/Int bonuses (middle of [`attribs_conditions`]).
// @spec CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn attribs_bonuses(env: &mut Env<'_>) {
    calculate_attributes(env);
    let total = env.output.num("Str") + env.output.num("Dex") + env.output.num("Int");
    env.out("TotalAttr", total);
    let dev = env.sum(ModKind::Base, &["Devotion"]);
    env.out("Devotion", dev);
    let trib = env.sum(ModKind::Base, &["Tribute"]);
    env.out("Tribute", trib);

    if !env.flag(&["NoAttributeBonuses"]) {
        let m = if env.flag(&["DoubledInherentAttributeBonuses"]) { 2.0 } else { 1.0 };
        let (s, d, i) = (env.output.num("Str"), env.output.num("Dex"), env.output.num("Int"));
        if !env.flag(&["NoStrengthAttributeBonuses"]) && !env.flag(&["NoStrBonusToLife"]) {
            let per = if env.flag(&["HalvesLifeFromStrength"]) { 1.0 } else { 2.0 };
            env.new_mod(Mod::num("Life", ModKind::Base, s * per * m), "Strength");
        }
        if !env.flag(&["NoDexterityAttributeBonuses"]) && !env.flag(&["NoDexBonusToAccuracy"]) {
            let per = env.override_num(&["DexAccBonusOverride"]).unwrap_or_else(|| env.game.misc("AccuracyPerDexBase"));
            env.new_mod(Mod::num("Accuracy", ModKind::Base, d * per * m), "Dexterity");
        }
        if !env.flag(&["NoIntelligenceAttributeBonuses"]) && !env.flag(&["NoIntBonusToMana"]) {
            env.new_mod(Mod::num("Mana", ModKind::Base, i * 2.0 * m), "Intelligence");
        }
    }
}

/// Scoped [`attribs_bonuses`] for `offence_defence` sweeps: skips `Str` / `Dex` / `Int` / attribute
/// comparison conditions when proven unread by the build's backward-dataflow trace.
// @spec CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn attribs_bonuses_scoped(env: &mut Env<'_>, compute_str: bool, compute_dex: bool, compute_int: bool, compute_meta: bool) {
    if compute_str && compute_dex && compute_int && compute_meta {
        attribs_bonuses(env);
        return;
    }
    if !compute_str && !compute_dex && !compute_int && !compute_meta {
        return;
    }
    for _ in 0..2 {
        if compute_str {
            let s = f64::max(round0(env.val("Str")), 0.0);
            env.out("Str", s);
        }
        if compute_dex {
            let d = f64::max(round0(env.val("Dex")), 0.0);
            env.out("Dex", d);
        }
        if compute_int {
            let i = f64::max(round0(env.val("Int")), 0.0);
            env.out("Int", i);
        }
    }
    if !env.flag(&["NoAttributeBonuses"]) {
        let m = if env.flag(&["DoubledInherentAttributeBonuses"]) { 2.0 } else { 1.0 };
        if compute_str && !env.flag(&["NoStrengthAttributeBonuses"]) && !env.flag(&["NoStrBonusToLife"]) {
            let s = env.output.num("Str");
            let per = if env.flag(&["HalvesLifeFromStrength"]) { 1.0 } else { 2.0 };
            env.new_mod(Mod::num("Life", ModKind::Base, s * per * m), "Strength");
        }
        if compute_dex && !env.flag(&["NoDexterityAttributeBonuses"]) && !env.flag(&["NoDexBonusToAccuracy"]) {
            let d = env.output.num("Dex");
            let per = env.override_num(&["DexAccBonusOverride"]).unwrap_or_else(|| env.game.misc("AccuracyPerDexBase"));
            env.new_mod(Mod::num("Accuracy", ModKind::Base, d * per * m), "Dexterity");
        }
        if compute_int && !env.flag(&["NoIntelligenceAttributeBonuses"]) && !env.flag(&["NoIntBonusToMana"]) {
            let i = env.output.num("Int");
            env.new_mod(Mod::num("Mana", ModKind::Base, i * 2.0 * m), "Intelligence");
        }
    }
}

/// Run full [`attribs_bonuses`] while tracing `Str`, `Dex`, `Int`, and meta/comparison reads into
/// 4 separate [`pob2_mods::ReadTrace`]s for snapshot backward-dataflow analysis.
// @spec CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn attribs_bonuses_traced(env: &mut Env<'_>) -> [pob2_mods::ReadTrace; 4] {
    let mut tr_str = pob2_mods::ReadTrace::default();
    let mut tr_dex = pob2_mods::ReadTrace::default();
    let mut tr_int = pob2_mods::ReadTrace::default();
    let mut tr_meta = pob2_mods::ReadTrace::default();
    for _ in 0..2 {
        let ((), r) = pob2_mods::ReadTrace::scope(|| {
            let v = f64::max(round0(env.val("Str")), 0.0);
            env.out("Str", v);
        });
        tr_str.merge(&r);
        let ((), r) = pob2_mods::ReadTrace::scope(|| {
            let v = f64::max(round0(env.val("Dex")), 0.0);
            env.out("Dex", v);
        });
        tr_dex.merge(&r);
        let ((), r) = pob2_mods::ReadTrace::scope(|| {
            let v = f64::max(round0(env.val("Int")), 0.0);
            env.out("Int", v);
        });
        tr_int.merge(&r);
        let (s, d, i) = (env.output.num("Str"), env.output.num("Dex"), env.output.num("Int"));
        let mut sorted = [s, d, i];
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        env.out("LowestAttribute", sorted[0]);
        let c = &mut env.player;
        c.set_condition("TwoHighestAttributesEqual", sorted[1] == sorted[2]);
        c.set_condition("DexHigherThanInt", d > i);
        c.set_condition("StrHigherThanInt", s > i);
        c.set_condition("IntHigherThanDex", i > d);
        c.set_condition("StrHigherThanDex", s > d);
        c.set_condition("IntHigherThanStr", i > s);
        c.set_condition("DexHigherThanStr", d > s);
        c.set_condition("StrHighestAttribute", s >= d && s >= i);
        c.set_condition("IntHighestAttribute", i >= s && i >= d);
        c.set_condition("DexHighestAttribute", d >= s && d >= i);
        c.set_condition("IntSingleHighestAttribute", i > s && i > d);
        c.set_condition("DexSingleHighestAttribute", d > s && d > i);
    }
    let ((), r) = pob2_mods::ReadTrace::scope(|| {
        let total = env.output.num("Str") + env.output.num("Dex") + env.output.num("Int");
        env.out("TotalAttr", total);
        let dev = env.sum(ModKind::Base, &["Devotion"]);
        env.out("Devotion", dev);
        let trib = env.sum(ModKind::Base, &["Tribute"]);
        env.out("Tribute", trib);
    });
    tr_meta.merge(&r);
    let ((no_attr, mult), r_common) = pob2_mods::ReadTrace::scope(|| {
        let no_attr = env.flag(&["NoAttributeBonuses"]);
        let m = if !no_attr && env.flag(&["DoubledInherentAttributeBonuses"]) { 2.0 } else { 1.0 };
        (no_attr, m)
    });
    tr_str.merge(&r_common);
    if !no_attr {
        let (s, d, i) = (env.output.num("Str"), env.output.num("Dex"), env.output.num("Int"));
        let ((), r) = pob2_mods::ReadTrace::scope(|| {
            if !env.flag(&["NoStrengthAttributeBonuses"]) && !env.flag(&["NoStrBonusToLife"]) {
                let per = if env.flag(&["HalvesLifeFromStrength"]) { 1.0 } else { 2.0 };
                env.new_mod(Mod::num("Life", ModKind::Base, s * per * mult), "Strength");
            }
        });
        tr_str.merge(&r);
        let ((), r) = pob2_mods::ReadTrace::scope(|| {
            if !env.flag(&["NoDexterityAttributeBonuses"]) && !env.flag(&["NoDexBonusToAccuracy"]) {
                let per = env.override_num(&["DexAccBonusOverride"]).unwrap_or_else(|| env.game.misc("AccuracyPerDexBase"));
                env.new_mod(Mod::num("Accuracy", ModKind::Base, d * per * mult), "Dexterity");
            }
        });
        tr_dex.merge(&r);
        let ((), r) = pob2_mods::ReadTrace::scope(|| {
            if !env.flag(&["NoIntelligenceAttributeBonuses"]) && !env.flag(&["NoIntBonusToMana"]) {
                env.new_mod(Mod::num("Mana", ModKind::Base, i * 2.0 * mult), "Intelligence");
            }
        });
        tr_int.merge(&r);
    }
    [tr_str, tr_dex, tr_int, tr_meta]
}

/// Presence and Surrounded radius calculations + conditions (tail of [`attribs_conditions`]).
// @spec CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn buff_radii(env: &mut Env<'_>) {
    calc_buff_radius(env, "PresenceRadius", "PresenceArea", "PresenceRadiusMetres", "PresenceMod");
    calc_buff_radius(env, "SurroundedRadius", "SurroundedArea", "SurroundedRadiusMetres", "SurroundedMod");
    let distance = f64::max(env.sum(ModKind::Base, &["Multiplier:enemyDistance"]), 0.0);
    let minimum = f64::max(env.sum(ModKind::Base, &["SurroundedMinimum"]), 1.0);
    let in_presence = env.output.num("PresenceRadius") >= distance;
    let surrounded = minimum == 1.0 && env.output.num("SurroundedRadius") >= distance;
    env.player.set_condition("EnemyInPresence", in_presence);
    env.player.set_condition("Surrounded", surrounded);
}

/// Attribute requirements (`env.requirementsTable` = item rows then the CAP-06 gem rows):
/// per-slot `<Attr>RequirementsOn<Slot>` and `Req<Attr>` with `calc.requirement_unmet`. Item
/// rows scale by the item / weapon multiplier, gem rows by `GlobalGemAttributeRequirements`
/// (compared against the highest attribute under
/// `GemAttributeRequirementsSatisfiedByHighestAttribute`), the "Support Gems" row is unscaled.
// @spec CAP-08#6.1, CAP-08#8, CAP-06#6.1
pub fn requirements(env: &mut Env<'_>) {
    let item_mult = env.calc_mod(&["GlobalAttributeRequirements", "GlobalItemAttributeRequirements"]);
    let gem_mult = env.calc_mod(&["GlobalAttributeRequirements", "GlobalGemAttributeRequirements"]);
    let weapon_mult = env.calc_mod(&["GlobalAttributeRequirements", "GlobalItemAttributeRequirements", "GlobalWeaponAttributeRequirements"]);
    env.out("GlobalItemAttributeRequirements", item_mult);
    env.out("GlobalGemAttributeRequirements", gem_mult);
    env.out("GlobalWeaponAttributeRequirements", weapon_mult);
    let highest_flag = env.flag(&["GemAttributeRequirementsSatisfiedByHighestAttribute"]);
    let highest = if highest_flag { ["Str", "Dex", "Int"].iter().map(|a| env.output.num(a)).fold(0.0, f64::max) } else { 0.0 };
    let ignore = env.flag(&["IgnoreAttributeRequirements"]);
    let str_melee = env.flag(&["StrengthSatisfiesMeleeWeaponsAndSkills"]);
    let rows = env.equipment.requirements.clone();
    let gem_rows = env.skill_requirements.clone();
    for (attr, req_key) in [("Str", "ReqStr"), ("Dex", "ReqDex"), ("Int", "ReqInt")] {
        let pick = |s: f64, d: f64, i: f64| match attr {
            "Str" => s,
            "Dex" => d,
            _ => i,
        };
        let mut best = 0.0;
        let mut best_source: Option<String> = None;
        for r in &rows {
            let raw = pick(r.str, r.dex, r.int);
            if raw <= 0.0 {
                continue;
            }
            let slot = env.item(&r.slot);
            let is_weapon = slot.is_some_and(|s| s.item.is_weapon());
            let req = libm::floor(raw * if is_weapon { weapon_mult } else { item_mult });
            with_concat(&[attr, "RequirementsOn", &r.slot], |k| env.out_str(k, req));
            let melee = is_weapon && slot.and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| env.game.weapon_types.get(&w.weapon_type)).is_some_and(|i| i.melee);
            let cmp = if str_melee && melee && attr != "Str" { f64::max(best, env.output.num("Str")) } else { best };
            if req > cmp {
                best = req;
                best_source = Some(r.slot.clone());
            }
        }
        for r in &gem_rows {
            let raw = pick(r.str, r.dex, r.int);
            if raw <= 0.0 {
                continue;
            }
            let req = if r.support_gems { libm::floor(raw) } else { libm::floor(raw * gem_mult) };
            let satisfying = if highest_flag && !r.support_gems { highest } else { best };
            let melee = !r.support_gems && r.melee;
            let cmp = if str_melee && melee && attr != "Str" { f64::max(satisfying, env.output.num("Str")) } else { satisfying };
            if req > cmp {
                best = req;
                best_source = Some(r.name.clone());
            }
        }
        if ignore {
            best = 0.0;
        }
        if best > env.output.num(req_key) {
            env.out(req_key, best);
            let have = if highest_flag && best_source.as_deref().is_some_and(|n| gem_rows.iter().any(|r| !r.support_gems && r.name == n)) { highest } else { env.output.num(attr) };
            if best > have {
                let source = best_source.unwrap_or_default();
                env.diagnostics.push(
                    Diagnostic::warning("calc.requirement_unmet", CAP08, &source, format!("{attr} requirement {best} exceeds {attr} {have}"))
                        .with_data(serde_json::json!({"attribute": attr, "required": best, "have": have})),
                );
            }
        }
    }
}
