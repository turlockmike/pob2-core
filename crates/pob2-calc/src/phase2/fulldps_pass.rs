//! One Full DPS pass: several skills evaluated on a shared environment.

use super::*;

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
                    config_nearby_ally_set: config.nearby_ally_explicit,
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
