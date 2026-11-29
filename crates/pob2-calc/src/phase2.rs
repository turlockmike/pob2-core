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
use std::collections::BTreeSet;
use std::sync::Arc;

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::{ActorCtx, Mod, ModDB, ModKind, ModParser, QueryConfig, Tag, TagKind};
use pob2_tree::{EffectiveTree, TreeItems, TreeOptions};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state, EquipmentOptions, EquipmentState};
use crate::gem::SkillCatalog;
use crate::minions::{build_minion_setup, create_minion_skills, create_minion_skills_for, minion_offence, MinionEvaluation, MinionSetup};
use crate::offence::{gem_level_quality, offence, OffenceResult};
use crate::buffs::{collect_effects, exposure_facts, split_global_effects, MinionSkillBuffs, SkillBuff, SkillEffects};
use crate::perform::{evaluate_env, init_env, perform, Env, MainSkillFacts, Output, PerformOptions, SkillTypeCounts};
use crate::phase1::{tree_input, BuildOptions, TreeData};
use crate::reservation::{over_reserved_diagnostics, reservation_entries, ReservationEntry};
use crate::snapshot::TreeEdit;
use crate::skills::{main_group_weapon_set, resolve_skills, resolve_skills_scoped, ActiveSkill, GemRequirementRow, SkillContext, SkillOptions, SkillScope, SkillSet};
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
    // @spec CAP-08#5
    pub fn output(&self, key: &str) -> Option<f64> {
        self.offence.output.get(key).or_else(|| self.player.get(key))
    }

    /// The unsupported-hook diagnostics that bear on this evaluation: every
    /// `calc.unsupported_hook` (build-wide and main-skill offence) plus the
    /// `skill.unsupported_hook`s of the main skill itself. Hooks of other socket groups' skills
    /// stay in [`Self::diagnostics`] under their own `group N <effect>` subject but are not
    /// attributed to the main skill.
    // @spec CAP-06#8, CAP-08#8
    pub fn unsupported_hooks(&self) -> Vec<Diagnostic> {
        self.diagnostics.iter().filter(|d| is_hook_of(d, self.main_skill.as_ref())).cloned().collect()
    }
}

/// `true` when `d` is an unsupported-hook diagnostic attributable to `main` (see
/// [`Phase2Evaluation::unsupported_hooks`]).
// @spec CAP-06#8, CAP-08#8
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
// @spec CAP-08#6.1, CAP-06#4.3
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
// @spec CAP-08#6.1, CAP-06#4.3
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
// @spec CAP-08#6.1, CAP-06#4.3
pub fn skill_type_counts(cat: &SkillCatalog, set: &SkillSet<'_>) -> SkillTypeCounts {
    let distinct = |pred: &dyn Fn(&ActiveSkill<'_>) -> bool| set.skills.iter().filter(|s| pred(s)).map(|s| s.effect.id.as_str()).collect::<BTreeSet<_>>().len() as f64;
    SkillTypeCounts {
        persistent_minion_types: distinct(&|s| s.has_type(cat, "Minion") && s.has_type(cat, "Persistent")),
        ammo_types: distinct(&|s| s.has_type(cat, "CrossbowAmmoSkill")),
        grenade_types: distinct(&|s| s.has_type(cat, "Grenade")),
    }
}

/// The non-damaging ailment step of `calcs.perform` (before offence): `Maximum<Ailment>` from the
/// ailment data plus the skills' `<Ailment>Max`, `Current<Ailment>` from configured / player
/// sources floored to the ailment precision, and the enemy mods of the current Chill / Shock
/// (`ActionSpeed` / `DamageTaken` while Chilled / Shocked) and their effect multipliers.
// @spec CAP-08#6.4, CAP-08#6.1
pub fn non_damaging_ailments(game: &GameData, player: &ModDB<'_>, enemy: &mut ModDB<'static>, output: &mut Output, set: &SkillSet<'_>) {
    // `modDB` queries see the enemy actor (`ActorCondition enemy …` tags, e.g. the base
    // `ShockBase` / `ChillBase` that apply while the enemy is Shocked / Chilled).
    // @spec CAP-08#6.4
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
        output.set(&format!("Maximum{ailment}"), max);
        let p10 = libm::pow(10.0, data.precision);
        let val = enemy.sum(ModKind::Base, &eq, &[&format!("{ailment}Val")]);
        let current = libm::floor(f64::min(f64::max(over, val), max) * p10) / p10;
        output.set(&format!("Current{ailment}"), current);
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
// @spec CAP-06#5
pub(crate) fn skill_options(opts: &Phase2Options, weapon_set: u8, config: &ConfigContext) -> SkillOptions {
    let enemy_distance = config.input.get("enemyDistance").or_else(|| config.placeholder.get("enemyDistance")).and_then(crate::config::as_num);
    SkillOptions { weapon_set: Some(weapon_set), main_socket_group: opts.main_socket_group, main_active_skill: opts.main_active_skill, enemy_distance, ..Default::default() }
}

/// Effective tree and CAP-04 tree input of one weapon set. With `edit`, the built tree is
/// replaced by its what-if copy ([`TreeEdit::apply`]).
// @spec CAP-04#4.1, CAP-06#6.1, CAP-09#6.2
pub(crate) fn set_tree(pack: &Pack, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>) -> (EffectiveTree, TreeInput) {
    let items = TreeItems::from_doc(pack, &tree.ctx.graph, parser, doc);
    let tree_opts = TreeOptions { weapon_set, ignore_jewel_limits: config.flag("ignoreJewelLimits") };
    let mut effective = EffectiveTree::build(&tree.ctx, parser, pob2_tree::Allocation::from_doc(doc), &items, tree_opts);
    if let Some(e) = edit {
        effective = e.apply(parser, &effective);
    }
    let tinput = tree_input(&effective, Arc::clone(&tree.catalog));
    (effective, tinput)
}

/// Effective tree, CAP-04 tree input and CAP-05 equipment of one weapon set.
/// With `edit`, the built tree is replaced by its what-if copy ([`TreeEdit::apply`]).
// @spec CAP-04#4.1, CAP-05#6.1, CAP-06#6.1
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_inputs(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>) -> (EffectiveTree, TreeInput, EquipmentState) {
    let (effective, tinput) = set_tree(pack, parser, tree, doc, config, weapon_set, edit);
    let equipment = equipment_state(game, parser, doc, &tinput, config, &EquipmentOptions { weapon_set, ..Default::default() });
    (effective, tinput, equipment)
}

/// The weapon set an evaluation runs in: the forced one, else the main socket group's
/// (`env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`).
// @spec CAP-08#6.3, CAP-06#6.1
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
// @spec CAP-08#5, CAP-08#6.3, CAP-08#6.4, CAP-08#10.2, CAP-06#5, CAP-06#6.1, CAP-06#6.6, CAP-10#6.4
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
// @spec CAP-08#5, CAP-08#6.7, CAP-08#10.8
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_phase2(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, probe: Option<&mut dyn Phase2Probe>, edit: Option<&TreeEdit>) -> Phase2Evaluation {
    let config = ConfigContext::resolve(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level);
    let weapon_set = eval_weapon_set(doc, opts);
    let (effective, tinput, equipment) = set_inputs(pack, game, parser, tree, doc, &config, weapon_set, edit);
    let other_set: OnceCell<(EffectiveTree, TreeInput, EquipmentState)> = OnceCell::new();
    let other = || {
        let (_, t, e) = other_set.get_or_init(|| set_inputs(pack, game, parser, tree, doc, &config, 3 - weapon_set, edit));
        (t, e)
    };
    let pass1 = run_pass1(pack, game, cat, doc, opts, &config, weapon_set, &tinput, &equipment, &other);
    run_pass2_with_pass1(game, cat, doc, opts, Cow::Owned(config), weapon_set, &effective.diagnostics, &tinput, &equipment, Cow::Owned(pass1), probe, Pass2Skills::All)
}

/// Everything pass 1 of [`run_phase2`] hands to pass 2: the perform options carrying the main
/// skill's facts, exposure sources and skill-type counts, the collected skill effects, the
/// reservation / gem requirement rows and the minion setups.
#[derive(Debug, Clone)]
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
// @spec CAP-08#5, CAP-08#6.1, CAP-06#6.1, CAP-07#6.5
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState)) -> Pass1Output {
    pass1_core(pack, game, cat, doc, opts, config, weapon_set, tinput, equipment, other, false).0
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
    // @spec CAP-08#6.6, CAP-08#6.1, CAP-06#6.1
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
    // @spec CAP-08#6.6
    pub(crate) fn base(&self) -> &Pass1Output {
        &self.base
    }
}

/// [`SharedPass1`] of weapon set `weapon_set`: pass 1 resolved with the BuildDoc's main group
/// (`build` with the weapon set forced, no main-group override).
// @spec CAP-08#6.6, CAP-08#6.1, CAP-06#6.1
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass1_shared<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, build: &BuildOptions, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState)) -> SharedPass1 {
    let opts = Phase2Options { build: BuildOptions { weapon_set: Some(weapon_set), ..build.clone() }, main_socket_group: None, main_active_skill: None };
    let (base, extra) = pass1_core(pack, game, cat, doc, &opts, config, weapon_set, tinput, equipment, other, true);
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
// @spec CAP-06#6.1, CAP-06#8
fn plan_group_enabled(doc: &BuildDoc, set: &SkillSet<'_>, group: usize) -> bool {
    let Some(g) = group.checked_sub(1).and_then(|i| doc.groups().get(i)) else { return group > 0 };
    let loc = format!("groups[{group}]");
    g.enabled && !set.diagnostics.iter().any(|d| d.code == "skill.innate_unbound" && d.location.as_deref() == Some(loc.as_str()))
}

/// Body of [`run_pass1`]; with `shared`, also the facts [`SharedPass1`] projects from.
// @spec CAP-08#5, CAP-08#6.1, CAP-06#6.1, CAP-07#6.5
#[allow(clippy::too_many_arguments)]
fn pass1_core<'o>(pack: &Pack, game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState), shared: bool) -> (Pass1Output, Option<SharedExtra>) {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(opts, weapon_set, config);
    let mut popts: PerformOptions = opts.build.perform;
    let mut minion_diagnostics: Vec<Diagnostic> = Vec::new();
    let env0 = evaluate_env(game, doc, tinput, config, equipment, &popts);
    let set0 = resolve_skills(&cx, doc, equipment, &env0.player, &sopts);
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
            let set_o = resolve_skills(&cx, doc, eq_o, &eo.player, &so);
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
    popts.main_skill = set0.main().map(|s| main_skill_facts(cat, s));
    popts.skill_exposure = skill_exposure_sources(&env0, &set0);
    popts.skill_type_counts = Some(skill_type_counts(cat, &set0));
    let (minion_setups, setup_skill) = minion_setups_indexed(pack, game, cat, &env0, &set0, &mut minion_diagnostics);
    let main_minion = set0.main_skill.and_then(|m| setup_skill.iter().position(|&i| i == m));
    let minion_buffs = minion_skill_buffs(&cx, doc, &sopts, &env0, &set0, &minion_setups);
    let mut effects = collect_effects(&env0, cat, &set0, &buffs, &minion_buffs);
    (effects.exposure, effects.frost_bomb_exposure_cap) = exposure_facts(&env0, &set0);
    let reservations = reservation_entries(cat, &set0);
    let gem_requirements = set0.requirements.clone();
    let extra = shared.then(|| SharedExtra {
        facts: set0.skills.iter().map(|s| main_skill_facts(cat, s)).collect(),
        pre,
        setup_skill,
        main_group,
        main_enabled,
        skills: crate::fulldps::full_dps_skills_of(doc, &set0),
    });
    (Pass1Output { popts, effects, reservations, gem_requirements, minion_setups, main_minion, minion_diagnostics, has_paired_env }, extra)
}

/// Final-list position of every skill of `own` after [`SkillSet::with_paired_env`] with `other`
/// (`None` = replaced by the paired env's skills of its group).
// @spec CAP-06#6.1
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
// @spec CAP-08#5, CAP-08#6.3, CAP-08#6.4, CAP-08#6.7, CAP-07#6.5, CAP-09#6.2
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

/// The minion skills and buff lists of every summoning skill of the pass-1 skill set, in skill
/// order (`Build minion skills` at the start of `calcs.perform`, then the GlobalEffect split of
/// `buildActiveSkillModList`), for the `minionCurses` of the buff section. Skill-build
/// diagnostics are left to the main minion's pass-2 build.
// @spec CAP-07#6.5, CAP-08#6.1
fn minion_skill_buffs<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, set: &SkillSet<'_>, setups: &[MinionSetup]) -> Vec<MinionSkillBuffs<'a>> {
    let mut out = Vec::new();
    let mut next = setups.iter();
    let mut pending = next.next();
    for s in &set.skills {
        let Some(setup) = pending.filter(|st| st.group == s.group && st.skill_id == s.effect.id && s.minion.is_some()) else { continue };
        pending = next.next();
        let mut skills = create_minion_skills_for(cx, doc, opts, env, s, setup, &mut Vec::new());
        let buffs = skills.iter_mut().map(split_global_effects).collect();
        out.push(MinionSkillBuffs { skills, buffs });
    }
    out
}

/// [`MinionSetup`]s of every minion-summoning skill of the pass-1 skill set (skill order) and the
/// index of the main skill's (`env.minion = mainSkill.minion`). Unknown templates
/// (`minion.unknown_minion` / `minion.unknown_spectre`) and every actor diagnostic
/// (`minion.level_table_exhausted`, `minion.inheritance_unmodelled`) go to `diagnostics`.
// @spec CAP-07#5, CAP-07#6.4, CAP-07#6.7, CAP-07#8
pub fn minion_setups(pack: &Pack, game: &GameData, cat: &SkillCatalog, env: &Env<'_>, set: &SkillSet<'_>, diagnostics: &mut Vec<Diagnostic>) -> (Vec<MinionSetup>, Option<usize>) {
    let (setups, index) = minion_setups_indexed(pack, game, cat, env, set, diagnostics);
    let main = set.main_skill.and_then(|m| index.iter().position(|&i| i == m));
    (setups, main)
}

/// [`minion_setups`] with the skill-list index of each setup's summoning skill.
// @spec CAP-07#5, CAP-07#6.4, CAP-07#8
fn minion_setups_indexed(pack: &Pack, game: &GameData, cat: &SkillCatalog, env: &Env<'_>, set: &SkillSet<'_>, diagnostics: &mut Vec<Diagnostic>) -> (Vec<MinionSetup>, Vec<usize>) {
    let mut setups = Vec::new();
    let mut index = Vec::new();
    for (i, s) in set.skills.iter().enumerate() {
        match build_minion_setup(pack, game, cat, env, s) {
            Some(Ok(setup)) => {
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
