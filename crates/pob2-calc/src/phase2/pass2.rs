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
    pub(super) fn capture(enemy: &mut ModDB<'static>, output: &mut Output, f: impl FnOnce(&mut ModDB<'static>, &mut Output)) -> Self {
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
pub(super) struct EnvSnap {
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
    pub(super) fn snap(env: &mut Env<'_>) -> EnvSnap {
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
    pub(super) fn finish(env: &mut Env<'_>, before: &EnvSnap) -> Self {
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
    pub(super) fn finish_excluding(env: &mut Env<'_>, before: &EnvSnap, excl_player_ranges: &[(&BTreeMap<String, usize>, &BTreeMap<String, usize>)]) -> Self {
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
    pub(super) fn player_mod_counts(env: &mut Env<'_>) -> BTreeMap<String, usize> {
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
                if let (Some(mb), Some(setup)) = (cache.minion_base.as_ref(), fast_minion_setup) {
                    install_fast_minion_ex(&mut env, setup, mb, ropts.fast_minion_skip_pools, ropts.fast_minion_skip_asm, ropts.pure_add_nodes);
                }
                env_opt = Some(env);
            }
        }
    }

    let mut ailments_applied = false;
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
            set_support_gem_colours(&mut env.player, &pass1.gem_requirements);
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
                if enemy_may_be_chilled(&env) {
                    match ropts.p2_cache.filter(|_| ropts.reuse_skills && ropts.reuse_ailments) {
                        Some(cache) => cache.ailments.apply(&mut env.enemy, &mut env.output),
                        None => chill_enemy(&cx, doc, equipment, &mut env, &sopts),
                    }
                    ailments_applied = true;
                }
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
            if !ailments_applied {
                cache.ailments.apply(&mut env.enemy, &mut env.output);
            }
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
        set_support_gem_colours(&mut env.player, &gem_requirements);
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
    set_support_gem_colours(&mut env.player, &gem_requirements);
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
