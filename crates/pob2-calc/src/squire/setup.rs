//! Pass 1 of the Squire: its socketed gems, its gear and the actor the rest of the engine sees.

use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_model::{BuildDoc, GemInstance};
use pob2_mods::round::round0;
use pob2_mods::{Mod, ModKind};

use super::{extract_squire_gear, is_squire_skill_id, values, SquireAttack, SquireDebuffs, SquireGear, SquireSetup, SquireSocketedGem};
use super::{SQUIRE_MINION_ID, SQUIRE_MINION_NAME};
use crate::constants::GameData;
use crate::gem::{GemData, GrantedEffect, SkillCatalog};
use crate::minions::{BaseStats, MinionActor, MinionKind, MinionSetup, MinionTemplate, MinionWeapon, CAP07};
use crate::perform::{sourced, Env};
use crate::skills::{ActiveSkill, SkillSet};

/// Reach of the Squire's quarterstaff.
const ATTACK_RANGE: f64 = 13.0;

/// Build the [`MinionSetup`] of a `Summon Squire` skill.
pub fn build_squire_setup(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    env: &Env<'_>,
    set: &SkillSet<'_>,
    summoner: &ActiveSkill<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> MinionSetup {
    let eff_gem_level = summoner.level.max(1);
    // `mercenary_companion_level_equals_player_level_minus_1`.
    let level = (env.level - 1.0).max(1.0);
    let stats = constant_stats(summoner.effect);
    // An `EquipmentState` that was not made by `equipment_state_parsed` holds no Squire gear.
    let gear = env.equipment.squire_gear.clone().unwrap_or_else(|| extract_squire_gear(game, None, Some(doc)));

    let mut actor_diags = Vec::new();
    if gear.defaulted {
        let d = Diagnostic::warning(
            "minion.squire_gear_defaulted",
            CAP07,
            format!("group {} {}", summoner.group, summoner.effect.id),
            "no Squire ItemSet attached; using default Lv65 Quarterstaff (250-420 phys, 10% crit, 1.50 APS)",
        )
        .with_data(serde_json::json!({"group": summoner.group}));
        actor_diags.push(d);
    }
    actor_diags.push(Diagnostic::info("minion.squire_estimate", CAP07, format!("group {} {}", summoner.group, summoner.effect.id), values::ESTIMATE_NOTE));
    diagnostics.extend(actor_diags.iter().cloned());

    let socketed_gems = socketed_gems(cat, doc, set, summoner, gear.melee_skill_levels());
    let mut attack_ids: Vec<String> = Vec::new();
    let mut socketed_skill_levels: BTreeMap<String, u32> = BTreeMap::new();
    for g in socketed_gems.iter().filter(|g| !g.is_support) {
        let Some(id) = &g.effect_id else { continue };
        if !attack_ids.contains(id) {
            attack_ids.push(id.clone());
        }
        socketed_skill_levels.insert(id.clone(), g.eff_level);
    }
    if attack_ids.is_empty() {
        attack_ids.push("MeleeAtAnimationSpeed".into());
    }
    let main_skill = cat.effect(&attack_ids[0]).map(|e| crate::minions::minion_skill_facts(cat, e));

    // Mods of the minion's own ModDB, so that `perform_pools` (`TotalCompanionLife`) has the
    // Squire's Life too.
    let mut extra_skill_mods = summoner.extra_skill_mod_list.clone();
    if gear.has_no_str_life() {
        extra_skill_mods.push(sourced(Mod::flag("NoStrBonusToLife"), "Irongrasp"));
    }
    let gear_life = gear.sum(|s| s.life);
    if gear_life != 0.0 {
        extra_skill_mods.push(sourced(Mod::num("Life", ModKind::Base, gear_life), "Squire Gear"));
    }
    let minion_modifiers = summoner.cfg.with(|q| {
        let mut q = *q;
        q.actors = crate::offence::Off::actors(env);
        crate::minions::skill_minion_modifiers_own_pub(&summoner.skill_mod_db, &q, SQUIRE_MINION_ID)
    });

    MinionSetup {
        group: summoner.group,
        skill_id: summoner.effect.id.clone(),
        skill_display_name: summoner.display_name.clone(),
        extra_skill_mods,
        minion_modifiers,
        companion: true,
        summon_beast: false,
        spectre: false,
        undamageable: false,
        disabled: summoner.disabled.is_some() || summoner.flag("disable"),
        use_bow_and_quiver: false,
        uses: Vec::new(),
        skill_cfg: summoner.cfg.clone(),
        main_skill,
        derived: Vec::new(),
        limit: None,
        socketed_skill_levels,
        actor: MinionActor {
            count: summoner.active_count.max(1.0),
            diagnostics: actor_diags,
            ..squire_actor(game, level, &stats, &gear, attack_ids)
        },
        squire: Some(SquireSetup {
            eff_gem_level,
            gem_quality: round0(summoner.quality).max(0.0) as u32,
            stats,
            socketed_gems,
            gear,
            debuffs: debuffs(doc, env, set),
        }),
    }
}

/// The Squire as a minion: a template of unit scale with the gear's weapon and defences.
fn squire_actor(game: &GameData, level: f64, stats: &BTreeMap<String, f64>, gear: &SquireGear, skill_list: Vec<String>) -> MinionActor {
    let w = &gear.weapon;
    let attack_rate = w.aps.max(0.5);
    let crit_chance = if w.has_crit_chance { w.crit_chance.max(0.0) } else { w.crit_chance.max(5.0) };
    let resists = [values::ELEMENTAL_RESIST, values::ELEMENTAL_RESIST, values::ELEMENTAL_RESIST, 0.0];
    let template = MinionTemplate {
        id: SQUIRE_MINION_ID.into(),
        name: SQUIRE_MINION_NAME.into(),
        life: 1.0,
        energy_shield: None,
        armour: Some(0.0),
        evasion: Some(0.0),
        resists,
        companion_resists: resists,
        damage: 1.0,
        damage_spread: 0.0,
        attack_time: 1.0 / attack_rate,
        base_damage_ignores_attack_speed: true,
        crit_chance,
        attack_range: Some(ATTACK_RANGE),
        weapon_type1: Some("Staff".into()),
        weapon_type2: None,
        skill_list: skill_list.clone(),
        mod_list: vec![
            sourced(Mod::num("DamageTaken", ModKind::More, stat(stats, "active_skill_minion_damage_taken_+%_final")), SQUIRE_MINION_NAME),
            sourced(Mod::num("LifeRegenPercent", ModKind::Base, values::LIFE_REGEN_PCT), SQUIRE_MINION_NAME),
        ],
        monster_tags: vec!["companion".into()],
        limit: Some("ActiveCompanionLimit".into()),
        hostile: false,
        spectre_reservation: None,
        companion_reservation: None,
    };
    MinionActor {
        kind: MinionKind::Companion,
        level,
        base: BaseStats {
            level,
            life: values::base_life(&game.minion.ally_life, level),
            life_to_energy_shield: None,
            armour: gear.sum(|s| s.armour),
            evasion: gear.sum(|s| s.evasion),
            base_damage: 0.5 * (w.phys_min + w.phys_max),
            physical_min: w.phys_min,
            physical_max: w.phys_max,
            attack_rate,
        },
        weapon: MinionWeapon {
            weapon_type: "Staff".into(),
            attack_rate,
            crit_chance,
            physical_min: w.phys_min,
            physical_max: w.phys_max,
            range: Some(ATTACK_RANGE),
            from_player: false,
            damage: BTreeMap::from([("PhysicalMin".into(), w.phys_min), ("PhysicalMax".into(), w.phys_max)]),
            attack_speed_inc: 0.0,
        },
        weapon2_type: None,
        skill_list,
        main_skill_index: 1,
        count: 1.0,
        diagnostics: Vec::new(),
        template: Arc::new(template),
    }
}

/// Every enabled gem next to `Summon Squire` in its socket group.
fn socketed_gems(cat: &SkillCatalog, doc: &BuildDoc, set: &SkillSet<'_>, summoner: &ActiveSkill<'_>, gear_levels: i32) -> Vec<SquireSocketedGem> {
    let Some(group) = summoner.group.checked_sub(1).and_then(|i| doc.groups().get(i)) else {
        return Vec::new();
    };
    group
        .gems
        .iter()
        .filter(|g| g.enabled && !g.name_spec.trim().eq_ignore_ascii_case(SQUIRE_MINION_NAME) && !g.skill_id.as_deref().is_some_and(is_squire_skill_id))
        .map(|g| socketed_gem(cat, set, summoner, g, gear_levels))
        .collect()
}

fn socketed_gem(cat: &SkillCatalog, set: &SkillSet<'_>, summoner: &ActiveSkill<'_>, g: &GemInstance, gear_levels: i32) -> SquireSocketedGem {
    let name_spec = g.name_spec.trim();
    let gem = g.gem_id.as_deref().and_then(|id| cat.gem(id)).or_else(|| cat.gem_for_display_name(name_spec));
    let effect_id = g.skill_id.clone().or_else(|| gem.map(|gd| gd.granted_effect_id.clone()));
    let effect = effect_id.as_deref().and_then(|id| cat.effect(id));
    let is_support = g.support || gem.is_some_and(|gd| gd.support) || effect.is_some_and(|e| e.support);
    let name = if !name_spec.is_empty() {
        name_spec.to_owned()
    } else {
        gem.map(|gd| gd.name.clone()).or_else(|| effect.map(|e| e.name.clone())).or_else(|| effect_id.clone()).unwrap_or_default()
    };
    // The resolved skill has the bonuses to gem level and quality.
    let resolved = set.skills.iter().find(|o| {
        !is_support
            && o.group == summoner.group
            && !is_squire_skill_id(&o.effect.id)
            && (effect_id.as_deref() == Some(o.effect.id.as_str()) || o.effect.name.eq_ignore_ascii_case(&name))
    });
    let (req_level, [req_str, req_dex, req_int]) = gem.map_or((0.0, [0.0; 3]), |gd| gem_requirements(gd, effect, g.level, is_support));
    let eff_level = resolved.map_or_else(|| (g.level as i32 + g.corrupt_level.unwrap_or(0)).max(1) as u32, |a| a.level.max(1));
    SquireSocketedGem {
        is_support,
        stats: effect.map(constant_stats).unwrap_or_default(),
        attack: effect.filter(|_| !is_support).map(|e| attack(e, eff_level as i32 + gear_levels)),
        eff_level,
        quality: resolved.map_or(g.quality, |a| round0(a.quality).max(0.0) as u32),
        attr_bonus: gem_attr_bonus(gem, effect.and_then(|e| e.color)),
        req_level,
        req_str,
        req_dex,
        req_int,
        name,
        effect_id,
    }
}

/// The constant stats of every stat set of a skill, by game stat id.
fn constant_stats(effect: &GrantedEffect) -> BTreeMap<String, f64> {
    effect.stat_sets.iter().flat_map(|s| &s.constant_stats).cloned().collect()
}

fn stat(stats: &BTreeMap<String, f64>, id: &str) -> f64 {
    stats.get(id).copied().unwrap_or(0.0)
}

/// Damage and speed of an attack at `level`. Tempest Bell deals its damage with its shockwaves,
/// every other attack with its main hit.
fn attack(effect: &GrantedEffect, level: i32) -> SquireAttack {
    let level = level.clamp(1, effect.level_border().max(1) as i32) as u32;
    let row = |key: &str| effect.level(level).and_then(|r| r.get(key));
    let shockwave = effect.stat_sets.iter().find(|s| s.constant_stats.iter().any(|(id, _)| id == values::BELL_COOLDOWN_STAT));
    // The data leaves out a multiplier of exactly 1.
    let damage = match shockwave {
        Some(set) => set.levels.get(&level).and_then(|l| l.extra.get("baseMultiplier").copied()),
        None => row("baseMultiplier"),
    };
    SquireAttack { damage: damage.unwrap_or(1.0), speed: 1.0 + row("attackSpeedMultiplier").unwrap_or(0.0) / 100.0, added_time: row("additionalAttackTime").unwrap_or(0.0) }
}

/// Level and `[Str, Dex, Int]` a gem asks for.
fn gem_requirements(gem: &GemData, effect: Option<&GrantedEffect>, level: u32, is_support: bool) -> (f64, [f64; 3]) {
    let level = effect.map_or(level, |e| crate::gem::validate_gem_level(e, level, Some(gem.natural_max_level)));
    let req_level = effect.and_then(|e| e.level(level)).map_or(0.0, |r| r.level_requirement);
    (req_level, [gem.req_str, gem.req_dex, gem.req_int].map(|r| crate::gem::gem_stat_requirement(req_level, r, is_support)))
}

/// Attributes `[Str, Dex, Int]` a socketed gem grants, from the attributes its requirements or tags
/// name, else from its colour.
fn gem_attr_bonus(gem: Option<&GemData>, color: Option<f64>) -> [i32; 3] {
    if let Some(g) = gem {
        let mut has = [g.req_str, g.req_dex, g.req_int].map(|r| r > 0.0);
        if has == [false; 3] {
            has = ["strength", "dexterity", "intelligence"].map(|t| g.has_tag(t));
        }
        let each = |v: i32| has.map(|h| if h { v } else { 0 });
        match has.iter().filter(|h| **h).count() {
            1 => return each(values::GEM_ATTRIBUTE),
            2 => return each(values::HYBRID_GEM_ATTRIBUTE),
            3 => return values::TRIPLE_GEM_ATTRIBUTES,
            _ => {}
        }
    }
    match color.map(|c| round0(c) as i32) {
        Some(c @ 1..=3) => std::array::from_fn(|i| if i as i32 + 1 == c { values::GEM_ATTRIBUTE } else { 0 }),
        _ => [0; 3],
    }
}

/// Debuffs any enabled skill or gem of the build brings.
fn debuffs(doc: &BuildDoc, env: &Env<'_>, set: &SkillSet<'_>) -> SquireDebuffs {
    let mut out = SquireDebuffs {
        minion_wither: env.player.mods("MinionModifier").iter().any(|m| format!("{m:?}").contains("Wither")),
        ..Default::default()
    };
    // Resolved skills, which include the ones of passives and items.
    for sk in set.skills.iter().filter(|sk| sk.disabled.is_none()) {
        let id = sk.effect.id.to_ascii_lowercase();
        let name = sk.effect.name.to_ascii_lowercase();
        out.malice |= name == "malice" || id.contains("malice");
        out.vulnerability |= name == "vulnerability" || id.contains("vulnerability");
        out.armour_break |= name.contains("armour breaker");
        for sup in &sk.support_list {
            out.add_support(&sup.name.to_ascii_lowercase());
        }
    }
    for gem in doc.groups().iter().filter(|g| g.enabled).flat_map(|g| &g.gems).filter(|g| g.enabled) {
        let name = gem.name_spec.trim().to_ascii_lowercase();
        out.malice |= name == "malice";
        out.vulnerability |= name == "vulnerability";
        out.armour_break |= name == "armour breaker";
        out.add_support(&name);
    }
    out
}

impl SquireDebuffs {
    fn add_support(&mut self, name: &str) {
        let uruks = name == "uruk's smelting";
        self.uruks_smelting |= uruks;
        self.armour_break |= uruks || name.starts_with("armour demolisher") || name == "splinter";
    }
}
