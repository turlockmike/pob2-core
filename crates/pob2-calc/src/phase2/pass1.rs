//! Pass 1: attributes, reservations, buffs and the pools that pass 2 reads.

use super::*;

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

impl Pass1Output {
    /// Setup of the main skill's minion.
    pub(crate) fn main_minion_setup(&self) -> Option<&MinionSetup> {
        self.main_minion.and_then(|i| self.minion_setups.get(i))
    }

    pub(crate) fn same_main_minion(&self, base: &Self) -> bool {
        self.main_minion == base.main_minion && self.main_minion_setup() == base.main_minion_setup()
    }

    /// The requirement row of the support gems.
    pub(crate) fn support_requirements(&self) -> Option<&GemRequirementRow> {
        self.gem_requirements.iter().find(|r| r.support_gems)
    }

    /// Everything that reaches the player's `perform` is the same.
    pub(crate) fn same_for_player(&self, base: &Self) -> bool {
        self.popts == base.popts && self.effects == base.effects && self.reservations == base.reservations && self.gem_requirements == base.gem_requirements
    }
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
pub(super) struct PlayerWrites {
    mods: Vec<String>,
    pub(super) stats: Vec<String>,
    conds: Vec<String>,
}

impl PlayerWrites {
    /// Merge another [`PlayerWrites`] into `self`.
    pub(super) fn extend(&mut self, other: PlayerWrites) {
        self.mods.extend(other.mods);
        self.stats.extend(other.stats);
        self.conds.extend(other.conds);
    }

    /// `true` when `consumer` could have observed anything written by this block.
    pub(super) fn observed_by(&self, consumer: &ReadTrace) -> bool {
        consumer.queried_all
            || self.mods.iter().any(|m| consumer.stats.contains_key(m.as_str()))
            || self.stats.iter().any(|s| consumer.actor_stats.contains(s.as_str()))
            || self.conds.iter().any(|c| consumer.actor_conditions.contains(c.as_str()))
    }
}

/// Run `f(env)` inside its own [`ReadTrace::scope`] while recording every mod bucket, actor stat,
/// and actor condition written to `env.player` (diffing outside the scope so `.names()` never sets
/// `queried_all`).
pub(super) fn trace_env_block<R>(env: &mut Env<'_>, f: impl FnOnce(&mut Env<'_>) -> R) -> (R, ReadTrace, PlayerWrites) {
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

    /// Equal output and skill list.
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.base == other.base && self.skills == other.skills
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
                popts.main_skill = if shared { set0.main_skill.map(|i| facts[i]) } else { set0.main().map(|s| main_skill_facts(cat, s)) };
        popts.skill_exposure = skill_exposure_sources(env0, &set0);
        popts.skill_type_counts = Some(skill_type_counts(cat, &set0));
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
            skills: crate::fulldps::full_dps_skills_of(cat, doc, &set0),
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
                        || st.actor.skill_list.iter().filter_map(|id| cat.effect(id)).any(|e| effect_may_curse(cat, e) || (effect_may_debuff(cat, e)))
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
            if s.minion.is_some() || (crate::squire::is_squire_skill_id(&s.effect.id)) {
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
        popts.main_skill = set0.main().map(|s| main_skill_facts(cat, s));
    popts.skill_exposure = skill_exposure_sources(env0, &set0);
    popts.skill_type_counts = Some(skill_type_counts(cat, &set0));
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
                        || st.actor.skill_list.iter().filter_map(|id| cat.effect(id)).any(|e| effect_may_curse(cat, e) || (effect_may_debuff(cat, e)))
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
        skills: crate::fulldps::full_dps_skills_of(cat, doc, &set0),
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
