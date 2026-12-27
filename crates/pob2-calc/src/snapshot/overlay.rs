//! What a sweep overlay lets an evaluation reuse: the questions both the main-skill sweep and
//! the Full DPS sweep ask of a [`DeltaCtx`].

use super::*;
use crate::minions::CachedMinionBase;

/// One node change of a [`NodePatch`].
pub(super) enum NodeOp<'a> {
    Insert(&'a NodeInput),
    /// Position in the base node list.
    Remove(usize),
}

impl NodePatch {
    pub(super) fn ops(&self) -> impl Iterator<Item = NodeOp<'_>> {
        let (single, batch): (Option<NodeOp<'_>>, &[PatchOp]) = match self {
            NodePatch::Insert { node, .. } => (Some(NodeOp::Insert(node)), &[]),
            NodePatch::Remove { pos } => (Some(NodeOp::Remove(*pos)), &[]),
            NodePatch::Batch(ops) => (None, ops),
        };
        single.into_iter().chain(batch.iter().map(|op| match op {
            PatchOp::Insert { node, .. } => NodeOp::Insert(node),
            PatchOp::Remove { pos } => NodeOp::Remove(*pos),
        }))
    }

    /// The inserted nodes, when the patch removes none.
    fn only_inserts(&self) -> Option<Vec<&NodeInput>> {
        self.ops()
            .map(|op| match op {
                NodeOp::Insert(node) => Some(node),
                NodeOp::Remove(_) => None,
            })
            .collect()
    }
}

/// Outcome of checking whether mods cross a [`Pass1AttrGuard`]'s granted-skill bounds.
#[derive(Debug, PartialEq)]
pub(super) enum AttrGuardCheck {
    Unchanged,
    /// The exact new `(Str, Dex, Int)`.
    Crossed([f64; 3]),
    /// The change may cross a bound, by an amount this check cannot work out.
    Unsupported,
}

impl TreeEdit {
    /// Only adds nodes or grants.
    fn only_adds(&self) -> bool {
        self.remove.is_empty() && self.attr.is_empty()
    }

    /// Only removes nodes.
    fn only_removes(&self) -> bool {
        self.add.is_empty() && self.add_mode.is_empty() && self.attr.is_empty() && self.grant.is_empty()
    }

    /// Whether the plain attribute mods this edit adds or removes stay within `g`'s granted-skill
    /// bounds. `any_mod` calls its argument on every changed mod until that returns `true`.
    pub(super) fn check_attr_guard(&self, g: &Pass1AttrGuard, any_mod: impl FnOnce(&mut dyn FnMut(&Mod) -> bool) -> bool) -> AttrGuardCheck {
        let (adds, removes) = (self.only_adds(), self.only_removes());
        let mut flat = [0.0f64; 3];
        let mut inc = [0.0f64; 3];
        let mut touched = [false; 3];
        let unsupported = any_mod(&mut |m| {
            let axes: [bool; 3] = match m.name.as_str() {
                "Str" => [true, false, false],
                "Dex" => [false, true, false],
                "Int" => [false, false, true],
                "AllAttributes" | "Attributes" => [true, true, true],
                _ => return false,
            };
            if !(0..3).any(|a| axes[a] && g.bounds.used[a]) {
                return false;
            }
            if !adds && !removes {
                return true;
            }
            if !matches!(m.kind, ModKind::Base | ModKind::Inc) || !m.tags.is_empty() || m.flags != pob2_mods::ModFlags::NONE || m.keyword_flags != pob2_mods::KeywordFlags::NONE {
                return true;
            }
            let Some(v) = m.value.as_f64().filter(|x| x.is_finite() && *x >= 0.0) else {
                return true;
            };
            for a in 0..3 {
                if axes[a] && g.bounds.used[a] {
                    if g.has_override[a] {
                        return true;
                    }
                    touched[a] = true;
                    if m.kind == ModKind::Base {
                        flat[a] += v;
                    } else {
                        inc[a] += v;
                    }
                }
            }
            false
        });
        if unsupported {
            return AttrGuardCheck::Unsupported;
        }
        let mut new_attrs = g.bounds.base;
        let mut crossed = false;
        for a in (0..3).filter(|&a| touched[a]) {
            let total = |flat: f64, inc: f64| pob2_mods::round::round0(flat * ((1.0 + inc / 100.0) * g.base_more[a])).max(0.0);
            if adds {
                new_attrs[a] = total(g.base_sum[a] + flat[a], g.base_inc[a] + inc[a]);
                crossed |= g.bounds.next_req[a].is_finite() && new_attrs[a] >= g.bounds.next_req[a];
            } else {
                new_attrs[a] = total(g.base_sum[a] - flat[a], g.base_inc[a] - inc[a]);
                crossed |= new_attrs[a] < g.bounds.min_req[a];
            }
        }
        if crossed {
            AttrGuardCheck::Crossed(new_attrs)
        } else {
            AttrGuardCheck::Unchanged
        }
    }
}

/// The edited inputs of one weapon set, with what an evaluation over them can reuse.
pub(super) struct SweepInputs<'c, 's> {
    pub cur: &'c EditedSet<'s>,
    base: &'s SetSnapshot,
    /// The edit leaves the gear untouched.
    pub equip_reused: bool,
    /// Results cached on the base gear stay usable: the gear is untouched, or only lost plain
    /// jewels, whose mods are part of the diff.
    pub cacheable: bool,
    /// Set when `cur.tree_input` is the base tree and this patch still has to be applied.
    pub node_patch: Option<&'c NodePatch>,
    /// The added nodes, when the edit does nothing else.
    pub added_nodes: Option<Vec<&'c NodeInput>>,
}

/// The stages of `perform` an overlay lets an evaluation replay from a [`SweepPass2Cache`].
#[derive(Clone, Copy, Default)]
pub(super) struct ReplayStages {
    pub skip_perform: bool,
    pub skip_pre_def: bool,
    pub run_wither: bool,
    pub run_exposure: bool,
}

impl<'c> SweepInputs<'c, '_> {
    pub(super) fn replay<'a>(&'a self, plan: &'a OffDefPlan, p2_cache: Option<&'a SweepPass2Cache>, stages: ReplayStages) -> ReplayOpts<'a> {
        ReplayOpts {
            plan,
            init_cache: Some(&self.base.init_cache),
            equip_reused: self.equip_reused,
            jewel_init: self.cur.jewel_init.as_deref(),
            pure_add_nodes: self.added_nodes.as_deref(),
            node_patch: self.node_patch,
            skip_perform: stages.skip_perform,
            skip_pre_def: stages.skip_pre_def,
            run_wither: stages.run_wither,
            run_exposure: stages.run_exposure,
            p2_cache,
        }
    }
}

impl<'s> DeltaCtx<'s> {
    /// Inputs for a sweep evaluation of weapon set `ws` in `buff_mode`.
    pub(super) fn sweep_inputs(&self, ws: u8, buff_mode: crate::perform::BuffMode) -> SweepInputs<'_, 's> {
        let i = set_index(ws);
        let base = &self.snap.sets[i];
        let diff = self.diffs[i].as_ref();
        let cur = self.set_ex(ws, Some(buff_mode));
        let equip_reused = Arc::ptr_eq(&cur.equipment, &base.equipment);
        let plain_jewels_only = diff.is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(base, |m| base.equipment_read.mod_can_affect(m)));
        let patch = diff.and_then(|d| d.patch.as_ref());
        SweepInputs {
            cur,
            base,
            equip_reused,
            cacheable: !self.structural && (equip_reused || plain_jewels_only),
            node_patch: patch.filter(|_| cur.tree_borrowed_for_patch),
            added_nodes: diff.filter(|_| equip_reused && !self.structural).and_then(|d| if d.is_empty() { Some(Vec::new()) } else { patch?.only_inserts() }),
        }
    }

    /// The other weapon set's edited inputs, for Pass 1's `other`.
    pub(super) fn other_inputs(&self, ws: u8) -> (&TreeInput, &EquipmentState) {
        (self.tree_input(3 - ws), &self.set(3 - ws).equipment)
    }

    /// Some changed mod carries a tag that reads another stat or condition, so the edit may bring
    /// in a read the base build did not make.
    pub(super) fn changes_conditional_mods(&self) -> bool {
        use pob2_mods::TagKind;
        self.any_diff_mod(|m| {
            m.tags.iter().any(|t| matches!(t.kind, Some(TagKind::Condition | TagKind::PerStat | TagKind::StatThreshold | TagKind::Multiplier | TagKind::MultiplierThreshold)))
        })
    }

    /// Which `perform` stages can be replayed from `cache`. `reusable`: the pass-1 output the cache
    /// was built on still holds. `offence_only`: the caller reads no defence output.
    pub(super) fn replay_stages(&self, cache: Option<&SweepPass2Cache>, reusable: bool, offence_only: bool) -> ReplayStages {
        let Some(c) = cache.filter(|_| reusable) else { return ReplayStages::default() };
        let skip_perform = !self.affects(if offence_only { &c.off_perform_read } else { &c.perform_read });
        let skip_pre_def = !skip_perform && !self.affects(&c.pre_def_read);
        let rerun = (skip_perform || skip_pre_def) && c.wither_separable;
        ReplayStages { skip_perform, skip_pre_def, run_wither: rerun && self.affects(&c.wither_read), run_exposure: rerun && self.affects(&c.exposure_read) }
    }

    /// Every minion mod of the edit can be put on the cached minion `base`.
    pub(super) fn cached_minion_usable(&self, base: &CachedMinionBase) -> bool {
        !self.affects(&base.extra_aura_read)
            && !self.any_diff_mod(|m| {
                m.name == "MinionModifier" && !matches!(&m.value, ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) if crate::minions::minion_inner_mod_fast_safe(base, inner))
            })
    }

    /// Whether a usable cached minion may keep its cached pools and its cached action speed.
    /// `pools_read`: the minion's offence reads its pools.
    pub(super) fn cached_minion_skips(&self, base: &CachedMinionBase, pools_read: bool) -> (bool, bool) {
        if !base.pools_skip_safe {
            return (false, false);
        }
        let mut skip_action_speed = base.asm_skip_safe;
        let pools_change = self.any_diff_mod(|m| {
            if m.name != "MinionModifier" {
                return false;
            }
            let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) = &m.value else { return true };
            skip_action_speed &= !base.asm_read.mod_can_affect(inner);
            !crate::minions::minion_inner_mod_pool_skip_safe(inner) || (pools_read && base.pools_read.mod_can_affect(inner))
        });
        (!pools_change, !pools_change && skip_action_speed)
    }

    /// `pred` holds for a changed mod outside the nodes of `skip` (a [`P1Key`] whose effect the
    /// caller already has).
    pub(super) fn any_mod_outside(&self, ws: u8, skip: &[(bool, u32)], pred: impl Fn(&Mod) -> bool) -> bool {
        if skip.is_empty() {
            return self.any_diff_mod(pred);
        }
        if self.structural || self.snap.uses_ws2 {
            return true;
        }
        let i = set_index(ws);
        let base = &self.snap.sets[i];
        let Some(patch) = self.diffs[i].as_ref().and_then(|d| d.patch.as_ref()) else {
            return self.any_diff_mod(pred);
        };
        let (mut notable, mut mastery) = (false, false);
        for op in patch.ops() {
            let (inserted, node) = match op {
                NodeOp::Insert(node) => (true, node),
                NodeOp::Remove(pos) => match base.tree_input.nodes.get(pos) {
                    Some(old) => (false, old),
                    None => return true,
                },
            };
            if skip.binary_search(&(inserted, node.id)).is_ok() {
                continue;
            }
            notable |= node.kind == NodeKind::Notable && !node.granted;
            mastery |= node.kind == NodeKind::Mastery;
            let jewel = if inserted { &[] } else { base.plain_jewel_mods(node.id) };
            if node.mods.iter().chain(jewel).any(&pred) {
                return true;
            }
        }
        (notable && pred(&Mod::num("Multiplier:AllocatedNotable", ModKind::Base, 1.0))) || (mastery && pred(&Mod::num("Multiplier:AllocatedMastery", ModKind::Base, 1.0)))
    }

    /// [`Self::affects`] for the part of the edit outside `skip`.
    pub(super) fn affects_outside(&self, ws: u8, skip: &[(bool, u32)], read: &ReadTrace) -> bool {
        if skip.is_empty() || self.structural || read.queried_all {
            return self.affects(read);
        }
        self.any_mod_outside(ws, skip, |m| self.snap.mod_can_affect(self.data.cat, read, m))
    }
}

impl SetSnapshot {
    /// Mods the plain jewel in socket `node` (if any) adds.
    pub(super) fn plain_jewel_mods(&self, node: u32) -> &[Mod] {
        self.plain_jewels.get(&node).map_or(&[], |j| &j.diff_mods)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::GrantedAttrBounds;

    /// 100 Str from 80 base and 25% increased; the granted skill needs 90 and levels up at 110.
    fn guard() -> Pass1AttrGuard {
        let mut bounds = GrantedAttrBounds::empty([100.0, 50.0, 50.0]);
        bounds.used = [true, false, false];
        bounds.min_req = [90.0, 0.0, 0.0];
        bounds.next_req = [110.0, f64::INFINITY, f64::INFINITY];
        Pass1AttrGuard { bounds, base_sum: [80.0, 50.0, 50.0], base_inc: [25.0, 0.0, 0.0], base_more: [1.0; 3], has_override: [false; 3] }
    }

    fn check(edit: &TreeEdit, mods: &[Mod]) -> AttrGuardCheck {
        edit.check_attr_guard(&guard(), |visit| mods.iter().any(visit))
    }

    fn adds() -> TreeEdit {
        TreeEdit { add: vec![1], ..Default::default() }
    }

    fn removes() -> TreeEdit {
        TreeEdit { remove: vec![1], ..Default::default() }
    }

    #[test]
    fn attributes_within_the_bounds_change_nothing() {
        assert_eq!(check(&adds(), &[Mod::num("Str", ModKind::Base, 7.0)]), AttrGuardCheck::Unchanged); // 108.75 -> 109
        assert_eq!(check(&removes(), &[Mod::num("Str", ModKind::Base, 8.0)]), AttrGuardCheck::Unchanged); // exactly 90
        assert_eq!(check(&adds(), &[Mod::num("Dex", ModKind::Base, 500.0)]), AttrGuardCheck::Unchanged); // no skill reads Dex
        assert_eq!(check(&TreeEdit { add: vec![1], remove: vec![2], ..Default::default() }, &[Mod::num("Life", ModKind::Base, 9.0)]), AttrGuardCheck::Unchanged);
    }

    #[test]
    fn crossing_a_bound_gives_the_new_attributes() {
        assert_eq!(check(&adds(), &[Mod::num("AllAttributes", ModKind::Base, 8.0)]), AttrGuardCheck::Crossed([110.0, 50.0, 50.0]));
        assert_eq!(check(&adds(), &[Mod::num("Str", ModKind::Inc, 15.0)]), AttrGuardCheck::Crossed([112.0, 50.0, 50.0]));
        assert_eq!(check(&removes(), &[Mod::num("Str", ModKind::Base, 9.0)]), AttrGuardCheck::Crossed([89.0, 50.0, 50.0]));
    }

    #[test]
    fn what_the_check_cannot_work_out_is_unsupported() {
        let str7 = || Mod::num("Str", ModKind::Base, 7.0);
        assert_eq!(check(&TreeEdit { add: vec![1], remove: vec![2], ..Default::default() }, &[str7()]), AttrGuardCheck::Unsupported);
        assert_eq!(check(&adds(), &[Mod::num("Str", ModKind::More, 5.0)]), AttrGuardCheck::Unsupported);
        assert_eq!(check(&adds(), &[Mod::num("Str", ModKind::Base, -7.0)]), AttrGuardCheck::Unsupported);
        let overridden = Pass1AttrGuard { has_override: [true, false, false], ..guard() };
        assert_eq!(adds().check_attr_guard(&overridden, |visit| visit(&str7())), AttrGuardCheck::Unsupported);
    }
}
