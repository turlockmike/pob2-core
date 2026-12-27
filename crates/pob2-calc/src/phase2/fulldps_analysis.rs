//! Which stages and reads the passes of one Full DPS group depend on.
//!
//! The Full DPS counterpart of [`super::offdef_analysis`]: `perform` runs once for the group
//! (without a minion), then every pass's skills, ailments, offence and minion run on top of it.
//! Each pass is checked bit for bit against its full evaluation before a sweep may use it.

use super::*;
use traced::{deals_no_damage, reads_pool_conditions, Stage, Stages, TracedPerform, UntracedReads};

/// One member passed into [`analyze_fulldps_group`].
pub(crate) struct FullDpsGroupMember<'a> {
    pub skill: &'a crate::fulldps::FullDpsSkill,
    pub popts: Phase2Options,
    pub pass1: &'a Pass1Output,
    pub base_pass: &'a crate::fulldps::Pass,
    pub p1_read: &'a ReadTrace,
}

/// Inputs shared by every pass of a group.
struct GroupInputs<'a> {
    game: &'a GameData,
    cat: &'a SkillCatalog,
    doc: &'a BuildDoc,
    config: &'a ConfigContext,
    ws: u8,
    group_idx: usize,
    tinput: &'a TreeInput,
    equipment: &'a EquipmentState,
    init_cache: &'a InitEnvCache,
    eq_read: &'a ReadTrace,
    attr_base: Option<[f64; 3]>,
}

/// What the group's `perform` has to provide, collected over its passes.
#[derive(Default)]
struct GroupTail {
    /// Reads of every pass after `perform`.
    reads: ReadTrace,
    untraced: UntracedReads,
    any_damage: bool,
    minion_reads_arcane_surge: bool,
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
    let g = GroupInputs { game, cat, doc, config, ws, group_idx, tinput, equipment, init_cache, eq_read, attr_base };
    let first_pass1 = members[0].pass1;
    let (mut env, init_read) = ReadTrace::scope(|| {
        let mut env = init_env(game, doc, tinput, config, equipment, &first_pass1.popts);
        apply_pass1(&mut env, first_pass1, false);
        env
    });
    let run = TracedPerform::run(&mut env, init_read, false);

    let mut tail = GroupTail::default();
    let mut group_read = ReadTrace::default();
    let mut passes: Vec<FullDpsPassFast> = Vec::with_capacity(members.len());
    for mem in members {
        let pass = analyze_pass(&g, &run, &mut env, mem, &mut tail);
        group_read.merge(&pass.p2_read);
        passes.push(pass);
    }
    drop(env);

    let (plan, off_plan, p2_cache) = plan_group(run, tail, eq_read);
    let off_plan_ok = verify_passes(&g, members, &mut passes, &plan, &off_plan, &p2_cache);
    let group = FullDpsPerformGroup { ws, plan, off_plan: if off_plan_ok { off_plan } else { plan }, p2_cache: Some(p2_cache), group_read };
    (group, passes)
}

/// Trace one pass on top of the group's post-perform state and close its reads. What it needs
/// from `perform` is added to `tail`.
fn analyze_pass<'a>(g: &GroupInputs<'a>, run: &TracedPerform, env: &mut Env<'a>, mem: &FullDpsGroupMember<'_>, tail: &mut GroupTail) -> FullDpsPassFast {
    let GroupInputs { game, cat, doc, config, equipment, eq_read, .. } = *g;
    let cx = SkillContext { catalog: cat, game };
    let class_id = game.class_base(&g.tinput.tree_version, &doc.character.class).map(|c| c.id);
    let sopts = skill_options(&mem.popts, g.ws, config);
    let has_minion = mem.pass1.main_minion.is_some();
    run.performed.restore(env);
    env.minion = None;
    set_minion_inputs(env, mem.pass1);

    let mut minion_perform = ReadTrace::default();
    let mut minion_base = None;
    if has_minion {
        ((), minion_perform) = ReadTrace::scope(|| perform_minion_stages(env));
        minion_base = cached_minion_base_of(env);
    }
    if let Some(mb) = &mut minion_base {
        mb.extra_aura_read.merge(eq_read);
    }

    let mut bounds = g.attr_base.map(GrantedAttrBounds::empty);
    let (mut set, skills) = ReadTrace::scope(|| resolve_pass2_skills(&cx, doc, equipment, &env.player, &sopts, bounds.as_mut()));
    let main_skill = set.main().map(CachedActiveSkill::from_active);
    let dot_can_stack = set.main().is_some_and(dot_can_stack);
    let (cached_ailments, ailments) = ReadTrace::scope(|| {
        let player = &env.player;
        CachedAilments::capture(&mut env.enemy, &mut env.output, |en, out| non_damaging_ailments(game, player, en, out, &set))
    });
    let ((untraced, base_player_out), offence) = ReadTrace::scope(|| {
        let untraced = UntracedReads::of_offence(env, cat, set.main());
        let out = set.main_skill.map_or_else(Output::default, |i| offence_on_ex(env, config, cat, &mut set.skills[i], class_id, Output::default(), true).output);
        (untraced, out)
    });
    let poff_short = deals_no_damage(&base_player_out);

    let ((m_main, m_il), minion_skills) = ReadTrace::scope(|| match set.main() {
        Some(s) if env.minion.is_some() => create_minion_sweep_skills(&cx, doc, &sopts, env, s),
        _ => (None, None),
    });
    drop(set);
    let has_il = m_il.is_some();
    let minion_skill = m_main.as_ref().map(CachedActiveSkill::from_active);
    let il_skill = m_il.as_ref().map(CachedActiveSkill::from_active);
    let (minion_skill_part, minion_skill_name) = minion_labels(cat, mem.pass1, m_main.as_ref());
    let minion_template_id = mem.pass1.main_minion_setup().map(|s| s.actor.template.id.clone());

    let mut minion_inner_read = ReadTrace::default();
    if let Some(mb) = &mut minion_base {
        let (reads_pools, inner) = probe_minion_inner_off_trace(env, config, cat, m_main.as_ref(), m_il.as_ref());
        mb.set_off_reads_pools(reads_pools);
        minion_inner_read = inner;
        minion_inner_read.merge(&mb.minion_self_read);
        minion_inner_read.merge(&mb.asm_read);
    } else if has_minion {
        minion_inner_read.queried_all = true;
    }
    let (base_minion_out, minion_offence) = ReadTrace::scope(|| minion_offence_fulldps_sweep(env, config, cat, m_main, m_il));

    let pass_reads: &[&ReadTrace] = if has_minion { &[&skills, &ailments, &offence, &minion_perform, &minion_skills, &minion_offence] } else { &[&skills, &ailments, &offence] };
    for t in pass_reads {
        tail.reads.merge(t);
    }
    tail.untraced.merge(untraced);
    tail.any_damage |= !poff_short;
    tail.minion_reads_arcane_surge |= has_minion && [&minion_perform, &minion_offence].iter().any(|t| t.queried_all || t.actor_conditions.contains("AffectedByArcaneSurge"));

    // Per-pass closed minimal traces: unlike the main skill's, no player defence is forced in.
    let before = &run.before_attributes.player;
    let mut after_closed = run.after_requirements.player.clone();
    run.close_before_requirements(&mut after_closed, before);

    let mut poff_read = skills.clone();
    poff_read.merge(&offence);
    if poff_short {
        run.close(&mut poff_read, untraced);
        run.close_to_start(&mut poff_read, &after_closed, before);
    } else {
        for t in [&run.action_speed, &run.arcane_surge, &run.exposure, &ailments] {
            poff_read.merge(t);
        }
        run.close(&mut poff_read, untraced);
        poff_read.merge(&after_closed);
    }
    run.add_flasks_if_read(&mut poff_read);
    poff_read.merge(eq_read);

    let mut minion_read = ReadTrace::default();
    if has_minion {
        for t in [&run.exposure, &minion_perform, &skills, &ailments, &minion_skills, &minion_offence] {
            minion_read.merge(t);
        }
        run.close(&mut minion_read, UntracedReads::default());
        minion_read.merge(&after_closed);
        if let Some(mb) = &minion_base {
            minion_read.merge(&mb.extra_aura_read);
        }
        run.add_flasks_if_read(&mut minion_read);
        minion_read.merge(eq_read);
        if mem.skill.effect_name == "Absolution" {
            // `eval_fulldps_pass_on_env` reads it outside of any trace.
            for t in [&mut minion_read, &mut poff_read] {
                t.actor_conditions.insert("AbsolutionSkillDamageCountedOnce".into());
            }
        }
    }

    let mut skill_build_read = skills.clone();
    skill_build_read.merge(&minion_skills);
    run.close(&mut skill_build_read, UntracedReads::default());
    run.close_to_start(&mut skill_build_read, &after_closed, before);
    skill_build_read.merge(eq_read);

    let mut ailments_read = skills;
    ailments_read.merge(&ailments);
    if run.performed.exposure.observed_by(&ailments_read) {
        ailments_read.merge(&run.exposure);
    }
    run.close(&mut ailments_read, UntracedReads::default());
    run.close_to_start(&mut ailments_read, &after_closed, before);
    ailments_read.merge(eq_read);

    let mut p2_read = poff_read.clone();
    p2_read.merge(&minion_read);
    let mut read = p2_read.clone();
    read.merge(mem.p1_read);

    FullDpsPassFast {
        group_idx: g.group_idx,
        ws: g.ws,
        has_minion,
        has_il,
        poff_short,
        minion_skill_part,
        minion_skill_name,
        dot_can_stack,
        main_skill,
        minion_skill,
        il_skill,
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
    }
}

/// The group's safe plan, its offence-only plan and the shared replay cache.
fn plan_group(run: TracedPerform, tail: GroupTail, eq_read: &ReadTrace) -> (OffDefPlan, OffDefPlan, SweepPass2Cache) {
    let mut reads = tail.reads;
    reads.merge(&run.exposure);
    if tail.any_damage {
        reads.merge(&run.arcane_surge);
    }
    let needs_action_speed = |t: &ReadTrace| tail.any_damage || t.queried_all || t.actor_stats.contains("ActionSpeedMod");
    let mut action_speed = needs_action_speed(&reads);
    if action_speed {
        reads.merge(&run.action_speed);
    }
    let offence_stages = run.close(&mut reads, tail.untraced);
    action_speed |= needs_action_speed(&reads);
    let skip_defence_core = offence_stages.no_defence() && !reads.queried_all && !reads_pool_conditions(&reads);
    let skip_arcane_surge = skip_defence_core && !tail.any_damage && !tail.minion_reads_arcane_surge;

    // The stages after the requirements always run, so the stages ahead of them that they read do too.
    reads.merge(&run.after_requirements.player);
    let early_stages = run.close(&mut reads, UntracedReads::default());
    let needed: Stages = offence_stages.with(&early_stages, &Stage::BEFORE_REQUIREMENTS);

    let plan = run.plan(&needed, action_speed);
    let off_plan = OffDefPlan { skip_str_attrib: skip_defence_core && !needed.has(Stage::Str), skip_defence_core, skip_arcane_surge, ..plan };

    let wither_separable = run.performed.wither_and_exposure_are_mods_only() && !run.wither_read_by_defence(&needed);
    let wither_read = run.wither_read();
    let exposure_read = run.exposure_read();
    let before = &run.before_attributes.player;
    let after = if wither_separable { &run.after_requirements_no_wither } else { &run.after_requirements.player };
    let mut pre_def_read = after.clone();
    run.close_before_requirements(&mut pre_def_read, before);
    let mut off_perform_read = before.clone();
    off_perform_read.merge(after);
    if !wither_separable {
        pre_def_read.merge(&exposure_read);
        pre_def_read.merge(&wither_read);
        off_perform_read.merge(&run.exposure);
    }
    if action_speed {
        off_perform_read.merge(&run.action_speed);
    }
    if !skip_arcane_surge {
        off_perform_read.merge(&run.arcane_surge);
    }
    run.merge_stages(&mut off_perform_read, &needed);
    run.add_flasks_if_read(&mut off_perform_read);
    pre_def_read.merge(eq_read);
    off_perform_read.merge(eq_read);
    let mut perform_read = off_perform_read.clone();
    perform_read.merge(run.reads_of(Stage::DefenceCore));
    perform_read.merge(run.reads_of(Stage::Str));

    let mut performed = run.performed;
    performed.freeze();
    let p2_cache = SweepPass2Cache {
        main_skill: None,
        minion_skill: None,
        ailments: CachedAilments::default(),
        minion_base: None,
        performed,
        wither_separable,
        wither_read,
        exposure_read,
        pre_def_read,
        perform_read,
        off_perform_read,
        skill_build_read: ReadTrace::default(),
        ailments_read: ReadTrace::default(),
    };
    (plan, off_plan, p2_cache)
}

/// Replay every pass through each path of [`replay_env`] and mark those that give the bits of
/// their full evaluation. Returns whether `off_plan` held for all of them; a pass that only holds
/// under `plan` is still usable with that.
fn verify_passes(g: &GroupInputs<'_>, members: &[FullDpsGroupMember<'_>], passes: &mut [FullDpsPassFast], plan: &OffDefPlan, off_plan: &OffDefPlan, cache: &SweepPass2Cache) -> bool {
    let holds = |mem: &FullDpsGroupMember<'_>, pf: &FullDpsPassFast, opts: ReplayOpts<'_>| {
        let mut env = build_fulldps_group_env(g.game, g.doc, g.config, g.tinput, g.equipment, mem.pass1, &opts);
        let fast_minion = pf.minion_base.is_some();
        eval_fulldps_pass_on_env(
            &mut env, g.game, g.cat, g.doc, &mem.popts, g.config, g.ws, g.equipment, mem.pass1, mem.skill, pf, None, PassReuse { run_poff: true, run_minion: pf.has_minion, skills: true, ailments: true, minion: fast_minion, minion_pools: true, minion_action_speed: true }, opts.pure_add_nodes, g.attr_base,
        )
        .is_some_and(|got| crate::fulldps::passes_bit_exact(&got, mem.base_pass))
    };
    let replays_hold = |mem: &FullDpsGroupMember<'_>, pf: &FullDpsPassFast, plan: &OffDefPlan| {
        let base = ReplayOpts::on_base(plan, g.init_cache, Some(cache));
        holds(mem, pf, ReplayOpts { skip_perform: true, pure_add_nodes: Some(&[]), ..base })
            && holds(mem, pf, ReplayOpts { skip_perform: true, ..base })
            && holds(mem, pf, ReplayOpts { skip_pre_def: true, ..base })
    };
    let mut off_plan_ok = true;
    for (mem, pf) in members.iter().zip(passes) {
        if pf.has_minion && pf.minion_base.is_none() {
            continue;
        }
        if replays_hold(mem, pf, off_plan) && holds(mem, pf, ReplayOpts::on_base(off_plan, g.init_cache, None)) {
            pf.verified = true;
        } else {
            off_plan_ok = false;
            pf.verified = replays_hold(mem, pf, plan);
        }
    }
    off_plan_ok
}
