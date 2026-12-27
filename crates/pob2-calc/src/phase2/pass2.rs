//! Pass 2: offence and defence, and the cached versions that node sweeps reuse.

use super::*;

/// Own-layer skill stats pass 2 reads from every skill of its list ([`non_damaging_ailments`]);
/// every other pass-2 read of the list is of the main skill.
pub(super) const PASS2_LIST_STATS: [&str; 2] = ["ChillMax", "ShockMax"];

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

/// The skills pass 2 evaluates over the final player ModDB, with their global effects split off.
/// `bounds` collects the attribute thresholds that item-granted skill levels depend on.
pub(super) fn resolve_pass2_skills<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, equipment: &EquipmentState, player: &'a ModDB<'static>, sopts: &SkillOptions, bounds: Option<&mut GrantedAttrBounds>) -> SkillSet<'a> {
    let mut set = resolve_skills_sweep(cx, doc, equipment, player, sopts, SkillScope::MainAnd(&PASS2_LIST_STATS), bounds);
    for s in set.skills.iter_mut() {
        split_global_effects(s);
    }
    set
}

/// The enemy is Chilled by configuration or by a player modifier.
fn enemy_may_be_chilled(env: &Env<'_>) -> bool {
    env.enemy.flag(&env.qe(), &["Condition:Chilled"]) || env.sum(ModKind::Base, &["ChillOverride"]) > 0.0
}

/// The ailment step ahead of the EHP estimate, which reads how much a Chill slows the enemy's
/// attacks. The later call skips ailments that are already applied.
fn chill_enemy(cx: &SkillContext<'_>, doc: &BuildDoc, equipment: &EquipmentState, env: &mut Env<'_>, sopts: &SkillOptions) {
    let mut set = resolve_skills_scoped(cx, doc, equipment, &env.player, sopts, SkillScope::MainAnd(&PASS2_LIST_STATS));
    for s in set.skills.iter_mut() {
        split_global_effects(s);
    }
    non_damaging_ailments(cx.game, &env.player, &mut env.enemy, &mut env.output, &set);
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
    set_support_gem_colours(&mut env.player, &gem_requirements);
    env.skill_requirements = gem_requirements;
    env.minion_setups = minion_setups;
    env.main_minion = main_minion;
    perform(&mut env);
    // Stage 20: `calcs.buildDefenceEstimations(env, env.player)` unless `skipEHP`.
    if !opts.build.skip_ehp {
        if enemy_may_be_chilled(&env) {
            chill_enemy(&cx, doc, equipment, &mut env, &sopts);
        }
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

/// Which parts of a pass to evaluate, and which cached results to start from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PassReuse {
    /// Evaluate the player's offence (else the cached output stands).
    pub run_poff: bool,
    /// Evaluate the minion (else the cached output stands).
    pub run_minion: bool,
    /// Cached built skills.
    pub skills: bool,
    /// Cached ailment writes.
    pub ailments: bool,
    /// Cached minion `ModDB`.
    pub minion: bool,
    /// Cached pools of that minion.
    pub minion_pools: bool,
    /// Cached action speed of that minion.
    pub minion_action_speed: bool,
}

/// Per-eval execution options for [`run_pass2_sweep`].
pub(crate) struct SweepRunOpts<'a> {
    /// How to get to the post-perform env.
    pub replay: ReplayOpts<'a>,
    pub skip_minion_defence: bool,
    pub attr_base: Option<[f64; 3]>,
    pub reuse: PassReuse,
    pub base_offence: &'a Output,
    pub base_minion: Option<&'a Output>,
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
    let plan = ropts.replay.plan;
    let cache = ropts.replay.p2_cache;
    let fast_minion: Option<&CachedMinionBase> = cache.and_then(|c| c.minion_base.as_ref()).filter(|_| ropts.reuse.run_minion && ropts.reuse.minion);
    let fast_minion_setup: Option<&MinionSetup> = fast_minion.and_then(|mb| pass1.minion_setups.get(mb.setup_idx));

    // The replay paths run neither the EHP estimate nor a live minion.
    let replay_allowed = opts.build.skip_ehp && (!ropts.reuse.run_minion || fast_minion.is_some());
    let live_minion = FullPathMinion::Present { main: ropts.reuse.run_minion && fast_minion.is_none(), skip_defence: ropts.skip_minion_defence };
    let mut env = replay_env(game, doc, config, tinput, equipment, &pass1, &ropts.replay, replay_allowed, live_minion);
    if let (Some(mb), Some(setup)) = (fast_minion, fast_minion_setup) {
        let added = ropts.replay.pure_add_nodes.filter(|_| ropts.replay.equip_reused);
        install_fast_minion_ex(&mut env, setup, mb, ropts.reuse.minion_pools, ropts.reuse.minion_action_speed, added);
    }
    let mut ailments_applied = false;
    if !opts.build.skip_ehp {
        if enemy_may_be_chilled(&env) {
            match cache.filter(|_| ropts.reuse.skills && ropts.reuse.ailments) {
                Some(cache) => cache.ailments.apply(&mut env.enemy, &mut env.output),
                None => chill_enemy(&cx, doc, equipment, &mut env, &sopts),
            }
            ailments_applied = true;
        }
        crate::ehp::build_defence_estimations(&mut env, config);
    }
    if !ropts.reuse.run_poff && !ropts.reuse.run_minion {
        return SweepOutputs {
            player: std::mem::take(&mut env.output),
            offence: ropts.base_offence.clone(),
            minion: ropts.base_minion.cloned(),
        };
    }

    // Fast path: reuse cached Pass-2 `ActiveSkill`s and `non_damaging_ailments` delta when inert.
    if ropts.reuse.skills && ropts.reuse.ailments {
        if let Some(cache) = cache {
            if !ailments_applied {
                cache.ailments.apply(&mut env.enemy, &mut env.output);
            }
            let off_out = if ropts.reuse.run_poff {
                let inst = cache.main_skill.as_ref().and_then(|cs| {
                    if plan.skip_offence_display {
                        cs.instantiate_for_offence(cat, Some(&env.player))
                    } else {
                        cs.instantiate(cat, Some(&env.player))
                    }
                });
                match inst {
                    Some(mut s) => {
                        let mut off = offence_on_ex(&env, config, cat, &mut s, class_id, Output::default(), plan.skip_offence_display);
                        if s.group > 0 && !plan.skip_offence_display {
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
            let minion = if ropts.reuse.run_minion {
                let setup_ref = fast_minion_setup.or_else(|| env.minion.as_ref().and_then(|st| pass1.minion_setups.get(st.setup)));
                crate::minions::minion_offence_main_sweep_cached(&mut env, config, cat, cache.minion_skill.as_ref(), setup_ref)
            } else {
                ropts.base_minion.cloned()
            };
            return SweepOutputs { player: std::mem::take(&mut env.output), offence: off_out, minion };
        }
    }

    // Slow path needs `env.minion_setups` for `create_minion_main_skill` / `with_minion_env`.
    if ropts.reuse.run_minion && env.minion_setups.is_empty() && !pass1.minion_setups.is_empty() {
        env.minion_setups = pass1.minion_setups.clone();
    }

    let mut bounds_storage = ropts.attr_base.map(GrantedAttrBounds::empty);
    let mut set = resolve_pass2_skills(&cx, doc, equipment, &env.player, &sopts, bounds_storage.as_mut());
    non_damaging_ailments(game, &env.player, &mut env.enemy, &mut env.output, &set);
    let off_out = if ropts.reuse.run_poff {
        match set.main_skill {
            Some(i) => {
                let s = &mut set.skills[i];
                let mut off = offence_on_ex(&env, config, cat, s, class_id, Output::default(), plan.skip_offence_display);
                if s.group > 0 && !plan.skip_offence_display {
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
    let minion = if ropts.reuse.run_minion {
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
    let mut env = match init_cache {
        Some(ic) => init_env_cached(ic, game, doc, tinput, config, equipment, &pass1.popts, true, None, Some(&[]), None),
        None => init_env(game, doc, tinput, config, equipment, &pass1.popts),
    };
    apply_pass1(&mut env, pass1, true);
    let mut performed = record_perform(&mut env, plan, true);
    let mut minion_base = cached_minion_base_of(&mut env);
    if let Some(mb) = minion_base.as_mut() {
        mb.extra_aura_read.merge(eq_read);
    }

    let mut bounds_storage = forced_attrs.map(GrantedAttrBounds::empty);
    let (mut set, tr_skill_build) = ReadTrace::scope(|| resolve_pass2_skills(&cx, doc, equipment, &env.player, &sopts, bounds_storage.as_mut()));
    let cached_main_skill = set.main().map(CachedActiveSkill::from_active);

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
        mb.set_off_reads_pools(probe_minion_off_reads_pools(&mut env, config, cat, main_minion_skill.as_ref()));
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

    performed.freeze();
    let cache = SweepPass2Cache {
        main_skill: cached_main_skill,
        minion_skill: cached_minion_skill,
        ailments: cached_ailments,
        minion_base,
        performed,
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
