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
    let config = ConfigContext::resolve(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level);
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

/// Everything pass 1 of [`run_phase2`] hands to pass 2: the perform options carrying the main
/// skill's facts, exposure sources and skill-type counts, the collected skill effects, the
/// reservation / gem requirement rows and the minion setups.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pass1Output {
    pub popts: PerformOptions,
    pub effects: SkillEffects,
    pub reservations: Vec<ReservationEntry>,
    pub gem_requirements: Vec<GemRequirementRow>,
    pub minion_setups: Vec<MinionSetup>,
    pub main_minion: Option<usize>,
    pub minion_diagnostics: Vec<Diagnostic>,
    /// The env had a paired other-weapon-set env (`env.weaponSetEnvs`).
    pub has_paired_env: bool,
}

/// Pass 1: skill facts, buffs / debuffs / curses and exposure sources for perform, over the
/// weapon set's tree input and equipment; `other` yields the other set's inputs, called only
/// when the env has a paired other-set env.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState)) -> Pass1Output {
    pass1_core(pack, game, cat, doc, opts, config, weapon_set, tinput, equipment, other, false, false, None, None, None, false).0
}

/// Exact attribute threshold guard for item-granted skill levels in Pass 1 (CAP-09 §6.2).
///
/// When `resolve_skills` reads `Str`/`Dex`/`Int` solely to compute `granted_skill_level`, tree
/// edits that only change flat `Base` attributes without crossing `[min_req, next_req)` leave
/// `Pass1Output` bit-identical.
#[derive(Debug, Clone)]
pub(crate) struct Pass1AttrGuard {
    pub bounds: GrantedAttrBounds,
    /// Pre-edit `ModDB::sum(Base, attr)` for `[Str, Dex, Int]`.
    pub base_sum: [f64; 3],
    /// Pre-edit `ModDB::sum(Inc, attr)` for `[Str, Dex, Int]`.
    pub base_inc: [f64; 3],
    /// Pre-edit `ModDB::more(attr)` for `[Str, Dex, Int]`.
    pub base_more: [f64; 3],
    /// Pre-edit `override_val(attr).is_some()` for `[Str, Dex, Int]`.
    pub has_override: [bool; 3],
}

/// What a traced Pass-1 stage wrote to `env.player` (mods, actor stats, actor conditions).
#[derive(Default, Clone)]
struct PlayerWrites {
    mods: Vec<String>,
    stats: Vec<String>,
    conds: Vec<String>,
}

impl PlayerWrites {
    /// Merge another [`PlayerWrites`] into `self`.
    fn extend(&mut self, other: PlayerWrites) {
        self.mods.extend(other.mods);
        self.stats.extend(other.stats);
        self.conds.extend(other.conds);
    }

    /// `true` when `consumer` could have observed anything written by this block.
    fn observed_by(&self, consumer: &ReadTrace) -> bool {
        consumer.queried_all
            || self.mods.iter().any(|m| consumer.stats.contains_key(m.as_str()))
            || self.stats.iter().any(|s| consumer.actor_stats.contains(s.as_str()))
            || self.conds.iter().any(|c| consumer.actor_conditions.contains(c.as_str()))
    }
}

/// Run `f(env)` inside its own [`ReadTrace::scope`] while recording every mod bucket, actor stat,
/// and actor condition written to `env.player` (diffing outside the scope so `.names()` never sets
/// `queried_all`).
fn trace_env_block<R>(env: &mut Env<'_>, f: impl FnOnce(&mut Env<'_>) -> R) -> (R, ReadTrace, PlayerWrites) {
    let (mod_counts, stats_before, conds_before) = ReadTrace::isolated(|| {
        let mod_counts: pob2_mods::db::FxHashMap<String, usize> = env.player.names().map(|n| (n.to_string(), env.player.mods(n).len())).collect();
        let stats_before: pob2_mods::db::FxHashMap<String, f64> = env.player.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect();
        let conds_before: pob2_mods::db::FxHashMap<String, bool> = env.player.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect();
        (mod_counts, stats_before, conds_before)
    });
    let (res, read) = ReadTrace::scope(|| f(env));
    let (mods, stats, conds) = ReadTrace::isolated(|| {
        let mods = env
            .player
            .names()
            .filter(|&n| env.player.mods(n).len() > mod_counts.get(n).copied().unwrap_or(0))
            .map(str::to_string)
            .collect();
        let stats = env
            .player
            .stats
            .iter()
            .filter(|&(k, &v)| stats_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
            .map(|(k, _)| k.to_string())
            .collect();
        let conds = env
            .player
            .conditions
            .iter()
            .filter(|&(k, &v)| conds_before.get(k).copied() != Some(v))
            .map(|(k, _)| k.to_string())
            .collect();
        (mods, stats, conds)
    });
    (res, read, PlayerWrites { mods, stats, conds })
}

/// Cached Stage-A outputs of Pass 1 (everything before [`collect_effects`]), allowing overlays
/// that only affect `collect_effects` (e.g. `CurseEffect`, `CurseEffectOnSelf`, `Magnitude`,
/// `EnemyModifier`, `BuffEffect`, `AuraEffect`) to recompute `SkillEffects` directly without
/// re-resolving all socket groups or minion setups.
#[derive(Debug, Clone)]
pub(crate) struct CachedPass1StageA {
    /// Only skills with non-empty `buffs` or own `Condition:CanWither` mods.
    pub skills: Vec<CachedActiveSkill>,
    pub buffs: Vec<Vec<SkillBuff>>,
    pub minion_buffs: Vec<(Vec<CachedActiveSkill>, Vec<Vec<SkillBuff>>)>,
    pub has_player_skill: bool,
    pub has_minion_skill: bool,
    pub swap_parry: Option<SwapParryInfo>,
    /// Exact backward-closed read trace of Stage A (excludes `collect_effects` reads).
    pub read: ReadTrace,
    /// `true` when Stage A itself observed any write of `perform_defence_tail`.
    pub def_tail_needed: bool,
}

/// Re-run ONLY Stage B (`collect_effects`) of Pass 1 using a cached [`CachedPass1StageA`],
/// skipping full skill resolution, minion setups, and minion skill buff construction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_effects_only(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    sa: &CachedPass1StageA,
    base_fx: &SkillEffects,
    init_cache: Option<&InitEnvCache>,
    equip_reused: bool,
    jewel_init: Option<&PlainJewelInitCache>,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
    node_patch: Option<&crate::snapshot::NodePatch>,
    skip_def_tail: bool,
) -> SkillEffects {
    let popts: PerformOptions = opts.build.perform;
    let mut env0 = match init_cache {
        Some(ic) => init_env_cached(ic, game, doc, tinput, config, equipment, &popts, equip_reused, jewel_init, pure_add_nodes, node_patch),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    let (attr_tr_opt, def_trace) = if ReadTrace::is_recording() {
        perform_before_attribs(&mut env0);
        let ((), tr_attr, wr_attr) = trace_env_block(&mut env0, attribs_bonuses);
        buff_radii(&mut env0);
        crate::minions::perform_after_attribs(&mut env0);
        requirements(&mut env0);
        let fx = perform_after_requirements(&mut env0);
        let def_tr = if !skip_def_tail {
            let ((), tr_def, wr_def) = trace_env_block(&mut env0, |e| perform_defence_tail(e, fx));
            Some((tr_def, wr_def))
        } else {
            env0.skill_effects = fx;
            None
        };
        (Some((tr_attr, wr_attr)), def_tr)
    } else {
        let fx = perform_pre_defence(&mut env0);
        if !skip_def_tail {
            perform_defence_tail(&mut env0, fx);
        } else {
            env0.skill_effects = fx;
        }
        (None, None)
    };
    let run_fx = || {
        let skills: Vec<ActiveSkill<'_>> = sa.skills.iter().filter_map(|cs| cs.instantiate(cat, Some(&env0.player))).collect();
        let set0 = SkillSet { skills, ..Default::default() };
        let mbuffs: Vec<MinionSkillBuffs<'_>> = sa
            .minion_buffs
            .iter()
            .map(|(ms, mb)| MinionSkillBuffs {
                skills: ms.iter().filter_map(|cs| cs.instantiate(cat, None)).collect(),
                buffs: mb.clone(),
            })
            .collect();
        collect_effects_ex(&env0, cat, &set0, &sa.buffs, &mbuffs, sa.swap_parry)
    };
    let mut effects = if attr_tr_opt.is_some() || def_trace.is_some() {
        let (fx_out, mut tr_cons) = ReadTrace::scope(run_fx);
        if let Some((tr_def, wr_def)) = def_trace {
            if wr_def.observed_by(&tr_cons) || tr_cons.actor_conditions.contains("FullLife") {
                tr_cons.merge(&tr_def);
            }
        }
        if let Some((tr_attr, wr_attr)) = attr_tr_opt {
            if wr_attr.observed_by(&tr_cons) {
                tr_cons.merge(&tr_attr);
            }
        }
        ReadTrace::record_merge(&tr_cons);
        fx_out
    } else {
        run_fx()
    };
    effects.has_player_skill |= sa.has_player_skill;
    effects.has_minion_skill |= sa.has_minion_skill;
    effects.exposure = base_fx.exposure.clone();
    effects.frost_bomb_exposure_cap = base_fx.frost_bomb_exposure_cap;
    effects
}

/// Traced [`run_pass1`] for [`crate::snapshot::BaseSnapshot::build`]: traces pre-defence blocks,
/// defence tail, and Pass-1 consumers separately so dead reads never pollute `Pass1Snapshot::read`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_traced<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState)) -> (Pass1Output, ReadTrace, Option<Pass1AttrGuard>, bool, Option<CachedPass1StageA>) {
    let (out, _, trace, guard, def_needed, stage_a) = pass1_core(pack, game, cat, doc, opts, config, weapon_set, tinput, equipment, other, false, true, None, None, None, true);
    (out, trace.expect("traced pass 1"), guard, def_needed, stage_a)
}

/// Traced [`run_pass1`] restricted to reservation pools `[life, mana, spirit]` (for
/// `offence_defence` sweeps where Spirit/Mana pools are provably unread), returning both the
/// restricted [`ReadTrace`] and the group-filtered [`Pass1AttrGuard`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_traced_pools<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState), res_pools: [bool; 3]) -> (ReadTrace, Option<Pass1AttrGuard>, bool, Option<CachedPass1StageA>) {
    let (_, _, trace, guard, def_needed, stage_a) = pass1_core(pack, game, cat, doc, opts, config, weapon_set, tinput, equipment, other, false, true, Some(res_pools), None, None, true);
    (trace.expect("traced pass 1"), guard, def_needed, stage_a)
}

/// [`run_pass1_traced_pools`] also returning [`Pass1Output`] (for `p1_overlay_cache`), with
/// optional `forced_attrs` supplied solely to `granted_skill_level` and optional [`InitEnvCache`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_traced_pools_out<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState), res_pools: [bool; 3], forced_attrs: Option<[f64; 3]>, init_cache: Option<(&InitEnvCache, bool, Option<&crate::snapshot::NodePatch>)>) -> (Pass1Output, ReadTrace, Option<Pass1AttrGuard>) {
    let (out, _, trace, guard, _, _) = pass1_core(pack, game, cat, doc, opts, config, weapon_set, tinput, equipment, other, false, true, Some(res_pools), forced_attrs, init_cache, false);
    (out, trace.expect("traced pass 1"), guard)
}

/// Run Pass 1 using [`init_env_cached`] when `init_cache` is provided (bit-identical to [`run_pass1`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_cached<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
    init_cache: Option<&InitEnvCache>,
    equip_reused: bool,
    jewel_init: Option<&PlainJewelInitCache>,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
    node_patch: Option<&crate::snapshot::NodePatch>,
    res_pools: Option<[bool; 3]>,
    skip_def_tail: bool,
) -> Pass1Output {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let mut popts: PerformOptions = opts.build.perform;
    let mut minion_diagnostics: Vec<Diagnostic> = Vec::new();
    let mut env0 = match init_cache {
        Some(ic) => init_env_cached(ic, game, doc, tinput, config, equipment, &popts, equip_reused, jewel_init, pure_add_nodes, node_patch),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    let (attr_tr_opt, def_trace) = if ReadTrace::is_recording() {
        perform_before_attribs(&mut env0);
        let ((), tr_attr, wr_attr) = trace_env_block(&mut env0, attribs_bonuses);
        buff_radii(&mut env0);
        crate::minions::perform_after_attribs(&mut env0);
        requirements(&mut env0);
        let fx = perform_after_requirements(&mut env0);
        let def_tr = if !skip_def_tail {
            let ((), tr_def, wr_def) = trace_env_block(&mut env0, |e| perform_defence_tail(e, fx));
            Some((tr_def, wr_def))
        } else {
            env0.skill_effects = fx;
            None
        };
        (Some((tr_attr, wr_attr)), def_tr)
    } else {
        let fx = perform_pre_defence(&mut env0);
        if !skip_def_tail {
            perform_defence_tail(&mut env0, fx);
        } else {
            env0.skill_effects = fx;
        }
        (None, None)
    };
    let (out, _) = if attr_tr_opt.is_some() || def_trace.is_some() {
        let (res, mut tr_cons) = ReadTrace::scope(|| pass1_consumers(pack, game, cat, doc, opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, false, None, res_pools));
        if let Some((tr_def, wr_def)) = def_trace {
            if wr_def.observed_by(&tr_cons) || tr_cons.actor_conditions.contains("FullLife") {
                tr_cons.merge(&tr_def);
            }
        }
        if let Some((tr_attr, wr_attr)) = attr_tr_opt {
            if wr_attr.observed_by(&tr_cons) {
                tr_cons.merge(&tr_attr);
            }
        }
        ReadTrace::record_merge(&tr_cons);
        res
    } else {
        pass1_consumers(pack, game, cat, doc, opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, false, None, res_pools)
    };
    out
}

/// Run Pass 1 on base inputs with `forced_attrs` (`[Str, Dex, Int]`) supplied solely to
/// `granted_skill_level` (for deterministic, overlay-independent [`crate::snapshot::BaseSnapshot`]
/// `AttrLevelCache` entries).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_forced_attrs<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
    forced_attrs: [f64; 3],
    init_cache: Option<&InitEnvCache>,
    res_pools: Option<[bool; 3]>,
    skip_def_tail: bool,
) -> Pass1Output {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let mut popts: PerformOptions = opts.build.perform;
    let mut minion_diagnostics: Vec<Diagnostic> = Vec::new();
    let mut env0 = match init_cache {
        Some(ic) => init_env_cached(ic, game, doc, tinput, config, equipment, &popts, true, None, Some(&[]), None),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    let fx = perform_pre_defence(&mut env0);
    if !skip_def_tail {
        perform_defence_tail(&mut env0, fx);
    } else {
        env0.skill_effects = fx;
    }
    let mut bounds = GrantedAttrBounds::empty(forced_attrs);
    let (out, _) = pass1_consumers(pack, game, cat, doc, opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, false, Some(&mut bounds), res_pools);
    out
}

/// Pass-1 state every Full DPS pass of one weapon set shares (CAP-08 §6.6, Phase 12 P1).
///
/// Pass 1 depends on the main skill only through two derived fields: `popts.main_skill` (the
/// main skill's [`MainSkillFacts`]) and `main_minion` (the index of its [`MinionSetup`]). Skill
/// resolution, buffs, exposure, skill-type counts, minion setups / skill buffs, effects,
/// reservations and gem requirements read the skill list, never which skill is main — except
/// that the main group is listed even when disabled. A `SharedPass1` is resolved once with the
/// BuildDoc's own main group, and [`Self::for_skill`] projects the pass-1 output of any group
/// whose skill list is provably the same one (bit-identical to [`run_pass1`]).
#[derive(Debug, Clone)]
pub(crate) struct SharedPass1 {
    /// Pass-1 output of the canonical (BuildDoc main group) resolution.
    base: Pass1Output,
    /// [`main_skill_facts`] of every skill of the final (paired-env merged) list.
    facts: Vec<MainSkillFacts>,
    /// Every skill of the resolved list before the paired-env merge: `(group, index in the
    /// final list)` (`None` = replaced by the paired env's skills).
    pre: Vec<(usize, Option<usize>)>,
    /// Final-list index of each minion setup's summoning skill.
    setup_skill: Vec<usize>,
    /// The canonical resolution's main group (1-based, clamped).
    main_group: usize,
    /// The canonical main group is enabled in the skill plan, so every main-group choice lists
    /// its skills (not only as main).
    main_enabled: bool,
    /// Full DPS skill list of the final list ([`crate::fulldps::full_dps_skills_of`]).
    pub skills: Vec<crate::fulldps::FullDpsSkill>,
}

impl SharedPass1 {
    /// The pass-1 output with `group` / `active_skill` as the main skill (`Phase2Options`
    /// `main_socket_group` / `main_active_skill`), or `None` when that choice changes the skill
    /// list (a disabled canonical main group, a group without active skills); the caller then
    /// runs [`run_pass1`].
    pub(crate) fn for_skill(&self, group: u32, active_skill: u32) -> Option<Pass1Output> {
        let group = group as usize;
        if group == 0 || (group != self.main_group && !self.main_enabled) {
            return None;
        }
        let in_main: Vec<Option<usize>> = self.pre.iter().filter(|(g, _)| *g == group).map(|(_, i)| *i).collect();
        if in_main.is_empty() {
            return None;
        }
        let pick = (active_skill.max(1) as usize).min(in_main.len());
        let main = in_main[pick - 1];
        let mut out = self.base.clone();
        out.popts.main_skill = main.map(|i| self.facts[i]);
        out.main_minion = main.and_then(|i| self.setup_skill.iter().position(|&s| s == i));
        Some(out)
    }

    /// The canonical pass-1 output (the BuildDoc main group's).
    pub(crate) fn base(&self) -> &Pass1Output {
        &self.base
    }

    /// Clone `self` replacing only `base.effects` (used by `CachedPass1StageA` effects-only fast path).
    pub(crate) fn with_effects(&self, effects: SkillEffects) -> Self {
        let mut out = self.clone();
        out.base.effects = effects;
        out
    }
}

/// [`SharedPass1`] of weapon set `weapon_set`: pass 1 resolved with the BuildDoc's main group
/// (`build` with the weapon set forced, no main-group override).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_shared<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, build: &BuildOptions, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState)) -> SharedPass1 {
    let opts = Phase2Options { build: BuildOptions { weapon_set: Some(weapon_set), ..build.clone() }, main_socket_group: None, main_active_skill: None };
    let (base, extra, _, _, _, _) = pass1_core(pack, game, cat, doc, &opts, config, weapon_set, tinput, equipment, other, true, false, None, None, None, false);
    let SharedExtra { facts, pre, setup_skill, main_group, main_enabled, skills } = extra.expect("shared pass-1 facts");
    SharedPass1 { base, facts, pre, setup_skill, main_group, main_enabled, skills }
}

/// Traced [`run_pass1_shared`] also returning `def_tail_needed` and [`CachedPass1StageA`] for
/// fast Full DPS sweeps.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_shared_traced_full<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    build: &BuildOptions,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
) -> (SharedPass1, ReadTrace, Option<Pass1AttrGuard>, bool, Option<CachedPass1StageA>) {
    let opts = Phase2Options { build: BuildOptions { weapon_set: Some(weapon_set), ..build.clone() }, main_socket_group: None, main_active_skill: None };
    let (base, extra, trace, guard, def_needed, stage_a) = pass1_core(pack, game, cat, doc, &opts, config, weapon_set, tinput, equipment, other, true, true, None, None, None, true);
    let SharedExtra { facts, pre, setup_skill, main_group, main_enabled, skills } = extra.expect("shared pass-1 facts");
    (SharedPass1 { base, facts, pre, setup_skill, main_group, main_enabled, skills }, trace.expect("traced shared pass 1"), guard, def_needed, stage_a)
}

/// Traced [`run_pass1_shared`] with optional `forced_attrs` and `InitEnvCache` for Full DPS
/// Pass-1 overlay / attribute-level cache entries.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_shared_traced_overlay<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    build: &BuildOptions,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
    forced_attrs: Option<[f64; 3]>,
    init_cache: Option<(&InitEnvCache, bool, Option<&crate::snapshot::NodePatch>)>,
) -> (SharedPass1, ReadTrace, Option<Pass1AttrGuard>) {
    let opts = Phase2Options { build: BuildOptions { weapon_set: Some(weapon_set), ..build.clone() }, main_socket_group: None, main_active_skill: None };
    let (base, extra, trace, guard, _, _) = pass1_core(pack, game, cat, doc, &opts, config, weapon_set, tinput, equipment, other, true, true, None, forced_attrs, init_cache, false);
    let SharedExtra { facts, pre, setup_skill, main_group, main_enabled, skills } = extra.expect("shared pass-1 facts");
    (SharedPass1 { base, facts, pre, setup_skill, main_group, main_enabled, skills }, trace.expect("traced shared pass 1"), guard)
}

/// Fast cached [`run_pass1_shared`] using [`init_env_cached`] and optional `skip_def_tail`
/// (isolating dead defence-tail / attribute reads when `ReadTrace::is_recording()`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_shared_cached<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    build: &BuildOptions,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
    init_cache: Option<&InitEnvCache>,
    equip_reused: bool,
    jewel_init: Option<&PlainJewelInitCache>,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
    node_patch: Option<&crate::snapshot::NodePatch>,
    skip_def_tail: bool,
) -> SharedPass1 {
    let opts = Phase2Options { build: BuildOptions { weapon_set: Some(weapon_set), ..build.clone() }, main_socket_group: None, main_active_skill: None };
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(&opts, weapon_set, config);
    let mut popts: PerformOptions = opts.build.perform;
    let mut minion_diagnostics: Vec<Diagnostic> = Vec::new();
    let mut env0 = match init_cache {
        Some(ic) => init_env_cached(ic, game, doc, tinput, config, equipment, &popts, equip_reused, jewel_init, pure_add_nodes, node_patch),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    let (attr_tr_opt, def_trace) = if ReadTrace::is_recording() {
        perform_before_attribs(&mut env0);
        let ((), tr_attr, wr_attr) = trace_env_block(&mut env0, attribs_bonuses);
        buff_radii(&mut env0);
        crate::minions::perform_after_attribs(&mut env0);
        requirements(&mut env0);
        let fx = perform_after_requirements(&mut env0);
        let def_tr = if !skip_def_tail {
            let ((), tr_def, wr_def) = trace_env_block(&mut env0, |e| perform_defence_tail(e, fx));
            Some((tr_def, wr_def))
        } else {
            env0.skill_effects = fx;
            None
        };
        (Some((tr_attr, wr_attr)), def_tr)
    } else {
        let fx = perform_pre_defence(&mut env0);
        if !skip_def_tail {
            perform_defence_tail(&mut env0, fx);
        } else {
            env0.skill_effects = fx;
        }
        (None, None)
    };
    let (base, extra) = if attr_tr_opt.is_some() || def_trace.is_some() {
        let (res, mut tr_cons) = ReadTrace::scope(|| pass1_consumers(pack, game, cat, doc, &opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, true, None, None));
        if let Some((tr_def, wr_def)) = def_trace {
            if wr_def.observed_by(&tr_cons) || tr_cons.actor_conditions.contains("FullLife") {
                tr_cons.merge(&tr_def);
            }
        }
        if let Some((tr_attr, wr_attr)) = attr_tr_opt {
            if wr_attr.observed_by(&tr_cons) {
                tr_cons.merge(&tr_attr);
            }
        }
        ReadTrace::record_merge(&tr_cons);
        res
    } else {
        pass1_consumers(pack, game, cat, doc, &opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, true, None, None)
    };
    let SharedExtra { facts, pre, setup_skill, main_group, main_enabled, skills } = extra.expect("shared pass-1 facts");
    SharedPass1 { base, facts, pre, setup_skill, main_group, main_enabled, skills }
}

/// What [`run_pass1_shared`] keeps beyond the pass-1 output.
struct SharedExtra {
    facts: Vec<MainSkillFacts>,
    pre: Vec<(usize, Option<usize>)>,
    setup_skill: Vec<usize>,
    main_group: usize,
    main_enabled: bool,
    skills: Vec<crate::fulldps::FullDpsSkill>,
}

/// `true` when the skill plan enables 1-based `group`: the BuildDoc group's `enabled` (an innate
/// group disabled by `skill.innate_unbound` is not), item-granted groups appended past the
/// BuildDoc's are.
fn plan_group_enabled(doc: &BuildDoc, set: &SkillSet<'_>, group: usize) -> bool {
    let Some(g) = group.checked_sub(1).and_then(|i| doc.groups().get(i)) else { return group > 0 };
    let loc = format!("groups[{group}]");
    g.enabled && !set.diagnostics.iter().any(|d| d.code == "skill.innate_unbound" && d.location.as_deref() == Some(loc.as_str()))
}

/// Body of [`run_pass1`]; with `shared`, also the facts [`SharedPass1`] projects from; with
/// `traced`, returns a minimal sound [`ReadTrace`] (dropping reads of dead pre-defence / defence
/// blocks that downstream consumers never observe) plus an optional [`Pass1AttrGuard`] for
/// item-granted skill levels.
#[allow(clippy::too_many_arguments)]
fn pass1_core<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState), shared: bool, traced: bool, res_pools: Option<[bool; 3]>, forced_attrs: Option<[f64; 3]>, init_cache: Option<(&InitEnvCache, bool, Option<&crate::snapshot::NodePatch>)>, capture_stage_a: bool) -> (Pass1Output, Option<SharedExtra>, Option<ReadTrace>, Option<Pass1AttrGuard>, bool, Option<CachedPass1StageA>) {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let mut popts: PerformOptions = opts.build.perform;
    let mut minion_diagnostics: Vec<Diagnostic> = Vec::new();

    if !traced {
        let mut env0 = init_env(game, doc, tinput, config, equipment, &popts);
        let fx = perform_pre_defence(&mut env0);
        perform_defence_tail(&mut env0, fx);
        let (out, extra) = pass1_consumers(pack, game, cat, doc, opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, shared, None, res_pools);
        return (out, extra, None, None, true, None);
    }

    // Traced Pass 1: isolate each env0 sub-stage so dead writes (enemy modifiers when Pass-1
    // consumers never read `env0.enemy`, flask/charm outputs, attributes, presence/surrounded
    // radii, requirements, defence tail) never pollute `Pass1Snapshot::read`.
    let (mut env0, mut before_attr_core_read) = ReadTrace::scope(|| {
        let mut e = match init_cache {
            Some((ic, eq_reused, patch)) => init_env_cached(ic, game, doc, tinput, config, equipment, &popts, eq_reused, None, None, patch),
            None => init_env(game, doc, tinput, config, equipment, &popts),
        };
        perform_before_attribs_core1(&mut e);
        e
    });
    let ((), enemy_mod_read) = ReadTrace::scope(|| perform_before_attribs_enemy(&mut env0));
    let ((), core2_read) = ReadTrace::scope(|| perform_before_attribs_core2(&mut env0));
    before_attr_core_read.merge(&core2_read);
    let snap_flask = EnvDelta::snap(&mut env0);
    let ((), flask_read) = ReadTrace::scope(|| perform_before_attribs_flasks(&mut env0));
    let flask_delta = EnvDelta::finish(&mut env0, &snap_flask);
    let ((), tail_read) = ReadTrace::scope(|| perform_before_attribs_tail(&mut env0));
    before_attr_core_read.merge(&tail_read);
    let ((), attr_read, attr_writes) = trace_env_block(&mut env0, attribs_bonuses);
    let ((), radii_read, radii_writes) = trace_env_block(&mut env0, buff_radii);
    let ((), req_read, req_writes) = trace_env_block(&mut env0, requirements);
    let (effects0, after_req_read, after_req_writes) = trace_env_block(&mut env0, perform_after_requirements);
    let ((), def_read, def_writes) = trace_env_block(&mut env0, |e| perform_defence_tail(e, effects0));

    // Read base attribute breakdown OUTSIDE any ReadTrace::scope for `GrantedAttrBounds`.
    let q0 = QueryConfig::new();
    let base_attrs = [
        pob2_mods::round::round0(env0.player.val(&q0, "Str")).max(0.0),
        pob2_mods::round::round0(env0.player.val(&q0, "Dex")).max(0.0),
        pob2_mods::round::round0(env0.player.val(&q0, "Int")).max(0.0),
    ];
    let base_sum = [
        env0.player.sum(ModKind::Base, &q0, &["Str"]),
        env0.player.sum(ModKind::Base, &q0, &["Dex"]),
        env0.player.sum(ModKind::Base, &q0, &["Int"]),
    ];
    let base_inc = [
        env0.player.sum(ModKind::Inc, &q0, &["Str"]),
        env0.player.sum(ModKind::Inc, &q0, &["Dex"]),
        env0.player.sum(ModKind::Inc, &q0, &["Int"]),
    ];
    let base_more = [
        env0.player.more(&q0, &["Str"]),
        env0.player.more(&q0, &["Dex"]),
        env0.player.more(&q0, &["Int"]),
    ];
    let has_override = [
        env0.player.override_val(&q0, &["Str"]).is_some(),
        env0.player.override_val(&q0, &["Dex"]).is_some(),
        env0.player.override_val(&q0, &["Int"]).is_some(),
    ];
    let mut bounds = GrantedAttrBounds::empty(forced_attrs.unwrap_or(base_attrs));

    // Mark `env0.enemy` as tagged-traced during Pass-1 consumers so `tagged_read` proves whether
    // Stage A or `collect_effects` ever queried `env0.enemy`.
    env0.enemy.set_traced_tagged();
    let close_env0 = |mut d: ReadTrace| -> (ReadTrace, bool) {
        let enemy_q = d.tagged_read;
        let def_needed = def_writes.observed_by(&d) || d.actor_conditions.contains("FullLife");
        if def_needed {
            d.merge(&def_read);
        }
        if after_req_writes.observed_by(&d) {
            d.merge(&after_req_read);
        }
        if req_writes.observed_by(&d) {
            d.merge(&req_read);
        }
        if radii_writes.observed_by(&d) {
            d.merge(&radii_read);
        }
        if attr_writes.observed_by(&d) {
            d.merge(&attr_read);
        }
        if flask_delta.observed_by(&d) {
            d.merge(&flask_read);
        }
        if enemy_q {
            d.merge(&enemy_mod_read);
        }
        d.merge(&before_attr_core_read);
        (d, def_needed)
    };
    let (out, extra, consumers_read, stage_a_opt) = if capture_stage_a {
        let (out, extra, sa_read, fx_read, sa_data) = pass1_consumers_split(
            pack,
            game,
            cat,
            doc,
            opts,
            config,
            weapon_set,
            equipment,
            other,
            &cx,
            &sopts,
            &mut popts,
            &mut minion_diagnostics,
            &env0,
            shared,
            Some(&mut bounds),
            res_pools,
        );
        let mut combined = sa_read.clone();
        combined.merge(&fx_read);
        let stage_a = sa_data.map(|(skills, buffs, minion_buffs, has_player_skill, has_minion_skill, swap_parry)| {
            let (read, sa_def_needed) = close_env0(sa_read);
            CachedPass1StageA { skills, buffs, minion_buffs, has_player_skill, has_minion_skill, swap_parry, read, def_tail_needed: sa_def_needed }
        });
        (out, extra, combined, stage_a)
    } else {
        let ((out, extra), consumers_read) = ReadTrace::scope(|| {
            pass1_consumers(pack, game, cat, doc, opts, config, weapon_set, equipment, other, &cx, &sopts, &mut popts, &mut minion_diagnostics, &env0, shared, Some(&mut bounds), res_pools)
        });
        (out, extra, consumers_read, None)
    };

    let (downstream, def_tail_needed) = close_env0(consumers_read);
    let guard = bounds.any_used().then_some(Pass1AttrGuard { bounds, base_sum, base_inc, base_more, has_override });
    (out, extra, Some(downstream), guard, def_tail_needed, stage_a_opt)
}

/// [`pass1_consumers`] tracing Stage A (skill resolution, minion setups, exposure facts,
/// reservations) and Stage B (`collect_effects`) separately, returning cached Stage-A skill/buff
/// data when `!has_paired_env`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn pass1_consumers_split<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
    cx: &SkillContext<'_>,
    sopts: &SkillOptions,
    popts: &mut PerformOptions,
    minion_diagnostics: &mut Vec<Diagnostic>,
    env0: &Env<'_>,
    shared: bool,
    mut bounds: Option<&mut GrantedAttrBounds>,
    res_pools: Option<[bool; 3]>,
) -> (
    Pass1Output,
    Option<SharedExtra>,
    ReadTrace,
    ReadTrace,
    Option<(Vec<CachedActiveSkill>, Vec<Vec<SkillBuff>>, Vec<(Vec<CachedActiveSkill>, Vec<Vec<SkillBuff>>)>, bool, bool, Option<SwapParryInfo>)>,
) {
    let ((set0_raw, main_group, main_enabled, has_paired_env), mut sa_read) = ReadTrace::scope(|| {
        let set0 = if bounds.is_some() || res_pools.is_some() {
            resolve_skills_scoped_with_bounds(cx, doc, equipment, &env0.player, sopts, SkillScope::All, bounds.as_deref_mut(), res_pools)
        } else {
            resolve_skills(cx, doc, equipment, &env0.player, sopts)
        };
        let main_group = set0.main_socket_group;
        let main_enabled = shared && plan_group_enabled(doc, &set0, main_group);
        let has_paired_env = set0.has_paired_env();
        (set0, main_group, main_enabled, has_paired_env)
    });
    if has_paired_env {
        let ((out, extra), rest_read) = ReadTrace::scope(|| {
            pass1_consumers(pack, game, cat, doc, opts, config, weapon_set, equipment, other, cx, sopts, popts, minion_diagnostics, env0, shared, bounds, res_pools)
        });
        sa_read.merge(&rest_read);
        return (out, extra, sa_read, ReadTrace::default(), None);
    }
    let pre: Vec<(usize, Option<usize>)> = if shared {
        set0_raw.skills.iter().enumerate().map(|(i, s)| (s.group, Some(i))).collect()
    } else {
        Vec::new()
    };
    let mut set0 = set0_raw;
    let ((buffs, minion_setups, setup_skill, main_minion, minion_buffs, exposure, frost_cap, reservations, gem_requirements, extra), sa_rest) = ReadTrace::scope(|| {
        let buffs: Vec<Vec<SkillBuff>> = set0.skills.iter_mut().map(split_global_effects).collect();
        let facts: Vec<MainSkillFacts> = if shared { set0.skills.iter().map(|s| main_skill_facts(cat, s)).collect() } else { Vec::new() };
        let rules = popts.rules.unwrap_or_else(|| game.default_rules());
        popts.main_skill = if shared { set0.main_skill.map(|i| facts[i]) } else { set0.main().map(|s| main_skill_facts(cat, s)) };
        popts.skill_exposure = skill_exposure_sources(env0, &set0);
        popts.skill_type_counts = Some(skill_type_counts_for(cat, &set0, rules));
        let (minion_setups, setup_skill) = minion_setups_indexed(pack, game, cat, Some(doc), env0, &set0, minion_diagnostics);
        let main_minion = set0.main_skill.and_then(|m| setup_skill.iter().position(|&i| i == m));
        let minion_buffs = minion_skill_buffs(cx, doc, sopts, env0, &set0, &minion_setups);
        let (exposure, frost_cap) = exposure_facts(env0, &set0);
        let reservations = reservation_entries(cat, &set0);
        let gem_requirements = set0.requirements.clone();
        let extra = shared.then(|| SharedExtra {
            facts,
            pre,
            setup_skill: setup_skill.clone(),
            main_group,
            main_enabled,
            skills: crate::fulldps::full_dps_skills_of(doc, &set0),
        });
        (buffs, minion_setups, setup_skill, main_minion, minion_buffs, exposure, frost_cap, reservations, gem_requirements, extra)
    });
    let _ = setup_skill;
    sa_read.merge(&sa_rest);
    let swap_parry = probe_swap_parry(game, doc, opts, config, weapon_set, env0, None, &set0, other);
    let (mut effects, fx_read) = ReadTrace::scope(|| collect_effects_ex(env0, cat, &set0, &buffs, &minion_buffs, swap_parry));
    effects.exposure = exposure;
    effects.frost_bomb_exposure_cap = frost_cap;
    if let (Some(b), Some(pools)) = (bounds, res_pools) {
        if !b.per_group.is_empty() {
            let group_matters = |grp: usize| -> bool {
                if grp == main_group {
                    return true;
                }
                for (i, s) in set0.skills.iter().enumerate() {
                    if s.group != grp {
                        continue;
                    }
                    if !buffs[i].is_empty()
                        || s.effect.id == "FrostBomb"
                        || s.skill_mod_db.names().any(|n| n.contains("Exposure") || PASS2_LIST_STATS.contains(&n))
                    {
                        return true;
                    }
                }
                for r in &reservations {
                    if r.group == grp {
                        for (pi, pool) in crate::reservation::POOLS.iter().enumerate() {
                            if pools[pi] {
                                let p = r.reservation.pool(pool);
                                if p.flat != 0.0 || p.percent != 0.0 {
                                    return true;
                                }
                            }
                        }
                    }
                }
                for (si, st) in minion_setups.iter().enumerate() {
                    if st.group != grp {
                        continue;
                    }
                    if main_minion == Some(si)
                        || st.limit.is_some()
                        || st.spectre
                        || st.companion
                        || st.actor.skill_list.iter().filter_map(|id| cat.effect(id)).any(|e| effect_may_curse(cat, e) || (env0.rules.is_1_0() && effect_may_debuff(cat, e)))
                    {
                        return true;
                    }
                }
                false
            };
            *b = b.filter_groups(group_matters);
        }
    }
    let sa_data = if !has_paired_env {
        let mut cached_skills = Vec::new();
        let mut cached_buffs = Vec::new();
        let mut has_player_skill = false;
        let mut has_minion_skill = false;
        for (i, s) in set0.skills.iter().enumerate() {
            if s.minion.is_some() || (env0.rules.is_1_0() && crate::squire::is_squire_skill_id(&s.effect.id)) {
                has_minion_skill = true;
            } else {
                has_player_skill = true;
            }
            if !buffs[i].is_empty()
                || !s.skill_mod_db.mods("Condition:CanWither").is_empty()
                || s.effect.id == "EngagePlayer"
                || s.effect.id == "EnduringLegacyReservationPlayer"
                || s.has_type(cat, "Banner")
            {
                cached_skills.push(CachedActiveSkill::from_active(s));
                cached_buffs.push(buffs[i].clone());
            }
        }
        let cached_minion_buffs = minion_buffs
            .into_iter()
            .filter(|mb| mb.buffs.iter().any(|b| !b.is_empty()))
            .map(|mb| (mb.skills.iter().map(CachedActiveSkill::from_active).collect(), mb.buffs))
            .collect();
        Some((cached_skills, cached_buffs, cached_minion_buffs, has_player_skill, has_minion_skill, swap_parry))
    } else {
        None
    };
    (
        Pass1Output {
            popts: *popts,
            effects,
            reservations,
            gem_requirements,
            minion_setups,
            main_minion,
            minion_diagnostics: std::mem::take(minion_diagnostics),
            has_paired_env,
        },
        extra,
        sa_read,
        fx_read,
        sa_data,
    )
}

/// Lazily probe the inactive weapon set for PoE2 1.0 `Greentusk` (`EngageAppliesParryOnHit`)
/// and swap-set passive tree `ParryDebuffMagnitude` when an enabled `Engage` skill is present.
#[allow(clippy::too_many_arguments)]
fn probe_swap_parry<'o>(
    game: &GameData,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    env0: &Env<'_>,
    env_o: Option<&Env<'_>>,
    set0: &SkillSet<'_>,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
) -> Option<SwapParryInfo> {
    if !env0.rules.is_1_0() {
        return None;
    }
    let has_engage = set0.skills.iter().any(|s| s.disabled.is_none() && !s.flag("disable") && s.effect.id == "EngagePlayer");
    if !has_engage {
        return None;
    }
    if let Some(eo) = env_o {
        let engage_applies_parry = eo.flag(&["EngageAppliesParryOnHit"]);
        if engage_applies_parry {
            return Some(SwapParryInfo {
                engage_applies_parry: true,
                parry_debuff_magnitude: eo.calc_mod(&["ParryDebuffMagnitude"]),
            });
        }
        return None;
    }
    if env0.flag(&["EngageAppliesParryOnHit"]) {
        return None;
    }
    let swap_slots: [&str; 2] = if weapon_set == 1 { ["Weapon 1 Swap", "Weapon 2 Swap"] } else { ["Weapon 1", "Weapon 2"] };
    let has_swap_weapon = doc
        .active_item_set()
        .is_some_and(|iset| swap_slots.iter().any(|slot| iset.slots.iter().any(|s| s.name == *slot && s.item_id > 0)));
    if !has_swap_weapon {
        return None;
    }
    let (t_o, eq_o) = other();
    let eo = init_env(game, doc, t_o, config, eq_o, &opts.build.perform);
    if eo.flag(&["EngageAppliesParryOnHit"]) {
        Some(SwapParryInfo {
            engage_applies_parry: true,
            parry_debuff_magnitude: eo.calc_mod(&["ParryDebuffMagnitude"]),
        })
    } else {
        None
    }
}

/// Pass-1 consumers over an evaluated `env0`: skill resolution, paired env, buffs, minion setups,
/// effects, exposure facts, reservations, and gem requirements.
#[allow(clippy::too_many_arguments)]
fn pass1_consumers<'o>(
    pack: &Pack,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    equipment: &EquipmentState,
    other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState),
    cx: &SkillContext<'_>,
    sopts: &SkillOptions,
    popts: &mut PerformOptions,
    minion_diagnostics: &mut Vec<Diagnostic>,
    env0: &Env<'_>,
    shared: bool,
    mut bounds: Option<&mut GrantedAttrBounds>,
    res_pools: Option<[bool; 3]>,
) -> (Pass1Output, Option<SharedExtra>) {
    let set0 = if bounds.is_some() || res_pools.is_some() {
        resolve_skills_scoped_with_bounds(cx, doc, equipment, &env0.player, sopts, SkillScope::All, bounds.as_deref_mut(), res_pools)
    } else {
        resolve_skills(cx, doc, equipment, &env0.player, sopts)
    };
    let main_group = set0.main_socket_group;
    let main_enabled = shared && plan_group_enabled(doc, &set0, main_group);
    // Paired other-set env (`env.weaponSetEnvs`): `initEnv` state, never performed.
    let other_set = 3 - weapon_set;
    let has_paired_env = set0.has_paired_env();
    let paired = has_paired_env.then(other);
    let env_o = paired.map(|(t, e)| init_env(game, doc, t, config, e, &opts.build.perform));
    let mut pre: Vec<(usize, Option<usize>)> = Vec::new();
    let mut set0 = match (paired, &env_o) {
        (Some((_, eq_o)), Some(eo)) => {
            let so = SkillOptions { weapon_set: Some(other_set), main_socket_group: set0.other_set_groups.first().map(|g| *g as u32), main_active_skill: None, ..sopts.clone() };
            let set_o = resolve_skills(cx, doc, eq_o, &eo.player, &so);
            if shared {
                pre = paired_positions(&set0, &set_o);
            }
            set0.with_paired_env(set_o)
        }
        _ => {
            if shared {
                pre = set0.skills.iter().enumerate().map(|(i, s)| (s.group, Some(i))).collect();
            }
            set0
        }
    };
    debug_assert!(pre.iter().all(|(g, i)| i.is_none_or(|i| set0.skills[i].group == *g)), "paired_positions mirrors with_paired_env");
    let buffs: Vec<Vec<SkillBuff>> = set0.skills.iter_mut().map(split_global_effects).collect();
    let rules = popts.rules.unwrap_or_else(|| game.default_rules());
    popts.main_skill = set0.main().map(|s| main_skill_facts(cat, s));
    popts.skill_exposure = skill_exposure_sources(env0, &set0);
    popts.skill_type_counts = Some(skill_type_counts_for(cat, &set0, rules));
    let (minion_setups, setup_skill) = minion_setups_indexed(pack, game, cat, Some(doc), env0, &set0, minion_diagnostics);
    let main_minion = set0.main_skill.and_then(|m| setup_skill.iter().position(|&i| i == m));
    let minion_buffs = minion_skill_buffs(cx, doc, sopts, env0, &set0, &minion_setups);
    let swap_parry = probe_swap_parry(game, doc, opts, config, weapon_set, env0, env_o.as_ref(), &set0, other);
    let mut effects = collect_effects_ex(env0, cat, &set0, &buffs, &minion_buffs, swap_parry);
    (effects.exposure, effects.frost_bomb_exposure_cap) = exposure_facts(env0, &set0);
    let reservations = reservation_entries(cat, &set0);
    let gem_requirements = set0.requirements.clone();
    // When tracing restricted pools (`offence_defence`), filter `GrantedAttrBounds` to item-granted
    // groups that can actually influence observed Pass-1/Pass-2 outputs (main group, buffs/curses,
    // exposure, Pass-2 ailment list stats, observed-pool reservations, or active minion limits/main).
    if let (Some(b), Some(pools)) = (bounds, res_pools) {
        if !b.per_group.is_empty() {
            let group_matters = |grp: usize| -> bool {
                if grp == main_group {
                    return true;
                }
                for (i, s) in set0.skills.iter().enumerate() {
                    if s.group != grp {
                        continue;
                    }
                    if !buffs[i].is_empty()
                        || s.effect.id == "FrostBomb"
                        || s.skill_mod_db.names().any(|n| n.contains("Exposure") || PASS2_LIST_STATS.contains(&n))
                    {
                        return true;
                    }
                }
                for r in &reservations {
                    if r.group == grp {
                        for (pi, pool) in crate::reservation::POOLS.iter().enumerate() {
                            if pools[pi] {
                                let p = r.reservation.pool(pool);
                                if p.flat != 0.0 || p.percent != 0.0 {
                                    return true;
                                }
                            }
                        }
                    }
                }
                for (si, st) in minion_setups.iter().enumerate() {
                    if st.group != grp {
                        continue;
                    }
                    if main_minion == Some(si)
                        || st.limit.is_some()
                        || st.spectre
                        || st.companion
                        || st.actor.skill_list.iter().filter_map(|id| cat.effect(id)).any(|e| effect_may_curse(cat, e) || (env0.rules.is_1_0() && effect_may_debuff(cat, e)))
                    {
                        return true;
                    }
                }
                false
            };
            *b = b.filter_groups(group_matters);
        }
    }
    let extra = shared.then(|| SharedExtra {
        facts: set0.skills.iter().map(|s| main_skill_facts(cat, s)).collect(),
        pre,
        setup_skill,
        main_group,
        main_enabled,
        skills: crate::fulldps::full_dps_skills_of(doc, &set0),
    });
    (Pass1Output { popts: *popts, effects, reservations, gem_requirements, minion_setups, main_minion, minion_diagnostics: std::mem::take(minion_diagnostics), has_paired_env }, extra)
}

/// Final-list position of every skill of `own` after [`SkillSet::with_paired_env`] with `other`
/// (`None` = replaced by the paired env's skills of its group).
fn paired_positions(own: &SkillSet<'_>, other: &SkillSet<'_>) -> Vec<(usize, Option<usize>)> {
    let other_set = other.weapon_set;
    let mut replacements: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    for s in &other.skills {
        if s.using_set == other_set && s.group > 0 {
            *replacements.entry(s.group).or_default() += 1;
        }
    }
    let mut next = 0usize;
    own.skills
        .iter()
        .map(|s| {
            if s.group > 0 && s.using_set == other_set && replacements.contains_key(&s.group) {
                if let Some(n) = replacements.remove(&s.group) {
                    next += n;
                }
                return (s.group, None);
            }
            next += 1;
            (s.group, Some(next - 1))
        })
        .collect()
}

/// Own-layer skill stats pass 2 reads from every skill of its list ([`non_damaging_ailments`]);
/// every other pass-2 read of the list is of the main skill.
const PASS2_LIST_STATS: [&str; 2] = ["ChillMax", "ShockMax"];

/// Which skills pass 2 resolves over its final player ModDB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pass2Skills {
    /// Every socket group (PoB's list; per-skill diagnostics of every group).
    All,
    /// The main group plus the groups that may carry `ChillMax` / `ShockMax`
    /// ([`SkillScope::MainAnd`]): every computed output is bit-identical to [`Self::All`]; the
    /// per-skill build diagnostics of the omitted groups are absent. Breakdown mode (a probe)
    /// always resolves every group.
    Needed,
}

/// Pass 2: final env, skills over its player ModDB, offence of the main skill (and its minion's)
/// from a pass-1 result. `tree_diagnostics` are the effective tree's.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass2_with_pass1(game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: Cow<'_, ConfigContext>, weapon_set: u8, tree_diagnostics: &[Diagnostic], tinput: &TreeInput, equipment: &EquipmentState, pass1: Cow<'_, Pass1Output>, mut probe: Option<&mut dyn Phase2Probe>, skills: Pass2Skills) -> Phase2Evaluation {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, &config);
    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let Pass1Output { popts, effects, reservations, gem_requirements, minion_setups, main_minion, minion_diagnostics, .. } = pass1.into_owned();

    // Pass 2: final env, skills over its player ModDB, offence of the main skill.
    let mut env = init_env(game, doc, tinput, &config, equipment, &popts);
    env.skill_effects = Some(effects);
    env.skill_reservations = reservations;
    // End of `calcs.initEnv`: `modDB.multipliers.{Red,Green,Blue}SupportGems` = the socketed
    // support gems of every enabled group by colour (the "Support Gems" requirement row is 5 per
    // gem), visible to everything `perform` and offence read.
    if let Some(row) = gem_requirements.iter().find(|r| r.support_gems) {
        for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
            env.player.set_multiplier(var, attr / 5.0);
        }
    }
    env.skill_requirements = gem_requirements;
    env.minion_setups = minion_setups;
    env.main_minion = main_minion;
    perform(&mut env);
    // Stage 20: `calcs.buildDefenceEstimations(env, env.player)` unless `skipEHP`.
    if !opts.build.skip_ehp {
        crate::ehp::build_defence_estimations(&mut env, &config);
    }
    let scope = if skills == Pass2Skills::Needed && probe.is_none() { SkillScope::MainAnd(&PASS2_LIST_STATS) } else { SkillScope::All };
    let mut set = resolve_skills_scoped(&cx, doc, equipment, &env.player, &sopts, scope);

    for s in set.skills.iter_mut() {
        split_global_effects(s);
    }
    non_damaging_ailments(game, &env.player, &mut env.enemy, &mut env.output, &set);
    let mut diagnostics = config.diagnostics.clone();
    diagnostics.extend(tree_diagnostics.iter().cloned());
    diagnostics.extend(env.diagnostics.iter().cloned());
    diagnostics.extend(minion_diagnostics);
    diagnostics.extend(set.diagnostics.iter().cloned());
    diagnostics.extend(over_reserved_diagnostics(&env.output, &env.skill_reservations));
    let (off, main_skill) = match set.main_skill {
        Some(i) => {
            let s = &mut set.skills[i];
            let summary = MainSkillSummary {
                group: s.group,
                effect_id: s.effect.id.clone(),
                level: s.level,
                quality: s.quality,
                supports: s.support_ids().iter().map(|x| x.to_string()).collect(),
                skill_flags: s.skill_flags.clone(),
            };
            let mut off = offence(&env, &config, cat, s, class_id);
            if s.group > 0 {
                let (level, quality) = gem_level_quality(&env, s);
                off.output.set("GemLevel", level);
                off.output.set("GemQuality", quality);
            }
            (off, Some(summary))
        }
        None => (OffenceResult::default(), None),
    };
    diagnostics.extend(off.diagnostics.iter().cloned());
    if let Some(p) = probe.as_deref_mut() {
        p.player(&env, &set, &config);
    }
    // Minion offence (end of `calcs.perform`, after the player's): `createMinionSkills` from the
    // summoning main skill, then the minion's main skill and its Infernal Legion derived actor.
    let minion_skills = match set.main_skill {
        Some(i) if env.minion.is_some() => create_minion_skills(&cx, doc, &sopts, &env, &set.skills[i], &mut diagnostics),
        _ => Vec::new(),
    };
    drop(set);
    let minion_off = minion_offence(&mut env, &config, cat, &minion_skills);
    if let (Some(p), true) = (probe, env.minion.is_some()) {
        p.minion(&mut env, &minion_skills);
    }
    if let Some(o) = &minion_off {
        diagnostics.extend(o.main.diagnostics.iter().cloned());
        diagnostics.extend(o.infernal_legion.iter().flat_map(|il| il.diagnostics.iter().cloned()));
    }
    let minion = crate::minions::evaluation(&env, minion_off);
    let (player, reservations) = (env.output.clone(), env.skill_reservations.clone());
    drop(env);
    Phase2Evaluation { config: config.into_owned(), player, offence: off, main_skill, reservations, minion, diagnostics }
}

/// Minimal zero-clone output container returned by [`run_pass2_sweep`] for CAP-09 sweep
/// measurement (avoids cloning `ConfigContext`, diagnostics, `MainSkillSummary`, and the 3
/// `ModDB`s inside `MinionEvaluation`).
#[derive(Debug, Clone)]
pub(crate) struct SweepOutputs {
    pub player: Output,
    pub offence: Output,
    pub minion: Option<Output>,
}

impl SweepOutputs {
    /// `env.player.output[key]`: offence output, else player output.
    pub(crate) fn output(&self, key: &str) -> Option<f64> {
        self.offence.get(key).or_else(|| self.player.get(key))
    }

    /// Minion `output[key]`.
    pub(crate) fn minion_output(&self, key: &str) -> Option<f64> {
        self.minion.as_ref().and_then(|m| m.get(key))
    }
}

/// Cached side effects of [`non_damaging_ailments`] on `env.enemy` and `env.output` for reuse
/// when an overlay does not affect `ailments_read`.
#[derive(Debug, Clone, Default)]
pub(crate) struct CachedAilments {
    pub enemy_mods: Vec<Mod>,
    pub enemy_conds: Vec<(String, bool)>,
    pub enemy_mults: Vec<(String, f64)>,
    pub enemy_stats: Vec<(String, f64)>,
    pub output_vals: Vec<(String, f64)>,
}

impl CachedAilments {
    /// Capture the delta written to `enemy` and `output` by running `f`.
    fn capture(enemy: &mut ModDB<'static>, output: &mut Output, f: impl FnOnce(&mut ModDB<'static>, &mut Output)) -> Self {
        let (mod_counts, conds_before, mults_before, stats_before, out_before) = ReadTrace::isolated(|| {
            let mod_counts: BTreeMap<String, usize> = enemy.names().map(|n| (n.to_string(), enemy.mods(n).len())).collect();
            let conds_before: BTreeMap<String, bool> = enemy.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect();
            let mults_before: BTreeMap<String, f64> = enemy.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect();
            let stats_before: BTreeMap<String, f64> = enemy.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect();
            let out_before: BTreeMap<String, f64> = output.iter().map(|(k, v)| (k.to_string(), v)).collect();
            (mod_counts, conds_before, mults_before, stats_before, out_before)
        });

        f(enemy, output);

        ReadTrace::isolated(|| {
            let mut enemy_mods = Vec::new();
            for name in enemy.names() {
                let prev = mod_counts.get(name).copied().unwrap_or(0);
                let slice = enemy.mods(name);
                if slice.len() > prev {
                    enemy_mods.extend(slice[prev..].iter().cloned());
                }
            }
            let enemy_conds = enemy
                .conditions
                .iter()
                .filter(|&(k, &v)| conds_before.get(k).copied() != Some(v))
                .map(|(k, &v)| (k.to_string(), v))
                .collect();
            let enemy_mults = enemy
                .multipliers
                .iter()
                .filter(|&(k, &v)| mults_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
                .map(|(k, &v)| (k.to_string(), v))
                .collect();
            let enemy_stats = enemy
                .stats
                .iter()
                .filter(|&(k, &v)| stats_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
                .map(|(k, &v)| (k.to_string(), v))
                .collect();
            let output_vals = output
                .iter()
                .filter(|&(k, v)| out_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
                .map(|(k, v)| (k.to_string(), v))
                .collect();
            Self { enemy_mods, enemy_conds, enemy_mults, enemy_stats, output_vals }
        })
    }

    /// `true` when `non_damaging_ailments` wrote nothing to `enemy` or `output`.
    pub(crate) fn is_empty(&self) -> bool {
        self.enemy_mods.is_empty()
            && self.enemy_conds.is_empty()
            && self.enemy_mults.is_empty()
            && self.enemy_stats.is_empty()
            && self.output_vals.is_empty()
    }

    /// Replay the captured [`non_damaging_ailments`] writes onto `enemy` and `output`.
    pub(crate) fn apply(&self, enemy: &mut ModDB<'static>, output: &mut Output) {
        if !self.enemy_mods.is_empty() {
            enemy.add_list(self.enemy_mods.iter().cloned());
        }
        for (k, v) in &self.enemy_conds {
            enemy.set_condition(k, *v);
        }
        for (k, v) in &self.enemy_mults {
            enemy.set_multiplier(k, *v);
        }
        for (k, v) in &self.enemy_stats {
            enemy.set_stat(k, *v);
        }
        for (k, v) in &self.output_vals {
            output.set_str(k, *v);
        }
    }
}

/// Captured delta written to `env.player`, `env.enemy`, and `env.output` by a deterministic
/// `perform` sub-stage, replayed in O(writes) when the overlay is inert to that stage's trace.
#[derive(Debug, Clone, Default)]
pub(crate) struct EnvDelta {
    pub player_mods: Vec<Mod>,
    pub player_conds: Vec<(String, bool)>,
    pub player_mults: Vec<(String, f64)>,
    pub player_stats: Vec<(String, f64)>,
    pub enemy_mods: Vec<Mod>,
    pub enemy_conds: Vec<(String, bool)>,
    pub enemy_mults: Vec<(String, f64)>,
    pub enemy_stats: Vec<(String, f64)>,
    pub output_vals: Vec<(String, f64)>,
}

/// Snapshot of `ModDB` + `Output` state taken immediately before a stage to compute [`EnvDelta`].
struct EnvSnap {
    p_mods: BTreeMap<String, usize>,
    p_conds: BTreeMap<String, bool>,
    p_mults: BTreeMap<String, f64>,
    p_stats: BTreeMap<String, f64>,
    e_mods: BTreeMap<String, usize>,
    e_conds: BTreeMap<String, bool>,
    e_mults: BTreeMap<String, f64>,
    e_stats: BTreeMap<String, f64>,
    out: BTreeMap<String, f64>,
}

impl EnvDelta {
    /// Snapshot `env` before running a sub-stage (tracing temporarily disabled so `names()` never
    /// sets `ReadTrace::queried_all`).
    fn snap(env: &mut Env<'_>) -> EnvSnap {
        let pt = env.player.is_traced();
        let et = env.enemy.is_traced();
        env.player.set_traced(false);
        env.enemy.set_traced(false);
        let s = EnvSnap {
            p_mods: env.player.names().map(|n| (n.to_string(), env.player.mods(n).len())).collect(),
            p_conds: env.player.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            p_mults: env.player.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            p_stats: env.player.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            e_mods: env.enemy.names().map(|n| (n.to_string(), env.enemy.mods(n).len())).collect(),
            e_conds: env.enemy.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            e_mults: env.enemy.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            e_stats: env.enemy.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            out: env.output.iter().map(|(k, v)| (k.to_string(), v)).collect(),
        };
        env.player.set_traced(pt);
        env.enemy.set_traced(et);
        s
    }

    /// Compute the exact delta written to `env` since `before`.
    fn finish(env: &mut Env<'_>, before: &EnvSnap) -> Self {
        let pt = env.player.is_traced();
        let et = env.enemy.is_traced();
        env.player.set_traced(false);
        env.enemy.set_traced(false);
        let diff_mods = |db: &ModDB<'_>, prev: &BTreeMap<String, usize>| -> Vec<Mod> {
            let mut out = Vec::new();
            for name in db.names() {
                let p = prev.get(name).copied().unwrap_or(0);
                let slice = db.mods(name);
                if slice.len() > p {
                    out.extend(slice[p..].iter().cloned());
                }
            }
            out
        };
        let d = Self {
            player_mods: diff_mods(&env.player, &before.p_mods),
            player_conds: env.player.conditions.iter().filter(|&(k, &v)| before.p_conds.get(k).copied() != Some(v)).map(|(k, &v)| (k.to_string(), v)).collect(),
            player_mults: env.player.multipliers.iter().filter(|&(k, &v)| before.p_mults.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            player_stats: env.player.stats.iter().filter(|&(k, &v)| before.p_stats.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_mods: diff_mods(&env.enemy, &before.e_mods),
            enemy_conds: env.enemy.conditions.iter().filter(|&(k, &v)| before.e_conds.get(k).copied() != Some(v)).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_mults: env.enemy.multipliers.iter().filter(|&(k, &v)| before.e_mults.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_stats: env.enemy.stats.iter().filter(|&(k, &v)| before.e_stats.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            output_vals: env.output.iter().filter(|&(k, v)| before.out.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, v)| (k.to_string(), v)).collect(),
        };
        env.player.set_traced(pt);
        env.enemy.set_traced(et);
        d
    }

    /// Compute the exact delta written to `env` since `before`, excluding any player-bucket index
    /// ranges `(lo, hi)` in `excl_player_ranges` (used to exclude separable `wither`/`exposure`
    /// mods from `full_perform_no_wither_exp_player_delta`).
    #[allow(clippy::type_complexity)]
    fn finish_excluding(env: &mut Env<'_>, before: &EnvSnap, excl_player_ranges: &[(&BTreeMap<String, usize>, &BTreeMap<String, usize>)]) -> Self {
        let pt = env.player.is_traced();
        let et = env.enemy.is_traced();
        env.player.set_traced(false);
        env.enemy.set_traced(false);
        let mut player_mods = Vec::new();
        for name in env.player.names() {
            let p = before.p_mods.get(name).copied().unwrap_or(0);
            let slice = env.player.mods(name);
            for (i, m) in slice.iter().enumerate().skip(p) {
                let skip = excl_player_ranges.iter().any(|(lo, hi)| {
                    let a = lo.get(name).copied().unwrap_or(0);
                    let b = hi.get(name).copied().unwrap_or(0);
                    i >= a && i < b
                });
                if !skip {
                    player_mods.push(m.clone());
                }
            }
        }
        let d = Self {
            player_mods,
            player_conds: env.player.conditions.iter().filter(|&(k, &v)| before.p_conds.get(k).copied() != Some(v)).map(|(k, &v)| (k.to_string(), v)).collect(),
            player_mults: env.player.multipliers.iter().filter(|&(k, &v)| before.p_mults.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            player_stats: env.player.stats.iter().filter(|&(k, &v)| before.p_stats.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_mods: Vec::new(),
            enemy_conds: Vec::new(),
            enemy_mults: Vec::new(),
            enemy_stats: Vec::new(),
            output_vals: Vec::new(),
        };
        env.player.set_traced(pt);
        env.enemy.set_traced(et);
        d
    }

    /// Snapshot current player mod-bucket lengths (untraced).
    fn player_mod_counts(env: &mut Env<'_>) -> BTreeMap<String, usize> {
        let pt = env.player.is_traced();
        env.player.set_traced(false);
        let counts = env.player.names().map(|n| (n.to_string(), env.player.mods(n).len())).collect();
        env.player.set_traced(pt);
        counts
    }

    /// Replay only the player-side writes onto `player`.
    pub(crate) fn apply_player(&self, player: &mut ModDB<'static>) {
        if !self.player_mods.is_empty() {
            player.add_list(self.player_mods.iter().cloned());
        }
        for (k, v) in &self.player_conds {
            player.set_condition(k, *v);
        }
        for (k, v) in &self.player_mults {
            player.set_multiplier(k, *v);
        }
        for (k, v) in &self.player_stats {
            player.set_stat(k, *v);
        }
    }

    /// Replay all player, enemy, and output writes onto `env`.
    pub(crate) fn apply_env(&self, env: &mut Env<'_>) {
        self.apply_player(&mut env.player);
        if !self.enemy_mods.is_empty() {
            env.enemy.add_list(self.enemy_mods.iter().cloned());
        }
        for (k, v) in &self.enemy_conds {
            env.enemy.set_condition(k, *v);
        }
        for (k, v) in &self.enemy_mults {
            env.enemy.set_multiplier(k, *v);
        }
        for (k, v) in &self.enemy_stats {
            env.enemy.set_stat(k, *v);
        }
        for (k, v) in &self.output_vals {
            env.output.set_str(k, *v);
        }
    }

    /// `true` when `trace` observed any player or enemy mod, condition, multiplier, or stat
    /// written by this delta.
    pub(crate) fn observed_by(&self, trace: &ReadTrace) -> bool {
        if trace.queried_all {
            return true;
        }
        self.player_mods.iter().chain(&self.enemy_mods).any(|m| trace.mod_can_affect(m))
            || self.player_conds.iter().chain(&self.enemy_conds).any(|(c, _)| trace.actor_conditions.contains(c.as_str()))
            || self.player_mults.iter().chain(&self.enemy_mults).any(|(m, _)| trace.stats.contains_key(&format!("Multiplier:{m}")))
            || self.player_stats.iter().chain(&self.enemy_stats).any(|(s, _)| trace.actor_stats.contains(s.as_str()))
    }
}

/// Cached Pass-2 resolved skills, ailment writes, base minion state, and post-perform player/enemy
/// snapshots built once per snapshot (and per cached granted-skill level tuple).
#[derive(Debug, Clone)]
pub(crate) struct SweepPass2Cache {
    pub main_skill: Option<CachedActiveSkill>,
    pub minion_skill: Option<CachedActiveSkill>,
    pub ailments: CachedAilments,
    pub minion_base: Option<CachedMinionBase>,
    pub post_perform_player: ModDB<'static>,
    pub post_perform_enemy: ModDB<'static>,
    pub pre_wither_exp_enemy: ModDB<'static>,
    pub post_perform_output: Output,
    pub before_attr_delta: EnvDelta,
    pub after_req_delta: EnvDelta,
    pub wither_delta: EnvDelta,
    pub exposure_delta: EnvDelta,
    pub full_perform_player_delta: EnvDelta,
    pub full_perform_no_wither_exp_player_delta: EnvDelta,
    pub wither_separable: bool,
    pub wither_read: ReadTrace,
    pub exposure_read: ReadTrace,
    pub pre_def_read: ReadTrace,
    pub perform_read: ReadTrace,
    pub off_perform_read: ReadTrace,
    pub skill_build_read: ReadTrace,
    pub ailments_read: ReadTrace,
}

/// Per-eval execution options for [`run_pass2_sweep`].
pub(crate) struct SweepRunOpts<'a> {
    pub skip_minion_defence: bool,
    pub plan: &'a OffDefPlan,
    pub attr_base: Option<[f64; 3]>,
    pub run_poff: bool,
    pub run_minion: bool,
    pub init_cache: Option<&'a InitEnvCache>,
    pub equip_reused: bool,
    pub jewel_init: Option<&'a PlainJewelInitCache>,
    pub pure_add_nodes: Option<&'a [&'a crate::tree::NodeInput]>,
    pub node_patch: Option<&'a crate::snapshot::NodePatch>,
    pub skip_perform: bool,
    pub skip_pre_def: bool,
    pub run_wither: bool,
    pub run_exposure: bool,
    pub reuse_skills: bool,
    pub reuse_ailments: bool,
    pub use_fast_minion: bool,
    pub fast_minion_skip_pools: bool,
    pub fast_minion_skip_asm: bool,
    pub p2_cache: Option<&'a SweepPass2Cache>,
    pub base_offence: &'a Output,
    pub base_minion: Option<&'a Output>,
}

/// Per-substage read traces and Pass-2 caches derived by [`run_pass2_offdef_traced`].
pub(crate) struct OffDefAnalysis {
    pub plan: OffDefPlan,
    /// Tighter plan for [`crate::snapshot::SweepChannel::OffenceOnly`] evaluations (may skip
    /// player `defence_core` + `arcane_surge` when offence does not observe player defence writes).
    pub off_plan: OffDefPlan,
    /// Full minimal read trace for all 9 `offence_defence` outputs.
    pub read: ReadTrace,
    /// Sub-trace of reads that can affect player `defence` scorecard outputs.
    pub def_read: ReadTrace,
    /// Sub-trace of reads that can affect player `offence` (`CombinedDPS`).
    pub poff_read: ReadTrace,
    /// Sub-trace of reads that can affect `minion` (`Minion.CombinedDPS`) or player-minion pools.
    pub minion_read: ReadTrace,
    /// Cached Pass-2 skills, ailment delta, and base minion `ModDB`.
    pub p2_cache: SweepPass2Cache,
}

/// Fast sweep Pass 2: computes only the numeric outputs needed by CAP-09 sweeps without cloning
/// `ConfigContext`, diagnostics, `MainSkillSummary`, or minion `ModDB`s, driven by [`SweepRunOpts`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass2_sweep(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    pass1: Cow<'_, Pass1Output>,
    ropts: &SweepRunOpts<'_>,
) -> SweepOutputs {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let fast_minion = ropts.run_minion && ropts.use_fast_minion && ropts.p2_cache.and_then(|c| c.minion_base.as_ref()).is_some();
    let fast_minion_setup: Option<&MinionSetup> = if fast_minion {
        ropts.p2_cache.and_then(|c| c.minion_base.as_ref()).and_then(|mb| pass1.minion_setups.get(mb.setup_idx))
    } else {
        None
    };

    // Post-perform COW fast path: when `skip_perform` is proven (overlay inert to `perform_read`),
    // `equip_reused`, and `pure_add_nodes` only adds order-invariant mods, skip BOTH `init_env`
    // and `perform_plan` by cloning `post_perform_player/enemy/output` and appending the added mods
    // without cloning `Pass1Output`.
    let mut env_opt: Option<Env<'_>> = None;
    if ropts.skip_perform && !ropts.run_wither && !ropts.run_exposure && ropts.equip_reused && opts.build.skip_ehp && (!ropts.run_minion || fast_minion) {
        if let (Some(cache), Some(ic), Some(added)) = (ropts.p2_cache, ropts.init_cache, ropts.pure_add_nodes) {
            let can_fast_post = added.iter().all(|n| {
                n.kind != crate::tree::NodeKind::Keystone
                    && n.kind != crate::tree::NodeKind::Mastery
                    && n.mods.iter().all(|m| {
                        m.name != "GrantedPassive"
                            && (!ic.has_quiver_or_amulet || !matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
                            && (m.kind == ModKind::Flag
                                || cache.post_perform_player.mods(&m.name).is_empty()
                                || (matches!(m.kind, ModKind::Base | ModKind::Inc)
                                    && m.value.as_f64().is_some_and(|v| v.is_finite() && v == libm::trunc(v) && v.abs() < 1e12)))
                    })
            });
            if can_fast_post {
                let popts = pass1.popts;
                let modes = popts.buff_mode.flags();
                let mut player = cache.post_perform_player.clone();
                player.set_traced(true);
                let mut added_notables = 0usize;
                for n in added {
                    if n.kind == crate::tree::NodeKind::Notable && !n.granted {
                        added_notables += 1;
                    }
                    player.add_list(TreeInput::node_mods(n, false).into_iter().map(crate::perform::lua_coerce));
                }
                if added_notables > 0 {
                    player.add_mod(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, added_notables as f64));
                }
                let mut enemy = cache.post_perform_enemy.clone();
                enemy.set_traced(true);
                let mut env = Env {
                    game,
                    rules: popts.rules.unwrap_or_else(|| game.default_rules()),
                    tree: tinput,
                    equipment,
                    player,
                    enemy,
                    output: cache.post_perform_output.clone(),
                    level: doc.character.level as f64,
                    enemy_level: config.enemy_level,
                    weapon_set: ic.weapon_set,
                    mode_buffs: modes.0,
                    mode_combat: modes.1,
                    mode_effective: modes.2,
                    item_list: equipment.items.iter().collect(),
                    flasks: Vec::new(),
                    charms: Vec::new(),
                    granted: Vec::new(),
                    keystones_added: BTreeSet::new(),
                    main_skill: popts.main_skill,
                    skill_exposure: popts.skill_exposure,
                    skill_type_counts: popts.skill_type_counts,
                    skill_effects: None,
                    skill_reservations: Vec::new(),
                    skill_requirements: Vec::new(),
                    config_low_es: config.flag("conditionLowEnergyShield"),
                    config_low_life: config.flag("conditionLowLife"),
                    unlucky_worst_of: config.number("EHPUnluckyWorstOf").unwrap_or(1.0),
                    diagnostics: Vec::new(),
                    parent: None,
                    actor_weapons: None,
                    minion_setups: Vec::new(),
                    main_minion: None,
                    minion: None,
                };
                if let (Some(mb), Some(setup)) = (cache.minion_base.as_ref(), fast_minion_setup) {
                    install_fast_minion_ex(&mut env, setup, mb, ropts.fast_minion_skip_pools, ropts.fast_minion_skip_asm, ropts.pure_add_nodes);
                }
                env_opt = Some(env);
            }
        }
    }

    let mut env = match env_opt {
        Some(env) => env,
        None => {
            let can_fp_b = ropts.skip_perform
                && opts.build.skip_ehp
                && (!ropts.run_minion || fast_minion)
                && ropts.p2_cache.is_some_and(|c| (!ropts.run_wither && !ropts.run_exposure) || c.wither_separable);
            let can_fp_c = !can_fp_b
                && ropts.skip_pre_def
                && opts.build.skip_ehp
                && !ropts.plan.is_full()
                && ropts.plan.skip_buff_radii
                && ropts.plan.skip_requirements
                && (!ropts.run_minion || fast_minion)
                && ropts.p2_cache.is_some_and(|c| (!ropts.run_wither && !ropts.run_exposure) || c.wither_separable);
            let popts = pass1.popts;
            let mut env = match ropts.init_cache {
                Some(ic) => init_env_cached_ex(
                    ic,
                    game,
                    doc,
                    tinput,
                    config,
                    equipment,
                    &popts,
                    ropts.equip_reused,
                    ropts.jewel_init,
                    ropts.pure_add_nodes,
                    ropts.node_patch,
                    can_fp_b || can_fp_c,
                    can_fp_b,
                ),
                None => init_env(game, doc, tinput, config, equipment, &popts),
            };
            if let Some(row) = pass1.gem_requirements.iter().find(|r| r.support_gems) {
                for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
                    env.player.set_multiplier(var, attr / 5.0);
                }
            }
            if can_fp_b {
                let cache = ropts.p2_cache.expect("can_fp_b");
                // Fast Path B: `alloc = true` removal (or plain-jewel removal) inert to
                // `perform_read` — zero `Pass1Output` clone; replay delta (+ live wither/exposure).
                if !ropts.run_wither && !ropts.run_exposure {
                    cache.full_perform_player_delta.apply_player(&mut env.player);
                    env.enemy = cache.post_perform_enemy.clone();
                    env.enemy.set_traced(true);
                    env.output = cache.post_perform_output.clone();
                } else {
                    cache.full_perform_no_wither_exp_player_delta.apply_player(&mut env.player);
                    env.enemy = cache.pre_wither_exp_enemy.clone();
                    env.enemy.set_traced(true);
                    env.output = cache.post_perform_output.clone();
                    if ropts.run_wither {
                        crate::buffs::apply_effects_wither(&mut env, &pass1.effects);
                        misc_buffs_wither(&mut env);
                    } else {
                        cache.wither_delta.apply_env(&mut env);
                    }
                    if ropts.run_exposure {
                        crate::buffs::apply_exposure(&mut env, &pass1.effects.exposure, pass1.effects.frost_bomb_exposure_cap);
                    } else {
                        cache.exposure_delta.apply_env(&mut env);
                    }
                }
            } else if can_fp_c {
                let cache = ropts.p2_cache.expect("can_fp_c");
                // Fast Path C: overlay touches player defence, inert to `pre_def_read` — zero
                // `SkillEffects` / `MinionSetup` / `GemRequirementRow` clones.
                if !pass1.reservations.is_empty() {
                    env.skill_reservations = pass1.reservations.clone();
                }
                cache.before_attr_delta.apply_env(&mut env);
                attribs_bonuses_scoped(&mut env, !ropts.plan.skip_str_attrib, !ropts.plan.skip_dex_attrib, !ropts.plan.skip_int_attrib, !ropts.plan.skip_attr_meta);
                cache.after_req_delta.apply_env(&mut env);
                if ropts.run_wither {
                    crate::buffs::apply_effects_wither(&mut env, &pass1.effects);
                    misc_buffs_wither(&mut env);
                } else {
                    cache.wither_delta.apply_env(&mut env);
                }
                perform_defence_core_plan(&mut env, ropts.plan);
                if ropts.run_exposure {
                    crate::buffs::apply_exposure(&mut env, &pass1.effects.exposure, pass1.effects.frost_bomb_exposure_cap);
                } else {
                    cache.exposure_delta.apply_env(&mut env);
                }
                if !ropts.plan.skip_poe2_outputs {
                    crate::mechanics::poe2_stats::player_outputs(&mut env);
                }
            } else {
                let Pass1Output { effects, reservations, gem_requirements, minion_setups, main_minion, .. } = pass1.as_ref().clone();
                env.skill_effects = Some(effects);
                env.skill_reservations = reservations;
                env.skill_requirements = gem_requirements;
                env.minion_setups = minion_setups;
                env.main_minion = if ropts.run_minion && !fast_minion { main_minion } else { None };
                perform_plan(&mut env, ropts.skip_minion_defence, ropts.plan);
            }
            if let (Some(mb), Some(setup)) = (ropts.p2_cache.and_then(|c| c.minion_base.as_ref()), fast_minion_setup) {
                let pa = if ropts.equip_reused { ropts.pure_add_nodes } else { None };
                install_fast_minion_ex(&mut env, setup, mb, ropts.fast_minion_skip_pools, ropts.fast_minion_skip_asm, pa);
            }
            if !opts.build.skip_ehp {
                crate::ehp::build_defence_estimations(&mut env, config);
            }
            env
        }
    };
    if !ropts.run_poff && !ropts.run_minion {
        return SweepOutputs {
            player: std::mem::take(&mut env.output),
            offence: ropts.base_offence.clone(),
            minion: ropts.base_minion.cloned(),
        };
    }

    // Fast path: reuse cached Pass-2 `ActiveSkill`s and `non_damaging_ailments` delta when inert.
    if ropts.reuse_skills && ropts.reuse_ailments {
        if let Some(cache) = ropts.p2_cache {
            cache.ailments.apply(&mut env.enemy, &mut env.output);
            let off_out = if ropts.run_poff {
                let inst = cache.main_skill.as_ref().and_then(|cs| {
                    if ropts.plan.skip_offence_display {
                        cs.instantiate_for_offence(cat, Some(&env.player))
                    } else {
                        cs.instantiate(cat, Some(&env.player))
                    }
                });
                match inst {
                    Some(mut s) => {
                        let mut off = offence_on_ex(&env, config, cat, &mut s, class_id, Output::default(), ropts.plan.skip_offence_display);
                        if s.group > 0 && !ropts.plan.skip_offence_display {
                            let (level, quality) = gem_level_quality(&env, &s);
                            off.output.set("GemLevel", level);
                            off.output.set("GemQuality", quality);
                        }
                        off.output
                    }
                    None => Output::default(),
                }
            } else {
                ropts.base_offence.clone()
            };
            let minion = if ropts.run_minion {
                let setup_ref = fast_minion_setup.or_else(|| env.minion.as_ref().and_then(|st| pass1.minion_setups.get(st.setup)));
                crate::minions::minion_offence_main_sweep_cached(&mut env, config, cat, cache.minion_skill.as_ref(), setup_ref)
            } else {
                ropts.base_minion.cloned()
            };
            return SweepOutputs { player: std::mem::take(&mut env.output), offence: off_out, minion };
        }
    }

    // Slow path needs `env.minion_setups` for `create_minion_main_skill` / `with_minion_env`.
    if ropts.run_minion && env.minion_setups.is_empty() && !pass1.minion_setups.is_empty() {
        env.minion_setups = pass1.minion_setups.clone();
    }

    let mut bounds_storage = ropts.attr_base.map(GrantedAttrBounds::empty);
    let mut set = resolve_skills_sweep(&cx, doc, equipment, &env.player, &sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), bounds_storage.as_mut());
    for s in set.skills.iter_mut() {
        split_global_effects(s);
    }
    non_damaging_ailments(game, &env.player, &mut env.enemy, &mut env.output, &set);
    let off_out = if ropts.run_poff {
        match set.main_skill {
            Some(i) => {
                let s = &mut set.skills[i];
                let mut off = offence_on_ex(&env, config, cat, s, class_id, Output::default(), ropts.plan.skip_offence_display);
                if s.group > 0 && !ropts.plan.skip_offence_display {
                    let (level, quality) = gem_level_quality(&env, s);
                    off.output.set("GemLevel", level);
                    off.output.set("GemQuality", quality);
                }
                off.output
            }
            None => Output::default(),
        }
    } else {
        ropts.base_offence.clone()
    };
    let minion = if ropts.run_minion {
        let main_minion_skill = match set.main_skill {
            Some(i) if env.minion.is_some() => create_minion_main_skill(&cx, doc, &sopts, &env, &set.skills[i]),
            _ => None,
        };
        drop(set);
        minion_offence_main_sweep(&mut env, config, cat, main_minion_skill)
    } else {
        drop(set);
        ropts.base_minion.cloned()
    };
    SweepOutputs { player: std::mem::take(&mut env.output), offence: off_out, minion }
}

/// Run Pass 2 once during [`crate::snapshot::BaseSnapshot::build`] with per-block tracing and a
/// backward-dataflow fixed point to derive the minimal sound [`OffDefAnalysis`] (`OffDefPlan`,
/// full `offence_defence` trace, plus independent `poff_read` and `minion_read` sub-traces).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass2_offdef_traced(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    pass1: &Pass1Output,
) -> OffDefAnalysis {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let Pass1Output { popts, effects, reservations, gem_requirements, minion_setups, main_minion, .. } = pass1.clone();

    let (mut env, mut tr_before_attribs) = ReadTrace::scope(|| {
        let mut env = init_env(game, doc, tinput, config, equipment, &popts);
        env.skill_effects = Some(effects);
        env.skill_reservations = reservations;
        if let Some(row) = gem_requirements.iter().find(|r| r.support_gems) {
            for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
                env.player.set_multiplier(var, attr / 5.0);
            }
        }
        env.skill_requirements = gem_requirements;
        env.minion_setups = minion_setups;
        env.main_minion = main_minion;
        env
    });
    let snap_init = EnvDelta::snap(&mut env);
    let ((), tr_pba_p1) = ReadTrace::scope(|| perform_before_attribs_core1_pre_minion(&mut env));
    let ((), tr_pba_m1) = ReadTrace::scope(|| crate::minions::perform_init(&mut env));
    let ((), tr_pba_p2) = ReadTrace::scope(|| perform_before_attribs_core1_post_minion(&mut env));
    let ((), tr_pba_ep) = ReadTrace::scope(|| perform_before_attribs_enemy_player(&mut env));
    let ((), tr_pba_em) = ReadTrace::scope(|| crate::minions::perform_enemy_modifiers(&mut env));
    let ((), tr_pba_c2) = ReadTrace::scope(|| perform_before_attribs_core2(&mut env));
    let snap_flask = EnvDelta::snap(&mut env);
    let ((), tr_pba_flasks) = ReadTrace::scope(|| perform_before_attribs_flasks(&mut env));
    let flask_delta = EnvDelta::finish(&mut env, &snap_flask);
    let ((), tr_pba_tail) = ReadTrace::scope(|| perform_before_attribs_tail(&mut env));
    let mut tr_before_attribs_player = tr_before_attribs.clone();
    tr_before_attribs_player.merge(&tr_pba_p1);
    tr_before_attribs_player.merge(&tr_pba_p2);
    tr_before_attribs_player.merge(&tr_pba_ep);
    tr_before_attribs_player.merge(&tr_pba_c2);
    tr_before_attribs_player.merge(&tr_pba_tail);
    tr_before_attribs.merge(&tr_pba_p1);
    tr_before_attribs.merge(&tr_pba_m1);
    tr_before_attribs.merge(&tr_pba_p2);
    tr_before_attribs.merge(&tr_pba_ep);
    tr_before_attribs.merge(&tr_pba_em);
    tr_before_attribs.merge(&tr_pba_c2);
    tr_before_attribs.merge(&tr_pba_tail);
    let before_attr_delta = EnvDelta::finish(&mut env, &snap_init);

    let mut core_read = tr_before_attribs.clone();
    let [tr_str, tr_dex, tr_int, tr_attr_meta] = attribs_bonuses_traced(&mut env);
    core_read.merge(&tr_str);

    let ((), tr_buff_radii, wr_buff_radii) = trace_env_block(&mut env, buff_radii);
    let ((), tr_minion_attribs) = ReadTrace::scope(|| crate::minions::perform_after_attribs(&mut env));
    core_read.merge(&tr_minion_attribs);
    let ((), tr_reqs, wr_reqs) = trace_env_block(&mut env, requirements);
    let snap_after_req = EnvDelta::snap(&mut env);
    let (effects, tr_ar_p1, _) = trace_env_block(&mut env, perform_after_requirements_player1_no_wither);
    let ((), tr_ar_m1) = ReadTrace::scope(|| crate::minions::perform_after_buffs(&mut env, effects.as_ref()));
    let ((), tr_ar_p2, _) = trace_env_block(&mut env, perform_after_requirements_player2_no_wither);
    let after_req_delta = EnvDelta::finish(&mut env, &snap_after_req);
    let mut pre_wither_exp_enemy = env.enemy.clone();
    pre_wither_exp_enemy.set_traced(false);

    let snap_wither = EnvDelta::snap(&mut env);
    let w_lo = EnvDelta::player_mod_counts(&mut env);
    let ((), tr_wither) = ReadTrace::scope(|| {
        if let Some(fx) = &effects {
            crate::buffs::apply_effects_wither(&mut env, fx);
        }
        misc_buffs_wither(&mut env);
    });
    let w_hi = EnvDelta::player_mod_counts(&mut env);
    let wither_delta = EnvDelta::finish(&mut env, &snap_wither);

    let ((), tr_ar_m2) = ReadTrace::scope(|| {
        crate::minions::perform_after_misc(&mut env);
        crate::minions::perform_pools(&mut env);
    });
    let mut tr_after_req_no_wither_player = tr_ar_p1;
    tr_after_req_no_wither_player.merge(&tr_ar_p2);
    let mut tr_after_req_player = tr_after_req_no_wither_player.clone();
    tr_after_req_player.merge(&tr_wither);
    let mut tr_after_req = tr_after_req_player.clone();
    tr_after_req.merge(&tr_ar_m1);
    tr_after_req.merge(&tr_ar_m2);
    core_read.merge(&tr_after_req);

    // Defence tail, tracing optional sub-blocks and player-defence writes separately.
    let mut tr_mana = ReadTrace::default();
    let mut wr_mana = PlayerWrites::default();
    let mut tr_spirit = ReadTrace::default();
    let mut wr_spirit = PlayerWrites::default();
    let mut tr_pdef_core = ReadTrace::default();
    let mut wr_pdef_core = PlayerWrites::default();

    let ((), r, wr_life1) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [true, false, false]));
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(wr_life1.clone());
    let ((), tm, wr_mana1) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, true, false]));
    tr_mana.merge(&tm);
    wr_mana.extend(wr_mana1.clone());
    let ((), ts, wr_spirit1) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, false, true]));
    tr_spirit.merge(&ts);
    wr_spirit.extend(wr_spirit1.clone());

    let ((), tr_asm) = ReadTrace::scope(|| {
        let asm = crate::defence::action_speed_mod(&env);
        env.out("ActionSpeedMod", asm);
    });
    let ((), tr_prelude, wr_prelude) = trace_env_block(&mut env, crate::defence::defence_prelude);
    tr_pdef_core.merge(&tr_prelude);
    wr_pdef_core.extend(wr_prelude.clone());
    let ((), tr_res, wr_res) = trace_env_block(&mut env, crate::defence::resistances);

    let ((), r, w) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [true, false, false]);
        crate::reservation::apply_reservation_pools(e, [true, false, false]);
    });
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(w);
    let ((), tm, wm) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, true, false]);
        crate::reservation::apply_reservation_pools(e, [false, true, false]);
    });
    tr_mana.merge(&tm);
    wr_mana.extend(wm);
    let ((), ts, ws) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, false, true]);
        crate::reservation::apply_reservation_pools(e, [false, false, true]);
    });
    tr_spirit.merge(&ts);
    wr_spirit.extend(ws);

    let ((), tr_block, wr_block) = trace_env_block(&mut env, crate::defence::block);
    let (any_resist_to_def, r, wr_r2d) = trace_env_block(&mut env, crate::defence::apply_resist_to_defence);
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(wr_r2d.clone());

    // Check if Mana participates in any defence conversion/gain-as (reads traced into `tr_pdef_core`).
    let (mana_conv_active, r) = ReadTrace::scope(|| {
        use crate::stat_keys::{DEF_CONVERT_TO, DEF_GAIN_AS};
        let mut active = false;
        for ti in 0..6 {
            if ti != 4
                && (env.sum(ModKind::Base, &[DEF_CONVERT_TO[4][ti]]) > 0.0
                    || env.sum(ModKind::Base, &[DEF_GAIN_AS[4][ti]]) > 0.0
                    || env.sum(ModKind::Base, &[DEF_CONVERT_TO[ti][4]]) > 0.0
                    || env.sum(ModKind::Base, &[DEF_GAIN_AS[ti][4]]) > 0.0)
            {
                active = true;
            }
        }
        active
    });
    tr_pdef_core.merge(&r);
    let wr_pdef_only = if mana_conv_active {
        let ((), r, w) = trace_env_block(&mut env, |e| crate::defence::primary_defences_core(e, [true, true, true]));
        tr_pdef_core.merge(&r);
        wr_pdef_core.extend(w.clone());
        w
    } else {
        let ((), r, w) = trace_env_block(&mut env, |e| crate::defence::primary_defences_core(e, [true, false, false]));
        tr_pdef_core.merge(&r);
        wr_pdef_core.extend(w.clone());
        let ((), tm, wm) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, true, false]));
        tr_mana.merge(&tm);
        wr_mana.extend(wm);
        let ((), ts, ws) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, false, true]));
        tr_spirit.merge(&ts);
        wr_spirit.extend(ws);
        w
    };
    let ((), tr_evade, wr_evade) = trace_env_block(&mut env, crate::defence::evade_and_deflect);

    let ((), tr_life4, w) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [true, false, false]);
        crate::reservation::apply_reservation_pools(e, [true, false, false]);
    });
    tr_pdef_core.merge(&tr_life4);
    wr_pdef_core.extend(w);
    let ((), tr_mana4, wm) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, true, false]);
        crate::reservation::apply_reservation_pools(e, [false, true, false]);
    });
    tr_mana.merge(&tr_mana4);
    wr_mana.extend(wm);
    wr_mana.stats.push("LowestOfMaximumLifeAndMaximumMana".into());
    let ((), tr_spirit4, ws) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, false, true]);
        crate::reservation::apply_reservation_pools(e, [false, false, true]);
    });
    tr_spirit.merge(&tr_spirit4);
    wr_spirit.extend(ws);

    let (ran_mana_regen, r) = ReadTrace::scope(|| crate::recovery::mana_regen_feeds_life_or_es(&env));
    tr_pdef_core.merge(&r);
    let ((), tr_arcane_surge) = ReadTrace::scope(|| crate::recovery::arcane_surge(&mut env));
    core_read.merge(&tr_arcane_surge);
    let ((), r, w) = trace_env_block(&mut env, crate::recovery::recovery_offdef_after_arcane_surge);
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(w);
    core_read.merge(&tr_pdef_core);

    let ((), tr_rec_extra, wr_rec_extra) = trace_env_block(&mut env, |e| crate::recovery::recovery_extra_after_offdef(e, ran_mana_regen));
    let ((), tr_ms, wr_ms) = trace_env_block(&mut env, crate::defence::movement_speed);
    let ((), tr_allies, wr_allies) = trace_env_block(&mut env, crate::defence::allies_taken_before_you);

    let snap_exp = EnvDelta::snap(&mut env);
    let e_lo = EnvDelta::player_mod_counts(&mut env);
    let ((), tr_exposure) = ReadTrace::scope(|| {
        if let Some(fx) = &effects {
            crate::buffs::apply_exposure(&mut env, &fx.exposure, fx.frost_bomb_exposure_cap);
        }
        env.skill_effects = effects;
    });
    let e_hi = EnvDelta::player_mod_counts(&mut env);
    let exposure_delta = EnvDelta::finish(&mut env, &snap_exp);
    core_read.merge(&tr_exposure);
    let ((), tr_minion_def) = ReadTrace::scope(|| {
        crate::minions::perform_defence_offence_only(&mut env);
    });
    core_read.merge(&tr_minion_def);
    let mut minion_base = {
        let fx = env.skill_effects.take();
        let mb = build_cached_minion_base(&mut env, fx.as_ref());
        env.skill_effects = fx;
        mb
    };
    let ((), tr_poe2, wr_poe2) = trace_env_block(&mut env, crate::mechanics::poe2_stats::player_outputs);
    let full_perform_player_delta = EnvDelta::finish(&mut env, &snap_init);
    let full_perform_no_wither_exp_player_delta = EnvDelta::finish_excluding(&mut env, &snap_init, &[(&w_lo, &w_hi), (&e_lo, &e_hi)]);
    let mut post_perform_player = env.player.clone();
    post_perform_player.set_traced(false);
    let mut post_perform_enemy = env.enemy.clone();
    post_perform_enemy.set_traced(false);
    let post_perform_output = env.output.clone();

    // Skills, ailments, main offence (skipping display-only outputs), and main minion offence —
    // traced separately so we can skip player offence and/or minion evaluation independently, and
    // reuse cached resolved skills / ailment deltas when overlays are inert to them.
    let mut pass2_bounds = GrantedAttrBounds::empty([env.output.num("Str"), env.output.num("Dex"), env.output.num("Int")]);
    let (mut set, tr_skill_build) = ReadTrace::scope(|| {
        let mut set = resolve_skills_sweep(&cx, doc, equipment, &env.player, &sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), Some(&mut pass2_bounds));
        for s in set.skills.iter_mut() {
            split_global_effects(s);
        }
        set
    });
    core_read.merge(&tr_skill_build);
    let cached_main_skill = set.main_skill.map(|i| CachedActiveSkill::from_active(&set.skills[i]));

    let (cached_ailments, tr_ailments) = ReadTrace::scope(|| {
        let player = &env.player;
        CachedAilments::capture(&mut env.enemy, &mut env.output, |en, out| {
            en.set_traced(true);
            non_damaging_ailments(game, player, en, out, &set);
            en.set_traced(false);
        })
    });
    core_read.merge(&tr_ailments);

    let ((force_mana_skill, force_res_offence, poff_short), tr_poff_body) = ReadTrace::scope(|| {
        let mut force_mana = false;
        let force_res = env.flag(&[
            "CritChanceIncreasedByOvercappedLightningRes",
            "CritChanceIncreasedByUncappedLightningRes",
            "CritChanceIncreasedByLightningRes",
            "EnemyPhysicalResistEqualToYours",
            "EnemyLightningResistEqualToYours",
            "EnemyColdResistEqualToYours",
            "EnemyFireResistEqualToYours",
            "EnemyChaosResistEqualToYours",
        ]);
        let poff_short = if let Some(i) = set.main_skill {
            let s = &mut set.skills[i];
            if cat.skill_types.has(&s.skill_types, "ReservationBecomesCost") {
                force_mana = true;
            }
            let res = offence_on_ex(&env, config, cat, s, class_id, Output::default(), true);
            res.output.get("CombinedDPS") == Some(0.0)
                && res.output.get("TotalDPS") == Some(0.0)
                && res.output.get("TotalDot") == Some(0.0)
                && res.output.get("CullMultiplier") == Some(1.0)
                && res.output.iter().count() == 4
        } else {
            true
        };
        (force_mana, force_res, poff_short)
    });
    core_read.merge(&tr_poff_body);

    let has_minion = env.minion.is_some();
    let (main_minion_skill, tr_minion_skill) = ReadTrace::scope(|| match set.main_skill {
        Some(i) if env.minion.is_some() => create_minion_main_skill(&cx, doc, &sopts, &env, &set.skills[i]),
        _ => None,
    });
    let cached_minion_skill = main_minion_skill.as_ref().map(CachedActiveSkill::from_active);
    drop(set);
    if let Some(mb) = minion_base.as_mut() {
        let reads_pools = probe_minion_off_reads_pools(&mut env, config, cat, main_minion_skill.as_ref());
        mb.off_reads_pools = reads_pools;
        if let Some(alt) = mb.alt_without_baked.as_mut() {
            alt.off_reads_pools = reads_pools;
        }
    }
    let ((), mut tr_minion_off) = ReadTrace::scope(|| {
        let _ = minion_offence_main_sweep(&mut env, config, cat, main_minion_skill);
    });
    tr_minion_off.merge(&tr_minion_skill);
    core_read.merge(&tr_minion_off);
    drop(env);

    // Backward-dataflow fixed point over optional sub-blocks.
    let mut active = core_read;

    const ATTR_META_STATS: [&str; 4] = ["LowestAttribute", "TotalAttr", "Devotion", "Tribute"];
    const ATTR_META_CONDS: [&str; 12] = [
        "TwoHighestAttributesEqual",
        "DexHigherThanInt",
        "StrHigherThanInt",
        "IntHigherThanDex",
        "StrHigherThanDex",
        "IntHigherThanStr",
        "DexHigherThanStr",
        "StrHighestAttribute",
        "IntHighestAttribute",
        "DexHighestAttribute",
        "IntSingleHighestAttribute",
        "DexSingleHighestAttribute",
    ];

    let close_trace = |target: &mut ReadTrace, include_pdef: bool| {
        let mut r_res = false;
        let mut r_block = false;
        let mut r_evade = false;
        let mut r_rec = false;
        let mut r_ms = false;
        let mut r_allies = false;
        let mut r_poe2 = false;
        let mut r_radii = false;
        let mut r_reqs = false;
        let mut r_mana = false;
        let mut r_spirit = false;
        let mut r_meta = false;
        let mut r_str = include_pdef;
        let mut r_dex = false;
        let mut r_int = false;
        let mut r_pdef = include_pdef;
        loop {
            let mut ch = false;
            if !r_pdef && wr_pdef_core.observed_by(target) {
                r_pdef = true;
                target.merge(&tr_pdef_core);
                ch = true;
            }
            if !r_str && (r_meta || target.queried_all || target.stats.contains_key("Life") || target.actor_stats.contains("Str")) {
                r_str = true;
                target.merge(&tr_str);
                ch = true;
            }
            if !r_res && ((r_pdef && any_resist_to_def) || force_res_offence || wr_res.observed_by(target)) {
                r_res = true;
                target.merge(&tr_res);
                ch = true;
            }
            if !r_block && wr_block.observed_by(target) {
                r_block = true;
                target.merge(&tr_block);
                ch = true;
            }
            if !r_evade && wr_evade.observed_by(target) {
                r_evade = true;
                target.merge(&tr_evade);
                ch = true;
            }
            if !r_rec && wr_rec_extra.observed_by(target) {
                r_rec = true;
                target.merge(&tr_rec_extra);
                ch = true;
            }
            if !r_ms && wr_ms.observed_by(target) {
                r_ms = true;
                target.merge(&tr_ms);
                ch = true;
            }
            if !r_allies && wr_allies.observed_by(target) {
                r_allies = true;
                target.merge(&tr_allies);
                ch = true;
            }
            if !r_poe2 && wr_poe2.observed_by(target) {
                r_poe2 = true;
                target.merge(&tr_poe2);
                ch = true;
            }
            if !r_radii && wr_buff_radii.observed_by(target) {
                r_radii = true;
                target.merge(&tr_buff_radii);
                ch = true;
            }
            if !r_reqs && wr_reqs.observed_by(target) {
                r_reqs = true;
                target.merge(&tr_reqs);
                ch = true;
            }
            if !r_mana && ((r_pdef && (mana_conv_active || ran_mana_regen)) || force_mana_skill || r_rec || wr_mana.observed_by(target) || target.stats.contains_key("Mana")) {
                r_mana = true;
                target.merge(&tr_mana);
                ch = true;
            }
            if !r_spirit && wr_spirit.observed_by(target) {
                r_spirit = true;
                target.merge(&tr_spirit);
                ch = true;
            }
            if !r_meta
                && (target.queried_all
                    || ATTR_META_STATS.iter().any(|s| target.actor_stats.contains(*s))
                    || ATTR_META_CONDS.iter().any(|c| target.actor_conditions.contains(*c)))
            {
                r_meta = true;
                target.merge(&tr_attr_meta);
                ch = true;
            }
            if !r_dex && (r_meta || target.queried_all || target.stats.contains_key("Accuracy") || target.actor_stats.contains("Dex")) {
                r_dex = true;
                target.merge(&tr_dex);
                ch = true;
            }
            if !r_int && (r_meta || r_mana || target.queried_all || target.stats.contains_key("Mana") || target.actor_stats.contains("Int")) {
                r_int = true;
                target.merge(&tr_int);
                ch = true;
            }
            if !ch {
                break;
            }
        }
        (r_pdef, r_res, r_block, r_evade, r_rec, r_ms, r_allies, r_poe2, r_radii, r_reqs, r_mana, r_spirit, r_str, r_meta, r_dex, r_int)
    };

    let (_, need_res, need_block, need_evade, need_rec_extra, need_ms, need_allies, need_poe2, need_buff_radii, need_reqs, need_mana, need_spirit, _, need_attr_meta, need_dex, need_int) = close_trace(&mut active, true);
    let need_asm = !poff_short || active.queried_all || active.actor_stats.contains("ActionSpeedMod");
    if need_asm {
        active.merge(&tr_asm);
    }
    if flask_delta.observed_by(&active) {
        active.merge(&tr_pba_flasks);
        tr_before_attribs.merge(&tr_pba_flasks);
        tr_before_attribs_player.merge(&tr_pba_flasks);
    }

    // Helper to close a trace against pre-`perform_after_requirements` stages only.
    let close_pre_after_req = |t: &mut ReadTrace, base_before: &ReadTrace| {
        let mut r_reqs = false;
        let mut r_radii = false;
        let mut r_meta = false;
        let mut r_str = false;
        let mut r_dex = false;
        let mut r_int = false;
        loop {
            let mut ch = false;
            if !r_reqs && wr_reqs.observed_by(t) { r_reqs = true; t.merge(&tr_reqs); ch = true; }
            if !r_radii && wr_buff_radii.observed_by(t) { r_radii = true; t.merge(&tr_buff_radii); ch = true; }
            if !r_meta && (t.queried_all || ATTR_META_STATS.iter().any(|s| t.actor_stats.contains(*s)) || ATTR_META_CONDS.iter().any(|c| t.actor_conditions.contains(*c))) {
                r_meta = true; t.merge(&tr_attr_meta); ch = true;
            }
            if !r_str && (t.queried_all || t.actor_stats.contains("Str")) { r_str = true; t.merge(&tr_str); ch = true; }
            if !r_dex && (r_meta || t.queried_all || t.actor_stats.contains("Dex")) { r_dex = true; t.merge(&tr_dex); ch = true; }
            if !r_int && (r_meta || t.queried_all || t.actor_stats.contains("Int")) { r_int = true; t.merge(&tr_int); ch = true; }
            if !ch { break; }
        }
        t.merge(base_before);
    };

    // Close `tr_after_req` ONLY against blocks that ran BEFORE it (`reqs`, `buff_radii`, attrs),
    // never against `wr_pdef_core` (which runs AFTER `tr_after_req` and therefore cannot be
    // observed by it). When `minion_base.is_some()` (uncoupled minion, no minion enemy mods or
    // player-pool writes), Fast Paths A/B/C only run player `perform` (installing minions via
    // `install_fast_minion`), so player-only traces exclude minion `MinionModifier` reads.
    let wither_in_def = wither_delta.observed_by(&tr_pdef_core)
        || wither_delta.observed_by(&tr_asm)
        || wither_delta.observed_by(&tr_arcane_surge)
        || (need_res && wither_delta.observed_by(&tr_res))
        || (need_block && wither_delta.observed_by(&tr_block))
        || (need_evade && wither_delta.observed_by(&tr_evade))
        || (need_rec_extra && wither_delta.observed_by(&tr_rec_extra))
        || (need_ms && wither_delta.observed_by(&tr_ms))
        || (need_allies && wither_delta.observed_by(&tr_allies))
        || (need_poe2 && wither_delta.observed_by(&tr_poe2))
        || (need_mana && wither_delta.observed_by(&tr_mana))
        || (need_spirit && wither_delta.observed_by(&tr_spirit));
    let wither_separable = !wither_in_def
        && wither_delta.player_conds.is_empty()
        && wither_delta.player_mults.is_empty()
        && wither_delta.player_stats.is_empty()
        && wither_delta.output_vals.is_empty()
        && exposure_delta.player_conds.is_empty()
        && exposure_delta.player_mults.is_empty()
        && exposure_delta.player_stats.is_empty()
        && exposure_delta.output_vals.is_empty();

    let (p_before_ref, p_after_ref, p_after_nw_ref) = if minion_base.is_some() {
        (&tr_before_attribs_player, &tr_after_req_player, &tr_after_req_no_wither_player)
    } else {
        (&tr_before_attribs, &tr_after_req, &tr_after_req)
    };
    let pre_pdef_base = {
        let mut t = tr_after_req.clone();
        close_pre_after_req(&mut t, &tr_before_attribs);
        t
    };
    let pre_pdef_player = if minion_base.is_some() {
        let mut t = p_after_ref.clone();
        close_pre_after_req(&mut t, p_before_ref);
        t
    } else {
        pre_pdef_base.clone()
    };

    // Trace guarding Fast Path C (`before_attr_delta` + `after_req_delta` + separable wither/exposure).
    let mut pre_def_read = if wither_separable {
        let mut t = p_after_nw_ref.clone();
        close_pre_after_req(&mut t, p_before_ref);
        t
    } else {
        let mut t = pre_pdef_player.clone();
        let mut exp_closed = tr_exposure.clone();
        let _ = close_trace(&mut exp_closed, false);
        t.merge(&exp_closed);
        t
    };
    let wither_read = {
        let mut t = tr_wither.clone();
        close_pre_after_req(&mut t, &ReadTrace::default());
        t
    };
    let exposure_read = {
        let mut t = tr_exposure.clone();
        let _ = close_trace(&mut t, false);
        t
    };
    if !wither_separable {
        pre_def_read.merge(&wither_read);
    }

    // Independent sub-trace for player offence (`CombinedDPS`). When `offence_on_ex` took the
    // pure minion-summoning short-circuit (`CombinedDPS = 0.0`), it did not observe
    // `ActionSpeedMod`, `ArcaneSurge`, `Exposure`, or `non_damaging_ailments`.
    let poff_read = if poff_short {
        let mut t = tr_skill_build.clone();
        t.merge(&tr_poff_body);
        let _ = close_trace(&mut t, false);
        if after_req_delta.observed_by(&t) {
            t.merge(&pre_pdef_player);
        } else {
            close_pre_after_req(&mut t, p_before_ref);
        }
        t
    } else {
        let mut t = tr_asm.clone();
        t.merge(&tr_arcane_surge);
        t.merge(&tr_exposure);
        t.merge(&tr_skill_build);
        t.merge(&tr_ailments);
        t.merge(&tr_poff_body);
        let _ = close_trace(&mut t, false);
        t.merge(&pre_pdef_player);
        t
    };

    // Independent sub-trace for minion offence (`Minion.CombinedDPS`).
    let minion_read = if has_minion {
        let mut m = tr_exposure.clone();
        m.merge(&tr_minion_def);
        m.merge(&tr_skill_build);
        m.merge(&tr_ailments);
        m.merge(&tr_minion_off);
        let _ = close_trace(&mut m, false);
        m.merge(&tr_minion_attribs);
        m.merge(&pre_pdef_base);
        m
    } else {
        ReadTrace::default()
    };

    // Sub-traces guarding reuse of cached Pass-2 `ActiveSkill`s, `non_damaging_ailments`, and
    // skipping `init_env` + `perform_plan` on pure-offence / pure-minion overlays.
    let mut skill_build_read = tr_skill_build.clone();
    skill_build_read.merge(&tr_minion_skill);
    let _ = close_trace(&mut skill_build_read, false);
    if after_req_delta.observed_by(&skill_build_read) {
        skill_build_read.merge(&pre_pdef_player);
    } else {
        close_pre_after_req(&mut skill_build_read, p_before_ref);
    }

    let mut ailments_read = tr_skill_build.clone();
    ailments_read.merge(&tr_ailments);
    if exposure_delta.observed_by(&ailments_read) {
        ailments_read.merge(&tr_exposure);
    }
    let _ = close_trace(&mut ailments_read, false);
    if after_req_delta.observed_by(&ailments_read) {
        ailments_read.merge(&pre_pdef_player);
    } else {
        close_pre_after_req(&mut ailments_read, p_before_ref);
    }

    let mut perform_read = p_before_ref.clone();
    perform_read.merge(&tr_str);
    perform_read.merge(if wither_separable { p_after_nw_ref } else { p_after_ref });
    if need_asm {
        perform_read.merge(&tr_asm);
    }
    perform_read.merge(&tr_arcane_surge);
    perform_read.merge(&tr_pdef_core);
    if !wither_separable {
        perform_read.merge(&tr_exposure);
    }
    if need_res { perform_read.merge(&tr_res); }
    if need_block { perform_read.merge(&tr_block); }
    if need_evade { perform_read.merge(&tr_evade); }
    if need_rec_extra { perform_read.merge(&tr_rec_extra); }
    if need_ms { perform_read.merge(&tr_ms); }
    if need_allies { perform_read.merge(&tr_allies); }
    if need_poe2 { perform_read.merge(&tr_poe2); }
    if need_buff_radii { perform_read.merge(&tr_buff_radii); }
    if need_reqs { perform_read.merge(&tr_reqs); }
    if need_mana { perform_read.merge(&tr_mana); }
    if need_spirit { perform_read.merge(&tr_spirit); }
    if need_attr_meta { perform_read.merge(&tr_attr_meta); }
    if need_dex { perform_read.merge(&tr_dex); }
    if need_int { perform_read.merge(&tr_int); }

    let mut def_read = perform_read.clone();
    if wither_in_def {
        def_read.merge(&wither_read);
    }
    if flask_delta.observed_by(&def_read) {
        def_read.merge(&tr_pba_flasks);
    }

    let mut off_perform_read = {
        let mut t = tr_skill_build.clone();
        t.merge(&tr_ailments);
        t.merge(&tr_poff_body);
        if has_minion {
            t.merge(&tr_minion_def);
            t.merge(&tr_minion_off);
        }
        let _ = close_trace(&mut t, false);
        if !poff_short || t.queried_all || t.actor_stats.contains("ActionSpeedMod") {
            t.merge(&tr_asm);
        }
        if !poff_short {
            t.merge(&tr_arcane_surge);
        }
        if !wither_separable {
            t.merge(&tr_exposure);
        }
        t.merge(if wither_separable { p_after_nw_ref } else { p_after_ref });
        t.merge(p_before_ref);
        if has_minion {
            t.merge(&tr_minion_attribs);
        }
        t
    };
    if flask_delta.observed_by(&off_perform_read) {
        off_perform_read.merge(&tr_pba_flasks);
    }

    // Derive `PlayerWrites::clone` / check whether Pass 1, Pass 3, and Pass 4 of
    // `life_mana_spirit_pools` + `apply_reservation_pools` are provably redundant (neither
    // observed by prelude/resistances nor reading anything written by block/r2d/primary_defences/evade).
    let pass1_obs = |w: &PlayerWrites| {
        w.observed_by(&tr_asm) || w.observed_by(&tr_prelude) || (need_res && w.observed_by(&tr_res))
    };
    let pass4_obs = |t: &ReadTrace| {
        wr_pdef_only.observed_by(t)
            || wr_r2d.observed_by(t)
            || (need_block && wr_block.observed_by(t))
            || (need_evade && wr_evade.observed_by(t))
    };
    let skip_redundant_life_passes = !pass1_obs(&wr_life1)
        && (!need_mana || !pass1_obs(&wr_mana1))
        && (!need_spirit || !pass1_obs(&wr_spirit1))
        && !pass4_obs(&tr_life4)
        && (!need_mana || !pass4_obs(&tr_mana4))
        && (!need_spirit || !pass4_obs(&tr_spirit4));

    let skip_prelude_slot_outputs = !active.queried_all
        && !wr_prelude.stats.iter().any(|s| s != "ActionSpeedMod" && active.actor_stats.contains(s.as_str()));
    const EXTRA_DEF_STATS: [&str; 11] = [
        "ArmourDefense",
        "MeleeEvasion",
        "ProjectileEvasion",
        "SpellEvasion",
        "SpellProjectileEvasion",
        "LowestOfArmourAndEvasion",
        "Ward",
        "Gear:Ward",
        "Gear:EnergyShield",
        "Gear:Armour",
        "Gear:Evasion",
    ];
    let skip_extra_def_outputs = !active.queried_all
        && !EXTRA_DEF_STATS.iter().any(|s| active.actor_stats.contains(*s));

    let plan = OffDefPlan {
        skip_resistances: !need_res,
        skip_block: !need_block,
        skip_evade_deflect: !need_evade,
        skip_recovery_extra: !need_rec_extra,
        skip_movement_speed: !need_ms,
        skip_allies_taken: !need_allies,
        skip_poe2_outputs: !need_poe2,
        skip_buff_radii: !need_buff_radii,
        skip_requirements: !need_reqs,
        skip_mana_pool: !need_mana,
        skip_spirit_pool: !need_spirit,
        skip_str_attrib: false,
        skip_dex_attrib: !need_dex,
        skip_int_attrib: !need_int,
        skip_attr_meta: !need_attr_meta,
        skip_offence_display: true,
        skip_redundant_life_passes,
        skip_action_speed: !need_asm,
        skip_prelude_slot_outputs,
        skip_extra_def_outputs,
        skip_defence_core: false,
        skip_arcane_surge: false,
    };
    let off_plan = {
        let mut off_t = tr_skill_build.clone();
        off_t.merge(&tr_ailments);
        off_t.merge(&tr_poff_body);
        if has_minion {
            off_t.merge(&tr_minion_def);
            off_t.merge(&tr_minion_off);
        }
        off_t.merge(&tr_exposure);
        if !poff_short {
            off_t.merge(&tr_arcane_surge);
        }
        let mut off_need_asm = !poff_short || off_t.queried_all || off_t.actor_stats.contains("ActionSpeedMod");
        if off_need_asm {
            off_t.merge(&tr_asm);
        }
        let (op_pdef, op_res, op_block, op_evade, op_rec, op_ms, op_allies, _op_poe2, _, _, op_mana, op_spirit, _, _, _, _) = close_trace(&mut off_t, false);
        off_need_asm = off_need_asm || off_t.queried_all || off_t.actor_stats.contains("ActionSpeedMod");
        const POOL_CONDS: [&str; 6] = ["LowLife", "FullLife", "LowEnergyShield", "FullEnergyShield", "LowMana", "LowSpirit"];
        let skip_def_core = !op_pdef
            && !op_res
            && !op_block
            && !op_evade
            && !op_rec
            && !op_ms
            && !op_allies
            && !op_mana
            && !op_spirit
            && !off_t.queried_all
            && !POOL_CONDS.iter().any(|c| off_t.actor_conditions.contains(*c));
        let skip_arcane_surge = skip_def_core
            && poff_short
            && !tr_minion_def.queried_all
            && !tr_minion_off.queried_all
            && !tr_minion_def.actor_conditions.contains("AffectedByArcaneSurge")
            && !tr_minion_off.actor_conditions.contains("AffectedByArcaneSurge");
        let mut off_attr_t = off_t.clone();
        off_attr_t.merge(&tr_after_req);
        if has_minion {
            off_attr_t.merge(&tr_minion_attribs);
        }
        let (_, _, _, _, _, _, _, _, _, _, _, _, op_str, op_meta, op_dex, op_int) = close_trace(&mut off_attr_t, false);
        OffDefPlan {
            skip_str_attrib: skip_def_core && !op_str,
            skip_dex_attrib: if skip_def_core { !op_dex } else { plan.skip_dex_attrib },
            skip_int_attrib: if skip_def_core { !op_int } else { plan.skip_int_attrib },
            skip_attr_meta: if skip_def_core { !op_meta } else { plan.skip_attr_meta },
            skip_defence_core: skip_def_core,
            skip_arcane_surge,
            skip_action_speed: !off_need_asm,
            ..plan
        }
    };
    post_perform_player.freeze();
    post_perform_enemy.freeze();
    pre_wither_exp_enemy.freeze();
    let p2_cache = SweepPass2Cache {
        main_skill: cached_main_skill,
        minion_skill: cached_minion_skill,
        ailments: cached_ailments,
        minion_base,
        post_perform_player,
        post_perform_enemy,
        pre_wither_exp_enemy,
        post_perform_output,
        before_attr_delta,
        after_req_delta,
        wither_delta,
        exposure_delta,
        full_perform_player_delta,
        full_perform_no_wither_exp_player_delta,
        wither_separable,
        wither_read,
        exposure_read,
        pre_def_read,
        perform_read,
        off_perform_read,
        skill_build_read,
        ailments_read,
    };
    OffDefAnalysis { plan, off_plan, read: active, def_read, poff_read, minion_read, p2_cache }
}

/// Build a level-specific [`SweepPass2Cache`] plus its base offence / minion outputs on base
/// inputs for a cached granted-skill level tuple (`AttrLevelCache`), reusing the snapshot's
/// closed `perform_read`, `skill_build_read`, and `ailments_read` traces (augmented with this
/// level's own skill / ailment reads).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_sweep_p2_cache_for_level(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    opts: &Phase2Options,
    config: &ConfigContext,
    weapon_set: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    pass1: &Pass1Output,
    forced_attrs: Option<[f64; 3]>,
    plan: &OffDefPlan,
    base_cache: &SweepPass2Cache,
    base_minion_read: &ReadTrace,
    eq_read: &ReadTrace,
    init_cache: Option<&InitEnvCache>,
) -> (SweepPass2Cache, Output, Option<Output>, ReadTrace) {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let Pass1Output { popts, effects, reservations, gem_requirements, minion_setups, main_minion, .. } = pass1.clone();

    let mut env = match init_cache {
        Some(ic) => init_env_cached(ic, game, doc, tinput, config, equipment, &popts, true, None, Some(&[]), None),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    env.skill_effects = Some(effects);
    env.skill_reservations = reservations;
    if let Some(row) = gem_requirements.iter().find(|r| r.support_gems) {
        for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
            env.player.set_multiplier(var, attr / 5.0);
        }
    }
    env.skill_requirements = gem_requirements;
    env.minion_setups = minion_setups;
    env.main_minion = main_minion;

    let snap_init = EnvDelta::snap(&mut env);
    perform_before_attribs(&mut env);
    let before_attr_delta = EnvDelta::finish(&mut env, &snap_init);
    attribs_bonuses_scoped(&mut env, !plan.skip_str_attrib, !plan.skip_dex_attrib, !plan.skip_int_attrib, !plan.skip_attr_meta);
    if !plan.skip_buff_radii {
        buff_radii(&mut env);
    }
    crate::minions::perform_after_attribs(&mut env);
    if !plan.skip_requirements {
        requirements(&mut env);
    }
    let snap_after_req = EnvDelta::snap(&mut env);
    let effects = perform_after_requirements_player1_no_wither(&mut env);
    crate::minions::perform_after_buffs(&mut env, effects.as_ref());
    perform_after_requirements_player2_no_wither(&mut env);
    let after_req_delta = EnvDelta::finish(&mut env, &snap_after_req);
    let mut pre_wither_exp_enemy = env.enemy.clone();
    pre_wither_exp_enemy.set_traced(false);

    let snap_wither = EnvDelta::snap(&mut env);
    let w_lo = EnvDelta::player_mod_counts(&mut env);
    if let Some(fx) = &effects {
        crate::buffs::apply_effects_wither(&mut env, fx);
    }
    misc_buffs_wither(&mut env);
    let w_hi = EnvDelta::player_mod_counts(&mut env);
    let wither_delta = EnvDelta::finish(&mut env, &snap_wither);

    crate::minions::perform_after_misc(&mut env);
    crate::minions::perform_pools(&mut env);
    perform_defence_core_plan(&mut env, plan);
    let snap_exp = EnvDelta::snap(&mut env);
    let e_lo = EnvDelta::player_mod_counts(&mut env);
    if let Some(fx) = &effects {
        crate::buffs::apply_exposure(&mut env, &fx.exposure, fx.frost_bomb_exposure_cap);
    }
    env.skill_effects = effects;
    let e_hi = EnvDelta::player_mod_counts(&mut env);
    let exposure_delta = EnvDelta::finish(&mut env, &snap_exp);
    crate::minions::perform_defence_offence_only(&mut env);
    if !plan.skip_poe2_outputs {
        crate::mechanics::poe2_stats::player_outputs(&mut env);
    }
    let full_perform_player_delta = EnvDelta::finish(&mut env, &snap_init);
    let full_perform_no_wither_exp_player_delta = EnvDelta::finish_excluding(&mut env, &snap_init, &[(&w_lo, &w_hi), (&e_lo, &e_hi)]);

    let mut post_perform_player = env.player.clone();
    post_perform_player.set_traced(false);
    let mut post_perform_enemy = env.enemy.clone();
    post_perform_enemy.set_traced(false);
    let post_perform_output = env.output.clone();

    let mut minion_base = {
        let fx = env.skill_effects.take();
        let mb = build_cached_minion_base(&mut env, fx.as_ref());
        env.skill_effects = fx;
        mb
    };
    if let Some(mb) = minion_base.as_mut() {
        mb.extra_aura_read.merge(eq_read);
    }

    let mut bounds_storage = forced_attrs.map(GrantedAttrBounds::empty);
    let (mut set, tr_skill_build) = ReadTrace::scope(|| {
        let mut set = resolve_skills_sweep(&cx, doc, equipment, &env.player, &sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), bounds_storage.as_mut());
        for s in set.skills.iter_mut() {
            split_global_effects(s);
        }
        set
    });
    let cached_main_skill = set.main_skill.map(|i| CachedActiveSkill::from_active(&set.skills[i]));

    let (cached_ailments, tr_ailments) = ReadTrace::scope(|| {
        let player = &env.player;
        CachedAilments::capture(&mut env.enemy, &mut env.output, |en, out| {
            en.set_traced(true);
            non_damaging_ailments(game, player, en, out, &set);
            en.set_traced(false);
        })
    });

    let base_offence = match set.main_skill {
        Some(i) => {
            let s = &mut set.skills[i];
            offence_on_ex(&env, config, cat, s, class_id, Output::default(), plan.skip_offence_display).output
        }
        None => Output::default(),
    };
    let (main_minion_skill, tr_minion_skill) = ReadTrace::scope(|| match set.main_skill {
        Some(i) if env.minion.is_some() => create_minion_main_skill(&cx, doc, &sopts, &env, &set.skills[i]),
        _ => None,
    });
    let cached_minion_skill = main_minion_skill.as_ref().map(CachedActiveSkill::from_active);
    drop(set);
    if let Some(mb) = minion_base.as_mut() {
        let reads_pools = probe_minion_off_reads_pools(&mut env, config, cat, main_minion_skill.as_ref());
        mb.off_reads_pools = reads_pools;
        if let Some(alt) = mb.alt_without_baked.as_mut() {
            alt.off_reads_pools = reads_pools;
        }
    }
    let (base_minion, tr_minion_off) = ReadTrace::scope(|| minion_offence_main_sweep(&mut env, config, cat, main_minion_skill));
    drop(env);

    let mut skill_build_read = base_cache.skill_build_read.clone();
    skill_build_read.merge(&tr_skill_build);
    skill_build_read.merge(&tr_minion_skill);
    let mut ailments_read = base_cache.ailments_read.clone();
    ailments_read.merge(&tr_skill_build);
    ailments_read.merge(&tr_ailments);
    let mut minion_read = base_minion_read.clone();
    minion_read.merge(&tr_skill_build);
    minion_read.merge(&tr_ailments);
    minion_read.merge(&tr_minion_skill);
    minion_read.merge(&tr_minion_off);
    if let Some(mb) = minion_base.as_ref() {
        minion_read.merge(&mb.extra_aura_read);
    }

    post_perform_player.freeze();
    post_perform_enemy.freeze();
    pre_wither_exp_enemy.freeze();
    let cache = SweepPass2Cache {
        main_skill: cached_main_skill,
        minion_skill: cached_minion_skill,
        ailments: cached_ailments,
        minion_base,
        post_perform_player,
        post_perform_enemy,
        pre_wither_exp_enemy,
        post_perform_output,
        before_attr_delta,
        after_req_delta,
        wither_delta,
        exposure_delta,
        full_perform_player_delta,
        full_perform_no_wither_exp_player_delta,
        wither_separable: base_cache.wither_separable,
        wither_read: base_cache.wither_read.clone(),
        exposure_read: base_cache.exposure_read.clone(),
        pre_def_read: base_cache.pre_def_read.clone(),
        perform_read: base_cache.perform_read.clone(),
        off_perform_read: base_cache.off_perform_read.clone(),
        skill_build_read,
        ailments_read,
    };
    (cache, base_offence, base_minion, minion_read)
}

/// `true` when `m` carries a `GlobalEffect` tag with `effectType == "Curse"`.
fn mod_may_curse(m: &Mod) -> bool {
    m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect) && t.str("effectType") == Some("Curse"))
}

/// `true` when a stat-map entry can emit a `Curse` global effect.
fn entry_may_curse(e: &StatMapEntry) -> bool {
    e.items.iter().any(|it| match it {
        StatMapItem::Mod(m) => mod_may_curse(m),
        StatMapItem::Group(g) => entry_may_curse(g),
    })
}

/// Sound superset test: `true` when `eff` could emit a `Curse` global effect (`minionCurses`).
fn effect_may_curse(cat: &SkillCatalog, eff: &GrantedEffect) -> bool {
    if cat.skill_types.has(&eff.skill_types, "Curse") {
        return true;
    }
    let global = |s: &String| cat.global_stat_map.get(s).is_some_and(entry_may_curse);
    eff.quality_stats.iter().chain(&eff.alt_quality_stats).map(|(s, _)| s).any(global)
        || eff.stat_sets.iter().any(|set| {
            set.base_mods.iter().any(mod_may_curse)
                || set.stat_map.values().any(entry_may_curse)
                || set.stats.iter().chain(set.constant_stats.iter().map(|(s, _)| s)).any(global)
        })
}

/// `true` when `m` carries a `GlobalEffect` tag with `effectType == "Debuff"`.
fn mod_may_debuff(m: &Mod) -> bool {
    m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect) && t.str("effectType") == Some("Debuff"))
}

/// `true` when a stat-map entry can emit a `Debuff` global effect.
fn entry_may_debuff(e: &StatMapEntry) -> bool {
    e.items.iter().any(|it| match it {
        StatMapItem::Mod(m) => mod_may_debuff(m),
        StatMapItem::Group(g) => entry_may_debuff(g),
    })
}

/// Sound superset test: `true` when `eff` could emit a `Debuff` global effect (e.g. Oil Grenade).
fn effect_may_debuff(cat: &SkillCatalog, eff: &GrantedEffect) -> bool {
    let global = |s: &String| cat.global_stat_map.get(s).is_some_and(entry_may_debuff);
    eff.quality_stats.iter().chain(&eff.alt_quality_stats).map(|(s, _)| s).any(global)
        || eff.stat_sets.iter().any(|set| {
            set.base_mods.iter().any(mod_may_debuff)
                || set.stat_map.values().any(entry_may_debuff)
                || set.stats.iter().chain(set.constant_stats.iter().map(|(s, _)| s)).any(global)
        })
}

/// The minion skills and buff lists of every summoning skill of the pass-1 skill set, in skill
/// order (`Build minion skills` at the start of `calcs.perform`, then the GlobalEffect split of
/// `buildActiveSkillModList`), for the `minionCurses` (and in 1.0, minion `Debuff`s such as
/// Vaal Guard's Oil Grenade Exposure) of the buff section. Skill-build diagnostics are left to
/// the main minion's pass-2 build.
fn minion_skill_buffs<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, set: &SkillSet<'_>, setups: &[MinionSetup]) -> Vec<MinionSkillBuffs<'a>> {
    if !env.mode_effective || setups.is_empty() {
        return Vec::new();
    }
    // `minion_curses` inspects `Curse` GlobalEffects; in PoE2 1.0, `collect_effects` also
    // collects enabled minion `Debuff` GlobalEffects (e.g. Oil Grenade Elemental Exposure).
    let extra_may_inject = !env.player.mods("ExtraSkillMod").is_empty() || !env.player.mods("ExtraSkillStat").is_empty();
    let mut out = Vec::new();
    let mut next = setups.iter();
    let mut pending = next.next();
    for s in &set.skills {
        let Some(setup) = pending.filter(|st| st.group == s.group && st.skill_id == s.effect.id && s.minion.is_some()) else { continue };
        pending = next.next();
        let may_curse = setup.actor.skill_list.iter().filter_map(|id| cx.catalog.effect(id)).any(|e| effect_may_curse(cx.catalog, e));
        let may_debuff = env.rules.is_1_0() && !setup.disabled && setup.actor.skill_list.iter().filter_map(|id| cx.catalog.effect(id)).any(|e| effect_may_debuff(cx.catalog, e));
        if !extra_may_inject && !may_curse && !may_debuff {
            continue;
        }
        let mut skills = create_minion_skills_for(cx, doc, opts, env, s, setup, &mut Vec::new());
        let mut buffs: Vec<Vec<SkillBuff>> = skills.iter_mut().map(split_global_effects).collect();
        if setup.disabled {
            for bl in &mut buffs {
                bl.retain(|b| b.kind != "Debuff");
            }
        }
        out.push(MinionSkillBuffs { skills, buffs });
    }
    out
}

/// [`MinionSetup`]s of every minion-summoning skill of the pass-1 skill set (skill order) and the
/// index of the main skill's (`env.minion = mainSkill.minion`). Unknown templates
/// (`minion.unknown_minion` / `minion.unknown_spectre`) and every actor diagnostic
/// (`minion.level_table_exhausted`, `minion.inheritance_unmodelled`) go to `diagnostics`.
pub fn minion_setups(pack: &Pack, game: &GameData, cat: &SkillCatalog, env: &Env<'_>, set: &SkillSet<'_>, diagnostics: &mut Vec<Diagnostic>) -> (Vec<MinionSetup>, Option<usize>) {
    let (setups, index) = minion_setups_indexed(pack, game, cat, None, env, set, diagnostics);
    let main = set.main_skill.and_then(|m| index.iter().position(|&i| i == m));
    (setups, main)
}

/// [`minion_setups`] with the skill-list index of each setup's summoning skill.
fn minion_setups_indexed(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: Option<&BuildDoc>, env: &Env<'_>, set: &SkillSet<'_>, diagnostics: &mut Vec<Diagnostic>) -> (Vec<MinionSetup>, Vec<usize>) {
    let mut setups = Vec::new();
    let mut index = Vec::new();
    for (i, s) in set.skills.iter().enumerate() {
        if env.rules.is_1_0() && crate::squire::is_squire_skill_id(&s.effect.id) {
            let setup = crate::squire::build_squire_setup(game, cat, doc, env, set, s, diagnostics);
            index.push(i);
            setups.push(setup);
            continue;
        }
        match build_minion_setup(pack, game, cat, env, s) {
            Some(Ok(mut setup)) => {
                if env.rules.is_1_0() && s.effect.id == "DemonMagusPlayer" {
                    // PoE2 1.0 Summon Demon Magus casts active Spell skills socketed in the same
                    // group and gains +15% more Damage per socketed skill.
                    let mut socketed: Vec<(&str, u32)> = Vec::new();
                    for o in &set.skills {
                        if o.group == s.group
                            && o.effect.id != s.effect.id
                            && o.disabled.is_none()
                            && o.has_type(cat, "Spell")
                            && !socketed.iter().any(|(id, _)| *id == o.effect.id.as_str())
                        {
                            socketed.push((o.effect.id.as_str(), o.level.max(1)));
                        }
                    }
                    if !socketed.is_empty() {
                        let first_socketed_idx = setup.actor.skill_list.len() + 1;
                        for &(id, lvl) in &socketed {
                            if !setup.actor.skill_list.iter().any(|existing| existing == id) {
                                setup.actor.skill_list.push(id.to_string());
                            }
                            setup.socketed_skill_levels.insert(id.to_string(), lvl);
                        }
                        let per_skill = s
                            .effect
                            .stat_sets
                            .first()
                            .and_then(|ss| {
                                ss.constant_stats
                                    .iter()
                                    .find(|(k, _)| k == "damage_+%_final_per_skill_socketed_into_minion_gem")
                                    .map(|(_, v)| *v)
                            })
                            .unwrap_or(15.0);
                        setup.extra_skill_mods.push(crate::perform::sourced(
                            Mod::num("Damage", ModKind::More, per_skill * socketed.len() as f64),
                            "Skill:DemonMagusPlayer",
                        ));
                        // When multiple spells are socketed into Demon Magus without an explicit
                        // skillMinionSkill selection, prefer the first low/no-cooldown damaging
                        // spell over long-cooldown utility debuffs (e.g. Frost Bomb 5s CD).
                        let default_idx = socketed
                            .iter()
                            .enumerate()
                            .find(|(_, &(id, lvl))| {
                                cat.effect(id).is_some_and(|e| {
                                    let cd = e.level(lvl).and_then(|r| r.get("cooldown")).unwrap_or(0.0);
                                    let is_curse = cat.skill_types.id("AppliesCurse").is_some_and(|tid| e.skill_types.contains(&tid));
                                    cd <= 1.0 && !is_curse
                                })
                            })
                            .map(|(off, _)| first_socketed_idx + off)
                            .unwrap_or(first_socketed_idx);
                        let main_idx = s.minion_skill_index.map(|idx| idx as usize).unwrap_or(default_idx).clamp(1, setup.actor.skill_list.len());
                        setup.actor.main_skill_index = main_idx;
                        setup.main_skill = setup.actor.skill_list.get(main_idx - 1).and_then(|id| cat.effect(id)).map(|e| crate::minions::minion_skill_facts(cat, e));
                    }
                }
                diagnostics.extend(setup.actor.diagnostics.iter().cloned());
                index.push(i);
                setups.push(setup);
            }
            Some(Err(d)) => diagnostics.push(d),
            None => {}
        }
    }
    (setups, index)
}

/// Shared post-perform cache and offence-only [`OffDefPlan`] for a group of Full DPS passes
/// sharing the same `(weapon_set, popts.main_skill)` (so `init_env` + `perform` runs at most
/// once per group per overlay instead of once per skill pass).
#[derive(Debug, Clone)]
pub(crate) struct FullDpsPerformGroup {
    pub ws: u8,
    /// Safe group plan with `skip_defence_core = false` (used when an overlay adds defence-coupled mods).
    pub plan: OffDefPlan,
    /// Tighter offence-only plan (`skip_defence_core = true` when no pass in the group observes defence core).
    pub off_plan: OffDefPlan,
    /// Shared post-perform player/enemy/output + `EnvDelta`s + `off_perform_read`/`pre_def_read`.
    pub p2_cache: Option<SweepPass2Cache>,
    /// Union of all passes' Pass-2 minimal read traces in this group (for `offdef_plan_safe`).
    pub group_read: ReadTrace,
}

/// Per-pass minimal offence-only traces and cached skills/minion state for fast Full DPS sweeps.
#[derive(Debug, Clone)]
pub(crate) struct FullDpsPassFast {
    pub group_idx: usize,
    pub ws: u8,
    pub has_minion: bool,
    pub has_il: bool,
    /// `true` when `offence_on_ex(..., true)` took the non-damaging skill short-circuit.
    pub poff_short: bool,
    pub minion_skill_part: Option<String>,
    pub minion_skill_name: Option<String>,
    pub dot_can_stack: bool,
    pub main_skill: Option<CachedActiveSkill>,
    pub minion_skill: Option<CachedActiveSkill>,
    pub il_skill: Option<CachedActiveSkill>,
    pub minion_base: Option<CachedMinionBase>,
    pub ailments: CachedAilments,
    pub base_player_out: Output,
    pub base_minion_out: Option<(Output, Option<Output>)>,
    /// Pass-2-only minimal read trace (excludes unobserved player & minion defences).
    pub p2_read: ReadTrace,
    /// Combined Pass-1 + Pass-2 + equipment minimal read trace for this pass.
    pub read: ReadTrace,
    /// Sub-trace of reads that can affect this pass's player offence outputs.
    pub poff_read: ReadTrace,
    /// Sub-trace of reads that can affect this pass's minion + Infernal Legion outputs.
    pub minion_read: ReadTrace,
    /// Minion template ID (for filtering `type`-scoped `MinionModifier`s).
    pub minion_template_id: Option<String>,
    /// Exact inner `minion.db` `ReadTrace` across minion self-setup, ASM, main skill, IL, and
    /// pools (when read by offence/IL), used to skip minions inert to an overlay's `MinionModifier`s.
    pub minion_inner_read: ReadTrace,
    pub skill_build_read: ReadTrace,
    pub ailments_read: ReadTrace,
    /// Explicitly verified bit-for-bit against ground-truth `Pass` across Fast Paths A/B/C and `off_plan`.
    pub verified: bool,
}

/// Per-pass cached Pass-2 overrides built for a repeated Pass-1 overlay (`SharedPass1` +
/// optional `forced_attrs`) on top of base tree/equipment.
#[derive(Debug, Clone)]
pub(crate) struct FullDpsPassP2Override {
    pub main_skill: Option<CachedActiveSkill>,
    pub minion_skill: Option<CachedActiveSkill>,
    pub il_skill: Option<CachedActiveSkill>,
    pub minion_base: Option<CachedMinionBase>,
    pub ailments: CachedAilments,
    pub base_player_out: Output,
    pub base_minion_out: Option<(Output, Option<Output>)>,
    pub base_pass: crate::fulldps::Pass,
    pub dot_can_stack: bool,
    pub minion_skill_part: Option<String>,
    pub minion_skill_name: Option<String>,
    /// Pass-2 trace for this pass under the updated Pass-1 state (guards `base_pass` reuse).
    pub p2_read: ReadTrace,
    /// `true` when `install_fast_minion` + cached skills reproduced `base_pass` bit-for-bit.
    pub fast_verified: bool,
}

/// Per-group and per-pass cached Pass-2 state for a repeated Full DPS Pass-1 overlay.
#[derive(Debug, Clone)]
pub(crate) struct FullDpsP1OverlayP2 {
    pub groups: Vec<Option<SweepPass2Cache>>,
    pub passes: Vec<Option<FullDpsPassP2Override>>,
}

/// Runtime options for [`build_fulldps_group_env`].
pub(crate) struct FullDpsGroupEnvOpts<'a> {
    pub plan: &'a OffDefPlan,
    pub init_cache: Option<&'a InitEnvCache>,
    pub equip_reused: bool,
    pub jewel_init: Option<&'a PlainJewelInitCache>,
    pub pure_add_nodes: Option<&'a [&'a crate::tree::NodeInput]>,
    pub node_patch: Option<&'a crate::snapshot::NodePatch>,
    pub skip_perform: bool,
    pub skip_pre_def: bool,
    pub run_wither: bool,
    pub run_exposure: bool,
    pub p2_cache: Option<&'a SweepPass2Cache>,
}

/// Build the shared post-perform player [`Env`] once for a [`FullDpsPerformGroup`] using the
/// 4-tier sweep fast path (Fast Path A post-perform COW → Fast Path B `full_perform_player_delta`
/// → Fast Path C `before_attr_delta`/`after_req_delta` + `perform_defence_core_plan` → `perform_plan`).
/// `env.main_minion` is left `None`; each minion pass installs its own minion via `install_fast_minion`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_fulldps_group_env<'a>(
    game: &'a GameData,
    doc: &BuildDoc,
    config: &ConfigContext,
    tinput: &'a TreeInput,
    equipment: &'a EquipmentState,
    pass1: &Pass1Output,
    opts: &FullDpsGroupEnvOpts<'_>,
) -> Env<'a> {
    if opts.skip_perform && !opts.run_wither && !opts.run_exposure && opts.equip_reused {
        if let (Some(cache), Some(ic), Some(added)) = (opts.p2_cache, opts.init_cache, opts.pure_add_nodes) {
            let can_fast_post = added.iter().all(|n| {
                n.kind != crate::tree::NodeKind::Keystone
                    && n.kind != crate::tree::NodeKind::Mastery
                    && n.mods.iter().all(|m| {
                        m.name != "GrantedPassive"
                            && (!ic.has_quiver_or_amulet || !matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
                            && (m.kind == ModKind::Flag
                                || cache.post_perform_player.mods(&m.name).is_empty()
                                || (matches!(m.kind, ModKind::Base | ModKind::Inc)
                                    && m.value.as_f64().is_some_and(|v| v.is_finite() && v == libm::trunc(v) && v.abs() < 1e12)))
                    })
            });
            if can_fast_post {
                let popts = pass1.popts;
                let modes = popts.buff_mode.flags();
                let mut player = cache.post_perform_player.clone();
                player.set_traced(true);
                let mut added_notables = 0usize;
                for n in added {
                    if n.kind == crate::tree::NodeKind::Notable && !n.granted {
                        added_notables += 1;
                    }
                    player.add_list(TreeInput::node_mods(n, false).into_iter().map(crate::perform::lua_coerce));
                }
                if added_notables > 0 {
                    player.add_mod(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, added_notables as f64));
                }
                let mut enemy = cache.post_perform_enemy.clone();
                enemy.set_traced(true);
                return Env {
                    game,
                    rules: popts.rules.unwrap_or_else(|| game.default_rules()),
                    tree: tinput,
                    equipment,
                    player,
                    enemy,
                    output: cache.post_perform_output.clone(),
                    level: doc.character.level as f64,
                    enemy_level: config.enemy_level,
                    weapon_set: ic.weapon_set,
                    mode_buffs: modes.0,
                    mode_combat: modes.1,
                    mode_effective: modes.2,
                    item_list: equipment.items.iter().collect(),
                    flasks: Vec::new(),
                    charms: Vec::new(),
                    granted: Vec::new(),
                    keystones_added: BTreeSet::new(),
                    main_skill: popts.main_skill,
                    skill_exposure: popts.skill_exposure,
                    skill_type_counts: popts.skill_type_counts,
                    skill_effects: None,
                    skill_reservations: Vec::new(),
                    skill_requirements: Vec::new(),
                    config_low_es: config.flag("conditionLowEnergyShield"),
                    config_low_life: config.flag("conditionLowLife"),
                    unlucky_worst_of: config.number("EHPUnluckyWorstOf").unwrap_or(1.0),
                    diagnostics: Vec::new(),
                    parent: None,
                    actor_weapons: None,
                    minion_setups: Vec::new(),
                    main_minion: None,
                    minion: None,
                };
            }
        }
    }

    let can_fp_b = opts.skip_perform && opts.p2_cache.is_some_and(|c| (!opts.run_wither && !opts.run_exposure) || c.wither_separable);
    let can_fp_c = !can_fp_b
        && opts.skip_pre_def
        && !opts.plan.is_full()
        && opts.plan.skip_buff_radii
        && opts.plan.skip_requirements
        && opts.p2_cache.is_some_and(|c| (!opts.run_wither && !opts.run_exposure) || c.wither_separable);
    let popts = pass1.popts;
    let mut env = match opts.init_cache {
        Some(ic) => init_env_cached_ex(
            ic,
            game,
            doc,
            tinput,
            config,
            equipment,
            &popts,
            opts.equip_reused,
            opts.jewel_init,
            opts.pure_add_nodes,
            opts.node_patch,
            can_fp_b || can_fp_c,
            can_fp_b,
        ),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    if let Some(row) = pass1.gem_requirements.iter().find(|r| r.support_gems) {
        for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
            env.player.set_multiplier(var, attr / 5.0);
        }
    }
    if can_fp_b {
        let cache = opts.p2_cache.expect("can_fp_b");
        if !opts.run_wither && !opts.run_exposure {
            cache.full_perform_player_delta.apply_player(&mut env.player);
            env.enemy = cache.post_perform_enemy.clone();
            env.enemy.set_traced(true);
            env.output = cache.post_perform_output.clone();
        } else {
            cache.full_perform_no_wither_exp_player_delta.apply_player(&mut env.player);
            env.enemy = cache.pre_wither_exp_enemy.clone();
            env.enemy.set_traced(true);
            env.output = cache.post_perform_output.clone();
            if opts.run_wither {
                crate::buffs::apply_effects_wither(&mut env, &pass1.effects);
                misc_buffs_wither(&mut env);
            } else {
                cache.wither_delta.apply_env(&mut env);
            }
            if opts.run_exposure {
                crate::buffs::apply_exposure(&mut env, &pass1.effects.exposure, pass1.effects.frost_bomb_exposure_cap);
            } else {
                cache.exposure_delta.apply_env(&mut env);
            }
        }
    } else if can_fp_c {
        let cache = opts.p2_cache.expect("can_fp_c");
        if !pass1.reservations.is_empty() {
            env.skill_reservations = pass1.reservations.clone();
        }
        cache.before_attr_delta.apply_env(&mut env);
        attribs_bonuses_scoped(&mut env, !opts.plan.skip_str_attrib, !opts.plan.skip_dex_attrib, !opts.plan.skip_int_attrib, !opts.plan.skip_attr_meta);
        cache.after_req_delta.apply_env(&mut env);
        if opts.run_wither {
            crate::buffs::apply_effects_wither(&mut env, &pass1.effects);
            misc_buffs_wither(&mut env);
        } else {
            cache.wither_delta.apply_env(&mut env);
        }
        perform_defence_core_plan(&mut env, opts.plan);
        if opts.run_exposure {
            crate::buffs::apply_exposure(&mut env, &pass1.effects.exposure, pass1.effects.frost_bomb_exposure_cap);
        } else {
            cache.exposure_delta.apply_env(&mut env);
        }
        if !opts.plan.skip_poe2_outputs {
            crate::mechanics::poe2_stats::player_outputs(&mut env);
        }
    } else {
        let Pass1Output { effects, reservations, gem_requirements, .. } = pass1.clone();
        env.skill_effects = Some(effects);
        env.skill_reservations = reservations;
        env.skill_requirements = gem_requirements;
        env.main_minion = None;
        perform_plan(&mut env, true, opts.plan);
    }
    env
}

/// Evaluate one Full DPS pass directly on top of a shared post-perform [`Env`] (installing its
/// minion via `install_fast_minion` when applicable and reusing cached skills/ailments).
/// Returns `None` if the pass cannot use the fast minion path and must fall back to full Pass 2.
#[allow(clippy::too_many_arguments)]
pub(crate) fn eval_fulldps_pass_on_env(
    env: &mut Env<'_>,
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    popts: &Phase2Options,
    config: &ConfigContext,
    ws: u8,
    equipment: &EquipmentState,
    pass1: &Pass1Output,
    skill: &crate::fulldps::FullDpsSkill,
    pf: &FullDpsPassFast,
    ovr: Option<&FullDpsPassP2Override>,
    run_poff: bool,
    run_minion: bool,
    reuse_skills: bool,
    reuse_ailments: bool,
    use_fast_minion: bool,
    fast_minion_skip_pools: bool,
    fast_minion_skip_asm: bool,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
    attr_base: Option<[f64; 3]>,
) -> Option<crate::fulldps::Pass> {
    let class_id = game.class_base(&env.tree.tree_version, &doc.character.class).map(|c| c.id);
    let setup_opt = pass1.main_minion.and_then(|i| pass1.minion_setups.get(i));
    let active_mb = ovr.map_or(pf.minion_base.as_ref(), |o| o.minion_base.as_ref());
    let active_main_skill = ovr.map_or(pf.main_skill.as_ref(), |o| o.main_skill.as_ref());
    let active_minion_skill = ovr.map_or(pf.minion_skill.as_ref(), |o| o.minion_skill.as_ref());
    let active_il_skill = ovr.map_or(pf.il_skill.as_ref(), |o| o.il_skill.as_ref());
    let active_ailments = ovr.map_or(&pf.ailments, |o| &o.ailments);
    let active_base_player_out = ovr.map_or(&pf.base_player_out, |o| &o.base_player_out);
    let active_base_minion_out = ovr.map_or(&pf.base_minion_out, |o| &o.base_minion_out);
    let active_dot_can_stack = ovr.map_or(pf.dot_can_stack, |o| o.dot_can_stack);
    let active_minion_skill_part = ovr.map_or(pf.minion_skill_part.as_deref(), |o| o.minion_skill_part.as_deref());
    let active_minion_skill_name = ovr.map_or(pf.minion_skill_name.as_deref(), |o| o.minion_skill_name.as_deref());

    if pf.has_minion && run_minion {
        let setup = setup_opt?;
        if use_fast_minion {
            let mb = active_mb?;
            let skip_pools = fast_minion_skip_pools && mb.pools_skip_safe;
            let skip_asm = fast_minion_skip_asm && skip_pools;
            install_fast_minion_ex(env, setup, mb, skip_pools, skip_asm, pure_add_nodes);
        } else {
            // Run uncoupled minion perform directly on top of the shared post-perform player `env`
            // (avoiding a redundant full player `init_env` + `perform` fallback per minion pass).
            if setup.actor.template.hostile || setup.use_bow_and_quiver || !setup.uses.is_empty() {
                return None;
            }
            let q = env.q();
            let coupled = env.flag(&[
                "MinionAccuracyEqualsAccuracy",
                "StrengthAddedToMinions",
                "StrengthAddedToCompanions",
                "HalfStrengthAddedToMinions",
                "DexterityAddedToMinions",
                "DexterityAddedToCompanions",
            ]) || env.player.has_mod(
                ModKind::Base,
                &q,
                &["TakenFromSpectresBeforeYou", "TakenFromCompanionBeforeYou", "TakenFromCompanionBeforeYouFromDeflected"],
            ) || (setup.companion
                && env.player.has_mod(
                    ModKind::Base,
                    &q,
                    &[
                        "CompanionDamageGainAsRandomElement",
                        "CompanionElementalResist",
                        "CompanionFireResist",
                        "CompanionColdResist",
                        "CompanionLightningResist",
                        "CompanionChaosResist",
                    ],
                ));
            if coupled {
                return None;
            }
            env.main_minion = pass1.main_minion;
            env.minion_setups = pass1.minion_setups.clone();
            env.skill_effects = Some(pass1.effects.clone());
            crate::minions::perform_init(env);
            crate::minions::perform_enemy_modifiers(env);
            crate::minions::perform_after_attribs(env);
            let fx = env.skill_effects.take();
            crate::minions::perform_after_buffs(env, fx.as_ref());
            env.skill_effects = fx;
            crate::minions::perform_after_misc(env);
            crate::minions::perform_pools(env);
            crate::minions::perform_defence_offence_only(env);
        }
    }

    type MinionSweepOut = Option<(Output, Option<Output>)>;
    let (player_out, dot_can_stack, minion_out): (Cow<'_, Output>, bool, MinionSweepOut) = if reuse_skills && reuse_ailments {
        active_ailments.apply(&mut env.enemy, &mut env.output);
        let (p_out, dcs) = if run_poff {
            let inst = active_main_skill.and_then(|cs| cs.instantiate_for_offence(cat, Some(&env.player)));
            match inst {
                Some(mut s) => {
                    let dcs = s.skill_flags.contains("DotCanStack")
                        || (s.skill_flags.contains("totem") && s.skill_mod_db.flag(&QueryConfig::new(), &["DotCanStackAsTotems"]));
                    let off = offence_on_ex(env, config, cat, &mut s, class_id, Output::default(), true);
                    (Cow::Owned(off.output), dcs)
                }
                None => (Cow::Owned(Output::default()), false),
            }
        } else {
            (Cow::Borrowed(active_base_player_out), active_dot_can_stack)
        };
        let m_out = if pf.has_minion {
            if run_minion {
                minion_offence_fulldps_sweep_cached(env, config, cat, active_minion_skill, active_il_skill, setup_opt)
            } else {
                active_base_minion_out.clone()
            }
        } else {
            None
        };
        (p_out, dcs, m_out)
    } else {
        let cx = SkillContext { catalog: cat, game };
        let sopts = skill_options(popts, ws, config);
        let mut bounds_storage = attr_base.map(GrantedAttrBounds::empty);
        let mut set = resolve_skills_sweep(&cx, doc, equipment, &env.player, &sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), bounds_storage.as_mut());
        for s in set.skills.iter_mut() {
            split_global_effects(s);
        }
        if reuse_ailments {
            active_ailments.apply(&mut env.enemy, &mut env.output);
        } else {
            non_damaging_ailments(game, &env.player, &mut env.enemy, &mut env.output, &set);
        }
        let (p_out, dcs) = if run_poff {
            match set.main_skill {
                Some(i) => {
                    let s = &mut set.skills[i];
                    let dcs = s.skill_flags.contains("DotCanStack")
                        || (s.skill_flags.contains("totem") && s.skill_mod_db.flag(&QueryConfig::new(), &["DotCanStackAsTotems"]));
                    let off = offence_on_ex(env, config, cat, s, class_id, Output::default(), true);
                    (Cow::Owned(off.output), dcs)
                }
                None => (Cow::Owned(Output::default()), false),
            }
        } else {
            (Cow::Borrowed(active_base_player_out), active_dot_can_stack)
        };
        let m_out = if pf.has_minion {
            if run_minion {
                if env.minion_setups.is_empty() && !pass1.minion_setups.is_empty() {
                    env.minion_setups = pass1.minion_setups.clone();
                }
                let (m_main, m_il) = match set.main_skill {
                    Some(i) if env.minion.is_some() => create_minion_sweep_skills(&cx, doc, &sopts, env, &set.skills[i]),
                    _ => (None, None),
                };
                minion_offence_fulldps_sweep(env, config, cat, m_main, m_il)
            } else {
                active_base_minion_out.clone()
            }
        } else {
            None
        };
        (p_out, dcs, m_out)
    };

    let abs_once = pf.has_minion && skill.effect_name == "Absolution" && env.player.flag(&QueryConfig::new(), &["Condition:AbsolutionSkillDamageCountedOnce"]);
    let m_ref = minion_out.as_ref().map(|(m, il)| (m, il.as_ref()));
    Some(crate::fulldps::pass_from_sweep_outputs(
        skill,
        active_minion_skill_part,
        active_minion_skill_name,
        abs_once,
        player_out.as_ref(),
        dot_can_stack,
        m_ref,
    ))
}

/// One member passed into [`analyze_fulldps_group`].
pub(crate) struct FullDpsGroupMember<'a> {
    pub skill: &'a crate::fulldps::FullDpsSkill,
    pub popts: Phase2Options,
    pub pass1: &'a Pass1Output,
    pub base_pass: &'a crate::fulldps::Pass,
    pub p1_read: &'a ReadTrace,
}

/// Analyze one `(weapon_set, main_skill)` group of Full DPS passes ONCE: runs traced player
/// `perform` once for the group, traces each pass's skills/ailments/offence/minion/IL on top of
/// the shared post-perform state, computes minimal offence-only traces + `off_plan`, and verifies
/// every pass bit-for-bit against its ground-truth `base_pass` across Fast Paths A/B/C and `off_plan`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn analyze_fulldps_group(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    config: &ConfigContext,
    ws: u8,
    group_idx: usize,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    init_cache: &InitEnvCache,
    eq_read: &ReadTrace,
    attr_base: Option<[f64; 3]>,
    members: &[FullDpsGroupMember<'_>],
) -> (FullDpsPerformGroup, Vec<FullDpsPassFast>) {
    let cx = SkillContext { catalog: cat, game };
    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let first_p1 = members[0].pass1;
    let Pass1Output { popts: p1_popts, effects, reservations, gem_requirements, .. } = first_p1.clone();

    // 1. Traced player-only `perform` ONCE for the entire group (`main_minion = None`).
    let (mut env, mut tr_before_attribs_player) = ReadTrace::scope(|| {
        let mut env = init_env(game, doc, tinput, config, equipment, &p1_popts);
        env.skill_effects = Some(effects);
        env.skill_reservations = reservations;
        if let Some(row) = gem_requirements.iter().find(|r| r.support_gems) {
            for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
                env.player.set_multiplier(var, attr / 5.0);
            }
        }
        env.skill_requirements = gem_requirements;
        env
    });
    let snap_init = EnvDelta::snap(&mut env);
    let ((), tr_pba_p1) = ReadTrace::scope(|| perform_before_attribs_core1_pre_minion(&mut env));
    let ((), tr_pba_p2) = ReadTrace::scope(|| perform_before_attribs_core1_post_minion(&mut env));
    let ((), tr_pba_ep) = ReadTrace::scope(|| perform_before_attribs_enemy_player(&mut env));
    let ((), tr_pba_c2) = ReadTrace::scope(|| perform_before_attribs_core2(&mut env));
    let snap_flask = EnvDelta::snap(&mut env);
    let ((), tr_pba_flasks) = ReadTrace::scope(|| perform_before_attribs_flasks(&mut env));
    let flask_delta = EnvDelta::finish(&mut env, &snap_flask);
    let ((), tr_pba_tail) = ReadTrace::scope(|| perform_before_attribs_tail(&mut env));
    tr_before_attribs_player.merge(&tr_pba_p1);
    tr_before_attribs_player.merge(&tr_pba_p2);
    tr_before_attribs_player.merge(&tr_pba_ep);
    tr_before_attribs_player.merge(&tr_pba_c2);
    tr_before_attribs_player.merge(&tr_pba_tail);
    let before_attr_delta = EnvDelta::finish(&mut env, &snap_init);

    let [tr_str, tr_dex, tr_int, tr_attr_meta] = attribs_bonuses_traced(&mut env);
    let ((), tr_buff_radii, wr_buff_radii) = trace_env_block(&mut env, buff_radii);
    let ((), tr_reqs, wr_reqs) = trace_env_block(&mut env, requirements);
    let snap_after_req = EnvDelta::snap(&mut env);
    let (effects, tr_ar_p1, _) = trace_env_block(&mut env, perform_after_requirements_player1_no_wither);
    let ((), tr_ar_p2, _) = trace_env_block(&mut env, perform_after_requirements_player2_no_wither);
    let after_req_delta = EnvDelta::finish(&mut env, &snap_after_req);
    let mut pre_wither_exp_enemy = env.enemy.clone();
    pre_wither_exp_enemy.set_traced(false);

    let snap_wither = EnvDelta::snap(&mut env);
    let w_lo = EnvDelta::player_mod_counts(&mut env);
    let ((), tr_wither) = ReadTrace::scope(|| {
        if let Some(fx) = &effects {
            crate::buffs::apply_effects_wither(&mut env, fx);
        }
        misc_buffs_wither(&mut env);
    });
    let w_hi = EnvDelta::player_mod_counts(&mut env);
    let wither_delta = EnvDelta::finish(&mut env, &snap_wither);

    let mut tr_after_req_no_wither_player = tr_ar_p1;
    tr_after_req_no_wither_player.merge(&tr_ar_p2);
    let mut tr_after_req_player = tr_after_req_no_wither_player.clone();
    tr_after_req_player.merge(&tr_wither);

    let mut tr_mana = ReadTrace::default();
    let mut wr_mana = PlayerWrites::default();
    let mut tr_spirit = ReadTrace::default();
    let mut wr_spirit = PlayerWrites::default();
    let mut tr_pdef_core = ReadTrace::default();
    let mut wr_pdef_core = PlayerWrites::default();

    let ((), r, wr_life1) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [true, false, false]));
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(wr_life1.clone());
    let ((), tm, wr_mana1) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, true, false]));
    tr_mana.merge(&tm);
    wr_mana.extend(wr_mana1.clone());
    let ((), ts, wr_spirit1) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, false, true]));
    tr_spirit.merge(&ts);
    wr_spirit.extend(wr_spirit1.clone());

    let ((), tr_asm) = ReadTrace::scope(|| {
        let asm = crate::defence::action_speed_mod(&env);
        env.out("ActionSpeedMod", asm);
    });
    let ((), tr_prelude, wr_prelude) = trace_env_block(&mut env, crate::defence::defence_prelude);
    tr_pdef_core.merge(&tr_prelude);
    wr_pdef_core.extend(wr_prelude.clone());
    let ((), tr_res, wr_res) = trace_env_block(&mut env, crate::defence::resistances);

    let ((), r, w) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [true, false, false]);
        crate::reservation::apply_reservation_pools(e, [true, false, false]);
    });
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(w);
    let ((), tm, wm) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, true, false]);
        crate::reservation::apply_reservation_pools(e, [false, true, false]);
    });
    tr_mana.merge(&tm);
    wr_mana.extend(wm);
    let ((), ts, ws_w) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, false, true]);
        crate::reservation::apply_reservation_pools(e, [false, false, true]);
    });
    tr_spirit.merge(&ts);
    wr_spirit.extend(ws_w);

    let ((), tr_block, wr_block) = trace_env_block(&mut env, crate::defence::block);
    let (any_resist_to_def, r, wr_r2d) = trace_env_block(&mut env, crate::defence::apply_resist_to_defence);
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(wr_r2d.clone());
    let (mana_conv_active, r) = ReadTrace::scope(|| {
        use crate::stat_keys::{DEF_CONVERT_TO, DEF_GAIN_AS};
        let mut active = false;
        for ti in 0..6 {
            if ti != 4
                && (env.sum(ModKind::Base, &[DEF_CONVERT_TO[4][ti]]) > 0.0
                    || env.sum(ModKind::Base, &[DEF_GAIN_AS[4][ti]]) > 0.0
                    || env.sum(ModKind::Base, &[DEF_CONVERT_TO[ti][4]]) > 0.0
                    || env.sum(ModKind::Base, &[DEF_GAIN_AS[ti][4]]) > 0.0)
            {
                active = true;
            }
        }
        active
    });
    tr_pdef_core.merge(&r);
    let wr_pdef_only = if mana_conv_active {
        let ((), r, w) = trace_env_block(&mut env, |e| crate::defence::primary_defences_core(e, [true, true, true]));
        tr_pdef_core.merge(&r);
        wr_pdef_core.extend(w.clone());
        w
    } else {
        let ((), r, w) = trace_env_block(&mut env, |e| crate::defence::primary_defences_core(e, [true, false, false]));
        tr_pdef_core.merge(&r);
        wr_pdef_core.extend(w.clone());
        let ((), tm, wm) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, true, false]));
        tr_mana.merge(&tm);
        wr_mana.extend(wm);
        let ((), ts, ws_w) = trace_env_block(&mut env, |e| crate::defence::life_mana_spirit_pools(e, [false, false, true]));
        tr_spirit.merge(&ts);
        wr_spirit.extend(ws_w);
        w
    };
    let ((), tr_evade, wr_evade) = trace_env_block(&mut env, crate::defence::evade_and_deflect);

    let ((), tr_life4, w) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [true, false, false]);
        crate::reservation::apply_reservation_pools(e, [true, false, false]);
    });
    tr_pdef_core.merge(&tr_life4);
    wr_pdef_core.extend(w);
    let ((), tr_mana4, wm) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, true, false]);
        crate::reservation::apply_reservation_pools(e, [false, true, false]);
    });
    tr_mana.merge(&tr_mana4);
    wr_mana.extend(wm);
    wr_mana.stats.push("LowestOfMaximumLifeAndMaximumMana".into());
    let ((), tr_spirit4, ws_w) = trace_env_block(&mut env, |e| {
        crate::defence::life_mana_spirit_pools(e, [false, false, true]);
        crate::reservation::apply_reservation_pools(e, [false, false, true]);
    });
    tr_spirit.merge(&tr_spirit4);
    wr_spirit.extend(ws_w);

    let (ran_mana_regen, r) = ReadTrace::scope(|| crate::recovery::mana_regen_feeds_life_or_es(&env));
    tr_pdef_core.merge(&r);
    let ((), tr_arcane_surge) = ReadTrace::scope(|| crate::recovery::arcane_surge(&mut env));
    let ((), r, w) = trace_env_block(&mut env, crate::recovery::recovery_offdef_after_arcane_surge);
    tr_pdef_core.merge(&r);
    wr_pdef_core.extend(w);

    let ((), tr_rec_extra, wr_rec_extra) = trace_env_block(&mut env, |e| crate::recovery::recovery_extra_after_offdef(e, ran_mana_regen));
    let ((), tr_ms, wr_ms) = trace_env_block(&mut env, crate::defence::movement_speed);
    let ((), tr_allies, wr_allies) = trace_env_block(&mut env, crate::defence::allies_taken_before_you);

    let snap_exp = EnvDelta::snap(&mut env);
    let e_lo = EnvDelta::player_mod_counts(&mut env);
    let ((), tr_exposure) = ReadTrace::scope(|| {
        if let Some(fx) = &effects {
            crate::buffs::apply_exposure(&mut env, &fx.exposure, fx.frost_bomb_exposure_cap);
        }
        env.skill_effects = effects;
    });
    let e_hi = EnvDelta::player_mod_counts(&mut env);
    let exposure_delta = EnvDelta::finish(&mut env, &snap_exp);
    let ((), tr_poe2, wr_poe2) = trace_env_block(&mut env, crate::mechanics::poe2_stats::player_outputs);
    let full_perform_player_delta = EnvDelta::finish(&mut env, &snap_init);
    let full_perform_no_wither_exp_player_delta = EnvDelta::finish_excluding(&mut env, &snap_init, &[(&w_lo, &w_hi), (&e_lo, &e_hi)]);

    let mut post_perform_player = env.player.clone();
    post_perform_player.set_traced(false);
    let mut post_perform_enemy = env.enemy.clone();
    post_perform_enemy.set_traced(false);
    let post_perform_output = env.output.clone();

    let wither_separable = wither_delta.player_conds.is_empty()
        && wither_delta.player_mults.is_empty()
        && wither_delta.player_stats.is_empty()
        && wither_delta.output_vals.is_empty()
        && exposure_delta.player_conds.is_empty()
        && exposure_delta.player_mults.is_empty()
        && exposure_delta.player_stats.is_empty()
        && exposure_delta.output_vals.is_empty();

    const ATTR_META_STATS: [&str; 2] = ["LowestAttribute", "TotalAttr"];
    const ATTR_META_CONDS: [&str; 12] = [
        "TwoHighestAttributesEqual",
        "DexHigherThanInt",
        "StrHigherThanInt",
        "IntHigherThanDex",
        "StrHigherThanDex",
        "IntHigherThanStr",
        "DexHigherThanStr",
        "StrHighestAttribute",
        "IntHighestAttribute",
        "DexHighestAttribute",
        "IntSingleHighestAttribute",
        "DexSingleHighestAttribute",
    ];
    let close_trace = |target: &mut ReadTrace, include_pdef: bool, force_res: bool, force_mana: bool| {
        let mut r_res = false;
        let mut r_block = false;
        let mut r_evade = false;
        let mut r_rec = false;
        let mut r_ms = false;
        let mut r_allies = false;
        let mut r_poe2 = false;
        let mut r_radii = false;
        let mut r_reqs = false;
        let mut r_mana = false;
        let mut r_spirit = false;
        let mut r_meta = false;
        let mut r_str = include_pdef;
        let mut r_dex = false;
        let mut r_int = false;
        let mut r_pdef = include_pdef;
        loop {
            let mut ch = false;
            if !r_pdef && wr_pdef_core.observed_by(target) { r_pdef = true; target.merge(&tr_pdef_core); ch = true; }
            if !r_str && (r_meta || target.queried_all || target.stats.contains_key("Life") || target.actor_stats.contains("Str")) { r_str = true; target.merge(&tr_str); ch = true; }
            if !r_res && ((r_pdef && any_resist_to_def) || force_res || wr_res.observed_by(target)) { r_res = true; target.merge(&tr_res); ch = true; }
            if !r_block && wr_block.observed_by(target) { r_block = true; target.merge(&tr_block); ch = true; }
            if !r_evade && wr_evade.observed_by(target) { r_evade = true; target.merge(&tr_evade); ch = true; }
            if !r_rec && wr_rec_extra.observed_by(target) { r_rec = true; target.merge(&tr_rec_extra); ch = true; }
            if !r_ms && wr_ms.observed_by(target) { r_ms = true; target.merge(&tr_ms); ch = true; }
            if !r_allies && wr_allies.observed_by(target) { r_allies = true; target.merge(&tr_allies); ch = true; }
            if !r_poe2 && wr_poe2.observed_by(target) { r_poe2 = true; target.merge(&tr_poe2); ch = true; }
            if !r_radii && wr_buff_radii.observed_by(target) { r_radii = true; target.merge(&tr_buff_radii); ch = true; }
            if !r_reqs && wr_reqs.observed_by(target) { r_reqs = true; target.merge(&tr_reqs); ch = true; }
            if !r_mana && ((r_pdef && (mana_conv_active || ran_mana_regen)) || force_mana || r_rec || wr_mana.observed_by(target) || target.stats.contains_key("Mana")) { r_mana = true; target.merge(&tr_mana); ch = true; }
            if !r_spirit && wr_spirit.observed_by(target) { r_spirit = true; target.merge(&tr_spirit); ch = true; }
            if !r_meta && (target.queried_all || ATTR_META_STATS.iter().any(|s| target.actor_stats.contains(*s)) || ATTR_META_CONDS.iter().any(|c| target.actor_conditions.contains(*c))) { r_meta = true; target.merge(&tr_attr_meta); ch = true; }
            if !r_dex && (r_meta || target.queried_all || target.stats.contains_key("Accuracy") || target.actor_stats.contains("Dex")) { r_dex = true; target.merge(&tr_dex); ch = true; }
            if !r_int && (r_meta || r_mana || target.queried_all || target.stats.contains_key("Mana") || target.actor_stats.contains("Int")) { r_int = true; target.merge(&tr_int); ch = true; }
            if !ch { break; }
        }
        (r_pdef, r_res, r_block, r_evade, r_rec, r_ms, r_allies, r_poe2, r_radii, r_reqs, r_mana, r_spirit, r_str, r_meta, r_dex, r_int)
    };
    let close_pre_after_req = |t: &mut ReadTrace, base_before: &ReadTrace| {
        let (mut r_reqs, mut r_radii, mut r_meta, mut r_str, mut r_dex, mut r_int) = (false, false, false, false, false, false);
        loop {
            let mut ch = false;
            if !r_reqs && wr_reqs.observed_by(t) { r_reqs = true; t.merge(&tr_reqs); ch = true; }
            if !r_radii && wr_buff_radii.observed_by(t) { r_radii = true; t.merge(&tr_buff_radii); ch = true; }
            if !r_meta && (t.queried_all || ATTR_META_STATS.iter().any(|s| t.actor_stats.contains(*s)) || ATTR_META_CONDS.iter().any(|c| t.actor_conditions.contains(*c))) { r_meta = true; t.merge(&tr_attr_meta); ch = true; }
            if !r_str && (r_meta || t.queried_all || t.actor_stats.contains("Str")) { r_str = true; t.merge(&tr_str); ch = true; }
            if !r_dex && (r_meta || t.queried_all || t.actor_stats.contains("Dex")) { r_dex = true; t.merge(&tr_dex); ch = true; }
            if !r_int && (r_meta || t.queried_all || t.actor_stats.contains("Int")) { r_int = true; t.merge(&tr_int); ch = true; }
            if !ch { break; }
        }
        t.merge(base_before);
    };

    // 2. Per-pass traced skills, ailments, player offence, and minion + IL offence on the shared post-perform env.
    let mut union_off_tail = ReadTrace::default();
    let mut union_force_res = false;
    let mut union_force_mana = false;
    let mut all_poff_short = true;
    let mut any_minion_reads_arcane = false;
    let mut group_read = ReadTrace::default();
    let mut fast_passes: Vec<FullDpsPassFast> = Vec::with_capacity(members.len());

    for mem in members {
        let sopts = skill_options(&mem.popts, ws, config);
        env.player = post_perform_player.clone();
        env.player.set_traced(true);
        env.enemy = post_perform_enemy.clone();
        env.enemy.set_traced(true);
        env.output = post_perform_output.clone();
        env.minion = None;
        env.main_minion = mem.pass1.main_minion;
        env.minion_setups = mem.pass1.minion_setups.clone();
        env.skill_effects = Some(mem.pass1.effects.clone());

        let has_minion = mem.pass1.main_minion.is_some();
        let (minion_base_init, tr_minion_setup) = if has_minion {
            let ((), tr_ms) = ReadTrace::scope(|| {
                crate::minions::perform_init(&mut env);
                crate::minions::perform_enemy_modifiers(&mut env);
                crate::minions::perform_after_attribs(&mut env);
                let fx = env.skill_effects.take();
                crate::minions::perform_after_buffs(&mut env, fx.as_ref());
                env.skill_effects = fx;
                crate::minions::perform_after_misc(&mut env);
                crate::minions::perform_pools(&mut env);
                crate::minions::perform_defence_offence_only(&mut env);
            });
            let fx = env.skill_effects.take();
            let mb = build_cached_minion_base(&mut env, fx.as_ref());
            env.skill_effects = fx;
            (mb, tr_ms)
        } else {
            (None, ReadTrace::default())
        };
        let mut minion_base = minion_base_init;
        if let Some(mb) = minion_base.as_mut() {
            mb.extra_aura_read.merge(eq_read);
        }

        let mut bounds_storage = attr_base.map(GrantedAttrBounds::empty);
        let (mut set, tr_skill_build) = ReadTrace::scope(|| {
            let mut set = resolve_skills_sweep(&cx, doc, equipment, &env.player, &sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), bounds_storage.as_mut());
            for s in set.skills.iter_mut() {
                split_global_effects(s);
            }
            set
        });
        let cached_main_skill = set.main_skill.map(|i| CachedActiveSkill::from_active(&set.skills[i]));
        let dot_can_stack = set.main_skill.is_some_and(|i| set.skills[i].skill_flags.contains("DotCanStack"));
        let force_res = set.main().is_some_and(|s| s.effect.id == "ElementalSiphon");
        let force_mana = set.main().is_some_and(|s| cat.skill_types.has(&s.skill_types, "ReservationBecomesCost"));
        union_force_res |= force_res;
        union_force_mana |= force_mana;

        let (cached_ailments, tr_ailments) = ReadTrace::scope(|| {
            let player = &env.player;
            CachedAilments::capture(&mut env.enemy, &mut env.output, |en, out| {
                non_damaging_ailments(game, player, en, out, &set);
            })
        });

        let (base_player_out, tr_poff_body) = ReadTrace::scope(|| match set.main_skill {
            Some(i) => {
                let s = &mut set.skills[i];
                offence_on_ex(&env, config, cat, s, class_id, Output::default(), true).output
            }
            None => Output::default(),
        });
        let poff_short = base_player_out.get("CombinedDPS") == Some(0.0)
            && base_player_out.get("TotalDPS") == Some(0.0)
            && base_player_out.get("TotalDot") == Some(0.0)
            && base_player_out.get("CullMultiplier") == Some(1.0)
            && base_player_out.iter().count() == 4;
        all_poff_short &= poff_short;

        let ((m_main_sk, m_il_sk), tr_minion_skill) = ReadTrace::scope(|| match set.main_skill {
            Some(i) if env.minion.is_some() => create_minion_sweep_skills(&cx, doc, &sopts, &env, &set.skills[i]),
            _ => (None, None),
        });
        let has_il = m_il_sk.is_some();
        let cached_minion_skill = m_main_sk.as_ref().map(CachedActiveSkill::from_active);
        let cached_il_skill = m_il_sk.as_ref().map(CachedActiveSkill::from_active);
        let (minion_skill_part, minion_skill_name, minion_template_id) = if let Some(setup) = mem.pass1.main_minion.and_then(|i| mem.pass1.minion_setups.get(i)) {
            let mname = m_main_sk.as_ref().and_then(|s| cat.effect(&s.effect.id)).map(|e| e.name.clone());
            let part = Some(match &mname {
                Some(p) => format!("{}: {p}", setup.actor.template.name),
                None => setup.actor.template.name.clone(),
            });
            (part, mname, Some(setup.actor.template.id.clone()))
        } else {
            (None, None, None)
        };
        drop(set);

        let mut minion_inner_read = ReadTrace::default();
        if let Some(mb) = minion_base.as_mut() {
            let (reads_pools, tr_inner) = probe_minion_inner_off_trace(&mut env, config, cat, m_main_sk.as_ref(), m_il_sk.as_ref());
            mb.off_reads_pools = reads_pools;
            if let Some(alt) = mb.alt_without_baked.as_mut() {
                alt.off_reads_pools = reads_pools;
            }
            minion_inner_read = tr_inner;
            minion_inner_read.merge(&mb.minion_self_read);
            minion_inner_read.merge(&mb.asm_read);
        } else if has_minion {
            minion_inner_read.queried_all = true;
        }
        let (base_minion_out, tr_minion_off) = ReadTrace::scope(|| minion_offence_fulldps_sweep(&mut env, config, cat, m_main_sk, m_il_sk));
        if has_minion
            && (tr_minion_setup.queried_all
                || tr_minion_off.queried_all
                || tr_minion_setup.actor_conditions.contains("AffectedByArcaneSurge")
                || tr_minion_off.actor_conditions.contains("AffectedByArcaneSurge"))
        {
            any_minion_reads_arcane = true;
        }

        // Accumulate into group union tail trace.
        union_off_tail.merge(&tr_skill_build);
        union_off_tail.merge(&tr_ailments);
        union_off_tail.merge(&tr_poff_body);
        if has_minion {
            union_off_tail.merge(&tr_minion_setup);
            union_off_tail.merge(&tr_minion_skill);
            union_off_tail.merge(&tr_minion_off);
        }

        // Per-pass closed minimal traces (NO forced player defence reads!).
        let pre_pdef_player = {
            let mut t = tr_after_req_player.clone();
            close_pre_after_req(&mut t, &tr_before_attribs_player);
            t
        };
        let mut poff_read = if poff_short {
            let mut t = tr_skill_build.clone();
            t.merge(&tr_poff_body);
            let _ = close_trace(&mut t, false, force_res, force_mana);
            if after_req_delta.observed_by(&t) {
                t.merge(&pre_pdef_player);
            } else {
                close_pre_after_req(&mut t, &tr_before_attribs_player);
            }
            t
        } else {
            let mut t = tr_asm.clone();
            t.merge(&tr_arcane_surge);
            t.merge(&tr_exposure);
            t.merge(&tr_skill_build);
            t.merge(&tr_ailments);
            t.merge(&tr_poff_body);
            let _ = close_trace(&mut t, false, force_res, force_mana);
            t.merge(&pre_pdef_player);
            t
        };
        if flask_delta.observed_by(&poff_read) {
            poff_read.merge(&tr_pba_flasks);
        }
        poff_read.merge(eq_read);

        let mut minion_read = if has_minion {
            let mut m = tr_exposure.clone();
            m.merge(&tr_minion_setup);
            m.merge(&tr_skill_build);
            m.merge(&tr_ailments);
            m.merge(&tr_minion_skill);
            m.merge(&tr_minion_off);
            let _ = close_trace(&mut m, false, false, false);
            m.merge(&pre_pdef_player);
            if let Some(mb) = minion_base.as_ref() {
                m.merge(&mb.extra_aura_read);
            }
            if flask_delta.observed_by(&m) {
                m.merge(&tr_pba_flasks);
            }
            m.merge(eq_read);
            m
        } else {
            ReadTrace::default()
        };
        if has_minion && mem.skill.effect_name == "Absolution" {
            minion_read.actor_conditions.insert("AbsolutionSkillDamageCountedOnce".into());
            poff_read.actor_conditions.insert("AbsolutionSkillDamageCountedOnce".into());
        }

        let mut skill_build_read = tr_skill_build.clone();
        skill_build_read.merge(&tr_minion_skill);
        let _ = close_trace(&mut skill_build_read, false, false, false);
        if after_req_delta.observed_by(&skill_build_read) {
            skill_build_read.merge(&pre_pdef_player);
        } else {
            close_pre_after_req(&mut skill_build_read, &tr_before_attribs_player);
        }
        skill_build_read.merge(eq_read);

        let mut ailments_read = tr_skill_build.clone();
        ailments_read.merge(&tr_ailments);
        if exposure_delta.observed_by(&ailments_read) {
            ailments_read.merge(&tr_exposure);
        }
        let _ = close_trace(&mut ailments_read, false, false, false);
        if after_req_delta.observed_by(&ailments_read) {
            ailments_read.merge(&pre_pdef_player);
        } else {
            close_pre_after_req(&mut ailments_read, &tr_before_attribs_player);
        }
        ailments_read.merge(eq_read);

        let mut p2_read = poff_read.clone();
        if has_minion {
            p2_read.merge(&minion_read);
        }
        let mut read = p2_read.clone();
        read.merge(mem.p1_read);
        group_read.merge(&p2_read);

        fast_passes.push(FullDpsPassFast {
            group_idx,
            ws,
            has_minion,
            has_il,
            poff_short,
            minion_skill_part,
            minion_skill_name,
            dot_can_stack,
            main_skill: cached_main_skill,
            minion_skill: cached_minion_skill,
            il_skill: cached_il_skill,
            minion_base,
            ailments: cached_ailments,
            base_player_out,
            base_minion_out,
            p2_read,
            read,
            poff_read,
            minion_read,
            minion_template_id,
            minion_inner_read,
            skill_build_read,
            ailments_read,
            verified: false,
        });
    }

    // 3. Derive group `plan` + tighter `off_plan` (`skip_defence_core`) and shared `SweepPass2Cache`.
    union_off_tail.merge(&tr_exposure);
    if !all_poff_short {
        union_off_tail.merge(&tr_arcane_surge);
    }
    let mut off_need_asm = !all_poff_short || union_off_tail.queried_all || union_off_tail.actor_stats.contains("ActionSpeedMod");
    if off_need_asm {
        union_off_tail.merge(&tr_asm);
    }
    let (op_pdef, op_res, op_block, op_evade, op_rec, op_ms, op_allies, op_poe2, op_radii, op_reqs, op_mana, op_spirit, op_str_u, op_meta_u, op_dex_u, op_int_u) =
        close_trace(&mut union_off_tail, false, union_force_res, union_force_mana);
    off_need_asm = off_need_asm || union_off_tail.queried_all || union_off_tail.actor_stats.contains("ActionSpeedMod");
    const POOL_CONDS: [&str; 6] = ["LowLife", "FullLife", "LowEnergyShield", "FullEnergyShield", "LowMana", "LowSpirit"];
    let skip_def_core = !op_pdef
        && !op_res
        && !op_block
        && !op_evade
        && !op_rec
        && !op_ms
        && !op_allies
        && !op_mana
        && !op_spirit
        && !union_off_tail.queried_all
        && !POOL_CONDS.iter().any(|c| union_off_tail.actor_conditions.contains(*c));
    let skip_arcane_surge = skip_def_core && all_poff_short && !any_minion_reads_arcane;
    let mut off_attr_t = union_off_tail.clone();
    off_attr_t.merge(&tr_after_req_player);
    let (_, _, _, _, _, _, _, _, ar_radii, ar_reqs, _, _, op_str, op_meta, op_dex, op_int) = close_trace(&mut off_attr_t, false, false, false);

    let pass1_obs = |w: &PlayerWrites| w.observed_by(&tr_asm) || w.observed_by(&tr_prelude) || (op_res && w.observed_by(&tr_res));
    let pass4_obs = |t: &ReadTrace| wr_pdef_only.observed_by(t) || wr_r2d.observed_by(t) || (op_block && wr_block.observed_by(t)) || (op_evade && wr_evade.observed_by(t));
    let skip_redundant_life_passes = !pass1_obs(&wr_life1)
        && (!op_mana || !pass1_obs(&wr_mana1))
        && (!op_spirit || !pass1_obs(&wr_spirit1))
        && !pass4_obs(&tr_life4)
        && (!op_mana || !pass4_obs(&tr_mana4))
        && (!op_spirit || !pass4_obs(&tr_spirit4));
    let plan = OffDefPlan {
        skip_resistances: !op_res,
        skip_block: !op_block,
        skip_evade_deflect: !op_evade,
        skip_recovery_extra: !op_rec,
        skip_movement_speed: !op_ms,
        skip_allies_taken: !op_allies,
        skip_poe2_outputs: !op_poe2,
        skip_buff_radii: !(op_radii || ar_radii),
        skip_requirements: !(op_reqs || ar_reqs),
        skip_mana_pool: !op_mana,
        skip_spirit_pool: !op_spirit,
        skip_str_attrib: false,
        skip_dex_attrib: !op_dex,
        skip_int_attrib: !op_int,
        skip_attr_meta: !op_meta,
        skip_offence_display: true,
        skip_redundant_life_passes,
        skip_action_speed: !off_need_asm,
        skip_prelude_slot_outputs: true,
        skip_extra_def_outputs: true,
        skip_defence_core: false,
        skip_arcane_surge: false,
    };
    let off_plan = OffDefPlan {
        skip_str_attrib: skip_def_core && !op_str,
        skip_defence_core: skip_def_core,
        skip_arcane_surge,
        ..plan
    };

    let mut pre_def_read = if wither_separable {
        let mut t = tr_after_req_no_wither_player.clone();
        close_pre_after_req(&mut t, &tr_before_attribs_player);
        t
    } else {
        let mut t = tr_after_req_player.clone();
        close_pre_after_req(&mut t, &tr_before_attribs_player);
        let mut exp_closed = tr_exposure.clone();
        let _ = close_trace(&mut exp_closed, false, false, false);
        t.merge(&exp_closed);
        t
    };
    let wither_read = {
        let mut t = tr_wither.clone();
        close_pre_after_req(&mut t, &ReadTrace::default());
        t
    };
    let exposure_read = {
        let mut t = tr_exposure.clone();
        let _ = close_trace(&mut t, false, false, false);
        t
    };
    if !wither_separable {
        pre_def_read.merge(&wither_read);
    }
    let mut off_perform_read = tr_before_attribs_player.clone();
    off_perform_read.merge(if wither_separable { &tr_after_req_no_wither_player } else { &tr_after_req_player });
    if !wither_separable {
        off_perform_read.merge(&tr_exposure);
    }
    if off_need_asm { off_perform_read.merge(&tr_asm); }
    if !skip_arcane_surge { off_perform_read.merge(&tr_arcane_surge); }
    if op_pdef { off_perform_read.merge(&tr_pdef_core); }
    if op_res { off_perform_read.merge(&tr_res); }
    if op_block { off_perform_read.merge(&tr_block); }
    if op_evade { off_perform_read.merge(&tr_evade); }
    if op_rec { off_perform_read.merge(&tr_rec_extra); }
    if op_ms { off_perform_read.merge(&tr_ms); }
    if op_allies { off_perform_read.merge(&tr_allies); }
    if op_poe2 { off_perform_read.merge(&tr_poe2); }
    if op_radii || ar_radii { off_perform_read.merge(&tr_buff_radii); }
    if op_reqs || ar_reqs { off_perform_read.merge(&tr_reqs); }
    if op_mana { off_perform_read.merge(&tr_mana); }
    if op_spirit { off_perform_read.merge(&tr_spirit); }
    if op_str_u || op_str { off_perform_read.merge(&tr_str); }
    if op_meta_u || op_meta { off_perform_read.merge(&tr_attr_meta); }
    if op_dex_u || op_dex { off_perform_read.merge(&tr_dex); }
    if op_int_u || op_int { off_perform_read.merge(&tr_int); }
    if flask_delta.observed_by(&off_perform_read) {
        off_perform_read.merge(&tr_pba_flasks);
    }
    pre_def_read.merge(eq_read);
    off_perform_read.merge(eq_read);
    let mut perform_read = off_perform_read.clone();
    perform_read.merge(&tr_pdef_core);
    perform_read.merge(&tr_str);

    post_perform_player.freeze();
    post_perform_enemy.freeze();
    pre_wither_exp_enemy.freeze();
    let p2_cache = SweepPass2Cache {
        main_skill: None,
        minion_skill: None,
        ailments: CachedAilments::default(),
        minion_base: None,
        post_perform_player,
        post_perform_enemy,
        pre_wither_exp_enemy,
        post_perform_output,
        before_attr_delta,
        after_req_delta,
        wither_delta,
        exposure_delta,
        full_perform_player_delta,
        full_perform_no_wither_exp_player_delta,
        wither_separable,
        wither_read,
        exposure_read,
        pre_def_read,
        perform_read,
        off_perform_read,
        skill_build_read: ReadTrace::default(),
        ailments_read: ReadTrace::default(),
    };

    // 4. Verify every pass bit-for-bit against ground-truth `base_pass` across Fast Paths A, B, C, and `off_plan`.
    let verify_pass = |mem: &FullDpsGroupMember<'_>, pf: &FullDpsPassFast, p: &OffDefPlan, cache: Option<&SweepPass2Cache>, skip_perform: bool, skip_pre_def: bool, pure_add: Option<&[&crate::tree::NodeInput]>| -> bool {
        let gopts = FullDpsGroupEnvOpts {
            plan: p,
            init_cache: Some(init_cache),
            equip_reused: true,
            jewel_init: None,
            pure_add_nodes: pure_add,
            node_patch: None,
            skip_perform,
            skip_pre_def,
            run_wither: false,
            run_exposure: false,
            p2_cache: cache,
        };
        let mut e = build_fulldps_group_env(game, doc, config, tinput, equipment, mem.pass1, &gopts);
        let Some(got) = eval_fulldps_pass_on_env(&mut e, game, cat, doc, &mem.popts, config, ws, equipment, mem.pass1, mem.skill, pf, None, true, pf.has_minion, true, true, pf.minion_base.is_some(), true, true, pure_add, attr_base) else {
            return false;
        };
        crate::fulldps::passes_bit_exact(&got, mem.base_pass)
    };
    let mut off_plan_ok = true;
    for (mem, pf) in members.iter().zip(fast_passes.iter_mut()) {
        if pf.has_minion && pf.minion_base.is_none() {
            continue;
        }
        let ok_a = verify_pass(mem, pf, &off_plan, Some(&p2_cache), true, false, Some(&[]));
        let ok_b = verify_pass(mem, pf, &off_plan, Some(&p2_cache), true, false, None);
        let ok_c = verify_pass(mem, pf, &off_plan, Some(&p2_cache), false, true, None);
        let ok_full = verify_pass(mem, pf, &off_plan, None, false, false, None);
        if ok_a && ok_b && ok_c && ok_full {
            pf.verified = true;
        } else {
            off_plan_ok = false;
            let ok_a2 = verify_pass(mem, pf, &plan, Some(&p2_cache), true, false, Some(&[]));
            let ok_b2 = verify_pass(mem, pf, &plan, Some(&p2_cache), true, false, None);
            let ok_c2 = verify_pass(mem, pf, &plan, Some(&p2_cache), false, true, None);
            if ok_a2 && ok_b2 && ok_c2 {
                pf.verified = true;
            }
        }
    }
    let final_off_plan = if off_plan_ok { off_plan } else { plan };
    let group = FullDpsPerformGroup {
        ws,
        plan,
        off_plan: final_off_plan,
        p2_cache: Some(p2_cache),
        group_read,
    };
    (group, fast_passes)
}

/// Build per-group [`SweepPass2Cache`] and per-pass [`FullDpsPassP2Override`]s for a repeated
/// Full DPS Pass-1 overlay (`shared` + optional `forced_attrs`) on top of base tree/equipment.
/// Only groups/passes whose `Pass1Output` or `forced_attrs` changed from base are rebuilt.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_fulldps_p1_overlay_p2(
    game: &GameData,
    cat: &SkillCatalog,
    doc: &BuildDoc,
    build: &BuildOptions,
    config: &ConfigContext,
    ws: u8,
    tinput: &TreeInput,
    equipment: &EquipmentState,
    p1_tinput: Option<&TreeInput>,
    p1_equipment: Option<&EquipmentState>,
    init_cache: &InitEnvCache,
    eq_read: &ReadTrace,
    groups: &[FullDpsPerformGroup],
    passes: &[crate::snapshot::PassSnapshot],
    shared: &SharedPass1,
    forced_attrs: Option<[f64; 3]>,
) -> FullDpsP1OverlayP2 {
    let cx = SkillContext { catalog: cat, game };
    let has_p1_key = p1_tinput.is_some();
    let eff_tin = p1_tinput.unwrap_or(tinput);
    let eff_eq = p1_equipment.unwrap_or(equipment);
    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let mut out_groups: Vec<Option<SweepPass2Cache>> = vec![None; groups.len()];
    let mut out_passes: Vec<Option<FullDpsPassP2Override>> = vec![None; passes.len()];

    for (gi, grp) in groups.iter().enumerate() {
        if grp.ws != ws {
            continue;
        }
        let Some(base_c) = grp.p2_cache.as_ref() else {
            continue;
        };
        let mut member_pis: Vec<usize> = Vec::new();
        for (pi, p) in passes.iter().enumerate() {
            if p.fast.as_ref().is_some_and(|pf| pf.verified && pf.group_idx == gi) {
                member_pis.push(pi);
            }
        }
        if member_pis.is_empty() {
            continue;
        }
        let first_p = &passes[member_pis[0]];
        let Some(first_proj) = shared.for_skill(first_p.skill.group, first_p.skill.active_skill) else {
            continue;
        };
        let first_base_p1 = &first_p.pass1.output;
        let grp_p1_changed = first_proj.popts != first_base_p1.popts
            || first_proj.effects != first_base_p1.effects
            || first_proj.reservations != first_base_p1.reservations
            || first_proj.gem_requirements != first_base_p1.gem_requirements;
        let p1_player_fx_same = first_proj.effects.player_mods == first_base_p1.effects.player_mods
            && first_proj.effects.player_conditions == first_base_p1.effects.player_conditions
            && first_proj.effects.player_multipliers == first_base_p1.effects.player_multipliers;

        // Rebuild group `SweepPass2Cache` only when group Pass-1 player state changed (and player
        // effects didn't introduce untraced reads).
        let active_cache_owned: Option<SweepPass2Cache> = if grp_p1_changed && p1_player_fx_same && !grp.plan.is_full() {
            let Pass1Output { popts: p1_popts, effects, reservations, gem_requirements, .. } = first_proj.clone();
            let mut env = init_env_cached(init_cache, game, doc, tinput, config, equipment, &p1_popts, true, None, Some(&[]), None);
            env.skill_effects = Some(effects);
            env.skill_reservations = reservations;
            if let Some(row) = gem_requirements.iter().find(|r| r.support_gems) {
                for (var, attr) in [("RedSupportGems", row.str), ("GreenSupportGems", row.dex), ("BlueSupportGems", row.int)] {
                    env.player.set_multiplier(var, attr / 5.0);
                }
            }
            env.skill_requirements = gem_requirements;

            let snap_init = EnvDelta::snap(&mut env);
            perform_before_attribs_core1_pre_minion(&mut env);
            perform_before_attribs_core1_post_minion(&mut env);
            perform_before_attribs_enemy_player(&mut env);
            perform_before_attribs_core2(&mut env);
            perform_before_attribs_flasks(&mut env);
            perform_before_attribs_tail(&mut env);
            let before_attr_delta = EnvDelta::finish(&mut env, &snap_init);

            attribs_bonuses_scoped(&mut env, !grp.plan.skip_str_attrib, !grp.plan.skip_dex_attrib, !grp.plan.skip_int_attrib, !grp.plan.skip_attr_meta);
            if !grp.plan.skip_buff_radii {
                buff_radii(&mut env);
            }
            if !grp.plan.skip_requirements {
                requirements(&mut env);
            }
            let snap_after_req = EnvDelta::snap(&mut env);
            let fx = perform_after_requirements_player1_no_wither(&mut env);
            perform_after_requirements_player2_no_wither(&mut env);
            let after_req_delta = EnvDelta::finish(&mut env, &snap_after_req);
            let mut pre_wither_exp_enemy = env.enemy.clone();
            pre_wither_exp_enemy.set_traced(false);

            let snap_wither = EnvDelta::snap(&mut env);
            let w_lo = EnvDelta::player_mod_counts(&mut env);
            if let Some(f) = &fx {
                crate::buffs::apply_effects_wither(&mut env, f);
            }
            misc_buffs_wither(&mut env);
            let w_hi = EnvDelta::player_mod_counts(&mut env);
            let wither_delta = EnvDelta::finish(&mut env, &snap_wither);

            perform_defence_core_plan(&mut env, &grp.plan);

            let snap_exp = EnvDelta::snap(&mut env);
            let e_lo = EnvDelta::player_mod_counts(&mut env);
            if let Some(f) = &fx {
                crate::buffs::apply_exposure(&mut env, &f.exposure, f.frost_bomb_exposure_cap);
            }
            env.skill_effects = fx;
            let e_hi = EnvDelta::player_mod_counts(&mut env);
            let exposure_delta = EnvDelta::finish(&mut env, &snap_exp);
            if !grp.plan.skip_poe2_outputs {
                crate::mechanics::poe2_stats::player_outputs(&mut env);
            }
            let full_perform_player_delta = EnvDelta::finish(&mut env, &snap_init);
            let full_perform_no_wither_exp_player_delta = EnvDelta::finish_excluding(&mut env, &snap_init, &[(&w_lo, &w_hi), (&e_lo, &e_hi)]);
            let mut post_perform_player = env.player.clone();
            post_perform_player.set_traced(false);
            let mut post_perform_enemy = env.enemy.clone();
            post_perform_enemy.set_traced(false);
            let post_perform_output = env.output.clone();
            let wither_separable = base_c.wither_separable
                && wither_delta.player_conds.is_empty()
                && wither_delta.player_mults.is_empty()
                && wither_delta.player_stats.is_empty()
                && wither_delta.output_vals.is_empty()
                && exposure_delta.player_conds.is_empty()
                && exposure_delta.player_mults.is_empty()
                && exposure_delta.player_stats.is_empty()
                && exposure_delta.output_vals.is_empty();
            post_perform_player.freeze();
            post_perform_enemy.freeze();
            pre_wither_exp_enemy.freeze();
            Some(SweepPass2Cache {
                main_skill: None,
                minion_skill: None,
                ailments: CachedAilments::default(),
                minion_base: None,
                post_perform_player,
                post_perform_enemy,
                pre_wither_exp_enemy,
                post_perform_output,
                before_attr_delta,
                after_req_delta,
                wither_delta,
                exposure_delta,
                full_perform_player_delta,
                full_perform_no_wither_exp_player_delta,
                wither_separable,
                wither_read: base_c.wither_read.clone(),
                exposure_read: base_c.exposure_read.clone(),
                pre_def_read: base_c.pre_def_read.clone(),
                perform_read: base_c.perform_read.clone(),
                off_perform_read: base_c.off_perform_read.clone(),
                skill_build_read: ReadTrace::default(),
                ailments_read: ReadTrace::default(),
            })
        } else {
            None
        };
        let grp_cache = active_cache_owned.as_ref().unwrap_or(base_c);
        // When `p1_key` is non-empty, build the exact post-perform `p1_env` on `base + p1_key`
        // once per group so cached skills, ailments, and `base_pass` bake in `p1_key`'s gem/jewel
        // edits while `grp_cache` and `minion_base` stay anchored to `base_set` for additive reuse.
        let p1_post_state: Option<(ModDB<'static>, ModDB<'static>, Output)> = if has_p1_key {
            let gopts_p1 = FullDpsGroupEnvOpts {
                plan: &grp.plan,
                init_cache: None,
                equip_reused: false,
                jewel_init: None,
                pure_add_nodes: None,
                node_patch: None,
                skip_perform: false,
                skip_pre_def: false,
                run_wither: false,
                run_exposure: false,
                p2_cache: None,
            };
            let pe = build_fulldps_group_env(game, doc, config, eff_tin, eff_eq, &first_proj, &gopts_p1);
            Some((pe.player, pe.enemy, pe.output))
        } else {
            None
        };

        for pi in member_pis {
            let p = &passes[pi];
            let pf = p.fast.as_ref().expect("verified");
            let Some(proj) = shared.for_skill(p.skill.group, p.skill.active_skill) else {
                continue;
            };
            let base_p1 = &p.pass1.output;
            let minion_same = proj.main_minion == base_p1.main_minion
                && proj.main_minion.and_then(|m| proj.minion_setups.get(m)) == base_p1.main_minion.and_then(|m| base_p1.minion_setups.get(m));
            let pass_p1_same = !grp_p1_changed && minion_same;
            if !has_p1_key && pass_p1_same && forced_attrs.is_none() {
                continue;
            }
            if !pf.has_minion && pf.poff_short && pass_p1_same && !has_p1_key {
                continue;
            }
            if grp_p1_changed && active_cache_owned.is_none() && !has_p1_key {
                continue;
            }

            let popts = crate::fulldps::pass_options(build, &p.skill);
            let sopts = skill_options(&popts, ws, config);
            let gopts = FullDpsGroupEnvOpts {
                plan: &grp.plan,
                init_cache: Some(init_cache),
                equip_reused: true,
                jewel_init: None,
                pure_add_nodes: Some(&[]),
                node_patch: None,
                skip_perform: true,
                skip_pre_def: false,
                run_wither: false,
                run_exposure: false,
                p2_cache: Some(grp_cache),
            };
            let mut base_env = build_fulldps_group_env(game, doc, config, tinput, equipment, &proj, &gopts);
            base_env.main_minion = proj.main_minion;
            base_env.minion_setups = proj.minion_setups.clone();
            base_env.skill_effects = Some(proj.effects.clone());

            let mut mb = if pf.has_minion {
                if minion_same && proj.effects.minion_buffs == base_p1.effects.minion_buffs && p1_player_fx_same {
                    pf.minion_base.clone()
                } else {
                    crate::minions::perform_init(&mut base_env);
                    crate::minions::perform_enemy_modifiers(&mut base_env);
                    crate::minions::perform_after_attribs(&mut base_env);
                    let fx = base_env.skill_effects.take();
                    crate::minions::perform_after_buffs(&mut base_env, fx.as_ref());
                    base_env.skill_effects = fx;
                    crate::minions::perform_after_misc(&mut base_env);
                    crate::minions::perform_pools(&mut base_env);
                    crate::minions::perform_defence_offence_only(&mut base_env);
                    let fx = base_env.skill_effects.take();
                    let built = build_cached_minion_base(&mut base_env, fx.as_ref());
                    base_env.skill_effects = fx;
                    built
                }
            } else {
                None
            };
            if let Some(m) = mb.as_mut() {
                m.extra_aura_read.merge(eq_read);
            }
            let mut env = if let Some((ref pp, ref pe, ref po)) = p1_post_state {
                let mut e = build_fulldps_group_env(game, doc, config, eff_tin, eff_eq, &proj, &gopts);
                e.player = pp.clone();
                e.player.set_traced(true);
                e.enemy = pe.clone();
                e.enemy.set_traced(true);
                e.output = po.clone();
                e.main_minion = proj.main_minion;
                e.minion_setups = proj.minion_setups.clone();
                e.skill_effects = Some(proj.effects.clone());
                e
            } else {
                base_env
            };

            let ((cached_main_skill, cached_minion_skill, cached_il_skill, cached_ailments, base_player_out, base_minion_out, dot_can_stack, minion_skill_part, minion_skill_name, base_pass), tr_pass) =
                ReadTrace::scope(|| {
                    if pf.has_minion && env.minion.is_none() {
                        if let (Some(m), Some(setup)) = (mb.as_ref(), proj.main_minion.and_then(|i| proj.minion_setups.get(i))) {
                            install_fast_minion(&mut env, setup, m, false, false);
                        } else {
                            crate::minions::perform_init(&mut env);
                            crate::minions::perform_enemy_modifiers(&mut env);
                            crate::minions::perform_after_attribs(&mut env);
                            let fx = env.skill_effects.take();
                            crate::minions::perform_after_buffs(&mut env, fx.as_ref());
                            env.skill_effects = fx;
                            crate::minions::perform_after_misc(&mut env);
                            crate::minions::perform_pools(&mut env);
                            crate::minions::perform_defence_offence_only(&mut env);
                        }
                    }
                    let mut bounds_storage = forced_attrs.map(GrantedAttrBounds::empty);
                    let mut set = resolve_skills_sweep(&cx, doc, eff_eq, &env.player, &sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), bounds_storage.as_mut());
                    for s in set.skills.iter_mut() {
                        split_global_effects(s);
                    }
                    let cached_main_skill = set.main_skill.map(|i| CachedActiveSkill::from_active(&set.skills[i]));
                    let dot_can_stack = set.main_skill.is_some_and(|i| {
                        let s = &set.skills[i];
                        s.skill_flags.contains("DotCanStack")
                            || (s.skill_flags.contains("totem") && s.skill_mod_db.flag(&QueryConfig::new(), &["DotCanStackAsTotems"]))
                    });
                    let cached_ailments = {
                        let player = &env.player;
                        CachedAilments::capture(&mut env.enemy, &mut env.output, |en, out| {
                            non_damaging_ailments(game, player, en, out, &set);
                        })
                    };
                    let base_player_out = match set.main_skill {
                        Some(i) => offence_on_ex(&env, config, cat, &mut set.skills[i], class_id, Output::default(), true).output,
                        None => Output::default(),
                    };
                    let (m_main_sk, m_il_sk) = match set.main_skill {
                        Some(i) if env.minion.is_some() => create_minion_sweep_skills(&cx, doc, &sopts, &env, &set.skills[i]),
                        _ => (None, None),
                    };
                    let has_il = m_il_sk.is_some();
                    let cached_minion_skill = m_main_sk.as_ref().map(CachedActiveSkill::from_active);
                    let cached_il_skill = m_il_sk.as_ref().map(CachedActiveSkill::from_active);
                    let (minion_skill_part, minion_skill_name) = if let Some(setup) = proj.main_minion.and_then(|i| proj.minion_setups.get(i)) {
                        let mname = m_main_sk.as_ref().and_then(|s| cat.effect(&s.effect.id)).map(|e| e.name.clone());
                        let part = Some(match &mname {
                            Some(nm) => format!("{}: {nm}", setup.actor.template.name),
                            None => setup.actor.template.name.clone(),
                        });
                        (part, mname)
                    } else {
                        (None, None)
                    };
                    drop(set);
                    if let Some(m) = mb.as_mut() {
                        let reads_pools = has_il || probe_minion_off_reads_pools(&mut env, config, cat, m_main_sk.as_ref());
                        m.off_reads_pools = reads_pools;
                        if let Some(alt) = m.alt_without_baked.as_mut() {
                            alt.off_reads_pools = reads_pools;
                        }
                    }
                    let base_minion_out = minion_offence_fulldps_sweep(&mut env, config, cat, m_main_sk, m_il_sk);
                    let abs_once = pf.has_minion && p.skill.effect_name == "Absolution" && env.player.flag(&QueryConfig::new(), &["Condition:AbsolutionSkillDamageCountedOnce"]);
                    let base_pass = crate::fulldps::pass_from_sweep_outputs(
                        &p.skill,
                        minion_skill_part.as_deref(),
                        minion_skill_name.as_deref(),
                        abs_once,
                        &base_player_out,
                        dot_can_stack,
                        base_minion_out.as_ref().map(|(m, il)| (m, il.as_ref())),
                    );
                    (cached_main_skill, cached_minion_skill, cached_il_skill, cached_ailments, base_player_out, base_minion_out, dot_can_stack, minion_skill_part, minion_skill_name, base_pass)
                });
            let minion_base_opt = mb;

            let mut p2_read = pf.p2_read.clone();
            p2_read.merge(&tr_pass);
            p2_read.merge(eq_read);

            let mut ovr = FullDpsPassP2Override {
                main_skill: cached_main_skill,
                minion_skill: cached_minion_skill,
                il_skill: cached_il_skill,
                minion_base: minion_base_opt,
                ailments: cached_ailments,
                base_player_out,
                base_minion_out,
                base_pass,
                dot_can_stack,
                minion_skill_part,
                minion_skill_name,
                p2_read,
                fast_verified: false,
            };
            // Verify fast replay matches `base_pass` bit-for-bit on `eff_tin` + `eff_eq`.
            let mut chk_env = if let Some((ref pp, ref pe, ref po)) = p1_post_state {
                let mut e = build_fulldps_group_env(game, doc, config, eff_tin, eff_eq, &proj, &gopts);
                e.player = pp.clone();
                e.enemy = pe.clone();
                e.output = po.clone();
                e
            } else {
                build_fulldps_group_env(game, doc, config, tinput, equipment, &proj, &gopts)
            };
            let fast_ok = eval_fulldps_pass_on_env(
                &mut chk_env,
                game,
                cat,
                doc,
                &popts,
                config,
                ws,
                eff_eq,
                &proj,
                &p.skill,
                pf,
                Some(&ovr),
                true,
                pf.has_minion,
                true,
                true,
                ovr.minion_base.is_some(),
                !has_p1_key,
                !has_p1_key,
                if has_p1_key { None } else { Some(&[]) },
                forced_attrs,
            )
            .is_some_and(|got| crate::fulldps::passes_bit_exact(&got, &ovr.base_pass));
            ovr.fast_verified = fast_ok;
            if fast_ok {
                out_passes[pi] = Some(ovr);
            }
        }
        out_groups[gi] = active_cache_owned;
    }

    FullDpsP1OverlayP2 { groups: out_groups, passes: out_passes }
}
