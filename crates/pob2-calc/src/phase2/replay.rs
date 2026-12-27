//! Recording one `perform` run and replaying it.
//!
//! A sweep evaluates the same build hundreds of times with small overlays. [`Performed`] keeps
//! what one full `perform` left behind (its end state, plus an [`EnvDelta`] per stage) and
//! [`replay_env`] builds the post-perform [`Env`] of an overlay from the cheapest part of it
//! that the caller has proven to be unaffected:
//!
//! | path | condition | work |
//! |---|---|---|
//! | A | overlay only adds order-invariant mods, `perform` inert | copy the end state, append the mods |
//! | B | `perform` inert (`skip_perform`) | `init_env`, replay the whole delta |
//! | C | stages ahead of defence inert (`skip_pre_def`) | `init_env`, replay two deltas, run defence |
//! | full | anything else | `init_env`, `perform_plan` |
//!
//! Which reads each path depends on is worked out in [`super::traced`].

use super::*;

/// End state and per-stage writes of one `perform` run.
#[derive(Debug, Clone, Default)]
pub(crate) struct Performed {
    player: ModDB<'static>,
    enemy: ModDB<'static>,
    output: Output,
    /// The enemy ahead of the Wither and Exposure stages.
    enemy_before_wither: ModDB<'static>,
    before_attributes: EnvDelta,
    pub(super) after_requirements: EnvDelta,
    wither: EnvDelta,
    pub(super) exposure: EnvDelta,
    all_player: EnvDelta,
    /// [`Self::all_player`] without the mods of the Wither and Exposure stages.
    all_player_but_wither_exposure: EnvDelta,
}

impl Performed {
    /// Wither and Exposure wrote nothing but mods, so they can be replayed or re-run on their own.
    pub(super) fn wither_and_exposure_are_mods_only(&self) -> bool {
        [&self.wither, &self.exposure]
            .iter()
            .all(|d| d.player_conds.is_empty() && d.player_mults.is_empty() && d.player_stats.is_empty() && d.output_vals.is_empty())
    }

    /// `true` when `trace` could have observed the Wither stage.
    pub(super) fn wither_observed_by(&self, trace: &ReadTrace) -> bool {
        self.wither.observed_by(trace)
    }

    /// Put `env` into the recorded end state.
    pub(super) fn restore(&self, env: &mut Env<'_>) {
        env.player = traced_clone(&self.player);
        env.enemy = traced_clone(&self.enemy);
        env.output = self.output.clone();
    }

    /// Seal the ModDBs once nothing writes to them any more, which makes their clones cheap.
    pub(super) fn freeze(&mut self) {
        self.player.freeze();
        self.enemy.freeze();
        self.enemy_before_wither.freeze();
    }
}

fn traced_clone(db: &ModDB<'static>) -> ModDB<'static> {
    let mut db = db.clone();
    db.set_traced(true);
    db
}

fn untraced_clone(db: &ModDB<'static>) -> ModDB<'static> {
    let mut db = db.clone();
    db.set_traced(false);
    db
}

/// Cached Pass-2 resolved skills, ailment writes, base minion state and the recorded `perform`,
/// built once per snapshot (and per cached granted-skill level tuple). Each `*_read` trace guards
/// the reuse of one part: an overlay that cannot change those reads leaves the part valid.
#[derive(Debug, Clone)]
pub(crate) struct SweepPass2Cache {
    pub main_skill: Option<CachedActiveSkill>,
    pub minion_skill: Option<CachedActiveSkill>,
    pub ailments: CachedAilments,
    pub minion_base: Option<CachedMinionBase>,
    pub performed: Performed,
    /// Wither and Exposure can be re-run on their own ([`ReplayOpts::run_wither`]).
    pub wither_separable: bool,
    pub wither_read: ReadTrace,
    pub exposure_read: ReadTrace,
    /// Guards replay path C.
    pub pre_def_read: ReadTrace,
    /// Guards replay paths A and B.
    pub perform_read: ReadTrace,
    /// [`Self::perform_read`] for offence-only evaluations.
    pub off_perform_read: ReadTrace,
    pub skill_build_read: ReadTrace,
    pub ailments_read: ReadTrace,
}

/// Takes the snapshots of a `perform` run; call its methods in stage order.
pub(super) struct PerformRecorder {
    start: EnvSnap,
    /// Taken where the current stage began.
    stage: Option<EnvSnap>,
    before_attributes: EnvDelta,
    after_requirements: EnvDelta,
    enemy_before_wither: Option<ModDB<'static>>,
    wither: EnvDelta,
    exposure: EnvDelta,
    stage_counts: BTreeMap<String, usize>,
    wither_range: [BTreeMap<String, usize>; 2],
    exposure_range: [BTreeMap<String, usize>; 2],
}

impl PerformRecorder {
    /// `env` is initialised and no stage has run.
    pub(super) fn start(env: &mut Env<'_>) -> Self {
        Self {
            start: EnvDelta::snap(env),
            stage: None,
            before_attributes: EnvDelta::default(),
            after_requirements: EnvDelta::default(),
            enemy_before_wither: None,
            wither: EnvDelta::default(),
            exposure: EnvDelta::default(),
            stage_counts: BTreeMap::new(),
            wither_range: Default::default(),
            exposure_range: Default::default(),
        }
    }

    pub(super) fn attributes_start(&mut self, env: &mut Env<'_>) {
        self.before_attributes = EnvDelta::finish(env, &self.start);
    }

    pub(super) fn after_requirements_start(&mut self, env: &mut Env<'_>) {
        self.stage = Some(EnvDelta::snap(env));
    }

    pub(super) fn wither_start(&mut self, env: &mut Env<'_>) {
        self.after_requirements = self.stage_delta(env);
        self.enemy_before_wither = Some(untraced_clone(&env.enemy));
        self.stage = Some(EnvDelta::snap(env));
        self.stage_counts = EnvDelta::player_mod_counts(env);
    }

    pub(super) fn wither_done(&mut self, env: &mut Env<'_>) {
        self.wither_range = [std::mem::take(&mut self.stage_counts), EnvDelta::player_mod_counts(env)];
        self.wither = self.stage_delta(env);
    }

    pub(super) fn exposure_start(&mut self, env: &mut Env<'_>) {
        self.stage = Some(EnvDelta::snap(env));
        self.stage_counts = EnvDelta::player_mod_counts(env);
    }

    pub(super) fn exposure_done(&mut self, env: &mut Env<'_>) {
        self.exposure_range = [std::mem::take(&mut self.stage_counts), EnvDelta::player_mod_counts(env)];
        self.exposure = self.stage_delta(env);
    }

    fn stage_delta(&self, env: &mut Env<'_>) -> EnvDelta {
        EnvDelta::finish(env, self.stage.as_ref().expect("a stage has started"))
    }

    /// Every stage has run.
    pub(super) fn finish(self, env: &mut Env<'_>) -> Performed {
        let [w_lo, w_hi] = &self.wither_range;
        let [e_lo, e_hi] = &self.exposure_range;
        Performed {
            all_player: EnvDelta::finish(env, &self.start),
            all_player_but_wither_exposure: EnvDelta::finish_excluding(env, &self.start, &[(w_lo, w_hi), (e_lo, e_hi)]),
            player: untraced_clone(&env.player),
            enemy: untraced_clone(&env.enemy),
            output: env.output.clone(),
            enemy_before_wither: self.enemy_before_wither.expect("wither_start ran"),
            before_attributes: self.before_attributes,
            after_requirements: self.after_requirements,
            wither: self.wither,
            exposure: self.exposure,
        }
    }
}

/// Give a fresh `env` the results of Pass 1. The minion stays out of `perform` unless `minions`.
pub(super) fn apply_pass1(env: &mut Env<'_>, pass1: &Pass1Output, minions: bool) {
    env.skill_effects = Some(pass1.effects.clone());
    env.skill_reservations = pass1.reservations.clone();
    set_support_gem_colours(&mut env.player, &pass1.gem_requirements);
    env.skill_requirements = pass1.gem_requirements.clone();
    if minions {
        env.minion_setups = pass1.minion_setups.clone();
        env.main_minion = pass1.main_minion;
    }
}

/// Run every minion stage of `perform` on an `env` whose player stages are done (its
/// `main_minion`, `minion_setups` and `skill_effects` are set).
pub(super) fn perform_minion_stages(env: &mut Env<'_>) {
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

/// [`build_cached_minion_base`] over the effects held by `env`.
pub(super) fn cached_minion_base_of(env: &mut Env<'_>) -> Option<CachedMinionBase> {
    let fx = env.skill_effects.take();
    let base = build_cached_minion_base(env, fx.as_ref());
    env.skill_effects = fx;
    base
}

/// Run `perform` over the stages `plan` keeps and record it. `minions` also runs the minion's
/// stages; without it the caller adds minions per pass ([`perform_minion_stages`]).
pub(super) fn record_perform(env: &mut Env<'_>, plan: &OffDefPlan, minions: bool) -> Performed {
    let mut rec = PerformRecorder::start(env);
    if minions {
        perform_before_attribs(env);
    } else {
        perform_before_attribs_core1_pre_minion(env);
        perform_before_attribs_core1_post_minion(env);
        perform_before_attribs_enemy_player(env);
        perform_before_attribs_core2(env);
        perform_before_attribs_flasks(env);
        perform_before_attribs_tail(env);
    }
    rec.attributes_start(env);
    attribs_bonuses_scoped(env, !plan.skip_str_attrib, !plan.skip_dex_attrib, !plan.skip_int_attrib, !plan.skip_attr_meta);
    if !plan.skip_buff_radii {
        buff_radii(env);
    }
    if minions {
        crate::minions::perform_after_attribs(env);
    }
    if !plan.skip_requirements {
        requirements(env);
    }
    rec.after_requirements_start(env);
    let effects = perform_after_requirements_player1_no_wither(env);
    if minions {
        crate::minions::perform_after_buffs(env, effects.as_ref());
    }
    perform_after_requirements_player2_no_wither(env);
    rec.wither_start(env);
    if let Some(fx) = &effects {
        crate::buffs::apply_effects_wither(env, fx);
    }
    misc_buffs_wither(env);
    rec.wither_done(env);
    if minions {
        crate::minions::perform_after_misc(env);
        crate::minions::perform_pools(env);
    }
    perform_defence_core_plan(env, plan);
    rec.exposure_start(env);
    if let Some(fx) = &effects {
        crate::buffs::apply_exposure(env, &fx.exposure, fx.frost_bomb_exposure_cap);
    }
    env.skill_effects = effects;
    rec.exposure_done(env);
    if minions {
        crate::minions::perform_defence_offence_only(env);
    }
    if !plan.skip_poe2_outputs {
        crate::mechanics::poe2_stats::player_outputs(env);
    }
    rec.finish(env)
}

/// How [`replay_env`] may take its shortcuts. Every `skip_*` / `*_reused` is the caller's proof
/// that the overlay does not touch the reads of that stage.
#[derive(Clone, Copy)]
pub(crate) struct ReplayOpts<'a> {
    pub plan: &'a OffDefPlan,
    pub init_cache: Option<&'a InitEnvCache>,
    pub equip_reused: bool,
    pub jewel_init: Option<&'a PlainJewelInitCache>,
    pub pure_add_nodes: Option<&'a [&'a crate::tree::NodeInput]>,
    pub node_patch: Option<&'a crate::snapshot::NodePatch>,
    pub skip_perform: bool,
    pub skip_pre_def: bool,
    /// Re-run the Wither stage from the pass-1 effects instead of replaying it.
    pub run_wither: bool,
    /// Re-run the Exposure stage from the pass-1 effects instead of replaying it.
    pub run_exposure: bool,
    pub p2_cache: Option<&'a SweepPass2Cache>,
}

impl<'a> ReplayOpts<'a> {
    /// The base build itself: its own gear and tree, no stage skipped.
    pub(crate) fn on_base(plan: &'a OffDefPlan, init_cache: &'a InitEnvCache, p2_cache: Option<&'a SweepPass2Cache>) -> Self {
        Self {
            plan,
            init_cache: Some(init_cache),
            equip_reused: true,
            jewel_init: None,
            pure_add_nodes: None,
            node_patch: None,
            skip_perform: false,
            skip_pre_def: false,
            run_wither: false,
            run_exposure: false,
            p2_cache,
        }
    }
}

/// The minion's part in the full path of [`replay_env`].
#[derive(Clone, Copy)]
pub(super) enum FullPathMinion {
    /// `env` gets no minion: each Full DPS pass installs its own.
    Absent,
    /// `env` knows the minion setups; the main minion runs through `perform` when `main`.
    Present { main: bool, skip_defence: bool },
}

/// The post-perform [`Env`] of one overlay (see the module docs). `replay_allowed` is `false`
/// when the caller needs something only the full path provides.
#[allow(clippy::too_many_arguments)]
pub(super) fn replay_env<'a>(
    game: &'a GameData,
    doc: &BuildDoc,
    config: &ConfigContext,
    tinput: &'a TreeInput,
    equipment: &'a EquipmentState,
    pass1: &Pass1Output,
    opts: &ReplayOpts<'_>,
    replay_allowed: bool,
    minion: FullPathMinion,
) -> Env<'a> {
    let cache = opts.p2_cache.filter(|_| replay_allowed);
    let live_debuffs = opts.run_wither || opts.run_exposure;
    if opts.skip_perform && !live_debuffs && opts.equip_reused {
        if let (Some(cache), Some(ic), Some(added)) = (cache, opts.init_cache, opts.pure_add_nodes) {
            if can_append_nodes(&cache.performed, ic, added) {
                return append_nodes(game, doc, config, tinput, equipment, &pass1.popts, &cache.performed, ic, added);
            }
        }
    }

    let cache = cache.filter(|c| !live_debuffs || c.wither_separable);
    let whole = cache.filter(|_| opts.skip_perform);
    let before_defence = cache.filter(|_| {
        whole.is_none() && opts.skip_pre_def && !opts.plan.is_full() && opts.plan.skip_buff_radii && opts.plan.skip_requirements
    });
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
            whole.is_some() || before_defence.is_some(),
            whole.is_some(),
        ),
        None => init_env(game, doc, tinput, config, equipment, &popts),
    };
    set_support_gem_colours(&mut env.player, &pass1.gem_requirements);
    if let Some(cache) = whole {
        let p = &cache.performed;
        env.output = p.output.clone();
        if live_debuffs {
            p.all_player_but_wither_exposure.apply_player(&mut env.player);
            env.enemy = traced_clone(&p.enemy_before_wither);
            replay_wither(&mut env, p, pass1, opts.run_wither);
            replay_exposure(&mut env, p, pass1, opts.run_exposure);
        } else {
            p.all_player.apply_player(&mut env.player);
            env.enemy = traced_clone(&p.enemy);
        }
    } else if let Some(cache) = before_defence {
        let p = &cache.performed;
        if !pass1.reservations.is_empty() {
            env.skill_reservations = pass1.reservations.clone();
        }
        p.before_attributes.apply_env(&mut env);
        attribs_bonuses_scoped(&mut env, !opts.plan.skip_str_attrib, !opts.plan.skip_dex_attrib, !opts.plan.skip_int_attrib, !opts.plan.skip_attr_meta);
        p.after_requirements.apply_env(&mut env);
        replay_wither(&mut env, p, pass1, opts.run_wither);
        perform_defence_core_plan(&mut env, opts.plan);
        replay_exposure(&mut env, p, pass1, opts.run_exposure);
        if !opts.plan.skip_poe2_outputs {
            crate::mechanics::poe2_stats::player_outputs(&mut env);
        }
    } else {
        env.skill_effects = Some(pass1.effects.clone());
        env.skill_reservations = pass1.reservations.clone();
        env.skill_requirements = pass1.gem_requirements.clone();
        env.main_minion = None;
        let mut skip_minion_defence = true;
        if let FullPathMinion::Present { main, skip_defence } = minion {
            env.minion_setups = pass1.minion_setups.clone();
            env.main_minion = pass1.main_minion.filter(|_| main);
            skip_minion_defence = skip_defence;
        }
        perform_plan(&mut env, skip_minion_defence, opts.plan);
    }
    env
}

fn replay_wither(env: &mut Env<'_>, p: &Performed, pass1: &Pass1Output, live: bool) {
    if live {
        crate::buffs::apply_effects_wither(env, &pass1.effects);
        misc_buffs_wither(env);
    } else {
        p.wither.apply_env(env);
    }
}

fn replay_exposure(env: &mut Env<'_>, p: &Performed, pass1: &Pass1Output, live: bool) {
    if live {
        crate::buffs::apply_exposure(env, &pass1.effects.exposure, pass1.effects.frost_bomb_exposure_cap);
    } else {
        p.exposure.apply_env(env);
    }
}

/// Appending the mods of `added` after `perform` gives the same bits as adding them before it:
/// no node changes other nodes or gear, and every sum they join is exact in any order.
fn can_append_nodes(p: &Performed, ic: &InitEnvCache, added: &[&crate::tree::NodeInput]) -> bool {
    use crate::tree::NodeKind;
    let sums_exactly = |m: &Mod| matches!(m.kind, ModKind::Base | ModKind::Inc) && m.value.as_f64().is_some_and(|v| v.is_finite() && v == libm::trunc(v) && v.abs() < 1e12);
    added.iter().all(|n| {
        n.kind != NodeKind::Keystone
            && n.kind != NodeKind::Mastery
            && n.mods.iter().all(|m| {
                m.name != "GrantedPassive"
                    && (!ic.has_quiver_or_amulet || !matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
                    && (m.kind == ModKind::Flag || p.player.mods(&m.name).is_empty() || sums_exactly(m))
            })
    })
}

/// Path A: the recorded end state plus the mods of `added`, without running `init_env`.
#[allow(clippy::too_many_arguments)]
fn append_nodes<'a>(
    game: &'a GameData,
    doc: &BuildDoc,
    config: &ConfigContext,
    tinput: &'a TreeInput,
    equipment: &'a EquipmentState,
    popts: &PerformOptions,
    p: &Performed,
    ic: &InitEnvCache,
    added: &[&crate::tree::NodeInput],
) -> Env<'a> {
    let mut player = traced_clone(&p.player);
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
    let (mode_buffs, mode_combat, mode_effective) = popts.buff_mode.flags();
    Env {
        game,
        tree: tinput,
        equipment,
        player,
        enemy: traced_clone(&p.enemy),
        output: p.output.clone(),
        level: doc.character.level as f64,
        enemy_level: config.enemy_level,
        weapon_set: ic.weapon_set,
        mode_buffs,
        mode_combat,
        mode_effective,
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
    }
}
