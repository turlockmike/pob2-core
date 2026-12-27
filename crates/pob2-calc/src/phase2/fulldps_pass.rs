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

/// The shared post-perform player [`Env`] of a [`FullDpsPerformGroup`] ([`replay_env`]).
/// `env.main_minion` is left `None`; each minion pass installs its own minion via `install_fast_minion`.
pub(crate) fn build_fulldps_group_env<'a>(
    game: &'a GameData,
    doc: &BuildDoc,
    config: &ConfigContext,
    tinput: &'a TreeInput,
    equipment: &'a EquipmentState,
    pass1: &Pass1Output,
    opts: &ReplayOpts<'_>,
) -> Env<'a> {
    replay_env(game, doc, config, tinput, equipment, pass1, opts, true, FullPathMinion::Absent)
}

/// The skill's damage over time stacks, itself or (as a totem) through its own mods.
pub(super) fn dot_can_stack(s: &ActiveSkill<'_>) -> bool {
    s.skill_flags.contains("DotCanStack") || (s.skill_flags.contains("totem") && s.skill_mod_db.flag(&QueryConfig::new(), &["DotCanStackAsTotems"]))
}

/// `(skill part, skill name)` of a pass's minion as its Full DPS row shows them:
/// "Skeletal Sniper: Gas Arrow" and "Gas Arrow".
pub(super) fn minion_labels(cat: &SkillCatalog, pass1: &Pass1Output, minion_skill: Option<&ActiveSkill<'_>>) -> (Option<String>, Option<String>) {
    let Some(setup) = pass1.main_minion.and_then(|i| pass1.minion_setups.get(i)) else {
        return (None, None);
    };
    let minion = &setup.actor.template.name;
    let skill = minion_skill.and_then(|s| cat.effect(&s.effect.id)).map(|e| e.name.clone());
    let part = skill.as_ref().map_or_else(|| minion.clone(), |s| format!("{minion}: {s}"));
    (Some(part), skill)
}

/// Hand a pass's minion to `env`; [`perform_minion_stages`] or `install_fast_minion` then builds it.
pub(super) fn set_minion_inputs(env: &mut Env<'_>, pass1: &Pass1Output) {
    env.main_minion = pass1.main_minion;
    env.minion_setups = pass1.minion_setups.clone();
    env.skill_effects = Some(pass1.effects.clone());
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
                    let dcs = dot_can_stack(&s);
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
        let mut set = resolve_pass2_skills(&cx, doc, equipment, &env.player, &sopts, bounds_storage.as_mut());
        if reuse_ailments {
            active_ailments.apply(&mut env.enemy, &mut env.output);
        } else {
            non_damaging_ailments(game, &env.player, &mut env.enemy, &mut env.output, &set);
        }
        let (p_out, dcs) = if run_poff {
            match set.main_skill {
                Some(i) => {
                    let s = &mut set.skills[i];
                    let dcs = dot_can_stack(s);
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
            let mut env = init_env_cached(init_cache, game, doc, tinput, config, equipment, &first_proj.popts, true, None, Some(&[]), None);
            apply_pass1(&mut env, &first_proj, false);
            let mut performed = record_perform(&mut env, &grp.plan, false);
            performed.freeze();
            Some(SweepPass2Cache {
                main_skill: None,
                minion_skill: None,
                ailments: CachedAilments::default(),
                minion_base: None,
                wither_separable: base_c.wither_separable && performed.wither_and_exposure_are_mods_only(),
                performed,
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
        let p1_post_state: Option<(ModDB<'static>, ModDB<'static>, Output)> = has_p1_key.then(|| {
            let from_scratch = ReplayOpts { init_cache: None, equip_reused: false, ..ReplayOpts::on_base(&grp.plan, init_cache, None) };
            let pe = build_fulldps_group_env(game, doc, config, eff_tin, eff_eq, &first_proj, &from_scratch);
            (pe.player, pe.enemy, pe.output)
        });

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
            let gopts = ReplayOpts { pure_add_nodes: Some(&[]), skip_perform: true, ..ReplayOpts::on_base(&grp.plan, init_cache, Some(grp_cache)) };
            let mut base_env = build_fulldps_group_env(game, doc, config, tinput, equipment, &proj, &gopts);
            set_minion_inputs(&mut base_env, &proj);

            let mut mb = if pf.has_minion {
                if minion_same && proj.effects.minion_buffs == base_p1.effects.minion_buffs && p1_player_fx_same {
                    pf.minion_base.clone()
                } else {
                    perform_minion_stages(&mut base_env);
                    cached_minion_base_of(&mut base_env)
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
                set_minion_inputs(&mut e, &proj);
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
                            perform_minion_stages(&mut env);
                        }
                    }
                    let mut bounds_storage = forced_attrs.map(GrantedAttrBounds::empty);
                    let mut set = resolve_pass2_skills(&cx, doc, eff_eq, &env.player, &sopts, bounds_storage.as_mut());
                    let cached_main_skill = set.main().map(CachedActiveSkill::from_active);
                    let dot_can_stack = set.main().is_some_and(dot_can_stack);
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
                    let (minion_skill_part, minion_skill_name) = minion_labels(cat, &proj, m_main_sk.as_ref());
                    drop(set);
                    if let Some(m) = mb.as_mut() {
                        m.set_off_reads_pools(has_il || probe_minion_off_reads_pools(&mut env, config, cat, m_main_sk.as_ref()));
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
