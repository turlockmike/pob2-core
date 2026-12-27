//! Which stages and reads the main skill's sweep outputs depend on.
//!
//! Runs once per snapshot. The result decides, for every later overlay, which stages may be
//! skipped ([`OffDefPlan`]), which cached results may be reused, and whether the overlay can
//! change an output at all. The snapshot verifies the plans bit for bit before using them.

use super::*;
use traced::{deals_no_damage, reads_pool_conditions, Stage, Stages, StageReads, TracedPerform, UntracedReads};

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

/// Reads of everything that runs after `perform` for the main skill.
struct SkillStages {
    skills: ReadTrace,
    ailments: ReadTrace,
    offence: ReadTrace,
    minion_skill: ReadTrace,
    /// The minion's offence, [`Self::minion_skill`] included.
    minion_offence: ReadTrace,
    untraced: UntracedReads,
    /// The main skill deals no damage of its own ([`deals_no_damage`]).
    no_damage: bool,
    has_minion: bool,
}

impl SkillStages {
    fn all(&self) -> ReadTrace {
        let mut t = self.skills.clone();
        for r in [&self.ailments, &self.offence, &self.minion_offence] {
            t.merge(r);
        }
        t
    }

    fn needs_action_speed(&self, trace: &ReadTrace) -> bool {
        !self.no_damage || trace.queried_all || trace.actor_stats.contains("ActionSpeedMod")
    }
}

/// Run Pass 2 once during [`crate::snapshot::BaseSnapshot::build`] with per-stage tracing and a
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
    let (mut env, init_read) = ReadTrace::scope(|| {
        let mut env = init_env(game, doc, tinput, config, equipment, &pass1.popts);
        apply_pass1(&mut env, pass1, true);
        env
    });
    let mut run = TracedPerform::run(&mut env, init_read, true);
    let sopts = skill_options(opts, weapon_set, config);
    let (stages, main_skill, minion_skill, ailments) = run_skill_stages(game, cat, doc, config, &sopts, equipment, &mut env, &mut run.minion_base);
    drop(env);

    // Backward dataflow from every output of the sweep.
    let mut read = run.before_attributes.with_minion.clone();
    for t in [&run.minion_attributes, &run.after_requirements.with_minion, &run.arcane_surge, &run.exposure, &run.minion_defence] {
        read.merge(t);
    }
    read.merge(run.reads_of(Stage::Str));
    read.merge(run.reads_of(Stage::DefenceCore));
    read.merge(&stages.all());
    let needed = run.close_with_defence_core(&mut read, stages.untraced);
    let action_speed = stages.needs_action_speed(&read);
    if action_speed {
        read.merge(&run.action_speed);
    }
    if run.flasks_observed_by(&read) {
        read.merge(&run.flasks);
        run.include_flasks();
    }

    let mut plan = run.plan(&needed, action_speed);
    plan.skip_prelude_slot_outputs = !read.queried_all && !run.prelude_stats.iter().any(|s| s != "ActionSpeedMod" && read.actor_stats.contains(s.as_str()));
    plan.skip_extra_def_outputs = !read.queried_all && !EXTRA_DEFENCE_STATS.iter().any(|s| read.actor_stats.contains(*s));
    let off_plan = offence_only_plan(&run, &stages, plan);

    let traces = MainReads::derive(&run, &stages, &needed, action_speed);
    run.performed.freeze();
    let p2_cache = SweepPass2Cache {
        main_skill,
        minion_skill,
        ailments,
        minion_base: run.minion_base,
        performed: run.performed,
        wither_separable: traces.wither_separable,
        pre_def_read: traces.pre_def,
        wither_read: traces.wither,
        exposure_read: traces.exposure,
        perform_read: traces.perform,
        off_perform_read: traces.off_perform,
        skill_build_read: traces.skill_build,
        ailments_read: traces.ailments,
    };
    OffDefAnalysis { plan, off_plan, read, def_read: traces.defence, poff_read: traces.offence, minion_read: traces.minion, p2_cache }
}

const EXTRA_DEFENCE_STATS: [&str; 11] = [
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

/// Skills, ailments, the main offence (without its display-only outputs) and the main minion's
/// offence on the post-perform `env`, each traced on its own.
#[allow(clippy::too_many_arguments)]
fn run_skill_stages<'a>(
    game: &'a GameData,
    cat: &'a SkillCatalog,
    doc: &'a BuildDoc,
    config: &ConfigContext,
    sopts: &SkillOptions,
    equipment: &'a EquipmentState,
    env: &mut Env<'a>,
    minion_base: &mut Option<CachedMinionBase>,
) -> (SkillStages, Option<CachedActiveSkill>, Option<CachedActiveSkill>, CachedAilments) {
    let cx = SkillContext { catalog: cat, game };
    let class_id = game.class_base(&env.tree.tree_version, &doc.character.class).map(|c| c.id);
    let mut bounds = GrantedAttrBounds::empty([env.output.num("Str"), env.output.num("Dex"), env.output.num("Int")]);
    let (mut set, skills) = ReadTrace::scope(|| resolve_pass2_skills(&cx, doc, equipment, &env.player, sopts, Some(&mut bounds)));
    let main_skill = set.main().map(CachedActiveSkill::from_active);

    let (cached_ailments, ailments) = ReadTrace::scope(|| {
        let player = &env.player;
        CachedAilments::capture(&mut env.enemy, &mut env.output, |en, out| {
            en.set_traced(true);
            non_damaging_ailments(game, player, en, out, &set);
            en.set_traced(false);
        })
    });
    let ((untraced, no_damage), offence) = ReadTrace::scope(|| {
        let untraced = UntracedReads::of_offence(env, cat, set.main());
        let no_damage = set.main_skill.is_none_or(|i| deals_no_damage(&offence_on_ex(env, config, cat, &mut set.skills[i], class_id, Output::default(), true).output));
        (untraced, no_damage)
    });

    let has_minion = env.minion.is_some();
    let (main_minion_skill, minion_skill) = ReadTrace::scope(|| match set.main() {
        Some(s) if has_minion => create_minion_main_skill(&cx, doc, sopts, env, s),
        _ => None,
    });
    let cached_minion_skill = main_minion_skill.as_ref().map(CachedActiveSkill::from_active);
    drop(set);
    if let Some(mb) = minion_base {
        mb.set_off_reads_pools(probe_minion_off_reads_pools(env, config, cat, main_minion_skill.as_ref()));
    }
    let ((), mut minion_offence) = ReadTrace::scope(|| {
        minion_offence_main_sweep(env, config, cat, main_minion_skill);
    });
    minion_offence.merge(&minion_skill);

    let stages = SkillStages { skills, ailments, offence, minion_skill, minion_offence, untraced, no_damage, has_minion };
    (stages, main_skill, cached_minion_skill, cached_ailments)
}

/// `plan` narrowed to what the player's and the minion's offence need. The player's defences
/// drop out together, once offence reads none of them.
fn offence_only_plan(run: &TracedPerform, stages: &SkillStages, plan: OffDefPlan) -> OffDefPlan {
    let mut t = stages.all();
    if stages.has_minion {
        t.merge(&run.minion_defence);
    }
    t.merge(&run.exposure);
    if !stages.no_damage {
        t.merge(&run.arcane_surge);
    }
    let mut action_speed = stages.needs_action_speed(&t);
    if action_speed {
        t.merge(&run.action_speed);
    }
    let needed = run.close(&mut t, stages.untraced);
    action_speed |= stages.needs_action_speed(&t);
    let skip_defence_core = needed.no_defence() && !t.queried_all && !reads_pool_conditions(&t);
    if !skip_defence_core {
        return OffDefPlan { skip_action_speed: !action_speed, ..plan };
    }
    let reads_arcane_surge = |t: &ReadTrace| t.queried_all || t.actor_conditions.contains("AffectedByArcaneSurge");
    let skip_arcane_surge = stages.no_damage && !reads_arcane_surge(&run.minion_defence) && !reads_arcane_surge(&stages.minion_offence);
    t.merge(&run.after_requirements.with_minion);
    if stages.has_minion {
        t.merge(&run.minion_attributes);
    }
    let attributes = run.close(&mut t, stages.untraced);
    OffDefPlan {
        skip_str_attrib: !attributes.has(Stage::Str),
        skip_dex_attrib: !attributes.has(Stage::Dex),
        skip_int_attrib: !attributes.has(Stage::Int),
        skip_attr_meta: !attributes.has(Stage::AttributeMeta),
        skip_defence_core,
        skip_arcane_surge,
        skip_action_speed: !action_speed,
        ..plan
    }
}

/// The closed traces that guard each output and each cache.
struct MainReads {
    wither_separable: bool,
    wither: ReadTrace,
    exposure: ReadTrace,
    /// Everything ahead of the defence stage (replay path C).
    pre_def: ReadTrace,
    /// All of `perform` that the full plan runs (replay path B).
    perform: ReadTrace,
    /// The part of `perform` that offence depends on.
    off_perform: ReadTrace,
    skill_build: ReadTrace,
    ailments: ReadTrace,
    defence: ReadTrace,
    offence: ReadTrace,
    minion: ReadTrace,
}

impl MainReads {
    fn derive(run: &TracedPerform, stages: &SkillStages, needed: &Stages, action_speed: bool) -> Self {
        let untraced = stages.untraced;
        let wither_in_defence = run.wither_read_by_defence(needed);
        let wither_separable = !wither_in_defence && run.performed.wither_and_exposure_are_mods_only();
        let wither = run.wither_read();
        let exposure = run.exposure_read();

        // With a cached minion the replay paths only run the player's stages.
        let player_only = run.minion_base.is_some();
        let of = |s: &StageReads| if player_only { s.player.clone() } else { s.with_minion.clone() };
        let before = of(&run.before_attributes);
        let after = of(&run.after_requirements);
        let after_replayed = if wither_separable && player_only { run.after_requirements_no_wither.clone() } else { after.clone() };
        let closed = |t: &ReadTrace, before: &ReadTrace| {
            let mut t = t.clone();
            run.close_before_requirements(&mut t, before);
            t
        };
        let after_closed = closed(&after, &before);

        let mut pre_def = closed(&after_replayed, &before);
        if !wither_separable {
            pre_def.merge(&exposure);
            pre_def.merge(&wither);
        }

        let mut offence = stages.skills.clone();
        offence.merge(&stages.offence);
        if stages.no_damage {
            run.close(&mut offence, untraced);
            run.close_to_start(&mut offence, &after_closed, &before);
        } else {
            for t in [&run.action_speed, &run.arcane_surge, &run.exposure, &stages.ailments] {
                offence.merge(t);
            }
            run.close(&mut offence, untraced);
            offence.merge(&after_closed);
        }

        let mut minion = ReadTrace::default();
        if stages.has_minion {
            for t in [&run.exposure, &run.minion_defence, &stages.skills, &stages.ailments, &stages.minion_offence] {
                minion.merge(t);
            }
            run.close(&mut minion, untraced);
            minion.merge(&run.minion_attributes);
            minion.merge(&closed(&run.after_requirements.with_minion, &run.before_attributes.with_minion));
        }

        let mut skill_build = stages.skills.clone();
        skill_build.merge(&stages.minion_skill);
        run.close(&mut skill_build, untraced);
        run.close_to_start(&mut skill_build, &after_closed, &before);

        let mut ailments = stages.skills.clone();
        ailments.merge(&stages.ailments);
        if run.performed.exposure.observed_by(&ailments) {
            ailments.merge(&run.exposure);
        }
        run.close(&mut ailments, untraced);
        run.close_to_start(&mut ailments, &after_closed, &before);

        let mut perform = before.clone();
        perform.merge(&after_replayed);
        perform.merge(&run.arcane_surge);
        if action_speed {
            perform.merge(&run.action_speed);
        }
        if !wither_separable {
            perform.merge(&run.exposure);
        }
        run.merge_stages(&mut perform, needed);

        let mut defence = perform.clone();
        if wither_in_defence {
            defence.merge(&wither);
        }
        run.add_flasks_if_read(&mut defence);

        let mut off_perform = stages.all();
        if stages.has_minion {
            off_perform.merge(&run.minion_defence);
        }
        run.close(&mut off_perform, untraced);
        if stages.needs_action_speed(&off_perform) {
            off_perform.merge(&run.action_speed);
        }
        if !stages.no_damage {
            off_perform.merge(&run.arcane_surge);
        }
        if !wither_separable {
            off_perform.merge(&run.exposure);
        }
        off_perform.merge(&after_replayed);
        off_perform.merge(&before);
        if stages.has_minion {
            off_perform.merge(&run.minion_attributes);
        }
        run.add_flasks_if_read(&mut off_perform);

        Self { wither_separable, wither, exposure, pre_def, perform, off_perform, skill_build, ailments, defence, offence, minion }
    }
}
