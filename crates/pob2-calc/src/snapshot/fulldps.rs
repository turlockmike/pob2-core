//! Full DPS of one sweep overlay.
//!
//! Every Full DPS pass keeps minimal traces ([`FullDpsPassFast`]) and the passes that share a
//! weapon set and a main skill share one post-perform env ([`FullDpsPerformGroup`]). An overlay
//! re-runs the shared Pass 1 of each weapon set at most once ([`WsPass1`]), sorts the passes into
//! those that keep their row and those that do not ([`Triage`]), and replays the latter group by
//! group.

use super::*;
use overlay::{ReplayStages, SweepInputs};
use pass1_cache::PrefixEntry;

/// One Full DPS row: the pass and its diagnostics.
type Row = (Pass, Vec<Diagnostic>);

/// The shared Pass 1 of the edited build on one weapon set.
struct WsPass1<'s> {
    source: WsPass1Source<'s>,
    /// Equal to the base build's.
    unchanged: bool,
    /// Only enemy effects differ from the base build's.
    enemy_only: bool,
    /// The attributes granted-skill levels were resolved with, where they are known.
    attr_base: Option<[f64; 3]>,
}

enum WsPass1Source<'s> {
    Base(&'s SharedPass1),
    Entry(Arc<FullDpsP1Entry>),
    Fresh(Box<SharedPass1>),
}

impl WsPass1<'_> {
    fn shared(&self) -> &SharedPass1 {
        match &self.source {
            WsPass1Source::Base(s) => s,
            WsPass1Source::Entry(e) => &e.shared,
            WsPass1Source::Fresh(s) => s,
        }
    }
}

/// What an overlay does to one pass.
enum Triage<'a> {
    /// The base row stands.
    Keep,
    /// A changed row that needs no evaluation on the group's env.
    Row(Row),
    Replay(Box<PassHit<'a>>),
}

/// A pass to replay on its group's env.
struct PassHit<'a> {
    pass_idx: usize,
    pass1: Cow<'a, Pass1Output>,
    p1_changed: bool,
    /// Pass 1 changed, but only in enemy effects.
    enemy_only: bool,
    attr_base: Option<[f64; 3]>,
    /// The cache entry `pass1` came from.
    entry: Option<Arc<FullDpsP1Entry>>,
}

/// One overlay's Full DPS evaluation.
struct FullDpsSweep<'a, 's> {
    cx: &'a DeltaCtx<'s>,
    f: &'s FullDpsSnapshot,
    pass1: [OnceCell<WsPass1<'s>>; 2],
}

impl BaseSnapshot {
    /// Full DPS of the edited build, or `None` when it is provably the base build's.
    pub(crate) fn evaluate_fulldps_sweep(&self, data: SweepData<'_>, edit: &TreeEdit) -> Option<Arc<FullDpsResult>> {
        let f = self.fulldps.as_ref()?;
        let cx = DeltaCtx::for_sweep(self, data, edit);
        FullDpsSweep { cx: &cx, f, pass1: Default::default() }.evaluate()
    }
}

impl<'s> FullDpsSweep<'_, 's> {
    fn evaluate(&self) -> Option<Arc<FullDpsResult>> {
        let (cx, f) = (self.cx, self.f);
        let list_affected = cx.pass1_affects_with(&f.skills_read, f.skills_guard.as_ref());
        if !list_affected && !f.passes.iter().any(|p| self.may_change(p)) {
            return None;
        }
        let skills: Cow<'_, [FullDpsSkill]> = if list_affected {
            Cow::Owned(self.ws_pass1(f.weapon_set).shared().skills.iter().filter(|s| selected(s, &f.options.selection)).cloned().collect())
        } else {
            Cow::Borrowed(&f.skills)
        };
        if !skills.iter().eq(f.passes.iter().map(|p| &p.skill)) {
            return Some(self.merge(self.rows_of_new_list(&skills)));
        }

        let mut rows: Vec<Row> = f.passes.iter().map(base_row).collect();
        let mut group_hits: Vec<Vec<PassHit<'_>>> = f.groups.iter().map(|_| Vec::new()).collect();
        let mut changed = false;
        for (i, p) in f.passes.iter().enumerate() {
            match self.triage(i, p) {
                Triage::Keep => continue,
                Triage::Row(row) => rows[i] = row,
                Triage::Replay(hit) => group_hits[p.fast.as_ref().expect("replayed pass is verified").group_idx].push(*hit),
            }
            changed = true;
        }
        if !changed {
            return None;
        }
        for (gi, hits) in group_hits.iter().enumerate().filter(|(_, h)| !h.is_empty()) {
            self.replay_group(gi, hits, &mut rows);
        }
        Some(self.merge(rows))
    }

    fn merge(&self, rows: Vec<Row>) -> Arc<FullDpsResult> {
        Arc::new(merge_passes(&rows, self.f.dot_cap))
    }

    /// Cheap check with the pass's smallest exact trace.
    fn may_change(&self, p: &PassSnapshot) -> bool {
        match &p.fast {
            Some(pf) if pf.verified => self.cx.pass1_affects(&p.pass1) || self.cx.affects(&pf.p2_read),
            _ => self.cx.affects(&p.read),
        }
    }

    /// The rows of a skill list other than the base build's.
    fn rows_of_new_list(&self, skills: &[FullDpsSkill]) -> Vec<Row> {
        let row = |(i, s): (usize, &FullDpsSkill)| match self.f.passes.get(i).filter(|p| p.skill == *s) {
            Some(p) if !self.cx.affects(&p.read) => base_row(p),
            cached => self.full_pass(s, cached),
        };
        skills.iter().enumerate().map(row).collect()
    }

    /// The shared Pass 1 of weapon set `ws`, from the cheapest source that is exact.
    fn ws_pass1(&self, ws: u8) -> &WsPass1<'s> {
        self.pass1[set_index(ws)].get_or_init(|| self.compute_ws_pass1(ws))
    }

    fn compute_ws_pass1(&self, ws: u8) -> WsPass1<'s> {
        let (cx, f, snap) = (self.cx, self.f, self.cx.snap);
        let SweepData { pack, game, cat, .. } = cx.data;
        let i = set_index(ws);
        let base = f.shared_base[i].as_ref();
        let (p1_read, p1_guard) = (&f.shared_read[i], f.shared_guard[i].as_ref());
        let base_attrs = p1_guard.map(|g| g.bounds.base);
        let unchanged = |b: &'s SharedPass1| WsPass1 { source: WsPass1Source::Base(b), unchanged: true, enemy_only: false, attr_base: base_attrs };
        let from_entry = |e: Arc<FullDpsP1Entry>| {
            e.record_reads();
            WsPass1 { unchanged: e.same_as_base, enemy_only: false, attr_base: e.attr_base(), source: WsPass1Source::Entry(e) }
        };

        let change = cx.pass1_change(p1_read, p1_guard);
        if let (Pass1Change::None, Some(b)) = (change, base) {
            return unchanged(b);
        }
        let inputs = cx.sweep_inputs(ws, f.options.build.perform.buff_mode);
        let cur = inputs.cur;
        let init_cache = &snap.sets[i].init_cache;
        let skip_def_tail = !cx.structural && !f.shared_def_needed[i] && !cx.changes_conditional_mods();
        if inputs.cacheable {
            if let (Pass1Change::Attrs(attrs), Some(g)) = (change, p1_guard) {
                return from_entry(snap.fulldps_p1_entry(f, cx.data, ws, (Vec::new(), g.bounds.levels_for(attrs)), Some(attrs)));
            }
            let stage_a = f.shared_stage_a[i].as_ref().filter(|sa| !cx.pass1_affects_with(&sa.read, p1_guard));
            if let (Some(b), Some(sa)) = (base, stage_a) {
                let popts = Phase2Options { build: BuildOptions { weapon_set: Some(ws), ..f.options.build.clone() }, main_socket_group: None, main_active_skill: None };
                let base_effects = &b.base().effects;
                let effects = run_pass1_effects_only(
                    game,
                    cat,
                    &f.doc,
                    &popts,
                    &snap.config,
                    &cur.tree_input,
                    &cur.equipment,
                    sa,
                    base_effects,
                    Some(init_cache),
                    inputs.equip_reused,
                    cur.jewel_init.as_deref(),
                    inputs.added_nodes.as_deref(),
                    inputs.node_patch,
                    skip_def_tail && !sa.def_tail_needed,
                );
                if effects == *base_effects {
                    return unchanged(b);
                }
                let enemy_only = effects.differs_only_on_enemy(base_effects);
                return WsPass1 { source: WsPass1Source::Fresh(Box::new(b.with_effects(effects))), unchanged: false, enemy_only, attr_base: base_attrs };
            }
            if let Some(e) = cx.prefix_entry(ws, p1_read, &f.shared_p1_key_seen[i], |key, attrs| snap.fulldps_p1_entry(f, cx.data, ws, key, attrs)) {
                return from_entry(e);
            }
        }

        let fresh = run_pass1_shared_cached(
            pack,
            game,
            cat,
            &f.doc,
            &f.options.build,
            &snap.config,
            ws,
            &cur.tree_input,
            &cur.equipment,
            &|| cx.other_inputs(ws),
            Some(init_cache),
            inputs.equip_reused,
            cur.jewel_init.as_deref(),
            inputs.added_nodes.as_deref(),
            inputs.node_patch,
            skip_def_tail,
        );
        WsPass1 { unchanged: base.is_some_and(|b| b.same_as(&fresh)), enemy_only: false, attr_base: None, source: WsPass1Source::Fresh(Box::new(fresh)) }
    }

    /// Evaluate one pass without any Pass-2 cache.
    fn full_pass(&self, s: &FullDpsSkill, cached: Option<&PassSnapshot>) -> Row {
        let (cx, f, config) = (self.cx, self.f, &self.cx.snap.config);
        let SweepData { pack, game, cat, .. } = cx.data;
        let popts = pass_options(&f.options.build, s);
        let ws = eval_weapon_set(&f.doc, &popts);
        let (cur, tree) = (cx.set(ws), cx.tree_input(ws));
        let pass1 = match cached.map(|p| &p.pass1).filter(|p| !cx.pass1_affects(p)) {
            Some(p) => Cow::Borrowed(&p.output),
            None => Cow::Owned(
                self.ws_pass1(ws)
                    .shared()
                    .for_skill(s.group, s.active_skill)
                    .unwrap_or_else(|| run_pass1(pack, game, cat, &f.doc, &popts, config, ws, tree, &cur.equipment, &|| cx.other_inputs(ws))),
            ),
        };
        let eval = run_pass2_with_pass1(game, cat, &f.doc, &popts, Cow::Borrowed(config), ws, &cur.tree_diagnostics, tree, &cur.equipment, pass1, None, Pass2Skills::Needed);
        finish_pass(cat, s, &eval)
    }

    /// Whether pass `i` keeps its row, and how to get the new one if not.
    fn triage<'a>(&'a self, i: usize, p: &'a PassSnapshot) -> Triage<'a> {
        let cx = self.cx;
        let Some(pf) = p.fast.as_ref().filter(|pf| pf.verified) else {
            return if cx.affects(&p.read) { Triage::Row(self.full_pass(&p.skill, Some(p))) } else { Triage::Keep };
        };
        let base = &p.pass1.output;
        let mut hit = PassHit { pass_idx: i, pass1: Cow::Borrowed(base), p1_changed: false, enemy_only: false, attr_base: p.pass1.attr_guard.as_ref().map(|g| g.bounds.base), entry: None };
        if cx.pass1_affects(&p.pass1) {
            let ws_p1 = self.ws_pass1(pf.ws);
            hit.attr_base = ws_p1.attr_base;
            if !ws_p1.unchanged {
                let Some(pass1) = ws_p1.shared().for_skill(p.skill.group, p.skill.active_skill) else {
                    return Triage::Row(self.full_pass(&p.skill, Some(p)));
                };
                if !(pass1.same_for_player(base) && pass1.same_main_minion(base)) {
                    hit.pass1 = Cow::Owned(pass1);
                    hit.p1_changed = true;
                    hit.enemy_only = ws_p1.enemy_only;
                    if let WsPass1Source::Entry(e) = &ws_p1.source {
                        hit.entry = Some(Arc::clone(e));
                    }
                }
            }
        }

        let offence_inert = !cx.affects(&pf.poff_read);
        if !hit.p1_changed && (!cx.affects(&pf.p2_read) || (pf.has_minion && offence_inert && !self.minion_affected(pf, &pf.minion_read, &[]))) {
            return Triage::Keep;
        }
        // A skill that deals no damage (a curse, an offering, an aura) does not notice other
        // skills, reservations or enemy mods.
        let effects = &hit.pass1.effects;
        if !pf.has_minion
            && pf.poff_short
            && offence_inert
            && hit.pass1.popts == base.popts
            && !effects.player_mods.iter().any(|m| pf.poff_read.mod_can_affect(m))
            && !effects.player_conditions.iter().any(|c| pf.poff_read.actor_conditions.contains(c.as_str()))
        {
            return Triage::Keep;
        }
        // The entry's own row, when the rest of the edit does not reach it.
        if let Some(entry) = hit.entry.as_ref().filter(|_| !cx.affects(&cx.snap.sets[set_index(pf.ws)].equipment_read)) {
            if let Some(ovr) = cx.snap.fulldps_entry_p2(self.f, entry, cx.data, pf.ws).and_then(|o| o.passes[i].as_ref()) {
                let affected = if pf.has_minion {
                    cx.affects_outside(pf.ws, &entry.p1_key, &pf.poff_read) || self.minion_affected(pf, &ovr.p2_read, &entry.p1_key)
                } else {
                    cx.affects_outside(pf.ws, &entry.p1_key, &ovr.p2_read)
                };
                if !affected {
                    ReadTrace::record_merge(&ovr.p2_read);
                    return Triage::Row((ovr.base_pass.clone(), p.diagnostics.clone()));
                }
            }
        }
        Triage::Replay(Box::new(hit))
    }

    /// Whether the edit outside the nodes of `skip` reaches the minion of pass `pf`. `read` traces
    /// the player side of the pass; an untagged `MinionModifier` counts only when it is for this
    /// minion and the minion reads it.
    fn minion_affected(&self, pf: &FullDpsPassFast, read: &ReadTrace, skip: &[(bool, u32)]) -> bool {
        let cx = self.cx;
        if cx.structural || read.queried_all || pf.minion_inner_read.queried_all {
            return cx.affects_outside(pf.ws, skip, read);
        }
        cx.any_mod_outside(pf.ws, skip, |m| {
            if m.name != "MinionModifier" {
                return cx.snap.mod_can_affect(cx.data.cat, read, m);
            }
            if !m.tags.is_empty() {
                return true;
            }
            let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, fields }) = &m.value else { return true };
            if let Some(pob2_mods::Lit::Str(t)) = fields.get("type") {
                if pf.minion_template_id.as_deref() != Some(t.as_str()) {
                    return false;
                }
            }
            inner.name == "EnemyModifier" || pf.minion_inner_read.mod_can_affect(inner)
        })
    }

    /// Evaluate `hits`, passes of group `gi`, on one post-perform env and store their rows.
    fn replay_group(&self, gi: usize, hits: &[PassHit<'_>], rows: &mut [Row]) {
        let (cx, f, config) = (self.cx, self.f, &self.cx.snap.config);
        let SweepData { game, cat, .. } = cx.data;
        let grp = &f.groups[gi];
        let ws = grp.ws;
        let inputs = cx.sweep_inputs(ws, f.options.build.perform.buff_mode);
        let cur = inputs.cur;
        // The player's side of Pass 1 is the same for every pass of the group.
        let first = &hits[0];
        let first_p2 = first.entry.as_ref().and_then(|e| cx.snap.fulldps_entry_p2(f, e, cx.data, ws));
        let env_opts = self.group_replay(grp, &inputs, first, first_p2.and_then(|p2| p2.groups[gi].as_ref()));
        let mut env = build_fulldps_group_env(game, &f.doc, config, &cur.tree_input, &cur.equipment, &first.pass1, &env_opts);

        // Enemy and output as `perform` left them, once a pass changes them.
        let mut clean: Option<(pob2_mods::ModDB<'static>, Output)> = None;
        let mut dirty = false;
        for (hi, hit) in hits.iter().enumerate() {
            if let Some((enemy, output)) = clean.as_ref().filter(|_| dirty) {
                env.enemy = enemy.clone();
                env.enemy.set_traced(true);
                env.output = output.clone();
                dirty = false;
            }
            if hi > 0 {
                env.minion = None;
            }
            let p = &f.passes[hit.pass_idx];
            let pf = p.fast.as_ref().expect("replayed pass is verified");
            let p2 = hit.entry.as_ref().and_then(|e| cx.snap.fulldps_entry_p2(f, e, cx.data, ws));
            let ovr = p2.and_then(|o| o.passes[hit.pass_idx].as_ref()).filter(|o| o.fast_verified);
            let reuse = self.pass_reuse(p, pf, hit, ovr, ws, inputs.cacheable);
            let ailments = ovr.map_or(&pf.ailments, |o| &o.ailments);
            let changes_env = !reuse.ailments || !ailments.is_empty() || (pf.has_minion && reuse.run_minion && !reuse.minion);
            if changes_env && hi + 1 < hits.len() {
                clean.get_or_insert_with(|| (env.enemy.clone(), env.output.clone()));
                dirty = true;
            }
            let popts = pass_options(&f.options.build, &p.skill);
            let pass = eval_fulldps_pass_on_env(&mut env, game, cat, &f.doc, &popts, config, ws, &cur.equipment, &hit.pass1, &p.skill, pf, ovr, reuse, inputs.added_nodes.as_deref(), hit.attr_base);
            rows[hit.pass_idx] = match pass {
                Some(pass) => (pass, p.diagnostics.clone()),
                None => self.full_pass(&p.skill, Some(p)),
            };
        }
    }

    /// How to get to the post-perform env of `grp`, whose passes have the player side of `first`.
    /// `entry_cache`: the group's cache built on that very Pass 1.
    fn group_replay<'a>(&'a self, grp: &'a FullDpsPerformGroup, inputs: &'a SweepInputs<'a, 's>, first: &PassHit<'_>, entry_cache: Option<&'a SweepPass2Cache>) -> ReplayOpts<'a> {
        let cx = self.cx;
        let (p1, base) = (&*first.pass1, &self.f.passes[first.pass_idx].pass1.output);
        let reads_defence = |m: &Mod| is_off_unsafe_mod_for(m, &grp.group_read);
        let effects_safe = !first.p1_changed || first.enemy_only || p1.same_for_player(base) || player_effects_safe(&p1.effects, &base.effects, reads_defence);
        let perform_offence_only = effects_safe && !grp.plan.is_full() && !cx.any_diff_mod(reads_defence);
        let plan = if !effects_safe || !cx.offdef_plan_safe_with(&grp.plan, &grp.group_read) {
            &OffDefPlan::NONE
        } else if perform_offence_only && grp.off_plan.skip_defence_core {
            &grp.off_plan
        } else {
            &grp.plan
        };
        // Reservations and requirements count only where the plan evaluates them; the supports'
        // requirement row always does.
        let reservations_read = !(plan.skip_defence_core && plan.skip_mana_pool && plan.skip_spirit_pool);
        let base_cache_holds = !first.p1_changed
            || (p1.popts == base.popts
                && p1.effects == base.effects
                && (!reservations_read || p1.reservations == base.reservations)
                && (plan.skip_requirements || p1.gem_requirements == base.gem_requirements)
                && p1.support_requirements() == base.support_requirements());
        let cache = entry_cache.or(grp.p2_cache.as_ref());
        let stages = if inputs.cacheable { cx.replay_stages(cache, entry_cache.is_some() || base_cache_holds, perform_offence_only) } else { ReplayStages::default() };
        inputs.replay(plan, cache, stages)
    }

    /// Which parts of pass `p` to evaluate. `ovr`: its results on the cache entry of `hit`, which
    /// already hold the effect of the entry's nodes.
    fn pass_reuse(&self, p: &PassSnapshot, pf: &FullDpsPassFast, hit: &PassHit<'_>, ovr: Option<&FullDpsPassP2Override>, ws: u8, cacheable: bool) -> PassReuse {
        let cx = self.cx;
        let (effects, base) = (&hit.pass1.effects, &p.pass1.output);
        let skip: &[(bool, u32)] = match (&hit.entry, ovr) {
            (Some(e), Some(_)) => &e.p1_key,
            _ => &[],
        };
        let affected = |read: &ReadTrace| cx.affects_outside(ws, skip, read);
        let outputs_known = (!hit.p1_changed || ovr.is_some()) && !cx.structural;
        let run_poff = !outputs_known || affected(ovr.filter(|_| !pf.poff_short).map_or(&pf.poff_read, |o| &o.p2_read));
        let run_minion = pf.has_minion && (!outputs_known || self.minion_affected(pf, ovr.map_or(&pf.minion_read, |o| &o.p2_read), skip));

        let same_minion = hit.pass1.same_main_minion(base);
        let skills = cacheable && (ovr.is_some() || ((!hit.p1_changed || hit.enemy_only) && same_minion)) && !affected(&pf.skill_build_read);
        let ailments = skills && !affected(&pf.ailments_read) && (ovr.is_some() || !hit.enemy_only || !effects.enemy_side_read_by(&pf.ailments_read));

        let same_minion_effects = !hit.p1_changed || hit.enemy_only || (effects.minion_buffs == base.effects.minion_buffs && effects.same_on_player(&base.effects));
        let minion_base = ovr
            .map_or(pf.minion_base.as_ref(), |o| o.minion_base.as_ref())
            .filter(|mb| run_minion && cacheable && (ovr.is_some() || (same_minion_effects && same_minion)) && cx.cached_minion_usable(mb));
        let (minion_pools, minion_action_speed) = minion_base.map_or((false, false), |mb| cx.cached_minion_skips(mb, mb.off_reads_pools || pf.has_il));
        PassReuse { run_poff, run_minion, skills, ailments, minion: minion_base.is_some(), minion_pools, minion_action_speed }
    }
}

fn base_row(p: &PassSnapshot) -> Row {
    (p.pass.clone(), p.diagnostics.clone())
}
