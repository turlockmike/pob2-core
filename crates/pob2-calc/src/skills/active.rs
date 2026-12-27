//! Active skill construction (`build_skill`) and minion skill builder (`build_minion_skill`).

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::lit::{Lit, LitTable};
use pob2_mods::{GemInfo, KeywordFlags, ListPayload, Mod, ModDB, ModFlags, ModKind, ModValue, QueryConfig, Tag, TagKind};

use super::groups::{Draft, EnvFacts};
use super::stat_map::{merge_instance_mods, payload_key, payload_num, payload_str, reservation_with_pools, skill_costs, skill_layer, smod, upper_first, Reservation};
use super::supports::{gem_property, support_passes, GemProperty, IneligibleReason, SupportInstance, SupportTarget};
use super::weapon_sets::weapon_flags;
use super::{ActiveSkill, FAKE_HIT_AILMENT, SkillCfg, SkillContext, SkillOptions};
use crate::gem::{GemData, SkillCatalog, StatSet, build_instance_stats, validate_gem_level, GrantedEffect, InstanceInput, LevelRow, StatTable};
use crate::stat_keys::with_concat;
use crate::CAP06;

/// The summoning side of a minion's skill (`calcs.createActiveSkill(activeEffect,
/// summonSkill.supportList, env, minion, nil, summonSkill)`, CAP-07 §6.5).
#[derive(Clone, Copy)]
pub struct MinionSkillCtx<'s> {
    /// `summonSkill.skillTypes` (after its supports' `addSkillTypes`) and `minionSkillTypes`:
    /// support eligibility reads these instead of the minion skill's own types.
    pub summon_types: &'s BTreeSet<u32>,
    pub summon_minion_types: Option<&'s BTreeSet<u32>>,
    /// `skillCfg.summonSkillName`.
    pub summon_skill_name: &'s str,
    /// `activeEffect.actorLevel` (the minion's level).
    pub actor_level: f64,
    /// `minionData.damage` / `minionData.name` (the `AddedDamage` multiplier of non-spectres).
    pub template_damage: f64,
    pub template_name: &'s str,
    /// `minion.weaponData1.type` / its attack rate (`weaponData2` is empty for minions).
    pub weapon1: Option<&'s str>,
    pub weapon1_attack_rate: Option<f64>,
    /// The player's ModDB (`env.modDB:List(skillCfg, "SkillData")`).
    pub player: &'s ModDB<'s>,
    /// `summonSkill.skillData.minionDamageEffectiveness`.
    pub minion_damage_effectiveness: f64,
    /// Optional socketed active spell gem levels (e.g. Summon Demon Magus in PoE2 1.0).
    pub socketed_levels: Option<&'s BTreeMap<String, u32>>,
}

/// Skill flags of a stat set, before supports and weapons.
fn base_flags(cat: &SkillCatalog, eff: &GrantedEffect, stat_set: Option<&StatSet>) -> BTreeSet<String> {
    let has = |types: &BTreeSet<u32>, n: &str| cat.skill_types.has(types, n);
    let mut flags: BTreeSet<String> = stat_set.map(|s| s.base_flags.iter().cloned().collect()).unwrap_or_default();
    // Skills PathOfBuilding does not list have no `baseFlags`; derive the core flags from their
    // `skill_types`.
    if flags.is_empty() {
        for (st, flag) in [
            ("Attack", "attack"),
            ("Spell", "spell"),
            ("Melee", "melee"),
            ("Projectile", "projectile"),
            ("Area", "area"),
            ("Duration", "duration"),
            ("Channelling", "channelling"),
            ("Trap", "trap"),
            ("Mine", "mine"),
            ("Totem", "totem"),
        ] {
            if has(&eff.skill_types, st) {
                flags.insert(flag.into());
            }
        }
    }
    let has_base_spell_hit = stat_set.is_some_and(|s| s.stats.iter().any(|st| st.starts_with("spell_minimum_base_") && st.ends_with("_damage")));
    if has(&eff.skill_types, "Attack") || has(&eff.skill_types, "Damage") || has(&eff.skill_types, "Projectile") || (has(&eff.skill_types, "Spell") && has_base_spell_hit) {
        flags.insert("hit".into());
    }
    if flags.remove("noHit") {
        flags.remove("hit");
    }
    flags
}

/// What the weapon in each hand adds to the skill.
struct Hands {
    weapon1: ModFlags,
    weapon2: ModFlags,
    /// Attack time in ms of a skill that replaces the unarmed attack with its own.
    own_attack_time: Option<f64>,
}

impl Hands {
    /// Match the equipped weapons against the weapon types of the skill and its supports
    /// (`tables`): the hands it strikes with go into `flags`, the reason it cannot be used into
    /// `disabled`.
    #[allow(clippy::too_many_arguments)]
    fn of(cx: &SkillContext<'_>, env: &EnvFacts<'_>, eff: &GrantedEffect, stat_set: Option<&StatSet>, inp: InstanceInput, tables: &[&Vec<String>], skill_types: &BTreeSet<u32>, for_minion: bool, flags: &mut BTreeSet<String>, disabled: &mut Option<String>) -> Hands {
        let cat = cx.catalog;
        let has = |types: &BTreeSet<u32>, n: &str| cat.skill_types.has(types, n);
        let shield_attack = flags.contains("shieldAttack");
        let (mut w1f, mut w2f) = (ModFlags::NONE, ModFlags::NONE);
        const REPLACES_UNARMED: &str = "replace_main_hand_unarmed_attack_stats_with_nothing_type";
        let own_attack_time = stat_set.filter(|s| s.stats.iter().any(|x| x == REPLACES_UNARMED) || s.constant_stats.iter().any(|(k, _)| k == REPLACES_UNARMED)).map(|s| {
            build_instance_stats(cat, eff, s, inp).get("main_hand_base_weapon_attack_duration_ms")
        });
        let mut replaced_attack_time = None;
        let attack = flags.contains("attack") || flags.contains("dotFromAttack");
        let (mut f1, info1) = weapon_flags(cat, cx.game, env.weapon1.as_deref(), tables);
        // "Minion skills seem to ignore weapon types": the `None` weapon's flags and info.
        let mut w1_type = env.weapon1.as_deref();
        if f1.is_none() && for_minion {
            f1 = cx.game.weapon_types.get("None").map(|i| ModFlags(cat.mod_flag_bits.get(&i.flag).copied().unwrap_or(0)));
            w1_type = Some("None");
        }
        let main_hand_only = has(skill_types, "MainHandOnly") || flags.contains("forceMainHand");
        match f1 {
            // The shield is the weapon: only the off hand strikes, without any weapon flags.
            _ if shield_attack => {
                flags.insert("weapon2Attack".into());
            }
            Some(f) => {
                if attack {
                    // Concoctions need an empty main hand but bring their own damage and attack time.
                    if let (true, Some(time)) = (f == ModFlags::UNARMED, own_attack_time.flatten().filter(|t| *t > 0.0)) {
                        flags.insert("replaceUnarmed".into());
                        replaced_attack_time = Some(time);
                    } else {
                        w1f = if flags.contains("unarmed") { ModFlags::UNARMED } else { f };
                    }
                    flags.insert("weapon1Attack".into());
                    let melee_weapon = w1_type.and_then(|t| cx.game.weapon_types.get(t)).is_some_and(|i| i.melee);
                    if melee_weapon && flags.contains("melee") {
                        flags.remove("projectile");
                    } else if !melee_weapon && flags.contains("projectile") {
                        flags.remove("melee");
                    }
                }
            }
            None => {
                if (has(skill_types, "DualWieldOnly") || main_hand_only || info1) && !for_minion {
                    disabled.get_or_insert_with(|| "Main Hand weapon is not usable with this skill".into());
                }
            }
        }
        if !main_hand_only && !shield_attack {
            let (f2, info2) = weapon_flags(cat, cx.game, env.weapon2.as_deref(), tables);
            match f2 {
                Some(f) => {
                    if has(skill_types, "DualWieldRequiresDifferentTypes") && env.weapon1 == env.weapon2 {
                        disabled.get_or_insert_with(|| "Weapon Types Need to be Different".into());
                    } else if attack && !flags.contains("replaceUnarmed") {
                        w2f = if flags.contains("unarmed") { ModFlags::UNARMED } else { f };
                        flags.insert("weapon2Attack".into());
                    }
                }
                None => {
                    if (has(skill_types, "DualWieldOnly") || info2) && !for_minion {
                        disabled.get_or_insert_with(|| "Off Hand weapon is not usable with this skill".into());
                    }
                }
            }
        }
        if flags.contains("attack") && flags.contains("weapon1Attack") && flags.contains("weapon2Attack") {
            flags.insert("bothWeaponAttack".into());
        }
        Hands { weapon1: w1f, weapon2: w2f, own_attack_time: replaced_attack_time }
    }
}

/// Stat-map skill flags (`statMap[stat].skillFlag` with a non-zero value). The stats are only worked
/// out when one of them maps to a flag.
fn stat_map_flags(cat: &SkillCatalog, eff: &GrantedEffect, set: &StatSet, inp: InstanceInput, flags: &mut BTreeSet<String>, fake_hit_ailment: &mut Option<String>) {
    let has_skill_flag = |s: &String| cat.global_stat_map.get(s).is_some_and(|m| m.skill_flag.is_some() || m.fake_hit_ailment.is_some());
    let may_have_flag = set.stats.iter().any(has_skill_flag)
        || set.constant_stats.iter().any(|(s, _)| has_skill_flag(s))
        || (inp.quality > 0.0 && eff.quality_stats.iter().any(|(s, _)| has_skill_flag(s)))
        || (inp.quality > 0.0 && inp.include_alt_quality && eff.alt_quality_stats.iter().any(|(s, _)| has_skill_flag(s)));
    if may_have_flag {
        for (stat, v) in &build_instance_stats(cat, eff, set, inp).entries {
            if *v != 0.0 {
                let Some(m) = cat.global_stat_map.get(stat) else { continue };
                if let Some(f) = &m.skill_flag {
                    flags.insert(f.clone());
                }
                if let Some(a) = &m.fake_hit_ailment {
                    flags.insert("fakeHit".into());
                    *fake_hit_ailment = Some(a.clone());
                }
            }
        }
    }
}

/// Mod flags and keyword flags of a skill. Adds the flags `chaining` and `selfCast`.
fn mod_flags(cat: &SkillCatalog, skill_types: &BTreeSet<u32>, weapon1: ModFlags, flags: &mut BTreeSet<String>) -> (ModFlags, KeywordFlags) {
    let has = |types: &BTreeSet<u32>, n: &str| cat.skill_types.has(types, n);
    let mut mf = ModFlags::NONE;
    if flags.contains("hit") {
        mf |= ModFlags::HIT;
    }
    if flags.contains("attack") || flags.contains("nonWeaponAttack") {
        mf |= ModFlags::ATTACK;
    } else if flags.contains("thorns") {
        mf |= ModFlags::THORNS;
    } else {
        mf |= ModFlags::CAST;
        if flags.contains("spell") {
            mf |= ModFlags::SPELL;
        }
    }
    if flags.contains("melee") {
        mf |= ModFlags::MELEE;
    } else if flags.contains("projectile") {
        mf |= ModFlags::PROJECTILE;
        flags.insert("chaining".into());
    }
    if flags.contains("area") {
        mf |= ModFlags::AREA;
    }
    let mut kf = KeywordFlags::NONE;
    if flags.contains("hit") {
        kf |= KeywordFlags::HIT;
    }
    for (ty, k) in [
        ("Aura", KeywordFlags::AURA),
        ("AppliesCurse", KeywordFlags::CURSE),
        ("Warcry", KeywordFlags::WARCRY),
        ("Movement", KeywordFlags::MOVEMENT),
        ("Vaal", KeywordFlags::VAAL),
        ("Lightning", KeywordFlags::LIGHTNING),
        ("Cold", KeywordFlags::COLD),
        ("Fire", KeywordFlags::FIRE),
        ("Chaos", KeywordFlags::CHAOS),
        ("Physical", KeywordFlags::PHYSICAL),
    ] {
        if has(skill_types, ty) {
            kf |= k;
        }
    }
    if flags.contains("weapon1Attack") && weapon1.intersects(ModFlags::BOW) {
        kf |= KeywordFlags::BOW;
    }
    if flags.contains("brand") {
        kf |= KeywordFlags::BRAND;
    }
    if flags.contains("arrow") {
        kf |= KeywordFlags::ARROW;
    }
    if flags.contains("totem") {
        kf |= KeywordFlags::TOTEM;
    } else if flags.contains("trap") {
        kf |= KeywordFlags::TRAP;
    } else if flags.contains("mine") {
        kf |= KeywordFlags::MINE;
    } else if !has(skill_types, "Triggered") {
        flags.insert("selfCast".into());
    }
    // Skills that throw a Trap, and the skills those Traps trigger, are Trap skills.
    if has(skill_types, "ThrowsTrap") || has(skill_types, "TriggeredByTrap") {
        kf |= KeywordFlags::TRAP;
    }
    if has(skill_types, "Attack") {
        kf |= KeywordFlags::ATTACK;
    }
    if has(skill_types, "Spell") && !flags.contains("cast") {
        kf |= KeywordFlags::SPELL;
    }
    (mf, kf)
}

/// What the level row of a support adds to the skill it supports.
fn add_support_row(db: &mut ModDB<'_>, skill_data: &mut BTreeMap<String, f64>, row: &LevelRow, source: &str) {
    for (key, name, kind) in [
        ("manaMultiplier", "SupportManaMultiplier", ModKind::More),
        ("reservationMultiplier", "ReservationMultiplier", ModKind::More),
        ("spiritReservationFlat", "ExtraSpirit", ModKind::Base),
        ("cooldown", "CooldownRecovery", ModKind::Base),
        ("PvPDamageMultiplier", "PvpDamageMultiplier", ModKind::More),
    ] {
        if let Some(v) = row.get(key) {
            db.add_mod(smod(name, kind, v, source));
        }
    }
    for key in ["manaReservationPercent", "storedUses"] {
        if let Some(v) = row.get(key) {
            skill_data.insert(key.into(), v);
        }
    }
}

/// `SupportedGemProperty` values that the applied supports and the actor give an active gem. The
/// supports are only merged again when some layer has such a mod.
#[allow(clippy::too_many_arguments)]
fn supported_gem_properties<'s>(cat: &SkillCatalog, player: Option<&ModDB<'_>>, db: &ModDB<'_>, gem: &GemData, corrupted: bool, slot_name: Option<&str>, env: &EnvFacts<'_>, supports: impl Iterator<Item = (&'s SupportInstance, &'s &'s GrantedEffect)>) -> Vec<GemProperty> {
    let has = |db: &ModDB<'_>| !db.mods("SupportedGemProperty").is_empty();
    if !has(db) && !std::iter::successors(player, |p| p.parent()).any(has) {
        return Vec::new();
    }
    let mut tmp = skill_layer(player);
    let mut count = 0.0;
    for (s, &se) in supports {
        let (mut u, mut h) = (Vec::new(), Vec::new());
        merge_instance_mods(cat, &mut tmp, se, InstanceInput { level: s.level, quality: s.quality, actor_level: None, include_alt_quality: env.opts.include_alt_quality }, None, None, &[], &mut u, &mut h);
        if !se.hidden {
            count += 1.0;
        }
    }
    tmp.add_mod(smod("Multiplier:SupportCount", ModKind::Base, count, "Support Count"));
    let tags: Vec<&str> = gem.tags.iter().map(String::as_str).collect();
    let gi = GemInfo { name: &gem.name, tags: &tags, corrupted, base_flags: None };
    let mut q = QueryConfig::new();
    q.skill_name = Some(&gem.name);
    q.gem_game_ids = Some(&cat.gem_game_ids);
    q.skill_gem = Some(&gi);
    q.slot_name = slot_name;
    tmp.tabulate(Some(ModKind::List), &q, &["SupportedGemProperty"])
        .iter()
        .filter_map(|r| gem_property(&r.value, r.modifier))
        .filter(|p| p.keywords.first().map(String::as_str) == Some("grants_active_skill"))
        .collect()
}

/// Stages (`Multiplier:<Name>MaxStages`); `true` for a skill that has them.
fn add_stages(db: &mut ModDB<'_>, cfg: &SkillCfg, name: &str, stage_count: Option<u32>) -> bool {
    let key: String = name.split_whitespace().collect();
    let per_projectile = cfg.with(|q| db.sum(ModKind::Base, q, &["MaxStagesPerAdditionalProjectile"]));
    if per_projectile != 0.0 {
        let additional = cfg.with(|q| db.sum(ModKind::Base, q, &["ProjectileCount"]) * db.more(q, &["ProjectileCount"])) - 1.0;
        with_concat(&["Multiplier:", &key, "MaxStages"], |k| db.add_mod(smod(k, ModKind::Base, libm::floor(additional * per_projectile), "Additional Projectiles")));
    }
    let limit = with_concat(&["Multiplier:", &key, "MaxStages"], |k| cfg.with(|q| db.sum(ModKind::Base, q, &[k])));
    if limit > 0.0 {
        let min_stage = with_concat(&["Multiplier:", &key, "MinimumStage"], |k| cfg.with(|q| db.sum(ModKind::Base, q, &[k])));
        let count = (stage_count.unwrap_or(1) as f64).max(1.0 + min_stage);
        if count > 0.0 {
            with_concat(&["Multiplier:", &key, "Stage"], |k| db.add_mod(smod(k, ModKind::Base, limit.min(count), "Base")));
            with_concat(&["Multiplier:", &key, "StageAfterFirst"], |k| db.add_mod(smod(k, ModKind::Base, (limit - 1.0).min(count - 1.0), "Base")));
        }
    }
    limit > 0.0
}

/// The skill's minions are Undead.
fn raises_undead(cat: &SkillCatalog, eff: &GrantedEffect, skill_types: &BTreeSet<u32>) -> bool {
    let has = |types: &BTreeSet<u32>, n: &str| cat.skill_types.has(types, n);
    eff.id.starts_with("SummonSpectre")
        || eff.id.starts_with("BindSpectre")
        || eff.id == "RagingSpiritsPlayer"
        || has(skill_types, "CreatesUndeadMinion")
        || has(skill_types, "CreatesSkeletonMinion")
        || (has(skill_types, "Minion")
            && (matches!(eff.name.as_str(), "Raise Zombie" | "Unearth")
                || eff.name.starts_with("Skeletal ")))
}

/// Build one active skill: types, eligibility, flags, cfg, skill ModDB, skill data, costs.
/// `minion` builds a minion's skill (summoning-skill types for support eligibility, no trigger
/// supports, weapon types ignored, no support `addFlags`).
pub(super) fn build_skill<'a>(cx: &SkillContext<'a>, d: Draft<'a>, player: Option<&'a ModDB<'a>>, env: &EnvFacts<'_>, inherited_level: Option<u32>, msk: Option<&MinionSkillCtx<'_>>, diags: &mut Vec<Diagnostic>) -> ActiveSkill<'a> {
    build_skill_ex(cx, d, player, env, inherited_level, msk, None, diags)
}

/// [`build_skill`] with optional reservation pool mask `[life, mana, spirit]` (see
/// [`reservation_with_pools`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_skill_ex<'a>(cx: &SkillContext<'a>, d: Draft<'a>, player: Option<&'a ModDB<'a>>, env: &EnvFacts<'_>, inherited_level: Option<u32>, msk: Option<&MinionSkillCtx<'_>>, res_pools: Option<[bool; 3]>, diags: &mut Vec<Diagnostic>) -> ActiveSkill<'a> {
    let cat = cx.catalog;
    let eff = d.effect;
    let subject = || format!("group {} {}", d.group, eff.id);
    let has = |types: &BTreeSet<u32>, n: &str| cat.skill_types.has(types, n);
    let mut trusted = true;

    // Stat set (§6.5): invalid indexes fall back to 1.
    let n_sets = eff.stat_sets.len();
    let mut ss = d.stat_set_index.unwrap_or(1);
    if n_sets > 0 && (ss == 0 || ss > n_sets) {
        diags.push(Diagnostic::warning("skill.invalid_stat_set", CAP06, subject(), format!("stat set {ss} of {} does not exist ({n_sets} sets); using 1", eff.id)));
        ss = 1;
    }
    let stat_set = eff.stat_sets.get(ss.saturating_sub(1));
    let mut flags = base_flags(cat, eff, stat_set);
    // A `fakeHit` base flag marks burning ground and other ignite-only parts.
    let mut fake_hit_ailment = flags.contains("fakeHit").then(|| "Ignite".to_string());

    // Eligibility passes (§6.3) over the group's support list (single catalog lookup per support).
    let mut sup_effects: Vec<(&GrantedEffect, bool)> = Vec::with_capacity(d.supports.len());
    let mut sup_insts: Vec<&SupportInstance> = Vec::with_capacity(d.supports.len());
    for s in &d.supports {
        if let Some(e) = cat.effect(&s.effect_id) {
            sup_effects.push((e, s.from_item));
            sup_insts.push(s);
        }
    }
    let target = SupportTarget {
        effect: eff,
        has_gem: d.gem.is_some(),
        source_from_item: d.from_item,
        skill_types: &eff.skill_types,
        minion_skill_types: eff.minion_skill_types.as_ref(),
        summon: msk.map(|m| (m.summon_types, m.summon_minion_types)),
        actor_is_player: msk.is_none(),
    };
    let el = support_passes(cat, &sup_effects, &target);
    let mut skill_types = el.skill_types.clone();
    let applied_effects: Vec<&GrantedEffect> = el.applied.iter().map(|&i| sup_effects[i].0).collect();
    let applied: Vec<SupportInstance> = el.applied.iter().map(|&i| sup_insts[i].clone()).collect();
    let rejected: Vec<(SupportInstance, IneligibleReason)> = el.rejected.iter().map(|&(i, r)| (sup_insts[i].clone(), r)).collect();
    for (s, r) in &rejected {
        diags.push(
            Diagnostic::info("skill.support_ineligible", CAP06, subject(), format!("{} cannot support {} (step {}: {})", s.effect_id, eff.id, r.step(), r.code()))
                .with_data(serde_json::json!({"support": s.effect_id, "reason": r.code(), "step": r.step()})),
        );
    }
    // `addFlags and not summonSkill`.
    for &i in el.applied.iter().filter(|_| msk.is_none()) {
        for f in &sup_effects[i].0.add_flags {
            flags.insert(f.clone());
        }
    }

    // Mode flags.
    for (on, name) in env.mode.iter().zip(["buffs", "combat", "effective"]) {
        if *on {
            flags.insert(name.to_string());
        }
    }
    let mut disabled: Option<String> = None;
    if (has(&skill_types, "RequiresShield") || flags.contains("shieldAttack")) && msk.is_none() && !env.weapon2_is_shield {
        disabled = Some("This skill requires a Shield".into());
    }

    // Weapon flags.
    // A shield skill lists shield types ("Targe") as its weapon types. Those name the shield it
    // strikes with, not the main hand, so they must not restrict either hand.
    let mut tables: Vec<&Vec<String>> = Vec::new();
    if !eff.weapon_types.is_empty() && !has(&skill_types, "RequiresShield") {
        tables.push(&eff.weapon_types);
    }
    tables.extend(applied_effects.iter().map(|e| &e.weapon_types).filter(|t| !t.is_empty()));
    let inp0 = InstanceInput { level: d.level.max(0) as u32, quality: d.quality, actor_level: None, include_alt_quality: env.opts.include_alt_quality };
    let hands = Hands::of(cx, env, eff, stat_set, inp0, &tables, &skill_types, msk.is_some(), &mut flags, &mut disabled);

    if let Some(set) = stat_set {
        stat_map_flags(cat, eff, set, inp0, &mut flags, &mut fake_hit_ailment);
    }

    let (mf, kf) = mod_flags(cat, &skill_types, hands.weapon1, &mut flags);
    let mut cfg = SkillCfg {
        flags: mf | hands.weapon1,
        keyword_flags: kf,
        skill_name: eff.name.strip_prefix("Vaal ").unwrap_or(&eff.name).to_string(),
        summon_skill_name: msk.map(|m| m.summon_skill_name.to_string()),
        skill_id: eff.id.clone(),
        skill_types: skill_types.iter().copied().collect(),
        gem_name: d.gem.map(|g| g.name.clone()),
        gem_tags: d.gem.map(|g| g.tags.clone()).unwrap_or_default(),
        gem_corrupted: d.corrupted,
        base_flags: eff.stat_sets.first().map(|s| s.base_flags.clone()).unwrap_or_default(),
        skill_part: d.skill_part.map(f64::from),
        slot_name: d.slot.as_deref().map(|s| s.trim_end_matches(" Swap").to_string()),
        skill_cond: BTreeMap::new(),
        skill_dist: if env.mode[2] { env.opts.enemy_distance } else { None },
        gem_game_ids: Some(cx.catalog.gem_game_ids.clone()),
    };

    let mut db = skill_layer(player);
    // A minion's template damage multiplier scales added damage of non-spectre minion skills.
    if let Some(m) = msk.filter(|m| m.template_damage != 1.0) {
        let names = LitTable { seq: vec![Lit::from("Spectre"), Lit::from("Companion")], map: BTreeMap::new() };
        let tag = Tag::new(TagKind::SkillName).with("skillNameList", names).with("partialMatch", true).with("summonSkill", true).with("neg", true);
        db.add_mod(smod("AddedDamage", ModKind::More, (m.template_damage - 1.0) * 100.0, &format!("{} Damage Multiplier", m.template_name)).with_flags(ModFlags::ATTACK).tag(tag));
    }
    if cfg.with(|q| db.flag(q, &["DisableSkill"]) && !db.flag(q, &["EnableSkill"])) {
        disabled.get_or_insert_with(|| "Skills of this type are disabled".into());
    }
    let mut skill_data: BTreeMap<String, f64> = BTreeMap::new();
    let mut skill_data_str: BTreeMap<String, String> = BTreeMap::new();
    let mut extra_skill_mod_list: Vec<Mod> = Vec::new();
    let mut unmapped = Vec::new();
    let mut hooks: Vec<String> = eff.hooks.clone();
    let mut level = d.level;
    let mut quality = d.quality;
    if let Some(l) = inherited_level {
        level = l as i64;
        skill_data.insert("inheritsGemLevel".into(), 1.0);
    }

    let mut triggered_by: Option<String> = None;
    if disabled.is_none() {
        // Support mods (all their stat sets) and level-row extras.
        for (s, &se) in applied.iter().zip(applied_effects.iter()) {
            merge_instance_mods(cat, &mut db, se, InstanceInput { level: s.level, quality: s.quality, actor_level: None, include_alt_quality: env.opts.include_alt_quality }, None, None, &[], &mut unmapped, &mut hooks);
            hooks.extend(se.hooks.iter().cloned());
            if let Some(row) = se.level(s.level) {
                add_support_row(&mut db, &mut skill_data, row, &format!("Skill:{}", se.id));
            }
            if se.is_trigger && disabled.is_none() {
                if triggered_by.is_some() {
                    disabled = Some("This skill is supported by more than one trigger".into());
                } else {
                    triggered_by = Some(se.id.clone());
                }
            }
            if !se.hidden {
                db.add_mod(smod("Multiplier:SupportCount", ModKind::Base, 1.0, "Support Count"));
            }
        }

        // Gem level / quality / corruption mods.
        let gem_max_level = inherited_level.map(i64::from).unwrap_or(d.authored_level as i64);
        db.add_mod(smod("GemLevel", ModKind::Base, gem_max_level as f64, if inherited_level.is_some() { "Inherited Max Level" } else { "Max Level" }));
        db.add_mod(smod("GemQuality", ModKind::Base, d.quality - d.gem_properties.iter().filter(|p| p.key == "quality").map(|p| p.value).sum::<f64>(), "Gem Quality"));
        if d.corrupted && !d.from_item && !eff.from_item && !eff.from_tree {
            db.add_mod(smod("GemCorruptionLevel", ModKind::Base, d.corrupt_level.unwrap_or(0) as f64, "Corruption"));
            cfg.skill_cond.insert("GemCorrupted".into(), true);
        }

        // `SupportedGemProperty` from the supports applied to this gem (and the actor).
        if let Some(gem) = d.gem.filter(|g| !g.has_tag("support")) {
            for p in supported_gem_properties(cat, player, &db, gem, d.corrupted, cfg.slot_name.as_deref(), env, applied.iter().zip(&applied_effects)) {
                match p.key.as_str() {
                    "level" => level += p.value as i64,
                    "quality" => quality += p.value,
                    _ => {}
                }
                let mut m = smod(&format!("GemSupport{}", upper_first(&p.key)), ModKind::Base, p.value, p.source.as_deref().unwrap_or(""));
                if let Some(t) = p.tag.filter(|t| t.kind == Some(TagKind::GemTag)) {
                    m = m.tag(t);
                }
                db.add_mod(m);
            }
        }
        for p in &d.gem_properties {
            let mut m = smod(&format!("GemGlobal{}", upper_first(&p.key)), ModKind::Base, p.value, p.source.as_deref().unwrap_or(""));
            if let Some(t) = p.tag.clone() {
                m = m.tag(t);
            }
            db.add_mod(m);
        }
    }

    // Effective level against the levels table (§6.2): `calcs.mergeSkillInstanceMods` runs
    // `calcLib.validateGemLevel(activeEffect)` before any level row, minion level or totem level
    // is read, so a level past the table evaluates at the clamped level (as for supports).
    let raw_level = level.max(0) as u32;
    let level_u = validate_gem_level(eff, raw_level, d.gem.map(|g| g.natural_max_level));
    if eff.level(level_u).is_none() {
        trusted = false;
        diags.push(
            Diagnostic::error("skill.level_out_of_table", CAP06, subject(), format!("{} has no level {level_u} row ({} rows defined); skill is untrustworthy", eff.id, eff.levels.len()))
                .with_data(serde_json::json!({"level": level_u, "levels": eff.levels.len()})),
        );
    } else if level_u != raw_level {
        diags.push(
            Diagnostic::info("skill.level_out_of_table", CAP06, subject(), format!("level {raw_level} has no row; the oracle evaluates level {level_u} (validateGemLevel)"))
                .with_data(serde_json::json!({"level": raw_level, "evaluated_level": level_u, "levels": eff.levels.len()})),
        );
    }

    let inp = InstanceInput { level: level_u, quality, actor_level: msk.map(|m| m.actor_level), include_alt_quality: env.opts.include_alt_quality };
    let mut instance_stats = StatTable::default();
    let mut level_row: Option<LevelRow> = None;
    if disabled.is_none() {
        let extra: Vec<(String, f64)> = cfg.with(|q| db.list(q, &["ExtraSkillStat"])).iter().filter_map(|v| Some((payload_key(v)?, payload_num(v, "value")?))).collect();
        if let Some(set) = stat_set {
            instance_stats = build_instance_stats(cat, eff, set, inp);
        }
        merge_instance_mods(cat, &mut db, eff, inp, stat_set.map(|_| ss - 1), stat_set.map(|_| &instance_stats), &extra, &mut unmapped, &mut hooks);
    }
    let mut row = eff.level(level_u).cloned();
    if let (Some(r), Some(set)) = (row.as_mut(), stat_set) {
        if let Some(sl) = set.levels.get(&level_u) {
            for (k, v) in &sl.extra {
                r.values.insert(k.clone(), *v);
            }
        }
    }
    if let Some(r) = &row {
        let src = format!("Skill:{}", eff.id);
        skill_data.extend(r.get("critChance").map(|v| ("CritChance".to_string(), v)));
        for key in ["attackTime", "attackSpeedMultiplier", "additionalAttackTime", "cooldown", "storedUses", "soulPreventionDuration"] {
            if let Some(v) = r.get(key) {
                skill_data.insert(key.to_string(), v);
            }
        }
        if disabled.is_none() {
            if let Some(v) = r.get("reservationMultiplier") {
                db.add_mod(smod("ReservationMultiplier", ModKind::More, v, &src));
            }
            if let Some(v) = r.get("damageMultiplier") {
                db.add_mod(smod("Damage", ModKind::More, v, &src).with_flags(ModFlags::ATTACK));
            }
            if let Some(v) = r.get("PvPDamageMultiplier") {
                db.add_mod(smod("PvpDamageMultiplier", ModKind::More, v, &src));
            }
        }
        level_row = Some(r.clone());
    }
    if let Some(t) = hands.own_attack_time {
        skill_data.insert("attackTime".into(), t);
    }

    if disabled.is_none() {
        // ExtraSkillMod.
        let extra_mods: Vec<Mod> = cfg.with(|q| db.list(q, &["ExtraSkillMod"])).into_iter().filter_map(|v| if let ModValue::List(ListPayload::Wrapped { inner, .. }) = v { Some(*inner) } else { None }).collect();
        extra_skill_mod_list.clone_from(&extra_mods);
        db.add_list(extra_mods);
        if add_stages(&mut db, &cfg, &eff.name, d.stage_count) {
            flags.insert("multiStage".into());
        }
        // SkillData (a minion skill's parent is empty: the player's `env.modDB` list first).
        let mut values = Vec::new();
        if let Some(m) = msk {
            values = cfg.with(|q| m.player.list(q, &["SkillData"]));
        }
        values.extend(cfg.with(|q| db.list(q, &["SkillData"])));
        for v in values {
            if let (Some(k), Some(n)) = (payload_key(&v), payload_num(&v, "value")) {
                skill_data.insert(k, n);
            } else if let (Some(k), Some(t)) = (payload_key(&v), payload_str(&v, "value")) {
                skill_data_str.insert(k, t);
            }
        }
    } else {
        flags.clear();
        flags.insert("disable".into());
    }

    // Minion selection (CAP-07 builds the actor).
    let listed = eff.minion_list_present || !eff.minion_list.is_empty();
    let mut minion_list: Vec<String> = if eff.name.starts_with("Spectre") && listed {
        env.doc.spectres.clone()
    } else if eff.name.starts_with("Companion") && listed {
        env.doc.beasts.clone()
    } else {
        eff.minion_list.clone()
    };
    minion_list.dedup();
    let minion = d.minion.clone().filter(|m| minion_list.contains(m)).or_else(|| minion_list.first().cloned());
    if minion.is_some() {
        flags.insert("haveMinion".into());
    }
    let display_name = match (eff.name.split_once(':'), minion.as_deref().and_then(|m| cat.monsters.get(m))) {
        (Some((prefix @ ("Spectre" | "Companion"), _)), Some(info)) => format!("{prefix}: {}", info.name),
        _ => eff.name.clone(),
    };

    // Hooks (§4.1, §8).
    hooks.sort();
    hooks.dedup();
    for h in &hooks {
        if !cat.hook_implemented(h) {
            diags.push(Diagnostic::warning("skill.unsupported_hook", CAP06, subject(), format!("behavior hook {h} is not implemented natively")).with_data(serde_json::json!({"hook": h, "group": d.group, "skill": eff.id})));
        }
    }
    unmapped.sort();
    unmapped.dedup();
    if !unmapped.is_empty() {
        diags.push(Diagnostic::info("skill.unmapped_stat", CAP06, subject(), format!("{} stat id(s) have no stat map entry (ignored, as in PoB2)", unmapped.len())).with_data(serde_json::json!({"stats": unmapped})));
    }
    if msk.is_none() && !env.opts.player_triggers && !has(&skill_types, "Aura") && (has(&skill_types, "Triggered") || triggered_by.is_some()) {
        diags.push(Diagnostic::warning("skill.trigger_unmodelled", CAP06, subject(), "player trigger rates are not modelled (oracle parity: player triggers off)"));
    }

    if raises_undead(cat, eff, &skill_types) {
        if let Some(tid) = cat.skill_types.id("CreatesUndeadMinion") {
            skill_types.insert(tid);
        }
        db.set_condition("UndeadMinionSkill", true);
        cfg.skill_cond.insert("UndeadMinionSkill".into(), true);
    }

    // PoE2 1.0+: skills carrying `ReserveInAllSets` (e.g. `Ravenous Swarm`) have no Weapon Set
    // I/II toggle and always reserve their Spirit in both weapon sets.
    if has(&skill_types, "ReserveInAllSets") {
        skill_data.entry("reservesInAllWeaponSets".into()).or_insert(1.0);
    }

    if let Some(a) = fake_hit_ailment {
        skill_data_str.insert(FAKE_HIT_AILMENT.into(), a);
    }
    let using_set = d.using_set;
    let mut skill = ActiveSkill {
        group: d.group,
        gem_index: d.gem_index,
        effect_index: d.effect_index,
        effect: eff,
        gem: d.gem,
        name_spec: d.name_spec,
        display_name,
        authored_level: d.authored_level,
        level: level_u,
        quality,
        corrupted: d.corrupted,
        from_item: d.from_item,
        slot: d.slot,
        binding: d.binding,
        using_set,
        in_env_set: using_set == env.env_set,
        include_full_dps: d.include_full_dps,
        stat_set_index: ss,
        skill_part: d.skill_part,
        stage_count: d.stage_count,
        active_count: d.active_count,
        minion,
        minion_skill_index: d.minion_skill,
        minion_list,
        skill_types,
        minion_skill_types: eff.minion_skill_types.clone(),
        skill_flags: flags,
        weapon1_flags: hands.weapon1,
        weapon2_flags: hands.weapon2,
        cfg,
        support_list: d.supports.clone(),
        supports: applied,
        superseded: d.superseded,
        rejected,
        disabled,
        skill_mod_db: db,
        extra_skill_mod_list,
        instance_stats,
        skill_data,
        skill_data_str,
        level_row,
        cast_time: eff.cast_time,
        attack_time: None,
        crit_chance: None,
        base_multiplier: None,
        damage_effectiveness: None,
        cooldown: None,
        stored_uses: None,
        duration: None,
        costs: Vec::new(),
        reservation: Reservation::default(),
        hooks,
        trusted,
        crossbow_ammo: None,
        explode_source: None,
    };
    if let Some(m) = msk {
        // `createMinionSkills`: minion flags and the summoning skill's damage effectiveness.
        for f in ["minion", "minionSkill", "haveMinion"] {
            skill.skill_flags.insert(f.into());
        }
        skill.skill_data.insert("damageEffectiveness".into(), 1.0 + m.minion_damage_effectiveness / 100.0);
    }
    let sd = |k: &str| skill.skill_data.get(k).copied();
    skill.attack_time = sd("attackTime").map(|t| t / 1000.0).or_else(|| if skill.flag("attack") { env.weapon1_attack_rate.map(|r| 1.0 / r) } else { None });
    skill.crit_chance = sd("CritChance");
    skill.base_multiplier = sd("baseMultiplier").or_else(|| skill.level_row.as_ref().and_then(|r| r.get("baseMultiplier")));
    skill.damage_effectiveness = sd("damageEffectiveness").or_else(|| skill.level_row.as_ref().and_then(|r| r.get("damageEffectiveness")));
    skill.cooldown = sd("cooldown");
    skill.stored_uses = sd("storedUses");
    skill.duration = sd("duration");
    if skill.disabled.is_none() && res_pools.is_none() {
        skill.costs = skill_costs(cat, &skill);
    }
    // `doActorLifeManaSpiritReservation` has no disable check: a disabled skill (e.g. a Herald
    // whose weapon restriction fails) still reserves its level-row base through the player-only
    // skill ModDB PoB leaves it with (no support or own-stat mods).
    skill.reservation = if res_pools == Some([false, false, false]) {
        Reservation::default()
    } else {
        reservation_with_pools(cat, &skill, 0.0, res_pools)
    };
    skill
}

/// One minion skill of `createMinionSkills` (CAP-07 §6.5): level 1 or the highest level row
/// whose `levelRequirement` the minion meets, quality 0, the summoning skill's support list
/// (eligibility against the summoning skill's types, minus trigger and gem-only supports),
/// built over an empty parent — PoB builds it before the minion's ModDB is filled; offence
/// re-layers its mods over the final minion ModDB.
pub fn build_minion_skill<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, summoner: &ActiveSkill<'_>, effect: &'a GrantedEffect, ctx: &MinionSkillCtx<'_>, diags: &mut Vec<Diagnostic>) -> ActiveSkill<'a> {
    let mut level = crate::minions::minion_skill_level(effect, ctx.actor_level);
    if let Some(&gem_lvl) = ctx.socketed_levels.and_then(|m| m.get(&effect.id)) {
        if gem_lvl > 0 {
            level = level.min(gem_lvl);
        }
    }
    let d = Draft {
        group: summoner.group,
        gem_index: summoner.gem_index,
        effect_index: summoner.effect_index,
        effect,
        gem: None,
        name_spec: effect.name.clone(),
        authored_level: level,
        level: level as i64,
        quality: 0.0,
        corrupted: false,
        corrupt_level: None,
        from_item: false,
        slot: None,
        binding: summoner.binding,
        using_set: summoner.using_set,
        include_full_dps: false,
        stat_set_index: Some(1),
        skill_part: None,
        stage_count: None,
        minion: None,
        minion_skill: None,
        active_count: 1.0,
        gem_properties: Vec::new(),
        supports: summoner.support_list.clone(),
        superseded: Vec::new(),
    };
    let cond = |c: &str| ctx.player.conditions.get(c).copied().unwrap_or(false);
    let env = EnvFacts {
        env_set: summoner.using_set,
        weapon1: ctx.weapon1.map(str::to_string),
        weapon2: None,
        weapon1_attack_rate: ctx.weapon1_attack_rate,
        weapon2_is_shield: false,
        mode: [cond("Buffed"), cond("Combat"), cond("Effective")],
        doc,
        opts,
    };
    build_skill(cx, d, None, &env, None, Some(ctx), diags)
}
