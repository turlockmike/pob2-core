//! Comparing an edited passive tree with the base one.

use super::*;

impl BaseSnapshot {
    /// `true` when a `GemProperty` LIST mod matches at least one gem in this build (non-`GemProperty`
    /// mods always return `true`).
    pub(crate) fn gem_property_can_affect(&self, cat: &SkillCatalog, m: &Mod) -> bool {
        if m.name != "GemProperty" || m.kind != ModKind::List {
            return true;
        }
        let Some(p) = crate::skills::gem_property(&m.value, m) else { return true };
        if p.keywords.is_empty() {
            return false;
        }
        self.build_gems.iter().any(|(gem, corrupted)| {
            let mut ok = p.keywords.iter().all(|k| crate::gem::gem_is_type(cat, gem, k, *corrupted, true));
            for (req, val) in &p.requirements {
                let have = match req.as_str() {
                    "reqStr" => gem.req_str,
                    "reqDex" => gem.req_dex,
                    "reqInt" => gem.req_int,
                    _ => 0.0,
                };
                ok = ok && have > *val;
            }
            ok
        })
    }

    /// Sound trace check augmented with build-gem pruning for `GemProperty` mods.
    pub(crate) fn mod_can_affect(&self, cat: &SkillCatalog, trace: &ReadTrace, m: &Mod) -> bool {
        trace.mod_can_affect(m) && (m.name != "GemProperty" || self.gem_property_can_affect(cat, m))
    }

    /// Equipment of weapon set `ws` over tree input `tin` (cached parsed items and config).
    pub(super) fn equipment_for(&self, game: &GameData, parser: &ModParser, tin: &TreeInput, ws: u8) -> EquipmentState {
        equipment_state_parsed(game, parser, &self.doc, &self.parsed_items, tin, &self.config, &EquipmentOptions { weapon_set: ws, ..Default::default() })
    }

    /// The tree mods and structural facts `edit` changes in weapon set `ws` (1 or 2). A single
    /// plain node add / remove outside every radius jewel is diffed from its isolated mod list
    /// without rebuilding the tree; anything else falls back to [`Self::tree_diff_full`].
    pub fn tree_diff(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit, false).unwrap_or_else(|| self.tree_diff_full(parser, ws, edit))
    }

    /// Zero-clone sweep variant of [`Self::tree_diff`]: keeps removed-node, plain-jewel, and
    /// `alloc_mode == 0` inserted mods borrowed via `removed_node_pos`/`removed_jewels`/`patch`.
    pub(super) fn tree_diff_sweep(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit, true).unwrap_or_else(|| self.tree_diff_full(parser, ws, edit))
    }

    /// The edited tree input of weapon set `ws` from the single-node fast path ([`NodePatch`]), or
    /// `None` when the edit needs a tree rebuild (or changes nothing). Equals
    /// `tree_input(&edit.apply(parser, &effective))` exactly.
    pub fn fast_tree_input(&self, ws: u8, edit: &TreeEdit) -> Option<TreeInput> {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit, false)?.patch.map(|p| p.apply(&set.tree_input))
    }

    /// [`Self::tree_diff`] by applying the edit and diffing the full tree inputs (the reference).
    pub fn tree_diff_full(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        let edited = edit.apply(parser, &set.effective);
        let tin = tree_input(&edited, Arc::clone(&set.tree_input.passive_catalog));
        let mut d = self.diff_inputs(&set.tree_input, &tin);
        d.rebuilt = Some((edited.diagnostics, tin));
        d
    }

    /// Plain-node fast diff for any add / remove / add_mode edit touching only plain nodes
    /// (outside radius jewels, not keystones, not socketed jewels, not granted passives, no
    /// non-local mods), or `None` when the edit needs [`Self::tree_diff_full`].
    pub(super) fn fast_node_diff(&self, set: &SetSnapshot, edit: &TreeEdit, borrow_mods: bool) -> Option<TreeDiff> {
        if !edit.attr.is_empty() || !edit.grant.is_empty() {
            return None;
        }
        if edit.add.is_empty() && edit.add_mode.is_empty() && edit.remove.is_empty() {
            return Some(TreeDiff::default());
        }
        let t = &set.effective;
        let g = &t.ctx.graph;

        // Simulate `with_edited_nodes_modes` transitions per touched graph index:
        // removals run first, then `add` (mode 0), then `add_mode`.
        let mut touched: Vec<(u32, (bool, Option<u8>))> = Vec::with_capacity(edit.remove.len() + edit.add.len() + edit.add_mode.len());
        let init_state = |idx: u32| (t.active.contains_key(&idx), t.mode.get(&idx).copied());
        for &h in &edit.remove {
            if let Some(idx) = g.index(h) {
                if let Some(e) = touched.iter_mut().find(|(k, _)| *k == idx) {
                    e.1 = (false, None);
                } else {
                    touched.push((idx, (false, None)));
                }
            }
        }
        for &h in &edit.add {
            if let Some(idx) = g.index(h) {
                let st = match touched.iter_mut().find(|(k, _)| *k == idx) {
                    Some(e) => &mut e.1,
                    None => {
                        touched.push((idx, init_state(idx)));
                        &mut touched.last_mut().expect("pushed").1
                    }
                };
                if !st.0 {
                    st.0 = true;
                }
                if st.1.is_none() {
                    st.1 = Some(0);
                }
            }
        }
        for &(h, mode) in &edit.add_mode {
            if let Some(idx) = g.index(h) {
                let st = match touched.iter_mut().find(|(k, _)| *k == idx) {
                    Some(e) => &mut e.1,
                    None => {
                        touched.push((idx, init_state(idx)));
                        &mut touched.last_mut().expect("pushed").1
                    }
                };
                if !st.0 {
                    st.0 = true;
                }
                if st.1.is_none() {
                    st.1 = Some(mode.min(2));
                }
            }
        }
        if touched.len() > 1 {
            touched.sort_unstable_by_key(|&(idx, _)| idx);
        }

        let non_local = |mods: &[Mod]| mods.iter().any(|m| NON_LOCAL_MODS.contains(&m.name.as_str()));
        let mut d = TreeDiff { borrowed_mods: borrow_mods, ..TreeDiff::default() };
        let base = &set.tree_input;
        let mut ops: Vec<PatchOp> = Vec::with_capacity(touched.len());
        let mut notable_delta: isize = 0;
        let mut mastery_delta: isize = 0;

        for (idx, (new_active, new_mode)) in touched {
            let (was_active, old_mode) = init_state(idx);
            if new_active == was_active && new_mode == old_mode {
                continue;
            }
            if !was_active && !new_active {
                // Removed an inactive node that had a stale mode entry.
                return None;
            }
            if was_active && new_active {
                // In-place weapon-set mode switch on an already-active node: fall back.
                return None;
            }
            let h = g.hash(idx);
            let ntype = g.node(idx).ntype;
            if ntype == NodeType::Socket && self.socketed_jewel_ids.contains(&h) {
                if !new_active {
                    if let Some(pj) = set.plain_jewels.get(&h) {
                        let pos = set.base_node_idx.partition_point(|&j| j < idx);
                        let old = base.nodes.get(pos).filter(|n| n.id == h)?;
                        if non_local(&old.mods) {
                            return None;
                        }
                        ops.push(PatchOp::Remove { pos });
                        if !borrow_mods {
                            d.nodes.insert(h);
                        }
                        d.removed_jewels.push(h);
                        if borrow_mods && old.alloc_mode == 0 {
                            d.removed_node_pos.push(pos);
                        } else {
                            d.mods.extend(TreeInput::node_mods(old, false));
                            if !borrow_mods {
                                d.mods.extend(pj.diff_mods.iter().cloned());
                            }
                        }
                        continue;
                    }
                }
                return None;
            }
            if ntype == NodeType::Keystone
                || h == NECROMANTIC_TALISMAN
                || self.granted_ids.contains(&h)
                || (!self.granted_names.is_empty() && self.granted_names.contains(&t.name(idx).trim().to_lowercase()))
                || set.in_radius_jewel.get(idx as usize).copied().unwrap_or(false)
            {
                return None;
            }
            if non_local(t.raw_mods(idx)) {
                return None;
            }
            let pos = set.base_node_idx.partition_point(|&j| j < idx);
            if new_active {
                let mode = new_mode.unwrap_or(0);
                let mods = t.isolated_node_mods(idx, true, mode, set.inc_small)?;
                if non_local(&mods) {
                    return None;
                }
                let node = node_input(t, idx, false, mode, mods);
                if node.kind == NodeKind::Notable && !node.granted {
                    notable_delta += 1;
                }
                if node.kind == NodeKind::Mastery {
                    mastery_delta += 1;
                }
                if !borrow_mods {
                    d.nodes.insert(h);
                }
                if !borrow_mods || node.alloc_mode != 0 {
                    self.note_node(&node, &mut d);
                }
                ops.push(PatchOp::Insert { pos, node });
            } else {
                let old = base.nodes.get(pos).filter(|n| n.id == h)?;
                if non_local(&old.mods) {
                    return None;
                }
                if old.kind == NodeKind::Notable && !old.granted {
                    notable_delta -= 1;
                }
                if old.kind == NodeKind::Mastery {
                    mastery_delta -= 1;
                }
                if !borrow_mods {
                    d.nodes.insert(h);
                }
                if borrow_mods && old.alloc_mode == 0 {
                    d.removed_node_pos.push(pos);
                } else {
                    self.note_node(old, &mut d);
                }
                ops.push(PatchOp::Remove { pos });
            }
        }

        if ops.is_empty() {
            return Some(d);
        }
        let shift = |n: usize, delta: isize| n.checked_add_signed(delta).unwrap_or(0);
        if notable_delta != 0 {
            let notable = base.allocated_notable_count();
            d.mods.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, notable as f64));
            d.mods.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, shift(notable, notable_delta) as f64));
        }
        if mastery_delta != 0 {
            let masteries = base.nodes.iter().filter(|n| n.kind == NodeKind::Mastery).count();
            d.mods.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, masteries as f64));
            d.mods.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, shift(masteries, mastery_delta) as f64));
        }
        d.patch = Some(if ops.len() == 1 {
            match ops.pop().expect("len == 1") {
                PatchOp::Insert { pos, node } => NodePatch::Insert { pos, node },
                PatchOp::Remove { pos } => NodePatch::Remove { pos },
            }
        } else {
            NodePatch::Batch(ops)
        });
        Some(d)
    }

    /// Diff two tree inputs (see [`TreeDiff`]).
    pub fn diff_inputs(&self, base: &TreeInput, edited: &TreeInput) -> TreeDiff {
        let mut d = TreeDiff::default();
        let by_id = |t: &'_ TreeInput| -> BTreeMap<u32, usize> { t.nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect() };
        let (bm, em) = (by_id(base), by_id(edited));
        let ids: BTreeSet<u32> = bm.keys().chain(em.keys()).copied().collect();
        for id in ids {
            let old = bm.get(&id).map(|&i| &base.nodes[i]);
            let new = em.get(&id).map(|&i| &edited.nodes[i]);
            if old == new {
                continue;
            }
            d.nodes.insert(id);
            for n in old.into_iter().chain(new) {
                self.note_node(n, &mut d);
            }
        }
        if base.jewel_mods != edited.jewel_mods {
            d.mods.extend(base.jewel_mods.iter().cloned());
            d.mods.extend(edited.jewel_mods.iter().cloned());
        }
        let masteries = |t: &TreeInput| t.nodes.iter().filter(|n| n.kind == NodeKind::Mastery).count();
        for (name, b, e) in [("Multiplier:AllocatedNotable", base.allocated_notable_count(), edited.allocated_notable_count()), ("Multiplier:AllocatedMastery", masteries(base), masteries(edited))] {
            if b != e {
                d.mods.push(Mod::num(name, ModKind::Base, b as f64));
                d.mods.push(Mod::num(name, ModKind::Base, e as f64));
            }
        }
        if base.socketed_jewel_effect != edited.socketed_jewel_effect || base.tree_version != edited.tree_version {
            d.structural = true;
        }
        d
    }

    /// Fold one changed node into `d`: its mods as `initEnv` / `flag_db` add them, and the
    /// non-ModDB facts the engine reads by id, name or kind.
    fn note_node(&self, n: &NodeInput, d: &mut TreeDiff) {
        if n.alloc_mode == 0 && n.kind != NodeKind::Keystone {
            d.mods.extend(n.mods.iter().cloned());
        } else {
            d.mods.extend(TreeInput::node_mods(n, false));
            if n.kind == NodeKind::Keystone {
                d.mods.extend(TreeInput::node_mods(n, true));
            }
        }
        let structural = n.kind == NodeKind::Keystone
            || (n.kind == NodeKind::JewelSocket && self.socketed_jewel_ids.contains(&n.id))
            || n.id == NECROMANTIC_TALISMAN
            || self.granted_ids.contains(&n.id)
            || (!self.granted_names.is_empty() && self.granted_names.contains(&n.name.trim().to_lowercase()));
        d.structural |= structural;
    }

    /// The diffs a delta call checks: set I, plus set II when some stage reads it.
    pub fn diffs(&self, parser: &ModParser, edit: &TreeEdit) -> Vec<TreeDiff> {
        let mut v = vec![self.tree_diff(parser, 1, edit)];
        if self.uses_ws2 {
            v.push(self.tree_diff(parser, 2, edit));
        }
        v
    }
}
