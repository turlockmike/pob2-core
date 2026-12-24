//! Re-evaluating the main skill after a tree edit.

use super::*;

impl BaseSnapshot {
    /// `true` when `diffs` are provably inert for a stage with trace `read`.
    pub fn stage_inert(diffs: &[TreeDiff], read: &ReadTrace) -> bool {
        !diffs.iter().any(|d| d.structural || read.any_can_affect(&d.mods))
    }

    /// [`Self::evaluate_tree_delta_req`] with the main stage requested.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_tree_delta(&self, pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, edit: &TreeEdit, need_ehp: bool, need_fulldps: bool) -> FastEvalResult {
        self.evaluate_tree_delta_req(pack, game, parser, tree, cat, edit, DeltaRequest { need_main: true, need_ehp, need_fulldps })
    }

    /// Evaluate the build with `edit` applied: each stage is reused when the edit is provably
    /// inert for it, else re-run over the edited tree input (reusing equipment and pass 1 when
    /// their own reads are inert). See [`FastEvalResult`] for the bit-exactness guarantee.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_tree_delta_req(&self, pack: &Pack, game: &GameData, parser: &ModParser, _tree: &TreeData, cat: &SkillCatalog, edit: &TreeEdit, req: DeltaRequest) -> FastEvalResult {
        let mut diffs = [Some(self.tree_diff(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = [RefCell::new(diffs[0].as_mut().and_then(|d| d.rebuilt.take())), RefCell::new(diffs[1].as_mut().and_then(|d| d.rebuilt.take()))];
        let cx = DeltaCtx { snap: self, game, parser, cat, edit, structural, diffs, rebuilt, cells: Default::default() };
        let mut pass1_reused = 0;

        // Full DPS pass 1 over the edited inputs, once per weapon set (P1), projected per pass.
        let shared_cells: [OnceCell<SharedPass1>; 2] = [OnceCell::new(), OnceCell::new()];
        let shared = |f: &FullDpsSnapshot, ws: u8| -> &SharedPass1 {
            shared_cells[usize::from(ws - 1)].get_or_init(|| {
                let cur = cx.set(ws);
                let other = || {
                    let o = cx.set(3 - ws);
                    (&*o.tree_input, &*o.equipment)
                };
                run_pass1_shared(pack, game, cat, &f.doc, &f.options.build, &self.config, ws, &cur.tree_input, &cur.equipment, &other)
            })
        };

        // Re-run one stage over the edited inputs, reusing its pass 1 when inert; a Full DPS
        // pass (`pass` = its snapshot and skill) projects the shared pass 1 when it can.
        let mut run = |doc: &BuildDoc, opts: &Phase2Options, cached: Option<&Pass1Snapshot>, pass: Option<(&FullDpsSnapshot, &FullDpsSkill)>| -> Phase2Evaluation {
            let ws = eval_weapon_set(doc, opts);
            let cur = cx.set(ws);
            let other = || {
                let o = cx.set(3 - ws);
                (&*o.tree_input, &*o.equipment)
            };
            let pass1 = match cached.filter(|p| !cx.pass1_affects(p)) {
                Some(p) => {
                    pass1_reused += 1;
                    Cow::Borrowed(&p.output)
                }
                None => match pass.and_then(|(f, s)| shared(f, ws).for_skill(s.group, s.active_skill)) {
                    Some(p) => Cow::Owned(p),
                    None => Cow::Owned(run_pass1(pack, game, cat, doc, opts, &self.config, ws, &cur.tree_input, &cur.equipment, &other)),
                },
            };
            run_pass2_with_pass1(game, cat, doc, opts, Cow::Borrowed(&self.config), ws, &cur.tree_diagnostics, &cur.tree_input, &cur.equipment, pass1, None, Pass2Skills::Needed)
        };

        let (eval, main_reused) = if !req.need_main {
            (None, true)
        } else {
            let (base, read, opts) = if req.need_ehp {
                (&self.base_eval, &self.main_read, Cow::Borrowed(&self.opts))
            } else {
                (&self.main_no_ehp_eval, &self.main_no_ehp_read, Cow::Owned(Phase2Options { build: BuildOptions { skip_ehp: true, ..self.opts.build.clone() }, ..self.opts.clone() }))
            };
            if cx.affects(read) {
                (Some(Arc::new(run(&self.doc, &opts, Some(&self.main_pass1), None))), false)
            } else {
                (Some(Arc::clone(base)), true)
            }
        };

        let (mut passes_reused, mut passes_total) = (0, 0);
        let fulldps = match (&self.fulldps, req.need_fulldps) {
            (Some(f), true) => {
                let skills: Cow<'_, [FullDpsSkill]> = if cx.affects(&f.skills_read) {
                    // The shared pass 1 lists the skills exactly as `full_dps_skill_list_inputs`.
                    Cow::Owned(shared(f, f.weapon_set).skills.iter().filter(|s| selected(s, &f.options.selection)).cloned().collect())
                } else {
                    Cow::Borrowed(&f.skills)
                };
                passes_total = skills.len();
                let mut changed = skills.len() != f.passes.len();
                let rows: Vec<(Pass, Vec<Diagnostic>)> = skills
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let cached = f.passes.get(i).filter(|p| p.skill == *s);
                        match cached {
                            Some(p) if !cx.affects(&p.read) => {
                                passes_reused += 1;
                                (p.pass.clone(), p.diagnostics.clone())
                            }
                            _ => {
                                changed = true;
                                let eval = run(&f.doc, &pass_options(&f.options.build, s), cached.map(|p| &p.pass1), Some((f, s)));
                                finish_pass(cat, s, &eval)
                            }
                        }
                    })
                    .collect();
                Some(if changed { Arc::new(merge_passes(&rows, f.dot_cap)) } else { Arc::clone(&f.result) })
            }
            (None, true) => Some(Arc::new(FullDpsTotals::default().finish(game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP)))),
            _ => None,
        };
        FastEvalResult { eval, fulldps, main_reused, pass1_reused, passes_reused, passes_total }
    }

    /// Lazily look up or build the deterministic [`AttrLevelEntry`] for a granted-skill level
    /// tuple `lv_key` on base inputs (only called ~10 times per build even when 1,500+ overlays
    /// cross `Pass1AttrGuard`).
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_attr_level(
        &self,
        pack: &Pack,
        game: &GameData,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: [f64; 3],
    ) -> Arc<AttrLevelEntry> {
        let cell = {
            let hit = self.attr_level_cache.read().ok().and_then(|g| g.get(&lv_key).cloned());
            match hit {
                Some(c) => c,
                None => match self.attr_level_cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(lv_key).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        Arc::clone(cell.get_or_init(|| {
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            let base_set = &self.sets[ws_idx];
            let other = || {
                let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                (&o.tree_input, &*o.equipment)
            };
            let res_pools = [true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool];
            let pass1 = ReadTrace::isolated(|| {
                run_pass1_forced_attrs(
                    pack,
                    game,
                    cat,
                    &self.doc,
                    opts,
                    &self.config,
                    ws,
                    &base_set.tree_input,
                    &base_set.equipment,
                    &other,
                    forced_attrs,
                    Some(&base_set.init_cache),
                    Some(res_pools),
                    !self.main_pass1_needs_def_tail,
                )
            });
            Arc::new(AttrLevelEntry {
                pass1,
                forced_attrs,
                hits: std::sync::atomic::AtomicU32::new(0),
                p2_lazy: std::sync::OnceLock::new(),
            })
        }))
    }

    /// Lazily build and cache [`P1OverlayP2`] on an [`AttrLevelEntry`] starting on its 2nd hit so
    /// 1-hit attribute-level tuples skip Pass-2 cache + minion-base construction.
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_attr_level_p2<'a>(
        &self,
        entry: &'a AttrLevelEntry,
        game: &GameData,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
    ) -> Option<&'a P1OverlayP2> {
        if let Some(cached) = entry.p2_lazy.get() {
            return cached.as_ref();
        }
        if entry.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        entry
            .p2_lazy
            .get_or_init(|| {
                let base_c = self.main_p2_cache.as_ref()?;
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let (c, off, min, minion_read) = ReadTrace::isolated(|| {
                    let (mut c, off, min, mread) = build_sweep_p2_cache_for_level(
                        game,
                        cat,
                        &self.doc,
                        opts,
                        &self.config,
                        ws,
                        &base_set.tree_input,
                        &base_set.equipment,
                        &entry.pass1,
                        Some(entry.forced_attrs),
                        &self.main_offdef_plan,
                        base_c,
                        &self.main_offdef_minion_read,
                        &self.eq_read,
                        Some(&base_set.init_cache),
                    );
                    if c.minion_base.is_some() {
                        let ropts = SweepRunOpts {
                            skip_minion_defence: true,
                            plan: &self.main_offdef_plan,
                            attr_base: Some(entry.forced_attrs),
                            run_poff: false,
                            run_minion: true,
                            init_cache: Some(&base_set.init_cache),
                            equip_reused: true,
                            jewel_init: None,
                            pure_add_nodes: Some(&[]),
                            node_patch: None,
                            skip_perform: true,
                            skip_pre_def: false,
                            run_wither: false,
                            run_exposure: false,
                            reuse_skills: true,
                            reuse_ailments: true,
                            use_fast_minion: true,
                            fast_minion_skip_pools: true,
                            fast_minion_skip_asm: true,
                            p2_cache: Some(&c),
                            base_offence: &off,
                            base_minion: min.as_ref(),
                        };
                        let check = run_pass2_sweep(game, cat, &self.doc, opts, &self.config, ws, &base_set.tree_input, &base_set.equipment, Cow::Borrowed(&entry.pass1), &ropts);
                        let ok = min.as_ref().and_then(|m| m.get("CombinedDPS")).map(f64::to_bits)
                            == check.minion_output("CombinedDPS").map(f64::to_bits);
                        if !ok {
                            c.minion_base = None;
                        }
                    }
                    (c, off, min, mread)
                });
                let base_poff_differs = off.get("CombinedDPS").map(f64::to_bits)
                    != self.main_no_ehp_eval.offence.output.get("CombinedDPS").map(f64::to_bits);
                Some(P1OverlayP2 { p2_cache: c, base_offence: off, base_minion: min, base_poff_differs, minion_read })
            })
            .as_ref()
    }

    /// Lazily look up or build the deterministic [`P1OverlayEntry`] for `(p1_key, lv_key)` on
    /// `base + p1_key` (with optional `forced_attrs` supplied solely to `granted_skill_level`).
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_p1_overlay(
        &self,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
        p1_key: Vec<(bool, u32)>,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: Option<[f64; 3]>,
    ) -> Arc<P1OverlayEntry> {
        let cache_key = (p1_key, lv_key);
        let cell = {
            let hit = self.p1_overlay_cache.read().ok().and_then(|g| g.get(&cache_key).cloned());
            match hit {
                Some(c) => c,
                None => match self.p1_overlay_cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(cache_key.clone()).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        let p1_key = cache_key.0;
        Arc::clone(cell.get_or_init(|| {
            ReadTrace::isolated(|| {
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let mut p1_edit = TreeEdit::default();
                for &(is_ins, h) in &p1_key {
                    if is_ins {
                        p1_edit.add.push(h);
                    } else {
                        p1_edit.remove.push(h);
                    }
                }
                let p1_diff = self.tree_diff(parser, ws, &p1_edit);
                let p1_tin = match p1_diff.patch.as_ref() {
                    Some(p) => p.apply(&base_set.tree_input),
                    None => match p1_diff.rebuilt {
                        Some((_, t)) => t,
                        None => tree_input(&p1_edit.apply(parser, &base_set.effective), Arc::clone(&base_set.tree_input.passive_catalog)),
                    },
                };
                let p1_eq_reused = p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods);
                let p1_eq: Cow<'_, EquipmentState> = if p1_eq_reused {
                    Cow::Borrowed(&base_set.equipment)
                } else if !p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods) {
                    let mut key = p1_diff.removed_jewels.clone();
                    key.sort_unstable();
                    Cow::Owned(
                        equipment_without_plain_jewels(&base_set.equipment, &base_set.plain_jewels, &key)
                            .unwrap_or_else(|| self.equipment_for(game, parser, &p1_tin, base_set.weapon_set)),
                    )
                } else {
                    Cow::Owned(self.equipment_for(game, parser, &p1_tin, base_set.weapon_set))
                };
                let other = || {
                    let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                    (&o.tree_input, &*o.equipment)
                };
                let res_pools = [true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool];
                let ic_arg = Some((&base_set.init_cache, p1_eq_reused, p1_diff.patch.as_ref()));
                let (pass1, mut p1_trace, p1_guard) = run_pass1_traced_pools_out(pack, game, cat, &self.doc, opts, &self.config, ws, &p1_tin, &p1_eq, &other, res_pools, forced_attrs, ic_arg);
                p1_trace.merge(&self.eq_read);
                let same_as_base = pass1 == self.main_pass1.output;
                Arc::new(P1OverlayEntry {
                    pass1,
                    p1_trace,
                    p1_guard,
                    forced_attrs,
                    same_as_base,
                    hits: std::sync::atomic::AtomicU32::new(0),
                    p2_lazy: std::sync::OnceLock::new(),
                })
            })
        }))
    }

    /// Lazily build and cache [`P1OverlayP2`] on `entry` once a `!same_as_base` Pass-1 overlay key
    /// is hit repeatedly (`>= 2` times), skipping cache construction for 1-hit keys.
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_p1_overlay_p2<'a>(
        &self,
        entry: &'a P1OverlayEntry,
        game: &GameData,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
    ) -> Option<&'a P1OverlayP2> {
        if let Some(cached) = entry.p2_lazy.get() {
            return cached.as_ref();
        }
        if entry.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        entry
            .p2_lazy
            .get_or_init(|| {
                let base_c = self.main_p2_cache.as_ref()?;
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let base_attrs = entry.forced_attrs.or_else(|| entry.p1_guard.as_ref().map(|g| g.bounds.base)).or_else(|| self.main_pass1.attr_guard.as_ref().map(|g| g.bounds.base));
                let (c, off, min, minion_read) = ReadTrace::isolated(|| {
                    let (mut c, off, min, mread) = build_sweep_p2_cache_for_level(
                        game,
                        cat,
                        &self.doc,
                        opts,
                        &self.config,
                        ws,
                        &base_set.tree_input,
                        &base_set.equipment,
                        &entry.pass1,
                        base_attrs,
                        &self.main_offdef_plan,
                        base_c,
                        &self.main_offdef_minion_read,
                        &self.eq_read,
                        Some(&base_set.init_cache),
                    );
                    if c.minion_base.is_some() {
                        let ropts = SweepRunOpts {
                            skip_minion_defence: true,
                            plan: &self.main_offdef_plan,
                            attr_base: base_attrs,
                            run_poff: false,
                            run_minion: true,
                            init_cache: Some(&base_set.init_cache),
                            equip_reused: true,
                            jewel_init: None,
                            pure_add_nodes: Some(&[]),
                            node_patch: None,
                            skip_perform: true,
                            skip_pre_def: false,
                            run_wither: false,
                            run_exposure: false,
                            reuse_skills: true,
                            reuse_ailments: true,
                            use_fast_minion: true,
                            fast_minion_skip_pools: true,
                            fast_minion_skip_asm: true,
                            p2_cache: Some(&c),
                            base_offence: &off,
                            base_minion: min.as_ref(),
                        };
                        let check = run_pass2_sweep(game, cat, &self.doc, opts, &self.config, ws, &base_set.tree_input, &base_set.equipment, Cow::Borrowed(&entry.pass1), &ropts);
                        let ok = min.as_ref().and_then(|m| m.get("CombinedDPS")).map(f64::to_bits)
                            == check.minion_output("CombinedDPS").map(f64::to_bits);
                        if !ok {
                            c.minion_base = None;
                        }
                    }
                    (c, off, min, mread)
                });
                let base_poff_differs = off.get("CombinedDPS").map(f64::to_bits)
                    != self.main_no_ehp_eval.offence.output.get("CombinedDPS").map(f64::to_bits);
                Some(P1OverlayP2 { p2_cache: c, base_offence: off, base_minion: min, base_poff_differs, minion_read })
            })
            .as_ref()
    }

    /// Lightweight sweep evaluation for main-stage-only sweeps (e.g. `offence/defence`, `TotalEHP`,
    /// `Life`, `CombinedDPS`, `Minion.CombinedDPS`) scoped to [`SweepChannel`] (`OffenceOnly` /
    /// `DefenceOnly` for factored `offence_defence` Power Report evaluation): returns `None` when
    /// the base evaluation is provably reused (zero work), else returns [`SweepOutputs`] computed
    /// via [`run_pass2_sweep`] with zero `ConfigContext` / diagnostics / `MinionEvaluation` `ModDB` clones.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_tree_delta_sweep_ex(
        &self,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        edit: &TreeEdit,
        need_ehp: bool,
        skip_minion_defence: bool,
        offdef_only: bool,
        channel: SweepChannel,
    ) -> Option<SweepOutputs> {
        let mut diffs = [Some(self.tree_diff_sweep(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff_sweep(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = [RefCell::new(diffs[0].as_mut().and_then(|d| d.rebuilt.take())), RefCell::new(diffs[1].as_mut().and_then(|d| d.rebuilt.take()))];
        let cx = DeltaCtx { snap: self, game, parser, cat, edit, structural, diffs, rebuilt, cells: Default::default() };

        let use_offdef_p1 = offdef_only && !need_ehp && cx.p1_offdef_safe();
        let (p1_read, p1_guard) = if use_offdef_p1 {
            (&self.main_pass1_offdef_read, self.main_pass1_offdef_attr_guard.as_ref())
        } else {
            (&self.main_pass1.read, self.main_pass1.attr_guard.as_ref())
        };
        let p1_trace_affected = cx.affects(p1_read);
        let p1_affected = p1_trace_affected || cx.pass1_affects_with(p1_read, p1_guard);
        let read = if need_ehp {
            &self.main_read
        } else if offdef_only {
            &self.main_offdef_read
        } else {
            &self.main_no_ehp_read
        };
        let active_hit = match channel {
            SweepChannel::DefenceOnly if offdef_only && !need_ehp => cx.affects(&self.main_offdef_def_read),
            SweepChannel::OffenceOnly if offdef_only && !need_ehp => cx.affects(&self.main_offdef_poff_read) || cx.affects(&self.main_offdef_minion_read),
            _ => cx.affects(read),
        };
        if !p1_affected && !active_hit {
            return None;
        }
        let opts = if need_ehp {
            Cow::Borrowed(&self.opts)
        } else {
            Cow::Owned(Phase2Options { build: BuildOptions { skip_ehp: true, ..self.opts.build.clone() }, ..self.opts.clone() })
        };
        let ws = eval_weapon_set(&self.doc, &opts);
        let ws_idx = usize::from(ws.clamp(1, 2) - 1);
        let cur = cx.set_ex(ws, Some(opts.build.perform.buff_mode));
        let equip_reused = Arc::ptr_eq(&cur.equipment, &self.sets[ws_idx].equipment);
        let plain_jewels_only = cx.diffs[ws_idx]
            .as_ref()
            .is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(&self.sets[ws_idx], |m| self.sets[ws_idx].equipment_read.mod_can_affect(m)));
        let equip_safe_for_cache = equip_reused || plain_jewels_only;

        // Attr-level cache: when Pass 1 only fired due to `Pass1AttrGuard` crossing a granted-skill
        // level threshold (no other Pass-1 read affected), reuse a deterministic per-level entry.
        let attr_level_entry: Option<(Arc<AttrLevelEntry>, [f64; 3])> = if !p1_trace_affected
            && p1_affected
            && use_offdef_p1
            && !cx.structural
            && equip_safe_for_cache
        {
            p1_guard.and_then(|g| {
                let new_attrs = cx.pass1_attr_delta(g)?;
                let lv_key = g.bounds.levels_for(new_attrs);
                Some((self.get_or_build_attr_level(pack, game, cat, &opts, ws, lv_key, new_attrs), new_attrs))
            })
        } else {
            None
        };
        let attr_level_p2: Option<&P1OverlayP2> = if let Some((entry, _)) = &attr_level_entry {
            self.get_or_build_attr_level_p2(entry, game, cat, &opts, ws)
        } else {
            None
        };
        let mut p1_uncached = p1_affected && attr_level_p2.is_none();

        // Effects-only Pass-1 fast path: when Pass 1 fired ONLY on `collect_effects` reads (e.g.
        // `CurseEffect`, `CurseEffectOnSelf`, `Magnitude`, `EnemyModifier`, `BuffEffect`,
        // `AuraEffect`) and Stage A (skill resolution + minion setups + reservations) is inert,
        // skip `p1_overlay_cache` and recompute only `collect_effects` over cached Stage-A skills.
        let p1_effects_only = p1_uncached
            && attr_level_entry.is_none()
            && use_offdef_p1
            && !cx.structural
            && equip_safe_for_cache
            && self.main_pass1_stage_a.as_ref().is_some_and(|sa| !cx.affects(&sa.read) && !cx.pass1_affects_with(&sa.read, p1_guard));

        // General Pass-1 overlay cache: when Pass 1 fired on a plain patch (e.g. `GemProperty`,
        // `CurseEffect`, `Magnitude`, `EnemyModifier` on repeated path prefixes), factor out ONLY
        // the `p1_read`-affecting nodes/jewels, cache `(Pass1Output, p1_trace, p1_guard, p2_cache)`
        // on `base + p1_key`, and reuse whenever the remaining non-`p1` mods are provably inert.
        let p1_overlay_entry: Option<Arc<P1OverlayEntry>> = if p1_uncached
            && attr_level_entry.is_none()
            && !p1_effects_only
            && use_offdef_p1
            && !cx.structural
            && equip_safe_for_cache
            && !self.uses_ws2
            && !p1_read.stats.contains_key("Multiplier:AllocatedNotable")
            && !p1_read.stats.contains_key("Multiplier:AllocatedMastery")
        {
            cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref()).and_then(|patch| {
                let base_set = &self.sets[ws_idx];
                let mut p1_key: Vec<(bool, u32)> = Vec::new();
                let mut rest_mods: Vec<&Mod> = Vec::new();
                let mut ok = true;
                enum OpRef<'a> { Insert(&'a NodeInput), Remove(usize) }
                let mut ops_buf: Vec<OpRef<'_>> = Vec::new();
                match patch {
                    NodePatch::Insert { node, .. } => ops_buf.push(OpRef::Insert(node)),
                    NodePatch::Remove { pos } => ops_buf.push(OpRef::Remove(*pos)),
                    NodePatch::Batch(ops) => {
                        ops_buf.reserve(ops.len());
                        for op in ops {
                            match op {
                                PatchOp::Insert { node, .. } => ops_buf.push(OpRef::Insert(node)),
                                PatchOp::Remove { pos } => ops_buf.push(OpRef::Remove(*pos)),
                            }
                        }
                    }
                }
                for op in ops_buf {
                    match op {
                        OpRef::Insert(node) => {
                            if node.alloc_mode != 0 || node.kind == NodeKind::Keystone {
                                ok = false;
                                break;
                            }
                            if node.mods.iter().any(|m| self.mod_can_affect(cat, p1_read, m)) {
                                p1_key.push((true, node.id));
                            } else {
                                rest_mods.extend(node.mods.iter());
                            }
                        }
                        OpRef::Remove(pos) => {
                            let Some(old) = base_set.tree_input.nodes.get(pos) else {
                                ok = false;
                                break;
                            };
                            if old.alloc_mode != 0 || old.kind == NodeKind::Keystone {
                                ok = false;
                                break;
                            }
                            let pj_mods: &[Mod] = base_set.plain_jewels.get(&old.id).map_or(&[], |pj| pj.diff_mods.as_slice());
                            if old.mods.iter().chain(pj_mods.iter()).any(|m| self.mod_can_affect(cat, p1_read, m)) {
                                p1_key.push((false, old.id));
                            } else {
                                rest_mods.extend(old.mods.iter());
                                rest_mods.extend(pj_mods.iter());
                            }
                        }
                    }
                }
                if !ok || p1_key.is_empty() || p1_key.len() > 16 {
                    return None;
                }
                p1_key.sort_unstable();
                // Gate `p1_overlay_cache` construction on 2nd+ hit of `p1_key`: 1-hit keys run
                // fast `run_pass1_cached` directly instead of paying for traced cache construction.
                let repeated = match self.p1_key_seen.lock() {
                    Ok(mut g) => g.insert(p1_key.clone(), ()).is_some(),
                    Err(_) => true,
                };
                if !repeated {
                    return None;
                }
                let entry = self.get_or_build_p1_overlay(pack, game, parser, cat, &opts, ws, p1_key.clone(), Vec::new(), None);
                if rest_mods.iter().any(|m| self.mod_can_affect(cat, &entry.p1_trace, m)) {
                    return None;
                }
                if let Some(g) = &entry.p1_guard {
                    let pure_add = edit.remove.is_empty() && edit.attr.is_empty();
                    let pure_rem = edit.add.is_empty() && edit.add_mode.is_empty() && edit.attr.is_empty() && edit.grant.is_empty();
                    match check_mods_attr_guard(g, &rest_mods, pure_add, pure_rem) {
                        AttrGuardCheck::Unchanged => {}
                        AttrGuardCheck::Unsupported => return None,
                        AttrGuardCheck::Crossed(new_attrs) => {
                            let lv_key = g.bounds.levels_for(new_attrs);
                            let lv_entry = self.get_or_build_p1_overlay(pack, game, parser, cat, &opts, ws, p1_key, lv_key, Some(new_attrs));
                            if rest_mods.iter().any(|m| self.mod_can_affect(cat, &lv_entry.p1_trace, m)) {
                                return None;
                            }
                            return Some(lv_entry);
                        }
                    }
                }
                Some(entry)
            })
        } else {
            None
        };
        let p1_overlay_p2: Option<&P1OverlayP2> = if let Some(entry) = &p1_overlay_entry {
            ReadTrace::record_merge(&entry.p1_trace);
            if let Some(g) = &entry.p1_guard {
                record_attr_guard_axes(g);
            }
            if entry.same_as_base {
                p1_uncached = false;
                if offdef_only && !need_ehp && !cx.affects(&self.main_offdef_p2_read) {
                    return None;
                }
                None
            } else {
                let p2 = self.get_or_build_p1_overlay_p2(entry, game, cat, &opts, ws);
                if p2.is_some() {
                    p1_uncached = false;
                }
                p2
            }
        } else {
            None
        };

        let other = || {
            let o = cx.set(3 - ws);
            (&*o.tree_input, &*o.equipment)
        };
        let node_patch = if cur.tree_borrowed_for_patch {
            cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref())
        } else {
            None
        };
        let pure_add_vec: Option<Vec<&NodeInput>> = if equip_reused && !cx.structural {
            match cx.diffs[ws_idx].as_ref() {
                Some(d) if d.is_empty() => Some(Vec::new()),
                Some(d) => match d.patch.as_ref() {
                    Some(NodePatch::Insert { node, .. }) => Some(vec![node]),
                    Some(NodePatch::Batch(ops)) if ops.iter().all(|op| matches!(op, PatchOp::Insert { .. })) => Some(
                        ops.iter()
                            .filter_map(|op| match op {
                                PatchOp::Insert { node, .. } => Some(node),
                                PatchOp::Remove { .. } => None,
                            })
                            .collect(),
                    ),
                    _ => None,
                },
                None => None,
            }
        } else {
            None
        };
        let mut p1_stage_a_reused = false;
        let mut p1_enemy_fx_only = false;
        let pass1: Cow<'_, Pass1Output> = if !p1_affected {
            Cow::Borrowed(&self.main_pass1.output)
        } else if let Some((entry, _)) = &attr_level_entry {
            Cow::Borrowed(&entry.pass1)
        } else if let Some(entry) = &p1_overlay_entry {
            if entry.same_as_base {
                Cow::Borrowed(&self.main_pass1.output)
            } else {
                Cow::Borrowed(&entry.pass1)
            }
        } else if p1_effects_only {
            let sa = self.main_pass1_stage_a.as_ref().expect("p1_effects_only");
            let skip_p1_def_tail = !self.main_pass1_needs_def_tail
                && !sa.def_tail_needed
                && !cx.any_diff_mod(|m| {
                    m.tags.iter().any(|t| {
                        matches!(
                            t.kind,
                            Some(
                                pob2_mods::TagKind::Condition
                                    | pob2_mods::TagKind::PerStat
                                    | pob2_mods::TagKind::StatThreshold
                                    | pob2_mods::TagKind::Multiplier
                                    | pob2_mods::TagKind::MultiplierThreshold
                            )
                        )
                    })
                });
            let base_p1 = &self.main_pass1.output;
            let fresh_fx = run_pass1_effects_only(
                game,
                cat,
                &self.doc,
                &opts,
                &self.config,
                &cur.tree_input,
                &cur.equipment,
                sa,
                &base_p1.effects,
                Some(&self.sets[ws_idx].init_cache),
                equip_reused,
                cur.jewel_init.as_deref(),
                pure_add_vec.as_deref(),
                node_patch,
                skip_p1_def_tail,
            );
            if fresh_fx == base_p1.effects {
                p1_uncached = false;
                if offdef_only && !need_ehp && !cx.affects(&self.main_offdef_p2_read) {
                    return None;
                }
                Cow::Borrowed(base_p1)
            } else {
                p1_stage_a_reused = true;
                let base_fx = &base_p1.effects;
                p1_enemy_fx_only = fresh_fx.player_mods == base_fx.player_mods
                    && fresh_fx.player_conditions == base_fx.player_conditions
                    && fresh_fx.player_multipliers == base_fx.player_multipliers
                    && fresh_fx.minion_buffs == base_fx.minion_buffs
                    && fresh_fx.exposure == base_fx.exposure
                    && fresh_fx.frost_bomb_exposure_cap.to_bits() == base_fx.frost_bomb_exposure_cap.to_bits();
                let mut out = base_p1.clone();
                out.effects = fresh_fx;
                Cow::Owned(out)
            }
        } else {
            let p1_pools = (use_offdef_p1 && !cx.structural).then_some([true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool]);
            let skip_p1_def_tail = use_offdef_p1
                && !cx.structural
                && !self.main_pass1_needs_def_tail
                && !cx.any_diff_mod(|m| {
                    m.tags.iter().any(|t| {
                        matches!(
                            t.kind,
                            Some(
                                pob2_mods::TagKind::Condition
                                    | pob2_mods::TagKind::PerStat
                                    | pob2_mods::TagKind::StatThreshold
                                    | pob2_mods::TagKind::Multiplier
                                    | pob2_mods::TagKind::MultiplierThreshold
                            )
                        )
                    })
                });
            let fresh = run_pass1_cached(
                pack,
                game,
                cat,
                &self.doc,
                &opts,
                &self.config,
                ws,
                &cur.tree_input,
                &cur.equipment,
                &other,
                Some(&self.sets[ws_idx].init_cache),
                equip_reused,
                cur.jewel_init.as_deref(),
                pure_add_vec.as_deref(),
                node_patch,
                p1_pools,
                skip_p1_def_tail,
            );
            if fresh == self.main_pass1.output {
                p1_uncached = false;
                if offdef_only && !need_ehp && !cx.affects(&self.main_offdef_p2_read) {
                    return None;
                }
                Cow::Borrowed(&self.main_pass1.output)
            } else {
                Cow::Owned(fresh)
            }
        };

        let off_skip_perform_safe = channel == SweepChannel::OffenceOnly
            && offdef_only
            && !need_ehp
            && !self.main_offdef_plan.is_full()
            && !cx.any_diff_mod(|m| is_off_unsafe_mod_for(m, &self.main_offdef_poff_read) || is_off_unsafe_mod_for(m, &self.main_offdef_minion_read));
        let p1_player_fx_same = !p1_uncached
            || p1_enemy_fx_only
            || (pass1.effects.player_conditions == self.main_pass1.output.effects.player_conditions
                && (pass1.effects.player_mods == self.main_pass1.output.effects.player_mods
                    || !pass1.effects.player_mods.iter().any(|m| is_off_unsafe_mod_for(m, &self.main_offdef_poff_read) || is_off_unsafe_mod_for(m, &self.main_offdef_minion_read))));
        let plan = if offdef_only
            && !need_ehp
            && (!p1_uncached || p1_stage_a_reused || attr_level_entry.is_some() || (channel == SweepChannel::OffenceOnly && p1_player_fx_same))
            && cx.offdef_plan_safe(&self.main_offdef_plan)
        {
            if channel == SweepChannel::OffenceOnly && off_skip_perform_safe && self.main_off_plan.skip_defence_core && p1_player_fx_same {
                &self.main_off_plan
            } else {
                &self.main_offdef_plan
            }
        } else {
            &OffDefPlan::NONE
        };
        let base_eval = if need_ehp { &self.base_eval } else { &self.main_no_ehp_eval };
        let has_minion = base_eval.minion.is_some();
        let active_p2_ov = attr_level_p2.or(p1_overlay_p2);
        let (base_offence, base_minion): (&Output, Option<&Output>) = if let Some(p2) = active_p2_ov {
            (&p2.base_offence, p2.base_minion.as_ref())
        } else {
            (&base_eval.offence.output, base_eval.minion.as_ref().map(|m| &m.output))
        };
        let (run_poff, run_minion) = if channel == SweepChannel::DefenceOnly && offdef_only && !need_ehp {
            (false, false)
        } else if offdef_only && !need_ehp && !p1_uncached && !cx.structural {
            if let Some(p2) = active_p2_ov {
                (p2.base_poff_differs || cx.affects(&self.main_offdef_poff_read), has_minion && cx.affects(&p2.minion_read))
            } else {
                (cx.affects(&self.main_offdef_poff_read), has_minion && cx.affects(&self.main_offdef_minion_read))
            }
        } else {
            (true, true)
        };
        let p2_cache = if let Some(p2) = active_p2_ov {
            Some(&p2.p2_cache)
        } else if attr_level_entry.is_some() {
            None
        } else {
            self.main_p2_cache.as_ref()
        };
        let skip_perform = !p1_uncached
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.is_some_and(|c| !cx.affects(if off_skip_perform_safe { &c.off_perform_read } else { &c.perform_read }));
        let skip_pre_def = !skip_perform
            && !p1_uncached
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.is_some_and(|c| !cx.affects(&c.pre_def_read));
        let (run_wither, run_exposure) = if skip_perform || skip_pre_def {
            match p2_cache {
                Some(c) if c.wither_separable => (cx.affects(&c.wither_read), cx.affects(&c.exposure_read)),
                _ => (false, false),
            }
        } else {
            (false, false)
        };
        let reuse_skills = (!p1_uncached || p1_enemy_fx_only)
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.is_some_and(|c| !cx.affects(&c.skill_build_read));
        let reuse_ailments = reuse_skills
            && p2_cache.is_some_and(|c| {
                !cx.affects(&c.ailments_read)
                    && (!p1_enemy_fx_only
                        || (!pass1.effects.enemy_mods.iter().any(|m| c.ailments_read.mod_can_affect(m))
                            && !pass1.effects.enemy_conditions.iter().any(|cn| c.ailments_read.actor_conditions.contains(cn.as_str()))))
            });
        let use_fast_minion = skip_minion_defence
            && run_minion
            && (!p1_uncached || p1_enemy_fx_only)
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.and_then(|c| c.minion_base.as_ref()).is_some_and(|mb| {
                !cx.affects(&mb.extra_aura_read)
                    && !cx.any_diff_mod(|m| {
                        m.name == "MinionModifier"
                            && !matches!(&m.value, ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) if crate::minions::minion_inner_mod_fast_safe(mb, inner))
                    })
            });
        let attr_base = match &attr_level_entry {
            Some((_, new_attrs)) => Some(*new_attrs),
            None => match &p1_overlay_entry {
                Some(entry) => entry.forced_attrs.or_else(|| entry.p1_guard.as_ref().map(|g| g.bounds.base)),
                None if !p1_affected => self.main_pass1.attr_guard.as_ref().map(|g| g.bounds.base),
                None => None,
            },
        };
        let (fast_minion_skip_pools, fast_minion_skip_asm) = if use_fast_minion {
            if let Some(mb) = p2_cache.and_then(|c| c.minion_base.as_ref()) {
                let mut sp = mb.pools_skip_safe && !mb.off_reads_pools;
                let mut sa = sp && mb.asm_skip_safe;
                if sp {
                    cx.any_diff_mod(|m| {
                        if m.name != "MinionModifier" {
                            return false;
                        }
                        if let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) = &m.value {
                            if !crate::minions::minion_inner_mod_pool_skip_safe(inner) {
                                sp = false;
                                sa = false;
                                return true;
                            }
                            if sa && mb.asm_read.mod_can_affect(inner) {
                                sa = false;
                            }
                        } else {
                            sp = false;
                            sa = false;
                            return true;
                        }
                        false
                    });
                }
                (sp, sa)
            } else {
                (false, false)
            }
        } else {
            (false, false)
        };
        let ropts = SweepRunOpts {
            skip_minion_defence,
            plan,
            attr_base,
            run_poff,
            run_minion,
            init_cache: Some(&self.sets[ws_idx].init_cache),
            equip_reused,
            jewel_init: cur.jewel_init.as_deref(),
            pure_add_nodes: pure_add_vec.as_deref(),
            node_patch,
            skip_perform,
            skip_pre_def,
            run_wither,
            run_exposure,
            reuse_skills,
            reuse_ailments,
            use_fast_minion,
            fast_minion_skip_pools,
            fast_minion_skip_asm,
            p2_cache,
            base_offence,
            base_minion,
        };
        Some(run_pass2_sweep(game, cat, &self.doc, &opts, &self.config, ws, &cur.tree_input, &cur.equipment, pass1, &ropts))
    }
}
