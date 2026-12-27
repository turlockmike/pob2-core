//! The end-to-end Phase 2 pipeline (CAP-08 §5, §6.3, §6.4): BuildDoc → CAP-10 config (preset /
//! overrides) → CAP-04 effective tree → CAP-05 equipment → CAP-06 skills → player pools,
//! defences and skill exposure → offence and ailments of the chosen main socket group, in pure
//! Rust with no oracle data.
//!
//! PoB builds the active skill list before `calcs.perform` and reads main-skill facts (attack /
//! spell / hit / …) and exposure sources while setting combat conditions. Skill ModDBs here are
//! layered over a borrowed player ModDB, so the pipeline runs in two passes: a first env yields
//! the skill set whose facts feed the second env's `perform`; the skills are then resolved again
//! over the final player ModDB and the main skill runs through [`crate::offence::offence`].

mod fulldps_pass;
mod minion_buffs;
mod pass1;
mod pass2;

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::{ActorCtx, Mod, ModDB, ModKind, ModParser, QueryConfig, ReadTrace, Tag, TagKind};
use pob2_tree::{EffectiveTree, TreeItems, TreeOptions};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state, EquipmentOptions, EquipmentState};
use crate::gem::{GrantedEffect, SkillCatalog, StatMapEntry, StatMapItem};
use crate::minions::{build_cached_minion_base, build_minion_setup, create_minion_main_skill, create_minion_skills, create_minion_skills_for, create_minion_sweep_skills, install_fast_minion, install_fast_minion_ex, minion_offence, minion_offence_fulldps_sweep, minion_offence_fulldps_sweep_cached, minion_offence_main_sweep, probe_minion_inner_off_trace, probe_minion_off_reads_pools, CachedMinionBase, MinionEvaluation, MinionSetup};
use crate::offence::{gem_level_quality, offence, offence_on_ex, OffenceResult};
use crate::buffs::{collect_effects_ex, exposure_facts, split_global_effects, MinionSkillBuffs, SkillBuff, SkillEffects, SwapParryInfo};
use crate::perform::{attribs_bonuses, attribs_bonuses_scoped, attribs_bonuses_traced, buff_radii, init_env, init_env_cached, init_env_cached_ex, misc_buffs_wither, perform, perform_after_requirements, perform_after_requirements_player1_no_wither, perform_after_requirements_player2_no_wither, perform_before_attribs, perform_before_attribs_core1, perform_before_attribs_core1_post_minion, perform_before_attribs_core1_pre_minion, perform_before_attribs_core2, perform_before_attribs_enemy, perform_before_attribs_enemy_player, perform_before_attribs_flasks, perform_before_attribs_tail, perform_defence_core_plan, perform_defence_tail, perform_plan, perform_pre_defence, requirements, Env, InitEnvCache, MainSkillFacts, OffDefPlan, Output, PerformOptions, PlainJewelInitCache, SkillTypeCounts};
use crate::phase1::{tree_input, BuildOptions, TreeData};
use crate::reservation::{over_reserved_diagnostics, reservation_entries, ReservationEntry};
use crate::snapshot::TreeEdit;
use crate::skills::{main_group_weapon_set, resolve_skills, resolve_skills_scoped, resolve_skills_scoped_with_bounds, resolve_skills_sweep, ActiveSkill, CachedActiveSkill, GemRequirementRow, GrantedAttrBounds, SkillContext, SkillOptions, SkillScope, SkillSet};
use crate::tree::TreeInput;

pub(crate) use fulldps_pass::*;
pub use minion_buffs::*;
pub(crate) use pass1::*;
pub(crate) use pass2::*;

/// Per-evaluation inputs of the Phase 2 pipeline.
#[derive(Debug, Clone, Default)]
pub struct Phase2Options {
    /// Weapon set, config overrides (incl. the `enemyIsBoss` preset) and buff mode.
    pub build: BuildOptions,
    /// 1-based main socket group; `None` = the BuildDoc's.
    pub main_socket_group: Option<u32>,
    /// 1-based active skill of the main group; `None` = the BuildDoc's.
    pub main_active_skill: Option<u32>,
}

/// Resolved facts of the main skill (CAP-06 §4.3) for callers and parity checks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MainSkillSummary {
    pub group: usize,
    pub effect_id: String,
    pub level: u32,
    pub quality: f64,
    /// Applied supports (effect ids) in application order.
    pub supports: Vec<String>,
    pub skill_flags: BTreeSet<String>,
}

/// Every output of one Phase 2 evaluation.
#[derive(Debug, Clone)]
pub struct Phase2Evaluation {
    pub config: ConfigContext,
    /// Player outputs after `perform` (pools, defences, resistances).
    pub player: Output,
    /// Offence + ailment outputs of the main skill (`env.player.output` offence keys).
    pub offence: OffenceResult,
    pub main_skill: Option<MainSkillSummary>,
    /// Reserving skills of the env (per-group Spirit / Mana / Life reservation breakdown).
    pub reservations: Vec<ReservationEntry>,
    /// The main skill's minion (`env.minion`, `output.Minion`) when the main skill summons one
    /// (CAP-07).
    pub minion: Option<MinionEvaluation>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Phase2Evaluation {
    /// `env.player.output[key]`: the offence value, else the player (perform) value — PoB
    /// writes both stages into one output table.
    pub fn output(&self, key: &str) -> Option<f64> {
        self.offence.output.get(key).or_else(|| self.player.get(key))
    }

    /// The unsupported-hook diagnostics that bear on this evaluation: every
    /// `calc.unsupported_hook` (build-wide and main-skill offence) plus the
    /// `skill.unsupported_hook`s of the main skill itself. Hooks of other socket groups' skills
    /// stay in [`Self::diagnostics`] under their own `group N <effect>` subject but are not
    /// attributed to the main skill.
    pub fn unsupported_hooks(&self) -> Vec<Diagnostic> {
        self.diagnostics.iter().filter(|d| is_hook_of(d, self.main_skill.as_ref())).cloned().collect()
    }
}

/// `true` when `d` is an unsupported-hook diagnostic attributable to `main` (see
/// [`Phase2Evaluation::unsupported_hooks`]).
pub fn is_hook_of(d: &Diagnostic, main: Option<&MainSkillSummary>) -> bool {
    match d.code.as_str() {
        "calc.unsupported_hook" => true,
        "skill.unsupported_hook" => main.is_some_and(|m| {
            let data = d.data.as_ref();
            let group = data.and_then(|v| v.get("group")).and_then(serde_json::Value::as_u64);
            let skill = data.and_then(|v| v.get("skill")).and_then(serde_json::Value::as_str);
            group == Some(m.group as u64) && skill == Some(m.effect_id.as_str())
        }),
        _ => false,
    }
}

/// `actor.mainSkill.skillFlags` / `skillTypes` facts PoB reads in `calcs.perform` (§6.1).
pub fn main_skill_facts(cat: &SkillCatalog, s: &ActiveSkill<'_>) -> MainSkillFacts {
    let t = |n: &str| s.has_type(cat, n);
    let f = |n: &str| s.flag(n);
    MainSkillFacts {
        attack: f("attack"),
        spell: f("spell"),
        hit: f("hit"),
        fake_hit: f("fakeHit"),
        minion: f("minion"),
        duration: f("duration"),
        totem: f("totem"),
        trap: f("trap"),
        mine: f("mine"),
        triggered: f("triggered"),
        movement: t("Movement"),
        channel: t("Channel"),
        vaal: t("Vaal"),
        bear: t("Bear"),
        wolf: t("Wolf"),
        wyvern: t("Wyvern"),
    }
}

/// `hasActiveSkillExposureSource` over the skill list, per element (Fire, Cold, Lightning).
pub fn skill_exposure_sources(env: &Env<'_>, set: &SkillSet<'_>) -> [bool; 3] {
    let mut out = [false; 3];
    for (i, e) in ["Fire", "Cold", "Lightning"].iter().enumerate() {
        let name = format!("{e}ExposureChance");
        out[i] = set.skills.iter().any(|s| {
            s.cfg.with(|q| {
                let mut q = *q;
                q.actors = crate::offence::Off::actors(env);
                s.skill_mod_db.has_mod(ModKind::Base, &q, &[&name]) || s.skill_mod_db.has_mod(ModKind::Flag, &q, &["InflictExposure"])
            })
        });
    }
    out
}

/// The skill loop's distinct granted-effect counts over the skill list (`activeSkillList`,
/// incl. other-set skills of a paired env): `Minion` + `Persistent` skills, `CrossbowAmmoSkill`
/// and `Grenade` skills, each counted once per granted effect id.
pub fn skill_type_counts(cat: &SkillCatalog, set: &SkillSet<'_>) -> SkillTypeCounts {
    skill_type_counts_for(cat, set, crate::constants::RulesVersion::V0_5)
}

/// [`skill_type_counts`] under an explicit [`RulesVersion`]. Under `V1_0`, `Summon Spectre` counts
/// toward both `PersistentMinionTypes` (Muster) and `UndeadMinion` (Undead category).
pub fn skill_type_counts_for(cat: &SkillCatalog, set: &SkillSet<'_>, rules: crate::constants::RulesVersion) -> SkillTypeCounts {
    let distinct = |pred: &dyn Fn(&ActiveSkill<'_>) -> bool| set.skills.iter().filter(|s| pred(s)).map(|s| s.effect.id.as_str()).collect::<BTreeSet<_>>().len() as f64;
    let distinct_minion = |pred: &dyn Fn(&ActiveSkill<'_>) -> bool| {
        set.skills
            .iter()
            .filter(|s| pred(s))
            .map(|s| (s.effect.id.as_str(), s.minion.as_deref()))
            .collect::<BTreeSet<_>>()
            .len() as f64
    };
    let is_spectre = |s: &ActiveSkill<'_>| s.effect.id.starts_with("SummonSpectre") || s.effect.name == "Summon Spectre";
    let is_undead = |s: &ActiveSkill<'_>| {
        is_spectre(s)
            || s.effect.id == "RagingSpiritsPlayer"
            || s.has_type(cat, "CreatesUndeadMinion")
            || s.has_type(cat, "CreatesSkeletonMinion")
            || (s.has_type(cat, "Minion")
                && (matches!(s.effect.name.as_str(), "Raise Zombie" | "Unearth")
                    || s.effect.name.starts_with("Skeletal ")))
    };
    // 1.0 Muster ("different type of Reviving Undead Minion"): Persistent + Undead, excluding
    // inherently temporary Duration skills like Raging Spirits (checking the base effect's types
    // so supports like Last Gasp adding `Duration` do not disqualify reviving minions), with
    // distinct Spectres counted separately.
    let dur_id = cat.skill_types.id("Duration");
    let is_reviving_undead = |s: &ActiveSkill<'_>| {
        is_undead(s) && (s.has_type(cat, "Persistent") || is_spectre(s)) && !dur_id.is_some_and(|id| s.effect.skill_types.contains(&id))
    };
    let undead_minion_count: f64 = set
        .skills
        .iter()
        .filter(|s| is_undead(s) && s.effect_index == 1)
        .map(|s| s.active_count.max(1.0))
        .sum();
    let undead_minion_types = distinct_minion(&is_undead);
    SkillTypeCounts {
        persistent_minion_types: distinct(&|s| (s.has_type(cat, "Minion") && s.has_type(cat, "Persistent")) || (rules.is_1_0() && is_spectre(s))),
        persistent_undead_minion_types: distinct_minion(&is_reviving_undead),
        undead_minion_types,
        undead_minion_count: undead_minion_count.max(undead_minion_types),
        ammo_types: distinct(&|s| s.has_type(cat, "CrossbowAmmoSkill")),
        grenade_types: distinct(&|s| s.has_type(cat, "Grenade")),
    }
}

/// The non-damaging ailment step of `calcs.perform` (before offence): `Maximum<Ailment>` from the
/// ailment data plus the skills' `<Ailment>Max`, `Current<Ailment>` from configured / player
/// sources floored to the ailment precision, and the enemy mods of the current Chill / Shock
/// (`ActionSpeed` / `DamageTaken` while Chilled / Shocked) and their effect multipliers.
pub fn non_damaging_ailments(game: &GameData, player: &ModDB<'_>, enemy: &mut ModDB<'static>, output: &mut Output, set: &SkillSet<'_>) {
    // `modDB` queries see the enemy actor (`ActorCondition enemy …` tags, e.g. the base
    // `ShockBase` / `ChillBase` that apply while the enemy is Shocked / Chilled).
    fn pq<'q>(player: &'q ModDB<'q>, enemy: &'q ModDB<'q>) -> QueryConfig<'q> {
        QueryConfig { actors: ActorCtx { enemy: Some(enemy), player: Some(player), ..Default::default() }, ..QueryConfig::new() }
    }
    let main = set.main();
    for (ailment, cond) in [("Chill", "Chilled"), ("Shock", "Shocked")] {
        let data = game.combat.non_damaging.get(ailment).cloned().unwrap_or_default();
        let eq = QueryConfig::new();
        if enemy.flag(&eq, &[&format!("Condition:Already{cond}")]) {
            continue;
        }
        let (bn, on, mn) = (format!("{ailment}Base"), format!("{ailment}Override"), format!("{ailment}Minimum"));
        let rows: Vec<(String, f64, Option<String>)> = player.tabulate(Some(ModKind::Base), &pq(player, enemy), &[&bn, &on, &mn]).into_iter().map(|r| (r.modifier.name.clone(), r.value.as_f64().unwrap_or(0.0), r.modifier.source_label.clone())).collect();
        let (mut over, mut minimum) = (0.0f64, 0.0);
        for (name, value, source) in rows {
            let mut effect = value;
            if name == on {
                let mut m = Mod::flag(&format!("Condition:{cond}"));
                m.source_label = source;
                enemy.add_mod(m);
            }
            if name == bn || name == mn {
                if let Some(ms) = main {
                    let (em, sm) = (format!("Enemy{ailment}Magnitude"), format!("Self{ailment}Magnitude"));
                    let skill_mod = ms.cfg.with(|q| {
                        let n = [em.as_str(), "AilmentMagnitude"];
                        (1.0 + ms.skill_mod_db.sum(ModKind::Inc, q, &n) / 100.0) * ms.skill_mod_db.more(q, &n)
                    });
                    let n = [sm.as_str(), "AilmentMagnitude"];
                    effect *= skill_mod * (1.0 + enemy.sum(ModKind::Inc, &eq, &n) / 100.0) * enemy.more(&eq, &n);
                }
                if name == mn {
                    minimum += effect;
                }
            }
            over = f64::max(f64::max(over, effect), minimum);
        }
        let mx = format!("{ailment}Max");
        let max = match player.override_val(&pq(player, enemy), &[&mx]).and_then(|v| v.as_f64()) {
            Some(m) => m,
            None => {
                // Full skill list order; an omitted skill (scoped pass 2) has no own `<Ailment>Max`
                // mod and the player's are untagged, so its layered sum is `0.0 + player`.
                let p = || player.sum(ModKind::Base, &QueryConfig::new(), &[&mx]);
                let mut built = set.skills.iter();
                (0..set.skills.len() + set.omitted.len())
                    .map(|pos| match set.omitted.binary_search(&pos) {
                        Ok(_) => {
                            let p = p();
                            data.max + (0.0 + p) - p
                        }
                        Err(_) => built.next().map_or(0.0, |s| data.max + s.skill_mod_db.sum(ModKind::Base, &QueryConfig::new(), &[&mx]) - p()),
                    })
                    .fold(0.0, f64::max)
            }
        };
        output.set(format!("Maximum{ailment}"), max);
        let p10 = libm::pow(10.0, data.precision);
        let val = enemy.sum(ModKind::Base, &eq, &[&format!("{ailment}Val")]);
        let current = libm::floor(f64::min(f64::max(over, val), max) * p10) / p10;
        output.set(format!("Current{ailment}"), current);
        let tag = Tag::condition(cond);
        let can_stack = player.flag(&pq(player, enemy), &[&format!("{ailment}CanStack")]);
        if ailment == "Chill" {
            if !can_stack {
                let mut m = Mod::num("ActionSpeed", ModKind::Inc, -current).tag(tag.clone());
                m.source_label = Some("Chill".into());
                enemy.add_mod(m);
            }
            if player.flag(&pq(player, enemy), &["ChillEffectIncDamageTaken"]) {
                let mut m = Mod::num("DamageTaken", ModKind::Inc, current).tag(tag.clone());
                m.source_label = Some("Asphyxia's Wrath".into());
                enemy.add_mod(m);
            }
        } else {
            let mut m = Mod::num("DamageTaken", ModKind::Inc, current).tag(tag.clone());
            if can_stack {
                let limit = player.override_val(&pq(player, enemy), &["ShockStacksMax"]).and_then(|v| v.as_f64()).unwrap_or_else(|| player.sum(ModKind::Base, &pq(player, enemy), &["ShockStacksMax"]));
                m = m.tag(Tag::new(TagKind::Multiplier).with("var", "ShockStacks").with("limit", limit));
                let stacks = f64::min(enemy.sum(ModKind::Base, &eq, &["Multiplier:ShockStacks"]), limit);
                output.set("ShockStackCount", stacks);
                output.set("CurrentShock", current * stacks);
            }
            m.source_label = Some("Shock".into());
            enemy.add_mod(m);
        }
        let mut already = Mod::flag(&format!("Condition:Already{cond}")).tag(tag);
        already.source_label = Some(String::new());
        enemy.add_mod(already);
    }
    let eq = QueryConfig::new();
    for (k, cur) in [("Multiplier:ChillEffect", "CurrentChill"), ("Multiplier:ShockEffect", "CurrentShock")] {
        let have = enemy.sum(ModKind::Base, &eq, &[k]);
        if have < output.num(cur) {
            enemy.add_mod(Mod::num(k, ModKind::Base, output.num(cur) - have));
        }
    }
}

/// Skill options of an evaluation.
pub(crate) fn skill_options(opts: &Phase2Options, weapon_set: u8, config: &ConfigContext) -> SkillOptions {
    let enemy_distance = config.input.get("enemyDistance").or_else(|| config.placeholder.get("enemyDistance")).and_then(crate::config::as_num);
    SkillOptions { weapon_set: Some(weapon_set), main_socket_group: opts.main_socket_group, main_active_skill: opts.main_active_skill, enemy_distance, ..Default::default() }
}

/// Effective tree and CAP-04 tree input of one weapon set. With `edit`, the built tree is
/// replaced by its what-if copy ([`TreeEdit::apply`]).
#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) fn set_tree(pack: &Pack, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>) -> (EffectiveTree, TreeInput) {
    set_tree_for(pack, parser, tree, doc, config, weapon_set, edit, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set_tree_for(pack: &Pack, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>, radius_scale: Option<f64>) -> (EffectiveTree, TreeInput) {
    let items = TreeItems::from_doc(pack, &tree.ctx.graph, parser, doc);
    let tree_opts = TreeOptions { weapon_set, ignore_jewel_limits: config.flag("ignoreJewelLimits"), radius_scale };
    let mut effective = EffectiveTree::build(&tree.ctx, parser, pob2_tree::Allocation::from_doc(doc), &items, tree_opts);
    if let Some(e) = edit {
        effective = e.apply(parser, &effective);
    }
    let tinput = tree_input(&effective, Arc::clone(&tree.catalog));
    (effective, tinput)
}

/// Effective tree, CAP-04 tree input and CAP-05 equipment of one weapon set.
/// With `edit`, the built tree is replaced by its what-if copy ([`TreeEdit::apply`]).
#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) fn set_inputs(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>) -> (EffectiveTree, TreeInput, EquipmentState) {
    set_inputs_for(pack, game, parser, tree, doc, config, weapon_set, edit, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn set_inputs_for(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>, rules: Option<crate::constants::RulesVersion>) -> (EffectiveTree, TreeInput, EquipmentState) {
    let resolved = rules.unwrap_or_else(|| game.default_rules());
    let radius_scale = (resolved.is_1_0() && !game.default_rules().is_1_0()).then_some(0.7);
    let (effective, tinput) = set_tree_for(pack, parser, tree, doc, config, weapon_set, edit, radius_scale);
    let equipment = equipment_state(game, parser, doc, &tinput, config, &EquipmentOptions { weapon_set, quality_cap: resolved.is_1_0().then_some(50.0), ..Default::default() });
    (effective, tinput, equipment)
}

/// The weapon set an evaluation runs in: the forced one, else the main socket group's
/// (`env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`).
pub(crate) fn eval_weapon_set(doc: &BuildDoc, opts: &Phase2Options) -> u8 {
    opts.build.weapon_set.unwrap_or_else(|| main_group_weapon_set(doc, opts.main_socket_group)).clamp(1, 2)
}

/// One-call end-to-end Phase 2 evaluation of a BuildDoc: config, effective tree, equipment,
/// skills, player pipeline and the main skill's offence / ailments.
///
/// The env evaluates in the main socket group's weapon set unless the options force one
/// (`env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`). When an
/// enabled group is bound to the other set, PoB builds that set's env (`initEnv` with the other
/// weapon set and that group as main skill) and swaps every other-set group's skills into this
/// env's skill list: their buffs, debuffs and curses are computed over the other set's player
/// and applied here, while their reservation counts only with `reservesInAllWeaponSets`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_build_phase2(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options) -> Phase2Evaluation {
    run_phase2(pack, game, parser, tree, cat, doc, opts, None, None)
}

/// Read-only hooks into the final state of one Phase 2 evaluation (CAP-08 §6.7). Breakdown mode
/// ([`crate::breakdown`]) tabulates its queries here; [`evaluate_build_phase2`] passes no probe,
/// so the normal path neither allocates breakdown rows nor resolves source labels.
pub(crate) trait Phase2Probe {
    /// After the main skill's offence: the final player / enemy env and the resolved skill set.
    fn player(&mut self, env: &Env<'_>, set: &SkillSet<'_>, config: &ConfigContext);
    /// After the minion's offence (only when the main skill has a minion): the env with
    /// `env.minion` set and the minion's skills (layered over the pre-offence minion ModDB).
    fn minion(&mut self, env: &mut Env<'_>, skills: &[ActiveSkill<'_>]);
}

/// [`evaluate_build_phase2`] with an optional [`Phase2Probe`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_phase2(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, probe: Option<&mut dyn Phase2Probe>, edit: Option<&TreeEdit>) -> Phase2Evaluation {
    let skip_legacy_quests = crate::phase1::doc_has_tree_quest_nodes(&tree.ctx.graph, doc);
    let config = ConfigContext::resolve_ex(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level, skip_legacy_quests);
    let weapon_set = eval_weapon_set(doc, opts);
    let rules = opts.build.perform.rules;
    let (effective, tinput, equipment) = set_inputs_for(pack, game, parser, tree, doc, &config, weapon_set, edit, rules);
    let other_set: OnceCell<(EffectiveTree, TreeInput, EquipmentState)> = OnceCell::new();
    let other = || {
        let (_, t, e) = other_set.get_or_init(|| set_inputs_for(pack, game, parser, tree, doc, &config, 3 - weapon_set, edit, rules));
        (t, e)
    };
    let pass1 = run_pass1(pack, game, cat, doc, opts, &config, weapon_set, &tinput, &equipment, &other);
    run_pass2_with_pass1(game, cat, doc, opts, Cow::Owned(config), weapon_set, &effective.diagnostics, &tinput, &equipment, Cow::Owned(pass1), probe, Pass2Skills::All)
}
