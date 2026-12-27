//! Main-skill evaluation of one sweep overlay, scoped to the outputs the sweep reads.

use super::*;
use overlay::{ReplayStages, SweepInputs};
use pass1_cache::{AttrLevelEntry, P1OverlayEntry, P1OverlayP2, PrefixEntry};

/// Pass 1 of the edited build for the main skill.
enum MainPass1<'s> {
    /// The base build's output. `rerun`: Pass 1 does read the edit, but came out the same.
    Base { output: &'s Pass1Output, attr_base: Option<[f64; 3]>, rerun: bool },
    AttrLevel(Arc<AttrLevelEntry>),
    Prefix(Arc<P1OverlayEntry>),
    /// The base skills with recomputed effects; `enemy_only`: nothing but enemy effects differ.
    Effects { output: Box<Pass1Output>, enemy_only: bool },
    Fresh(Box<Pass1Output>),
}

impl MainPass1<'_> {
    fn output(&self) -> &Pass1Output {
        match self {
            Self::Base { output, .. } => output,
            Self::AttrLevel(e) => &e.pass1,
            Self::Prefix(e) => &e.pass1,
            Self::Effects { output, .. } | Self::Fresh(output) => output,
        }
    }

    /// The attributes granted-skill levels were resolved with, where they are known.
    fn attr_base(&self) -> Option<[f64; 3]> {
        match self {
            Self::Base { attr_base, .. } => *attr_base,
            Self::AttrLevel(e) => Some(e.forced_attrs),
            Self::Prefix(e) => e.attr_base(),
            Self::Effects { .. } | Self::Fresh(_) => None,
        }
    }
}

impl BaseSnapshot {
    /// The outputs of the edited build that a main-stage sweep reads, or `None` when they are
    /// provably the base build's. `offdef_only`: the sweep reads the `offence/defence` pair alone,
    /// and of that only `channel`.
    pub(crate) fn evaluate_tree_delta_sweep_ex(&self, data: SweepData<'_>, edit: &TreeEdit, need_ehp: bool, offdef_only: bool, channel: SweepChannel) -> Option<SweepOutputs> {
        let cx = DeltaCtx::for_sweep(self, data, edit);
        let offdef = offdef_only && !need_ehp;
        let offence_only = offdef && channel == SweepChannel::OffenceOnly;
        let defence_only = offdef && channel == SweepChannel::DefenceOnly;

        let offdef_p1 = offdef && cx.p1_offdef_safe();
        let (p1_read, p1_guard) = if offdef_p1 {
            (&self.main_pass1_offdef_read, self.main_pass1_offdef_attr_guard.as_ref())
        } else {
            (&self.main_pass1.read, self.main_pass1.attr_guard.as_ref())
        };
        let p1_change = cx.pass1_change(p1_read, p1_guard);
        let read_hit = || match channel {
            _ if need_ehp => cx.affects(&self.main_read),
            SweepChannel::DefenceOnly if offdef => cx.affects(&self.main_offdef_def_read),
            SweepChannel::OffenceOnly if offdef => cx.affects(&self.main_offdef_poff_read) || cx.affects(&self.main_offdef_minion_read),
            _ => cx.affects(if offdef { &self.main_offdef_read } else { &self.main_no_ehp_read }),
        };
        if p1_change == Pass1Change::None && !read_hit() {
            return None;
        }

        let opts = if need_ehp { Cow::Borrowed(&self.opts) } else { Cow::Owned(Phase2Options { build: BuildOptions { skip_ehp: true, ..self.opts.build.clone() }, ..self.opts.clone() }) };
        let ws = eval_weapon_set(&self.doc, &opts);
        let inputs = cx.sweep_inputs(ws, opts.build.perform.buff_mode);
        let p1 = self.main_sweep_pass1(&cx, &opts, ws, &inputs, p1_change, (p1_read, p1_guard), offdef_p1);
        if offdef && matches!(p1, MainPass1::Base { rerun: true, .. }) && !cx.affects(&self.main_offdef_p2_read) {
            return None;
        }

        // Pass-2 results cached for the very Pass 1 at hand.
        let p2: Option<&P1OverlayP2> = match &p1 {
            MainPass1::AttrLevel(e) => self.attr_level_p2(e, data, &opts, ws),
            MainPass1::Prefix(e) => self.main_entry_p2(e, data, &opts, ws),
            _ => None,
        };
        let p2_cache = match &p1 {
            MainPass1::AttrLevel(_) => p2.map(|p2| &p2.p2_cache),
            _ => p2.map(|p2| &p2.p2_cache).or(self.main_p2_cache.as_ref()),
        };
        let p1_cached = p2.is_some() || matches!(p1, MainPass1::Base { .. });
        let enemy_only = matches!(p1, MainPass1::Effects { enemy_only: true, .. });
        let effects = &p1.output().effects;

        // Offence can skip the defence stages when nothing new reads them.
        let offence_reads = [&self.main_offdef_poff_read, &self.main_offdef_minion_read];
        let reads_defence = |m: &Mod| offence_reads.iter().any(|r| is_off_unsafe_mod_for(m, r));
        let perform_offence_only = offence_only && !self.main_offdef_plan.is_full() && !cx.any_diff_mod(reads_defence);
        let player_effects_safe = p1_cached || enemy_only || player_effects_safe(effects, &self.main_pass1.output.effects, reads_defence);
        let skills_known = p1_cached || matches!(p1, MainPass1::Effects { .. } | MainPass1::AttrLevel(_)) || (offence_only && player_effects_safe);
        let plan = if !offdef || !skills_known || !cx.offdef_plan_safe(&self.main_offdef_plan) {
            &OffDefPlan::NONE
        } else if perform_offence_only && self.main_off_plan.skip_defence_core && player_effects_safe {
            &self.main_off_plan
        } else {
            &self.main_offdef_plan
        };

        let base_eval = if need_ehp { &self.base_eval } else { &self.main_no_ehp_eval };
        let (base_offence, base_minion) = match p2 {
            Some(p2) => (&p2.base_offence, p2.base_minion.as_ref()),
            None => (&base_eval.offence.output, base_eval.minion.as_ref().map(|m| &m.output)),
        };
        let (run_poff, run_minion) = if defence_only {
            (false, false)
        } else if offdef && p1_cached && !cx.structural {
            let minion_read = p2.map_or(&self.main_offdef_minion_read, |p2| &p2.minion_read);
            (p2.is_some_and(|p2| p2.base_poff_differs) || cx.affects(&self.main_offdef_poff_read), base_eval.minion.is_some() && cx.affects(minion_read))
        } else {
            (true, true)
        };

        let stages = if inputs.cacheable { cx.replay_stages(p2_cache, p1_cached, perform_offence_only) } else { ReplayStages::default() };
        // Skills and minions do not look at enemy effects; ailments do.
        let skills_cache = p2_cache.filter(|_| (p1_cached || enemy_only) && inputs.cacheable);
        let reuse_skills = skills_cache.is_some_and(|c| !cx.affects(&c.skill_build_read));
        let reuse_ailments = reuse_skills && skills_cache.is_some_and(|c| !cx.affects(&c.ailments_read) && !(enemy_only && effects.enemy_side_read_by(&c.ailments_read)));
        let fast_minion = skills_cache.and_then(|c| c.minion_base.as_ref()).filter(|mb| run_minion && cx.cached_minion_usable(mb));
        // A minion whose offence reads its pools gets them recomputed.
        let (skip_minion_pools, skip_minion_action_speed) = fast_minion.filter(|mb| !mb.off_reads_pools).map_or((false, false), |mb| cx.cached_minion_skips(mb, false));
        let ropts = SweepRunOpts {
            replay: inputs.replay(plan, p2_cache, stages),
            skip_minion_defence: true,
            attr_base: p1.attr_base(),
            reuse: PassReuse { run_poff, run_minion, skills: reuse_skills, ailments: reuse_ailments, minion: fast_minion.is_some(), minion_pools: skip_minion_pools, minion_action_speed: skip_minion_action_speed },
            base_offence,
            base_minion,
        };
        let cur = inputs.cur;
        Some(run_pass2_sweep(data.game, data.cat, &self.doc, &opts, &self.config, ws, &cur.tree_input, &cur.equipment, Cow::Borrowed(p1.output()), &ropts))
    }

    /// Pass 1 of the main skill for the edit of `cx`, from the cheapest source that is exact.
    /// `reads`: the trace and guard `change` was found with; `offdef_p1`: they are the ones that
    /// leave out pools the `offence/defence` pair does not read.
    #[allow(clippy::too_many_arguments)]
    fn main_sweep_pass1<'s>(
        &'s self,
        cx: &DeltaCtx<'s>,
        opts: &Phase2Options,
        ws: u8,
        inputs: &SweepInputs<'_, 's>,
        change: Pass1Change,
        (p1_read, p1_guard): (&ReadTrace, Option<&Pass1AttrGuard>),
        offdef_p1: bool,
    ) -> MainPass1<'s> {
        let SweepData { pack, game, cat, .. } = cx.data;
        let base = &self.main_pass1.output;
        let cur = inputs.cur;
        let init_cache = &self.sets[set_index(ws)].init_cache;
        if change == Pass1Change::None {
            return MainPass1::Base { output: base, attr_base: self.main_pass1.attr_guard.as_ref().map(|g| g.bounds.base), rerun: false };
        }
        let skip_def_tail = || !self.main_pass1_needs_def_tail && !cx.changes_conditional_mods();

        if offdef_p1 && inputs.cacheable {
            if let (Pass1Change::Attrs(attrs), Some(g)) = (change, p1_guard) {
                return MainPass1::AttrLevel(self.attr_level_entry(cx.data, opts, ws, g.bounds.levels_for(attrs), attrs));
            }
            if let Some(sa) = self.main_pass1_stage_a.as_ref().filter(|sa| !cx.pass1_affects_with(&sa.read, p1_guard)) {
                let effects = run_pass1_effects_only(
                    game,
                    cat,
                    &self.doc,
                    opts,
                    &self.config,
                    &cur.tree_input,
                    &cur.equipment,
                    sa,
                    &base.effects,
                    Some(init_cache),
                    inputs.equip_reused,
                    cur.jewel_init.as_deref(),
                    inputs.added_nodes.as_deref(),
                    inputs.node_patch,
                    !sa.def_tail_needed && skip_def_tail(),
                );
                if effects == base.effects {
                    return MainPass1::Base { output: base, attr_base: None, rerun: true };
                }
                let enemy_only = effects.differs_only_on_enemy(&base.effects);
                return MainPass1::Effects { output: Box::new(Pass1Output { effects, ..base.clone() }), enemy_only };
            }
            if let Some(e) = cx.prefix_entry(ws, p1_read, &self.p1_key_seen, |key, attrs| self.main_p1_entry(cx.data, opts, ws, key, attrs)) {
                e.record_reads();
                return if e.same_as_base { MainPass1::Base { output: base, attr_base: e.attr_base(), rerun: true } } else { MainPass1::Prefix(e) };
            }
        }

        let fresh = run_pass1_cached(
            pack,
            game,
            cat,
            &self.doc,
            opts,
            &self.config,
            ws,
            &cur.tree_input,
            &cur.equipment,
            &|| cx.other_inputs(ws),
            Some(init_cache),
            inputs.equip_reused,
            cur.jewel_init.as_deref(),
            inputs.added_nodes.as_deref(),
            inputs.node_patch,
            offdef_p1.then(|| self.offdef_pools()),
            offdef_p1 && skip_def_tail(),
        );
        if fresh == *base {
            MainPass1::Base { output: base, attr_base: None, rerun: true }
        } else {
            MainPass1::Fresh(Box::new(fresh))
        }
    }
}
