//! Results kept for overlays whose effect on Pass 1 repeats.
//!
//! Hundreds of sweep overlays share the few nodes that reach Pass 1 (a gem level, a curse
//! effect), usually as the same path prefix. Two kinds of entry cover them:
//!
//! - an *attribute level*: the edit only changes attributes, and moves an item-granted skill to
//!   another level;
//! - a *prefix*: the nodes of the edit that Pass 1 reads ([`P1Key`]), evaluated on their own. It
//!   serves every edit whose remaining mods the entry's trace does not read.
//!
//! An entry is built when a key turns up for the second time, and its Pass-2 part on the second
//! use after that, so an overlay seen once costs nothing extra. Entries are deterministic: they
//! depend on the key only, never on which overlay asked first.

use super::*;
use overlay::{AttrGuardCheck, NodeOp};

/// Lazy concurrent cache mapping a sorted key `K` to an `Arc<V>` built at most once.
pub(super) type LazyCacheMap<K, V> = std::sync::RwLock<BTreeMap<K, Arc<std::sync::OnceLock<Arc<V>>>>>;
/// `(socket group, granted skill level)` of every item-granted skill.
pub(super) type AttrLevelKey = Vec<(usize, u32)>;
/// Sorted `(inserted, node hash)` list.
pub(super) type P1Key = Vec<(bool, u32)>;
/// The [`P1Key`]s seen so far.
pub(super) type P1KeySeenSet = std::sync::Mutex<BTreeSet<P1Key>>;
/// A prefix, and the granted-skill levels when the rest of the edit crosses its guard.
pub(super) type P1OverlayCacheKey = (P1Key, AttrLevelKey);

/// More Pass-1 nodes than this in one edit are not worth an entry: the combination rarely repeats.
const MAX_P1_KEY: usize = 16;

/// The value of `key`, built at most once across threads.
pub(super) fn lazy_entry<K: Ord + Clone, V>(cache: &LazyCacheMap<K, V>, key: &K, build: impl FnOnce() -> V) -> Arc<V> {
    let hit = cache.read().ok().and_then(|g| g.get(key).cloned());
    let cell = hit.unwrap_or_else(|| match cache.write() {
        Ok(mut g) => Arc::clone(g.entry(key.clone()).or_default()),
        Err(_) => Arc::default(),
    });
    Arc::clone(cell.get_or_init(|| Arc::new(build())))
}

/// Something built the second time it is asked for.
#[derive(Debug)]
pub(crate) struct SecondUse<T> {
    uses: std::sync::atomic::AtomicU32,
    built: std::sync::OnceLock<Option<T>>,
}

impl<T> Default for SecondUse<T> {
    fn default() -> Self {
        Self { uses: Default::default(), built: Default::default() }
    }
}

impl<T> SecondUse<T> {
    fn get(&self, build: impl FnOnce() -> Option<T>) -> Option<&T> {
        if self.built.get().is_none() && self.uses.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        self.built.get_or_init(|| ReadTrace::isolated(build)).as_ref()
    }
}

/// Pass 1 of the main skill at one granted-skill level tuple, on the base tree.
#[derive(Debug)]
pub(crate) struct AttrLevelEntry {
    pub pass1: Pass1Output,
    pub forced_attrs: [f64; 3],
    p2: SecondUse<P1OverlayP2>,
}

/// Pass 1 of the main skill over one prefix.
#[derive(Debug)]
pub(crate) struct P1OverlayEntry {
    pub pass1: Pass1Output,
    p1_trace: ReadTrace,
    p1_guard: Option<Pass1AttrGuard>,
    forced_attrs: Option<[f64; 3]>,
    pub same_as_base: bool,
    p2: SecondUse<P1OverlayP2>,
}

/// Pass-2 caches and base results over an entry's Pass 1.
#[derive(Debug)]
pub(crate) struct P1OverlayP2 {
    pub p2_cache: SweepPass2Cache,
    pub base_offence: Output,
    pub base_minion: Option<Output>,
    pub base_poff_differs: bool,
    /// Exact read trace guarding reuse of `base_minion`.
    pub minion_read: ReadTrace,
}

/// The shared Pass 1 of Full DPS over one prefix (empty: an attribute level on the base tree).
#[derive(Debug)]
pub(crate) struct FullDpsP1Entry {
    pub p1_key: P1Key,
    pub shared: SharedPass1,
    p1_trace: ReadTrace,
    p1_guard: Option<Pass1AttrGuard>,
    pub same_as_base: bool,
    skills_same: bool,
    forced_attrs: Option<[f64; 3]>,
    p2: SecondUse<FullDpsP1OverlayP2>,
}

/// An entry with the trace and guard that tell which edits it serves.
pub(super) trait PrefixEntry {
    fn trace(&self) -> &ReadTrace;
    fn guard(&self) -> Option<&Pass1AttrGuard>;
    fn forced_attrs(&self) -> Option<[f64; 3]>;

    /// The attributes granted-skill levels are resolved with.
    fn attr_base(&self) -> Option<[f64; 3]> {
        self.forced_attrs().or_else(|| self.guard().map(|g| g.bounds.base))
    }

    /// Record the reads behind this entry into the active trace, as if Pass 1 had run.
    fn record_reads(&self) {
        ReadTrace::record_merge(self.trace());
        if let Some(g) = self.guard() {
            record_attr_guard_axes(g);
        }
    }
}

impl PrefixEntry for P1OverlayEntry {
    fn trace(&self) -> &ReadTrace {
        &self.p1_trace
    }
    fn guard(&self) -> Option<&Pass1AttrGuard> {
        self.p1_guard.as_ref()
    }
    fn forced_attrs(&self) -> Option<[f64; 3]> {
        self.forced_attrs
    }
}

impl PrefixEntry for FullDpsP1Entry {
    fn trace(&self) -> &ReadTrace {
        &self.p1_trace
    }
    fn guard(&self) -> Option<&Pass1AttrGuard> {
        self.p1_guard.as_ref()
    }
    fn forced_attrs(&self) -> Option<[f64; 3]> {
        self.forced_attrs
    }
}

/// Record the attribute stats guarded by `g` into the active [`ReadTrace::scope`] so callers
/// verifying stripped plain nodes against the recorded trace (without access to `g`) see every
/// attribute axis that could cross a Pass-1 granted-skill level threshold.
fn record_attr_guard_axes(g: &Pass1AttrGuard) {
    if !ReadTrace::is_recording() || !g.bounds.used.iter().any(|&u| u) {
        return;
    }
    let mut extra = ReadTrace::default();
    let entry = ReadEntry { kinds_mask: 0xFF, any_flags: true, any_kw: true, ..ReadEntry::default() };
    for (axis, name) in [(0usize, "Str"), (1, "Dex"), (2, "Int")] {
        if g.bounds.used[axis] {
            extra.stats.insert(name.to_string(), entry);
        }
    }
    extra.stats.insert("AllAttributes".to_string(), entry);
    extra.stats.insert("Attributes".to_string(), entry);
    ReadTrace::record_merge(&extra);
}

/// Tree and gear with only the nodes of a [`P1Key`] changed.
struct PrefixInputs<'s> {
    tree: Cow<'s, TreeInput>,
    equipment: Cow<'s, EquipmentState>,
    equip_reused: bool,
    patch: Option<NodePatch>,
}

impl BaseSnapshot {
    /// Base inputs of the weapon set `ws` is paired with.
    fn other_base_inputs(&self, ws: u8) -> (&TreeInput, &EquipmentState) {
        let o = &self.sets[set_index(3 - ws)];
        (&o.tree_input, &o.equipment)
    }

    /// The pools Pass 1 has to compute when only `offence_defence` outputs are read.
    pub(super) fn offdef_pools(&self) -> [bool; 3] {
        [true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool]
    }

    fn prefix_inputs(&self, data: SweepData<'_>, ws: u8, p1_key: &P1Key) -> PrefixInputs<'_> {
        let set = &self.sets[set_index(ws)];
        if p1_key.is_empty() {
            return PrefixInputs { tree: Cow::Borrowed(&set.tree_input), equipment: Cow::Borrowed(&set.equipment), equip_reused: true, patch: None };
        }
        let mut edit = TreeEdit::default();
        for &(inserted, node) in p1_key {
            if inserted {
                edit.add.push(node);
            } else {
                edit.remove.push(node);
            }
        }
        let diff = self.tree_diff(data.parser, ws, &edit);
        let gear_inert = !diff.structural && !set.equipment_read.any_can_affect(&diff.mods);
        let equip_reused = gear_inert && diff.removed_jewels.is_empty();
        let tree = match (&diff.patch, diff.rebuilt) {
            (Some(p), _) => p.apply(&set.tree_input),
            (None, Some((_, t))) => t,
            (None, None) => tree_input(&edit.apply(data.parser, &set.effective), Arc::clone(&set.tree_input.passive_catalog)),
        };
        let equipment = if equip_reused {
            Cow::Borrowed(&*set.equipment)
        } else {
            let mut jewels = diff.removed_jewels;
            jewels.sort_unstable();
            let stripped = if gear_inert { equipment_without_plain_jewels(&set.equipment, &set.plain_jewels, &jewels) } else { None };
            Cow::Owned(stripped.unwrap_or_else(|| self.equipment_for(data.game, data.parser, &tree, set.weapon_set)))
        };
        PrefixInputs { tree: Cow::Owned(tree), equipment, equip_reused, patch: diff.patch }
    }

    /// The Full DPS entry of `(p1_key, lv_key)` on weapon set `ws`; `forced_attrs` are the
    /// attributes behind `lv_key`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fulldps_p1_entry(
        &self,
        f: &FullDpsSnapshot,
        data: SweepData<'_>,
        ws: u8,
        key: P1OverlayCacheKey,
        forced_attrs: Option<[f64; 3]>,
    ) -> Arc<FullDpsP1Entry> {
        let i = set_index(ws);
        lazy_entry(&f.shared_p1_overlay_cache[i], &key, || {
            ReadTrace::isolated(|| {
                let inputs = self.prefix_inputs(data, ws, &key.0);
                let other = || self.other_base_inputs(ws);
                let init = Some((&self.sets[i].init_cache, inputs.equip_reused, inputs.patch.as_ref()));
                let (shared, mut p1_trace, p1_guard) =
                    run_pass1_shared_traced_overlay(data.pack, data.game, data.cat, &f.doc, &f.options.build, &self.config, ws, &inputs.tree, &inputs.equipment, &other, forced_attrs, init);
                p1_trace.merge(&self.eq_read);
                let same_as_base = f.shared_base[i].as_ref().is_some_and(|b| b.same_as(&shared));
                let skills_same = shared.skills.iter().filter(|s| selected(s, &f.options.selection)).eq(f.skills.iter());
                FullDpsP1Entry { p1_key: key.0.clone(), shared, p1_trace, p1_guard, same_as_base, skills_same, forced_attrs, p2: SecondUse::default() }
            })
        })
    }

    /// The Pass-2 caches of `entry`, from its second use on.
    pub(super) fn fulldps_entry_p2<'a>(&self, f: &FullDpsSnapshot, entry: &'a FullDpsP1Entry, data: SweepData<'_>, ws: u8) -> Option<&'a FullDpsP1OverlayP2> {
        if entry.same_as_base || !entry.skills_same {
            return None;
        }
        entry.p2.get(|| {
            let set = &self.sets[set_index(ws)];
            let inputs = (!entry.p1_key.is_empty()).then(|| self.prefix_inputs(data, ws, &entry.p1_key));
            Some(build_fulldps_p1_overlay_p2(
                data.game,
                data.cat,
                &f.doc,
                &f.options.build,
                &self.config,
                ws,
                &set.tree_input,
                &set.equipment,
                inputs.as_ref().map(|i| &*i.tree),
                inputs.as_ref().map(|i| &*i.equipment),
                &set.init_cache,
                &self.eq_read,
                &f.groups,
                &f.passes,
                &entry.shared,
                entry.forced_attrs,
            ))
        })
    }

    /// The main skill's entry of a granted-skill level tuple. Its Pass 1 is untraced: the caller
    /// knows that the edit reaches Pass 1 through the attributes alone.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn attr_level_entry(&self, data: SweepData<'_>, opts: &Phase2Options, ws: u8, lv_key: AttrLevelKey, forced_attrs: [f64; 3]) -> Arc<AttrLevelEntry> {
        lazy_entry(&self.attr_level_cache, &lv_key, || {
            let set = &self.sets[set_index(ws)];
            let pass1 = ReadTrace::isolated(|| {
                run_pass1_forced_attrs(
                    data.pack,
                    data.game,
                    data.cat,
                    &self.doc,
                    opts,
                    &self.config,
                    ws,
                    &set.tree_input,
                    &set.equipment,
                    &|| self.other_base_inputs(ws),
                    forced_attrs,
                    Some(&set.init_cache),
                    Some(self.offdef_pools()),
                    !self.main_pass1_needs_def_tail,
                )
            });
            AttrLevelEntry { pass1, forced_attrs, p2: SecondUse::default() }
        })
    }

    pub(super) fn attr_level_p2<'a>(&self, entry: &'a AttrLevelEntry, data: SweepData<'_>, opts: &Phase2Options, ws: u8) -> Option<&'a P1OverlayP2> {
        entry.p2.get(|| self.main_p2_over(data, opts, ws, &entry.pass1, Some(entry.forced_attrs)))
    }

    /// The main skill's entry of `(p1_key, lv_key)`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn main_p1_entry(
        &self,
        data: SweepData<'_>,
        opts: &Phase2Options,
        ws: u8,
        key: P1OverlayCacheKey,
        forced_attrs: Option<[f64; 3]>,
    ) -> Arc<P1OverlayEntry> {
        lazy_entry(&self.p1_overlay_cache, &key, || {
            ReadTrace::isolated(|| {
                let inputs = self.prefix_inputs(data, ws, &key.0);
                let other = || self.other_base_inputs(ws);
                let init = Some((&self.sets[set_index(ws)].init_cache, inputs.equip_reused, inputs.patch.as_ref()));
                let (pass1, mut p1_trace, p1_guard) =
                    run_pass1_traced_pools_out(data.pack, data.game, data.cat, &self.doc, opts, &self.config, ws, &inputs.tree, &inputs.equipment, &other, self.offdef_pools(), forced_attrs, init);
                p1_trace.merge(&self.eq_read);
                let same_as_base = pass1 == self.main_pass1.output;
                P1OverlayEntry { pass1, p1_trace, p1_guard, forced_attrs, same_as_base, p2: SecondUse::default() }
            })
        })
    }

    pub(super) fn main_entry_p2<'a>(&self, entry: &'a P1OverlayEntry, data: SweepData<'_>, opts: &Phase2Options, ws: u8) -> Option<&'a P1OverlayP2> {
        let attrs = entry.attr_base().or_else(|| self.main_pass1.attr_guard.as_ref().map(|g| g.bounds.base));
        entry.p2.get(|| self.main_p2_over(data, opts, ws, &entry.pass1, attrs))
    }

    /// The main skill's Pass-2 caches over `pass1` on the base tree. A minion base that does not
    /// replay to the bits of its full evaluation is dropped.
    fn main_p2_over(&self, data: SweepData<'_>, opts: &Phase2Options, ws: u8, pass1: &Pass1Output, attrs: Option<[f64; 3]>) -> Option<P1OverlayP2> {
        let set = &self.sets[set_index(ws)];
        let (mut p2_cache, base_offence, base_minion, minion_read) = build_sweep_p2_cache_for_level(
            data.game,
            data.cat,
            &self.doc,
            opts,
            &self.config,
            ws,
            &set.tree_input,
            &set.equipment,
            pass1,
            attrs,
            &self.main_offdef_plan,
            self.main_p2_cache.as_ref()?,
            &self.main_offdef_minion_read,
            &self.eq_read,
            Some(&set.init_cache),
        );
        let dps_bits = |v: Option<f64>| v.map(f64::to_bits);
        if p2_cache.minion_base.is_some() {
            let ropts = SweepRunOpts {
                replay: ReplayOpts { pure_add_nodes: Some(&[]), skip_perform: true, ..ReplayOpts::on_base(&self.main_offdef_plan, &set.init_cache, Some(&p2_cache)) },
                skip_minion_defence: true,
                attr_base: attrs,
                reuse: PassReuse { run_poff: false, run_minion: true, skills: true, ailments: true, minion: true, minion_pools: true, minion_action_speed: true },
                base_offence: &base_offence,
                base_minion: base_minion.as_ref(),
            };
            let check = run_pass2_sweep(data.game, data.cat, &self.doc, opts, &self.config, ws, &set.tree_input, &set.equipment, Cow::Borrowed(pass1), &ropts);
            if dps_bits(base_minion.as_ref().and_then(|m| m.get("CombinedDPS"))) != dps_bits(check.minion_output("CombinedDPS")) {
                p2_cache.minion_base = None;
            }
        }
        let base_poff_differs = dps_bits(base_offence.get("CombinedDPS")) != dps_bits(self.main_no_ehp_eval.offence.output.get("CombinedDPS"));
        Some(P1OverlayP2 { p2_cache, base_offence, base_minion, base_poff_differs, minion_read })
    }
}

impl<'s> DeltaCtx<'s> {
    /// The entry that serves this edit on weapon set `ws`, whose Pass 1 reads `p1_read`: the one of
    /// the nodes Pass 1 reads, unless the rest of the edit reaches it too. `None` also for a
    /// prefix seen for the first time (`seen` remembers them). `entry` looks up or builds one.
    pub(super) fn prefix_entry<E: PrefixEntry>(&self, ws: u8, p1_read: &ReadTrace, seen: &P1KeySeenSet, entry: impl Fn(P1OverlayCacheKey, Option<[f64; 3]>) -> Arc<E>) -> Option<Arc<E>> {
        // The counts of allocated notables and masteries depend on the whole edit.
        if self.snap.uses_ws2 || p1_read.stats.contains_key("Multiplier:AllocatedNotable") || p1_read.stats.contains_key("Multiplier:AllocatedMastery") {
            return None;
        }
        let (p1_key, rest) = self.split_by_pass1(ws, p1_read)?;
        if seen.lock().is_ok_and(|mut g| g.insert(p1_key.clone())) {
            return None;
        }
        let serves = |e: &E| !rest.iter().any(|m| self.snap.mod_can_affect(self.data.cat, e.trace(), m));
        let e = entry((p1_key.clone(), Vec::new()), None);
        if !serves(&e) {
            return None;
        }
        let Some(g) = e.guard() else { return Some(e) };
        match self.edit.check_attr_guard(g, |visit| rest.iter().any(|m| visit(m))) {
            AttrGuardCheck::Unchanged => Some(e),
            AttrGuardCheck::Unsupported => None,
            AttrGuardCheck::Crossed(attrs) => Some(entry((p1_key, g.bounds.levels_for(attrs)), Some(attrs))).filter(|e| serves(e)),
        }
    }

    /// The nodes of a plain edit that Pass 1 reads, and the mods of the others. `None` when no node
    /// or too many reach it, or one is a keystone or bound to a weapon set.
    fn split_by_pass1(&self, ws: u8, p1_read: &ReadTrace) -> Option<(P1Key, Vec<&Mod>)> {
        let i = set_index(ws);
        let set = &self.snap.sets[i];
        let patch = self.diffs[i].as_ref()?.patch.as_ref()?;
        let mut p1_key = P1Key::new();
        let mut rest: Vec<&Mod> = Vec::new();
        for op in patch.ops() {
            let (inserted, node, jewel): (bool, &NodeInput, &[Mod]) = match op {
                NodeOp::Insert(node) => (true, node, &[]),
                NodeOp::Remove(pos) => {
                    let old = set.tree_input.nodes.get(pos)?;
                    (false, old, set.plain_jewel_mods(old.id))
                }
            };
            if node.alloc_mode != 0 || node.kind == NodeKind::Keystone {
                return None;
            }
            let mods = node.mods.iter().chain(jewel);
            if mods.clone().any(|m| self.snap.mod_can_affect(self.data.cat, p1_read, m)) {
                p1_key.push((inserted, node.id));
            } else {
                rest.extend(mods);
            }
        }
        if p1_key.is_empty() || p1_key.len() > MAX_P1_KEY {
            return None;
        }
        p1_key.sort_unstable();
        Some((p1_key, rest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_entry_builds_each_key_once() {
        let cache: LazyCacheMap<u32, u32> = Default::default();
        let first = lazy_entry(&cache, &1, || 10);
        let again = lazy_entry(&cache, &1, || unreachable!("built twice"));
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(*lazy_entry(&cache, &2, || 20), 20);
    }

    #[test]
    fn second_use_builds_on_the_second_call_only() {
        let p2: SecondUse<u32> = SecondUse::default();
        assert_eq!(p2.get(|| unreachable!("first use")), None);
        assert_eq!(p2.get(|| Some(7)), Some(&7));
        assert_eq!(p2.get(|| unreachable!("built twice")), Some(&7));
    }
}
