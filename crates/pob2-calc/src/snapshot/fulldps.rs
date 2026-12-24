//! Re-evaluating Full DPS after a tree edit.

use super::*;

impl BaseSnapshot {
    /// Lazily look up or build the deterministic [`FullDpsP1Entry`] for a granted-skill level tuple
    /// `lv_key` on weapon set `ws` (for Full DPS overlays that only cross `Pass1AttrGuard`).
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_fulldps_shared_attr_level(
        &self,
        f: &FullDpsSnapshot,
        pack: &Pack,
        game: &GameData,
        cat: &SkillCatalog,
        ws: u8,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: [f64; 3],
    ) -> Arc<FullDpsP1Entry> {
        let ws_idx = usize::from(ws.clamp(1, 2) - 1);
        let cache = &f.shared_attr_cache[ws_idx];
        let cell = {
            let hit = cache.read().ok().and_then(|g| g.get(&lv_key).cloned());
            match hit {
                Some(c) => c,
                None => match cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(lv_key).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        Arc::clone(cell.get_or_init(|| {
            ReadTrace::isolated(|| {
                let base_set = &self.sets[ws_idx];
                let other = || {
                    let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                    (&o.tree_input, &*o.equipment)
                };
                let (sh, mut p1_trace, p1_guard) = run_pass1_shared_traced_overlay(
                    pack,
                    game,
                    cat,
                    &f.doc,
                    &f.options.build,
                    &self.config,
                    ws,
                    &base_set.tree_input,
                    &base_set.equipment,
                    &other,
                    Some(forced_attrs),
                    Some((&base_set.init_cache, true, None)),
                );
                p1_trace.merge(&self.eq_read);
                let same_as_base = f.shared_base[ws_idx].as_ref().is_some_and(|b| b.base() == sh.base() && b.skills == sh.skills);
                let skills_same = sh.skills.iter().filter(|s| selected(s, &f.options.selection)).eq(f.skills.iter());
                Arc::new(FullDpsP1Entry {
                    p1_key: Vec::new(),
                    shared: sh,
                    p1_trace,
                    p1_guard,
                    same_as_base,
                    skills_same,
                    forced_attrs: Some(forced_attrs),
                    hits: std::sync::atomic::AtomicU32::new(0),
                    p2_lazy: std::sync::OnceLock::new(),
                })
            })
        }))
    }

    /// Lazily look up or build the deterministic [`FullDpsP1Entry`] for a repeated Pass-1 overlay
    /// `(p1_key, lv_key)` on `base + p1_key` (with optional `forced_attrs`).
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_fulldps_p1_overlay(
        &self,
        f: &FullDpsSnapshot,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        ws: u8,
        p1_key: Vec<(bool, u32)>,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: Option<[f64; 3]>,
    ) -> Arc<FullDpsP1Entry> {
        let ws_idx = usize::from(ws.clamp(1, 2) - 1);
        let cache = &f.shared_p1_overlay_cache[ws_idx];
        let cache_key = (p1_key, lv_key);
        let cell = {
            let hit = cache.read().ok().and_then(|g| g.get(&cache_key).cloned());
            match hit {
                Some(c) => c,
                None => match cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(cache_key.clone()).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        let p1_key = cache_key.0;
        Arc::clone(cell.get_or_init(|| {
            ReadTrace::isolated(|| {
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
                let ic_arg = Some((&base_set.init_cache, p1_eq_reused, p1_diff.patch.as_ref()));
                let (sh, mut p1_trace, p1_guard) = run_pass1_shared_traced_overlay(
                    pack,
                    game,
                    cat,
                    &f.doc,
                    &f.options.build,
                    &self.config,
                    ws,
                    &p1_tin,
                    &p1_eq,
                    &other,
                    forced_attrs,
                    ic_arg,
                );
                p1_trace.merge(&self.eq_read);
                let same_as_base = f.shared_base[ws_idx].as_ref().is_some_and(|b| b.base() == sh.base() && b.skills == sh.skills);
                let skills_same = sh.skills.iter().filter(|s| selected(s, &f.options.selection)).eq(f.skills.iter());
                Arc::new(FullDpsP1Entry {
                    p1_key,
                    shared: sh,
                    p1_trace,
                    p1_guard,
                    same_as_base,
                    skills_same,
                    forced_attrs,
                    hits: std::sync::atomic::AtomicU32::new(0),
                    p2_lazy: std::sync::OnceLock::new(),
                })
            })
        }))
    }

    /// Lazily build and cache [`FullDpsP1OverlayP2`] on a repeated [`FullDpsP1Entry`] starting on
    /// its 2nd hit so 1-hit Pass-1 keys skip Pass-2 cache construction.
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_fulldps_p1_p2<'a>(
        &self,
        f: &FullDpsSnapshot,
        entry: &'a FullDpsP1Entry,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        ws: u8,
    ) -> Option<&'a FullDpsP1OverlayP2> {
        if entry.same_as_base || !entry.skills_same {
            return None;
        }
        if let Some(cached) = entry.p2_lazy.get() {
            return cached.as_ref();
        }
        if entry.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        entry
            .p2_lazy
            .get_or_init(|| {
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let p2 = ReadTrace::isolated(|| {
                    let p1_pair: Option<(TreeInput, EquipmentState)> = if entry.p1_key.is_empty() {
                        None
                    } else {
                        let mut p1_edit = TreeEdit::default();
                        for &(is_ins, h) in &entry.p1_key {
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
                        let p1_eq = if p1_eq_reused {
                            (*base_set.equipment).clone()
                        } else if !p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods) {
                            let mut key = p1_diff.removed_jewels.clone();
                            key.sort_unstable();
                            equipment_without_plain_jewels(&base_set.equipment, &base_set.plain_jewels, &key)
                                .unwrap_or_else(|| self.equipment_for(game, parser, &p1_tin, base_set.weapon_set))
                        } else {
                            self.equipment_for(game, parser, &p1_tin, base_set.weapon_set)
                        };
                        Some((p1_tin, p1_eq))
                    };
                    build_fulldps_p1_overlay_p2(
                        game,
                        cat,
                        &f.doc,
                        &f.options.build,
                        &self.config,
                        ws,
                        &base_set.tree_input,
                        &base_set.equipment,
                        p1_pair.as_ref().map(|(t, _)| t),
                        p1_pair.as_ref().map(|(_, e)| e),
                        &base_set.init_cache,
                        &self.eq_read,
                        &f.groups,
                        &f.passes,
                        &entry.shared,
                        entry.forced_attrs,
                    )
                });
                Some(p2)
            })
            .as_ref()
    }

    /// Fast sweep evaluation for Full-DPS-only sweeps (`FullDPS`, `FullDotDPS`, `AllDPS` when
    /// `FullDPS` has rows): uses `tree_diff_sweep`, `PlainJewelInitCache`, cached `SharedPass1`
    /// (`AttrLevelCache` + `CachedPass1StageA` + `run_pass1_shared_cached`), shared per-`(ws, main_skill)`
    /// post-perform `Env`s with offence-only `off_plan` (`skip_defence_core`), and per-pass
    /// minimal traces + `CachedActiveSkill` / `CachedAilments` / `CachedMinionBase` + cached
    /// `InfernalLegion`. Returns `None` when the base [`FullDpsResult`] is provably reused.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_fulldps_sweep(
        &self,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        edit: &TreeEdit,
    ) -> Option<Arc<FullDpsResult>> {
        let f = self.fulldps.as_ref()?;
        let mut diffs = [Some(self.tree_diff_sweep(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff_sweep(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = [RefCell::new(diffs[0].as_mut().and_then(|d| d.rebuilt.take())), RefCell::new(diffs[1].as_mut().and_then(|d| d.rebuilt.take()))];
        let cx = DeltaCtx { snap: self, game, parser, cat, edit, structural, diffs, rebuilt, cells: Default::default() };

        // Quick inert check across the skill list and every pass using minimal verified traces.
        let skills_affected = cx.pass1_affects_with(&f.skills_read, f.skills_guard.as_ref());
        let any_pass_hit = skills_affected
            || f.passes.iter().any(|p| match &p.fast {
                Some(pf) if pf.verified => cx.pass1_affects_with(&p.pass1.read, p.pass1.attr_guard.as_ref()) || cx.affects(&pf.p2_read),
                _ => cx.affects(&p.read),
            });
        if !any_pass_hit {
            return None;
        }

        // Lazy per-weapon-set `SharedPass1` computation using AttrLevelCache / CachedPass1StageA /
        // `shared_p1_overlay_cache` / cached Pass 1.
        struct WsShared {
            sh: Cow<'static, SharedPass1>,
            p1_enemy_fx_only: bool,
            p1_unchanged_from_base: bool,
            attr_base: Option<[f64; 3]>,
            entry: Option<Arc<FullDpsP1Entry>>,
        }
        let shared_cells: [OnceCell<WsShared>; 2] = [OnceCell::new(), OnceCell::new()];
        let get_shared = |ws: u8| -> &WsShared {
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            shared_cells[ws_idx].get_or_init(|| {
                let p1_read = &f.shared_read[ws_idx];
                let p1_guard = f.shared_guard[ws_idx].as_ref();
                let p1_trace_affected = cx.affects(p1_read);
                let p1_affected = p1_trace_affected || cx.pass1_affects_with(p1_read, p1_guard);
                if !p1_affected {
                    if let Some(base_sh) = f.shared_base[ws_idx].as_ref() {
                        return WsShared {
                            sh: Cow::Owned(base_sh.clone()),
                            p1_enemy_fx_only: false,
                            p1_unchanged_from_base: true,
                            attr_base: p1_guard.map(|g| g.bounds.base),
                            entry: None,
                        };
                    }
                }
                let cur = cx.set_ex(ws, Some(f.options.build.perform.buff_mode));
                let equip_reused = Arc::ptr_eq(&cur.equipment, &self.sets[ws_idx].equipment);
                let plain_jewels_only = cx.diffs[ws_idx]
                    .as_ref()
                    .is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(&self.sets[ws_idx], |m| self.sets[ws_idx].equipment_read.mod_can_affect(m)));
                let equip_safe = equip_reused || plain_jewels_only;

                // 1. AttrLevelCache when Pass 1 only crossed `Pass1AttrGuard`.
                if !p1_trace_affected && p1_affected && !cx.structural && equip_safe {
                    if let Some((new_attrs, lv_key)) = p1_guard.and_then(|g| {
                        let na = cx.pass1_attr_delta(g)?;
                        Some((na, g.bounds.levels_for(na)))
                    }) {
                        let entry = self.get_or_build_fulldps_shared_attr_level(f, pack, game, cat, ws, lv_key, new_attrs);
                        ReadTrace::record_merge(&entry.p1_trace);
                        return WsShared {
                            sh: Cow::Owned(entry.shared.clone()),
                            p1_enemy_fx_only: false,
                            p1_unchanged_from_base: entry.same_as_base,
                            attr_base: Some(new_attrs),
                            entry: Some(entry),
                        };
                    }
                }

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
                let skip_p1_def_tail = !cx.structural
                    && !f.shared_def_needed[ws_idx]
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

                // 2. Stage-A effects-only fast path (`CurseEffect`, `AuraEffect`, `BuffEffect`, `Magnitude`, `EnemyModifier`).
                if !cx.structural && equip_safe {
                    if let (Some(base_sh), Some(sa)) = (f.shared_base[ws_idx].as_ref(), f.shared_stage_a[ws_idx].as_ref()) {
                        if !cx.affects(&sa.read) && !cx.pass1_affects_with(&sa.read, p1_guard) {
                            let popts = Phase2Options { build: BuildOptions { weapon_set: Some(ws), ..f.options.build.clone() }, main_socket_group: None, main_active_skill: None };
                            let fresh_fx = run_pass1_effects_only(
                                game,
                                cat,
                                &f.doc,
                                &popts,
                                &self.config,
                                &cur.tree_input,
                                &cur.equipment,
                                sa,
                                &base_sh.base().effects,
                                Some(&self.sets[ws_idx].init_cache),
                                equip_reused,
                                cur.jewel_init.as_deref(),
                                pure_add_vec.as_deref(),
                                node_patch,
                                skip_p1_def_tail && !sa.def_tail_needed,
                            );
                            if fresh_fx == base_sh.base().effects {
                                return WsShared {
                                    sh: Cow::Owned(base_sh.clone()),
                                    p1_enemy_fx_only: false,
                                    p1_unchanged_from_base: true,
                                    attr_base: p1_guard.map(|g| g.bounds.base),
                                    entry: None,
                                };
                            }
                            let base_fx = &base_sh.base().effects;
                            let enemy_only = fresh_fx.player_mods == base_fx.player_mods
                                && fresh_fx.player_conditions == base_fx.player_conditions
                                && fresh_fx.player_multipliers == base_fx.player_multipliers
                                && fresh_fx.minion_buffs == base_fx.minion_buffs
                                && fresh_fx.exposure == base_fx.exposure
                                && fresh_fx.frost_bomb_exposure_cap.to_bits() == base_fx.frost_bomb_exposure_cap.to_bits();
                            return WsShared {
                                sh: Cow::Owned(base_sh.with_effects(fresh_fx)),
                                p1_enemy_fx_only: enemy_only,
                                p1_unchanged_from_base: false,
                                attr_base: p1_guard.map(|g| g.bounds.base),
                                entry: None,
                            };
                        }
                    }
                }

                // 3. Repeated Pass-1 overlay cache: factor out ONLY `p1_read`-affecting nodes/jewels
                //    from plain path overlays and cache `(SharedPass1, p1_trace, p1_guard, p2_lazy)`.
                if !cx.structural
                    && equip_safe
                    && !self.uses_ws2
                    && !p1_read.stats.contains_key("Multiplier:AllocatedNotable")
                    && !p1_read.stats.contains_key("Multiplier:AllocatedMastery")
                {
                    let ovr_entry: Option<Arc<FullDpsP1Entry>> = cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref()).and_then(|patch| {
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
                        let repeated = match f.shared_p1_key_seen[ws_idx].lock() {
                            Ok(mut g) => g.insert(p1_key.clone(), ()).is_some(),
                            Err(_) => true,
                        };
                        if !repeated {
                            return None;
                        }
                        let entry = self.get_or_build_fulldps_p1_overlay(f, pack, game, parser, cat, ws, p1_key.clone(), Vec::new(), None);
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
                                    let lv_entry = self.get_or_build_fulldps_p1_overlay(f, pack, game, parser, cat, ws, p1_key, lv_key, Some(new_attrs));
                                    if rest_mods.iter().any(|m| self.mod_can_affect(cat, &lv_entry.p1_trace, m)) {
                                        return None;
                                    }
                                    return Some(lv_entry);
                                }
                            }
                        }
                        Some(entry)
                    });
                    if let Some(entry) = ovr_entry {
                        ReadTrace::record_merge(&entry.p1_trace);
                        if let Some(g) = &entry.p1_guard {
                            record_attr_guard_axes(g);
                        }
                        let attr_base = entry.forced_attrs.or_else(|| entry.p1_guard.as_ref().map(|g| g.bounds.base));
                        return WsShared {
                            sh: Cow::Owned(entry.shared.clone()),
                            p1_enemy_fx_only: false,
                            p1_unchanged_from_base: entry.same_as_base,
                            attr_base,
                            entry: Some(entry),
                        };
                    }
                }

                // 4. Cached `run_pass1_shared_cached`.
                let other_tin: OnceCell<Cow<'_, TreeInput>> = OnceCell::new();
                let other = || {
                    let o = cx.set(3 - ws);
                    let ot = other_tin.get_or_init(|| cx.materialized_tree_input(3 - ws));
                    (ot.as_ref(), &*o.equipment)
                };
                let fresh = run_pass1_shared_cached(
                    pack,
                    game,
                    cat,
                    &f.doc,
                    &f.options.build,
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
                    skip_p1_def_tail,
                );
                let unchanged = f.shared_base[ws_idx].as_ref().is_some_and(|b| b.base() == fresh.base() && b.skills == fresh.skills);
                WsShared {
                    sh: Cow::Owned(fresh),
                    p1_enemy_fx_only: false,
                    p1_unchanged_from_base: unchanged,
                    attr_base: None,
                    entry: None,
                }
            })
        };

        // Helper for rare full-pass fallback (`run_pass2_with_pass1`).
        let run_full_fallback = |s: &FullDpsSkill, cached: Option<&PassSnapshot>| -> (Pass, Vec<Diagnostic>) {
            let popts = pass_options(&f.options.build, s);
            let ws = eval_weapon_set(&f.doc, &popts);
            let cur = cx.set(ws);
            let tin = cx.materialized_tree_input(ws);
            let other_tin: OnceCell<Cow<'_, TreeInput>> = OnceCell::new();
            let other = || {
                let o = cx.set(3 - ws);
                let ot = other_tin.get_or_init(|| cx.materialized_tree_input(3 - ws));
                (ot.as_ref(), &*o.equipment)
            };
            let pass1 = match cached.map(|p| &p.pass1).filter(|p| !cx.pass1_affects(p)) {
                Some(p) => Cow::Borrowed(&p.output),
                None => match get_shared(ws).sh.for_skill(s.group, s.active_skill) {
                    Some(p) => Cow::Owned(p),
                    None => Cow::Owned(run_pass1(pack, game, cat, &f.doc, &popts, &self.config, ws, tin.as_ref(), &cur.equipment, &other)),
                },
            };
            let eval = run_pass2_with_pass1(game, cat, &f.doc, &popts, Cow::Borrowed(&self.config), ws, &cur.tree_diagnostics, tin.as_ref(), &cur.equipment, pass1, None, Pass2Skills::Needed);
            finish_pass(cat, s, &eval)
        };

        let skills: Cow<'_, [FullDpsSkill]> = if skills_affected {
            Cow::Owned(get_shared(f.weapon_set).sh.skills.iter().filter(|s| selected(s, &f.options.selection)).cloned().collect())
        } else {
            Cow::Borrowed(&f.skills)
        };
        let list_changed = skills.len() != f.passes.len() || skills.iter().zip(&f.passes).any(|(s, p)| *s != p.skill);
        if list_changed {
            let rows: Vec<(Pass, Vec<Diagnostic>)> = skills
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let cached = f.passes.get(i).filter(|p| p.skill == *s);
                    match cached {
                        Some(p) if !cx.affects(&p.read) => (p.pass.clone(), p.diagnostics.clone()),
                        _ => run_full_fallback(s, cached),
                    }
                })
                .collect();
            return Some(Arc::new(merge_passes(&rows, f.dot_cap)));
        }

        // Helper: check whether any overlay mod outside `skip_p1_key` satisfies `pred`.
        // Used when `FullDpsPassP2Override` already baked `p1_key`'s edits into its cached skills,
        // ailments, and `base_pass`.
        let any_rest_mod = |ws: u8, skip_p1_key: &[(bool, u32)], pred: &dyn Fn(&Mod) -> bool| -> bool {
            if skip_p1_key.is_empty() {
                return cx.any_diff_mod(pred);
            }
            if cx.structural || self.uses_ws2 {
                return true;
            }
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            let base_set = &self.sets[ws_idx];
            let Some(patch) = cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref()) else {
                return cx.any_diff_mod(pred);
            };
            let in_key = |is_ins: bool, id: u32| skip_p1_key.binary_search(&(is_ins, id)).is_ok();
            let mut rest_notable = false;
            let mut rest_mastery = false;
            let check_insert = |node: &NodeInput, rest_notable: &mut bool, rest_mastery: &mut bool| -> bool {
                if in_key(true, node.id) {
                    return false;
                }
                if node.kind == NodeKind::Notable && !node.granted {
                    *rest_notable = true;
                }
                if node.kind == NodeKind::Mastery {
                    *rest_mastery = true;
                }
                node.mods.iter().any(pred)
            };
            let check_remove = |pos: usize, rest_notable: &mut bool, rest_mastery: &mut bool| -> bool {
                let Some(old) = base_set.tree_input.nodes.get(pos) else {
                    return true;
                };
                if in_key(false, old.id) {
                    return false;
                }
                if old.kind == NodeKind::Notable && !old.granted {
                    *rest_notable = true;
                }
                if old.kind == NodeKind::Mastery {
                    *rest_mastery = true;
                }
                let pj_mods: &[Mod] = base_set.plain_jewels.get(&old.id).map_or(&[], |pj| pj.diff_mods.as_slice());
                old.mods.iter().chain(pj_mods.iter()).any(pred)
            };
            let hit = match patch {
                NodePatch::Insert { node, .. } => check_insert(node, &mut rest_notable, &mut rest_mastery),
                NodePatch::Remove { pos } => check_remove(*pos, &mut rest_notable, &mut rest_mastery),
                NodePatch::Batch(ops) => ops.iter().any(|op| match op {
                    PatchOp::Insert { node, .. } => check_insert(node, &mut rest_notable, &mut rest_mastery),
                    PatchOp::Remove { pos } => check_remove(*pos, &mut rest_notable, &mut rest_mastery),
                }),
            };
            if hit {
                return true;
            }
            if rest_notable && pred(&Mod::num("Multiplier:AllocatedNotable", ModKind::Base, 1.0)) {
                return true;
            }
            if rest_mastery && pred(&Mod::num("Multiplier:AllocatedMastery", ModKind::Base, 1.0)) {
                return true;
            }
            false
        };
        let rest_affects = |ws: u8, skip_p1_key: &[(bool, u32)], trace: &ReadTrace| -> bool {
            if skip_p1_key.is_empty() {
                return cx.affects(trace);
            }
            if cx.structural || trace.queried_all {
                return cx.affects(trace);
            }
            any_rest_mod(ws, skip_p1_key, &|m| self.mod_can_affect(cat, trace, m))
        };

        // Helper: check whether any overlay mod (optionally excluding `skip_p1_key`) can affect a
        // minion pass, filtering untagged `MinionModifier` payloads against this minion's
        // `template_id` and `minion_inner_read`.
        let minion_pass_affected = |pf: &FullDpsPassFast, outer_read: &ReadTrace, skip_p1_key: &[(bool, u32)]| -> bool {
            if cx.structural || outer_read.queried_all || pf.minion_inner_read.queried_all {
                return rest_affects(pf.ws, skip_p1_key, outer_read);
            }
            any_rest_mod(pf.ws, skip_p1_key, &|m| {
                if m.name == "MinionModifier" {
                    if !m.tags.is_empty() {
                        return true;
                    }
                    match &m.value {
                        ModValue::List(pob2_mods::ListPayload::Wrapped { inner, fields }) => {
                            if let Some(pob2_mods::Lit::Str(t)) = fields.get("type") {
                                if pf.minion_template_id.as_deref() != Some(t.as_str()) {
                                    return false;
                                }
                            }
                            inner.name == "EnemyModifier" || pf.minion_inner_read.mod_can_affect(inner)
                        }
                        _ => true,
                    }
                } else {
                    self.mod_can_affect(cat, outer_read, m)
                }
            })
        };

        // Partition affected passes by `FullDpsPerformGroup` so each group builds its shared `Env` at most once.
        struct GroupPassHit<'a> {
            pass_idx: usize,
            pass1: Cow<'a, Pass1Output>,
            p1_changed: bool,
            p1_enemy_fx_only: bool,
            minion_setup_same: bool,
            attr_base: Option<[f64; 3]>,
            p1_entry: Option<Arc<FullDpsP1Entry>>,
        }
        let mut out_rows: Vec<Option<(Pass, Vec<Diagnostic>)>> = vec![None; f.passes.len()];
        let mut group_hits: Vec<Vec<GroupPassHit<'_>>> = (0..f.groups.len()).map(|_| Vec::new()).collect();
        let mut any_changed = false;

        for (i, p) in f.passes.iter().enumerate() {
            let Some(pf) = p.fast.as_ref().filter(|pf| pf.verified) else {
                if !cx.affects(&p.read) {
                    out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                } else {
                    any_changed = true;
                    out_rows[i] = Some(run_full_fallback(&p.skill, Some(p)));
                }
                continue;
            };
            let p1_affected = cx.pass1_affects_with(&p.pass1.read, p.pass1.attr_guard.as_ref());
            let (pass1_cow, p1_changed, p1_enemy_fx_only, attr_base, p1_entry) = if !p1_affected {
                (Cow::Borrowed(&p.pass1.output), false, false, p.pass1.attr_guard.as_ref().map(|g| g.bounds.base), None)
            } else {
                let ws_sh = get_shared(pf.ws);
                if ws_sh.p1_unchanged_from_base {
                    (Cow::Borrowed(&p.pass1.output), false, false, ws_sh.attr_base, None)
                } else if let Some(proj) = ws_sh.sh.for_skill(p.skill.group, p.skill.active_skill) {
                    let base_p1 = &p.pass1.output;
                    let minion_same = proj.main_minion == base_p1.main_minion
                        && proj.main_minion.and_then(|m| proj.minion_setups.get(m)) == base_p1.main_minion.and_then(|m| base_p1.minion_setups.get(m));
                    let same = proj.popts == base_p1.popts
                        && proj.effects == base_p1.effects
                        && proj.reservations == base_p1.reservations
                        && proj.gem_requirements == base_p1.gem_requirements
                        && minion_same;
                    if same {
                        (Cow::Borrowed(base_p1), false, false, ws_sh.attr_base, None)
                    } else {
                        (Cow::Owned(proj), true, ws_sh.p1_enemy_fx_only, ws_sh.attr_base, ws_sh.entry.clone())
                    }
                } else {
                    any_changed = true;
                    out_rows[i] = Some(run_full_fallback(&p.skill, Some(p)));
                    continue;
                }
            };
            if !p1_changed && !cx.affects(&pf.p2_read) {
                out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                continue;
            }
            if !p1_changed && pf.has_minion && !cx.affects(&pf.poff_read) && !minion_pass_affected(pf, &pf.minion_read, &[]) {
                out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                continue;
            }
            let base_p1 = &p.pass1.output;
            // Pure non-damaging skills (curses, offerings, auras/buffs without hit/dot/damage/cull)
            // cannot change when `p1_changed` only altered other skills, reservations, or enemy mods.
            if !pf.has_minion
                && pf.poff_short
                && !cx.structural
                && pass1_cow.popts == base_p1.popts
                && !cx.affects(&pf.poff_read)
                && !pass1_cow.effects.player_mods.iter().any(|m| pf.poff_read.mod_can_affect(m))
                && !pass1_cow.effects.player_conditions.iter().any(|cn| pf.poff_read.actor_conditions.contains(cn.as_str()))
            {
                out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                continue;
            }
            // If this pass came from a repeated `FullDpsP1Entry` with a verified `FullDpsPassP2Override`
            // and the remaining mods outside `entry.p1_key` are inert to `ovr.p2_read`, reuse `ovr.base_pass` directly.
            if let Some(entry) = &p1_entry {
                if !cx.structural {
                    let ws_idx = usize::from(pf.ws.clamp(1, 2) - 1);
                    let eq_ok = !cx.affects(&self.sets[ws_idx].equipment_read);
                    if eq_ok {
                        if let Some(ovr) = self.get_or_build_fulldps_p1_p2(f, entry, game, parser, cat, pf.ws).and_then(|o| o.passes[i].as_ref()) {
                            let skip = entry.p1_key.as_slice();
                            let ovr_hit = if pf.has_minion {
                                rest_affects(pf.ws, skip, &pf.poff_read) || minion_pass_affected(pf, &ovr.p2_read, skip)
                            } else {
                                rest_affects(pf.ws, skip, &ovr.p2_read)
                            };
                            if !ovr_hit {
                                ReadTrace::record_merge(&ovr.p2_read);
                                any_changed = true;
                                out_rows[i] = Some((ovr.base_pass.clone(), p.diagnostics.clone()));
                                continue;
                            }
                        }
                    }
                }
            }
            any_changed = true;
            let minion_setup_same = pass1_cow.main_minion == base_p1.main_minion
                && pass1_cow.main_minion.and_then(|m| pass1_cow.minion_setups.get(m)) == base_p1.main_minion.and_then(|m| base_p1.minion_setups.get(m));
            group_hits[pf.group_idx].push(GroupPassHit {
                pass_idx: i,
                pass1: pass1_cow,
                p1_changed,
                p1_enemy_fx_only,
                minion_setup_same,
                attr_base,
                p1_entry,
            });
        }

        if !any_changed {
            return None;
        }

        for (gi, hits) in group_hits.into_iter().enumerate() {
            if hits.is_empty() {
                continue;
            }
            let grp = &f.groups[gi];
            let ws = grp.ws;
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            let cur = cx.set_ex(ws, Some(f.options.build.perform.buff_mode));
            let equip_reused = Arc::ptr_eq(&cur.equipment, &self.sets[ws_idx].equipment);
            let plain_jewels_only = cx.diffs[ws_idx]
                .as_ref()
                .is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(&self.sets[ws_idx], |m| self.sets[ws_idx].equipment_read.mod_can_affect(m)));
            let equip_safe = equip_reused || plain_jewels_only;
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

            // Group-level player `Pass1Output` consistency: every pass in `grp` shares the same
            // `popts.main_skill`, `effects`, `reservations`, `gem_requirements` (from `SharedPass1`).
            let first_p1 = &hits[0].pass1;
            let first_base_p1 = &f.passes[hits[0].pass_idx].pass1.output;
            let first_entry = hits[0].p1_entry.as_ref();
            let grp_ovr_p2: Option<&FullDpsP1OverlayP2> = first_entry.and_then(|e| self.get_or_build_fulldps_p1_p2(f, e, game, parser, cat, ws));
            let ovr_grp_cache = grp_ovr_p2.and_then(|o| o.groups[gi].as_ref());
            let grp_p1_enemy_fx_only = hits[0].p1_enemy_fx_only;
            let raw_grp_p1_changed = hits[0].p1_changed
                && (first_p1.popts != first_base_p1.popts
                    || first_p1.effects != first_base_p1.effects
                    || first_p1.reservations != first_base_p1.reservations
                    || first_p1.gem_requirements != first_base_p1.gem_requirements);
            let p1_player_fx_same = !raw_grp_p1_changed
                || grp_p1_enemy_fx_only
                || (first_p1.effects.player_conditions == first_base_p1.effects.player_conditions
                    && (first_p1.effects.player_mods == first_base_p1.effects.player_mods
                        || !first_p1.effects.player_mods.iter().any(|m| is_off_unsafe_mod_for(m, &grp.group_read))));
            let off_unsafe_edit = cx.any_diff_mod(|m| is_off_unsafe_mod_for(m, &grp.group_read));
            let off_skip_perform_safe = !grp.plan.is_full() && !off_unsafe_edit && p1_player_fx_same;
            let plan = if cx.offdef_plan_safe_with(&grp.plan, &grp.group_read) && p1_player_fx_same {
                if off_skip_perform_safe && grp.off_plan.skip_defence_core {
                    &grp.off_plan
                } else {
                    &grp.plan
                }
            } else {
                &OffDefPlan::NONE
            };
            let skip_res_pools = plan.skip_defence_core && plan.skip_mana_pool && plan.skip_spirit_pool;
            let support_reqs_same = first_p1.gem_requirements.iter().find(|r| r.support_gems) == first_base_p1.gem_requirements.iter().find(|r| r.support_gems);
            let grp_p1_changed_for_cache = ovr_grp_cache.is_none()
                && hits[0].p1_changed
                && (first_p1.popts != first_base_p1.popts
                    || first_p1.effects != first_base_p1.effects
                    || (!skip_res_pools && first_p1.reservations != first_base_p1.reservations)
                    || (!plan.skip_requirements && first_p1.gem_requirements != first_base_p1.gem_requirements)
                    || !support_reqs_same);
            let p2_cache = ovr_grp_cache.or(grp.p2_cache.as_ref());
            let skip_perform = !grp_p1_changed_for_cache
                && !cx.structural
                && equip_safe
                && p2_cache.is_some_and(|c| !cx.affects(if off_skip_perform_safe { &c.off_perform_read } else { &c.perform_read }));
            let skip_pre_def = !skip_perform
                && !grp_p1_changed_for_cache
                && !cx.structural
                && equip_safe
                && p2_cache.is_some_and(|c| !cx.affects(&c.pre_def_read));
            let (run_wither, run_exposure) = if skip_perform || skip_pre_def {
                match p2_cache {
                    Some(c) if c.wither_separable => (cx.affects(&c.wither_read), cx.affects(&c.exposure_read)),
                    _ => (false, false),
                }
            } else {
                (false, false)
            };

            let gopts = FullDpsGroupEnvOpts {
                plan,
                init_cache: Some(&self.sets[ws_idx].init_cache),
                equip_reused,
                jewel_init: cur.jewel_init.as_deref(),
                pure_add_nodes: pure_add_vec.as_deref(),
                node_patch,
                skip_perform,
                skip_pre_def,
                run_wither,
                run_exposure,
                p2_cache,
            };
            let mut env = build_fulldps_group_env(game, &f.doc, &self.config, &cur.tree_input, &cur.equipment, first_p1.as_ref(), &gopts);
            let hits_len = hits.len();
            let mut saved_enemy: Option<pob2_mods::ModDB<'static>> = None;
            let mut saved_output: Option<Output> = None;
            let mut enemy_out_dirty = false;

            for (hi, hit) in hits.into_iter().enumerate() {
                let GroupPassHit { pass_idx: pi, pass1: pass1_cow, p1_changed, p1_enemy_fx_only, minion_setup_same, attr_base, p1_entry } = hit;
                if enemy_out_dirty {
                    if let Some(se) = &saved_enemy {
                        env.enemy = se.clone();
                        env.enemy.set_traced(true);
                    }
                    if let Some(so) = &saved_output {
                        env.output = so.clone();
                    }
                    enemy_out_dirty = false;
                }
                if hi > 0 {
                    env.minion = None;
                }
                let p = &f.passes[pi];
                let pf = p.fast.as_ref().expect("verified fast pass");
                let popts = pass_options(&f.options.build, &p.skill);
                let pass_ovr_p2 = p1_entry.as_ref().and_then(|e| self.get_or_build_fulldps_p1_p2(f, e, game, parser, cat, ws));
                let ovr_pass = pass_ovr_p2.and_then(|o| o.passes[pi].as_ref()).filter(|o| o.fast_verified);
                let ovr_ready = ovr_pass.is_some();
                let skip_key: &[(bool, u32)] = if ovr_ready {
                    p1_entry.as_ref().map_or(&[], |e| e.p1_key.as_slice())
                } else {
                    &[]
                };
                let run_poff = if (!p1_changed || ovr_ready) && !cx.structural {
                    if pf.poff_short {
                        rest_affects(ws, skip_key, &pf.poff_read)
                    } else if let Some(o) = ovr_pass {
                        rest_affects(ws, skip_key, &o.p2_read)
                    } else {
                        cx.affects(&pf.poff_read)
                    }
                } else {
                    true
                };
                let run_minion = pf.has_minion
                    && if (!p1_changed || ovr_ready) && !cx.structural {
                        if let Some(o) = ovr_pass { minion_pass_affected(pf, &o.p2_read, skip_key) } else { minion_pass_affected(pf, &pf.minion_read, &[]) }
                    } else {
                        true
                    };
                let reuse_skills = (ovr_ready || ((!p1_changed || p1_enemy_fx_only) && minion_setup_same))
                    && !cx.structural
                    && equip_safe
                    && !rest_affects(ws, skip_key, &pf.skill_build_read);
                let reuse_ailments = reuse_skills
                    && !rest_affects(ws, skip_key, &pf.ailments_read)
                    && (ovr_ready
                        || !p1_enemy_fx_only
                        || (!pass1_cow.effects.enemy_mods.iter().any(|m| pf.ailments_read.mod_can_affect(m))
                            && !pass1_cow.effects.enemy_conditions.iter().any(|cn| pf.ailments_read.actor_conditions.contains(cn.as_str()))));
                let active_ailments = ovr_pass.map_or(&pf.ailments, |o| &o.ailments);
                let p1_minion_fx_same = !p1_changed
                    || p1_enemy_fx_only
                    || (pass1_cow.effects.minion_buffs == p.pass1.output.effects.minion_buffs
                        && pass1_cow.effects.player_mods == p.pass1.output.effects.player_mods
                        && pass1_cow.effects.player_conditions == p.pass1.output.effects.player_conditions
                        && pass1_cow.effects.player_multipliers == p.pass1.output.effects.player_multipliers);
                let active_mb = ovr_pass.map_or(pf.minion_base.as_ref(), |o| o.minion_base.as_ref());
                let use_fast_minion = run_minion
                    && (ovr_ready || (p1_minion_fx_same && minion_setup_same))
                    && !cx.structural
                    && equip_safe
                    && active_mb.is_some_and(|mb| {
                        !cx.affects(&mb.extra_aura_read)
                            && !cx.any_diff_mod(|m| {
                                m.name == "MinionModifier"
                                    && !matches!(&m.value, ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) if crate::minions::minion_inner_mod_fast_safe(mb, inner))
                            })
                    });
                let mutates_enemy_out = !reuse_ailments || !active_ailments.is_empty() || (pf.has_minion && run_minion && !use_fast_minion);
                if mutates_enemy_out && hi + 1 < hits_len {
                    if saved_enemy.is_none() {
                        saved_enemy = Some(env.enemy.clone());
                        saved_output = Some(env.output.clone());
                    }
                    enemy_out_dirty = true;
                }
                let (fast_minion_skip_pools, fast_minion_skip_asm) = if use_fast_minion {
                    if let Some(mb) = active_mb {
                        let mut sp = mb.pools_skip_safe;
                        let mut sa = sp && mb.asm_skip_safe;
                        if sp {
                            cx.any_diff_mod(|m| {
                                if m.name != "MinionModifier" {
                                    return false;
                                }
                                if let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) = &m.value {
                                    if !crate::minions::minion_inner_mod_pool_skip_safe(inner)
                                        || ((mb.off_reads_pools || pf.has_il) && mb.pools_read.mod_can_affect(inner))
                                    {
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

                let pass_opt = eval_fulldps_pass_on_env(
                    &mut env,
                    game,
                    cat,
                    &f.doc,
                    &popts,
                    &self.config,
                    ws,
                    &cur.equipment,
                    pass1_cow.as_ref(),
                    &p.skill,
                    pf,
                    ovr_pass,
                    run_poff,
                    run_minion,
                    reuse_skills,
                    reuse_ailments,
                    use_fast_minion,
                    fast_minion_skip_pools,
                    fast_minion_skip_asm,
                    if equip_reused { pure_add_vec.as_deref() } else { None },
                    attr_base,
                );
                match pass_opt {
                    Some(pass) => out_rows[pi] = Some((pass, p.diagnostics.clone())),
                    None => out_rows[pi] = Some(run_full_fallback(&p.skill, Some(p))),
                }
            }
        }

        let rows: Vec<(Pass, Vec<Diagnostic>)> = out_rows.into_iter().map(|r| r.expect("every pass filled")).collect();
        Some(Arc::new(merge_passes(&rows, f.dot_cap)))
    }
}
