//! What a tree edit changed, and whether a stage could notice.

use super::*;
use overlay::AttrGuardCheck;
use pass1_cache::lazy_entry;

/// Per-call state of one evaluated edit: the diffs and the lazily built edited inputs (each
/// weapon set at most once).
pub(super) struct DeltaCtx<'s> {
    pub(super) snap: &'s BaseSnapshot,
    pub(super) data: SweepData<'s>,
    pub(super) edit: &'s TreeEdit,
    /// Some diff is [`TreeDiff::structural`].
    pub(super) structural: bool,
    pub(super) diffs: [Option<TreeDiff>; 2],
    rebuilt: [RebuiltTreeSlot; 2],
    cells: [OnceCell<EditedSet<'s>>; 2],
    /// Tree inputs with the patch applied that [`EditedSet::tree_borrowed_for_patch`] left out.
    patched: [OnceCell<TreeInput>; 2],
}

/// What an edit does to a cached Pass 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Pass1Change {
    None,
    /// Only granted-skill levels change, through these new `(Str, Dex, Int)`.
    Attrs([f64; 3]),
    /// Pass 1 reads the edit.
    Reads,
}

impl<'s> DeltaCtx<'s> {
    pub(super) fn new(snap: &'s BaseSnapshot, data: SweepData<'s>, edit: &'s TreeEdit) -> Self {
        Self::with_diffs(snap, data, edit, BaseSnapshot::tree_diff)
    }

    /// [`Self::new`] without copying the mods of plain changed nodes into the diff.
    pub(super) fn for_sweep(snap: &'s BaseSnapshot, data: SweepData<'s>, edit: &'s TreeEdit) -> Self {
        Self::with_diffs(snap, data, edit, BaseSnapshot::tree_diff_sweep)
    }

    fn with_diffs(snap: &'s BaseSnapshot, data: SweepData<'s>, edit: &'s TreeEdit, diff: fn(&BaseSnapshot, &ModParser, u8, &TreeEdit) -> TreeDiff) -> Self {
        let mut diffs = [Some(diff(snap, data.parser, 1, edit)), snap.uses_ws2.then(|| diff(snap, data.parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = diffs.each_mut().map(|d| RefCell::new(d.as_mut().and_then(|d| d.rebuilt.take())));
        DeltaCtx { snap, data, edit, structural, diffs, rebuilt, cells: Default::default(), patched: Default::default() }
    }

    /// Short-circuit predicate over every delta mod across all active weapon-set diffs.
    pub(super) fn any_diff_mod(&self, mut f: impl FnMut(&Mod) -> bool) -> bool {
        for (i, d_opt) in self.diffs.iter().enumerate() {
            if let Some(d) = d_opt {
                if d.any_mod(&self.snap.sets[i], &mut f) {
                    return true;
                }
            }
        }
        false
    }

    /// `true` when the edit may change a stage with trace `read`.
    pub(super) fn affects(&self, read: &ReadTrace) -> bool {
        self.structural || self.any_diff_mod(|m| self.snap.mod_can_affect(self.data.cat, read, m))
    }

    /// What the edit does to a Pass 1 with trace `read` whose granted-skill levels hold within
    /// `guard`.
    pub(super) fn pass1_change(&self, read: &ReadTrace, guard: Option<&Pass1AttrGuard>) -> Pass1Change {
        if self.affects(read) {
            return Pass1Change::Reads;
        }
        match guard.map(|g| self.edit.check_attr_guard(g, |visit| self.any_diff_mod(visit))) {
            None | Some(AttrGuardCheck::Unchanged) => Pass1Change::None,
            Some(AttrGuardCheck::Crossed(attrs)) => Pass1Change::Attrs(attrs),
            Some(AttrGuardCheck::Unsupported) => Pass1Change::Reads,
        }
    }

    pub(super) fn pass1_affects_with(&self, read: &ReadTrace, guard: Option<&Pass1AttrGuard>) -> bool {
        self.pass1_change(read, guard) != Pass1Change::None
    }

    /// [`Self::pass1_affects_with`] using `p1.read` and `p1.attr_guard`.
    pub(super) fn pass1_affects(&self, p1: &Pass1Snapshot) -> bool {
        self.pass1_affects_with(&p1.read, p1.attr_guard.as_ref())
    }

    /// `true` when `self` may safely check `main_pass1_offdef_read` (which omits Spirit/Mana
    /// reservation pool queries when those pools are unread by `offence_defence`).
    pub(super) fn p1_offdef_safe(&self) -> bool {
        if self.structural {
            return false;
        }
        !self.any_diff_mod(|m| matches!(m.name.as_str(), "BloodMagicReserved" | "LifeReservePercentPerSpirit"))
    }

    /// `true` when every delta mod in `self.diffs` is safe to evaluate under `plan` without
    /// introducing a new dependency on any skipped defence/attribute/recovery block.
    pub(super) fn offdef_plan_safe(&self, plan: &OffDefPlan) -> bool {
        self.offdef_plan_safe_with(plan, &self.snap.main_offdef_read)
    }

    /// `true` when no changed mod in this edit can read or feed a stage skipped by `plan`
    /// relative to base trace `offdef_read`.
    pub(super) fn offdef_plan_safe_with(&self, plan: &OffDefPlan, offdef_read: &ReadTrace) -> bool {
        if plan.is_full() {
            return true;
        }
        if self.structural {
            return false;
        }
        // Only reject defence conversions / gains that touch a pool or mechanic `plan` skips.
        let is_def_conv = |n: &str| {
            (n.contains("ConvertTo") || n.contains("GainAs"))
                && ((plan.skip_mana_pool && n.contains("Mana"))
                    || (plan.skip_spirit_pool && n.contains("Spirit"))
                    || (plan.skip_evade_deflect && n.contains("Deflection"))
                    || n.contains("Ward"))
        };
        !self.any_diff_mod(|m| {
            let n = m.name.as_str();
            if is_def_conv(n)
                || n.contains("ResistEqualToYours")
                || n.contains("ResistTo")
                || n.contains("Overcapped")
                || n.contains("RegenTo")
                || n.contains("RegenerationRecovers")
                || n.contains("IncreasedBy")
                || n.contains("AttributeBonus")
                || n.contains("BonusTo")
                || n.contains("ArcaneSurge")
                || n.contains("AppliesToEnergyShieldRecharge")
                || matches!(
                    n,
                    "ZealotsOath"
                        | "ChaosInoculation"
                        | "NoManaRegen"
                        | "CannotGainMana"
                        | "Condition:ArcaneSurge"
                        | "LowestOfMaximumLifeAndMaximumMana"
                        | "TakenFromSpectresBeforeYou"
                        | "TakenFromCompanionBeforeYou"
                        | "TakenFromCompanionBeforeYouFromDeflected"
                )
            {
                return true;
            }
            // Only inspect tags on mods that can actually be queried under `offence_defence`
            // (unread stats like `AilmentThreshold` / `StunThreshold` are never evaluated).
            let may_query = offdef_read.queried_all
                || offdef_read.stats.contains_key(n)
                || n.starts_with("Condition:")
                || n.starts_with("Multiplier:")
                || n.starts_with("Extra")
                || matches!(n, "MinionModifier" | "EnemyModifier" | "Keystone" | "GrantedPassive");
            if may_query {
                if plan.skip_redundant_life_passes
                    && matches!(
                        n,
                        "Life"
                            | "LifeTotal"
                            | "LifeExtra"
                            | "Mana"
                            | "ManaTotal"
                            | "ManaExtra"
                            | "Spirit"
                            | "SpiritTotal"
                            | "SpiritExtra"
                            | "ActionSpeed"
                            | "ExtraLifeReserved"
                            | "ExtraManaReserved"
                            | "ExtraSpiritReserved"
                            | "LowLifePercentage"
                            | "FullLifePercentage"
                            | "LowManaPercentage"
                            | "LowSpiritPercentage"
                    )
                    && m.tags.iter().any(|t| {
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
                {
                    return true;
                }
                if !m.tags.iter().all(|t| tag_safe_for_offdef(t, plan)) {
                    return true;
                }
                match &m.value {
                    ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) => {
                        if !inner.tags.iter().all(|t| tag_safe_for_offdef(t, plan)) {
                            return true;
                        }
                    }
                    ModValue::List(pob2_mods::ListPayload::Custom(_)) => {
                        // Custom payloads (e.g. Blackened Heart's `ExtraAura` carrying a
                        // `PerStat("Mana")` inner mod) can read skipped defence pools.
                        return true;
                    }
                    _ => {}
                }
            }
            false
        })
    }

    /// Edited inputs of weapon set `ws` (always materializing `tree_input` for general callers).
    pub(super) fn set(&self, ws: u8) -> &EditedSet<'s> {
        self.set_ex(ws, None)
    }

    /// The edited tree input of weapon set `ws`, also when [`Self::set_ex`] left its patch to
    /// `init_env_cached`.
    pub(super) fn tree_input(&self, ws: u8) -> &TreeInput {
        let i = set_index(ws);
        let cur = self.set(ws);
        match self.diffs[i].as_ref().and_then(|d| d.patch.as_ref()) {
            Some(patch) if cur.tree_borrowed_for_patch => self.patched[i].get_or_init(|| patch.apply(&cur.tree_input)),
            _ => &cur.tree_input,
        }
    }

    /// Edited inputs of weapon set `ws`; when `sweep_buff_mode` is `Some(bm)` and the diff has a
    /// bucket-diff-safe plain [`NodePatch`], borrows `&set.tree_input` directly to avoid cloning
    /// all ~115 `NodeInput`s.
    pub(super) fn set_ex(&self, ws: u8, sweep_buff_mode: Option<crate::perform::BuffMode>) -> &EditedSet<'s> {
        let i = set_index(ws);
        self.cells[i].get_or_init(|| {
            let snap = self.snap;
            let set = &snap.sets[i];
            if !self.structural && self.diffs[i].as_ref().is_some_and(TreeDiff::is_empty) {
                return EditedSet { tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics), tree_input: Cow::Borrowed(&set.tree_input), equipment: Arc::clone(&set.equipment), jewel_init: None, tree_borrowed_for_patch: false };
            }
            // Plain nodes: patch the base tree input directly (plain adds / removes keep the base
            // tree's diagnostics and every other node's list, see `fast_node_diff`).
            if let Some((diff, patch)) = self.diffs[i].as_ref().and_then(|d| d.patch.as_ref().map(|p| (d, p))) {
                let eq_inert = !self.structural && !diff.structural && !diff.any_mod(set, |m| set.equipment_read.mod_can_affect(m));
                if eq_inert && diff.removed_jewels.is_empty() {
                    if let Some(bm) = sweep_buff_mode {
                        if set.init_cache.can_bucket_diff_patch(patch, true, None, bm, ws) {
                            return EditedSet {
                                tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics),
                                tree_input: Cow::Borrowed(&set.tree_input),
                                equipment: Arc::clone(&set.equipment),
                                jewel_init: None,
                                tree_borrowed_for_patch: true,
                            };
                        }
                    }
                    let tin = patch.apply(&set.tree_input);
                    return EditedSet {
                        tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics),
                        tree_input: Cow::Owned(tin),
                        equipment: Arc::clone(&set.equipment),
                        jewel_init: None,
                        tree_borrowed_for_patch: false,
                    };
                }
                if eq_inert && !diff.removed_jewels.is_empty() {
                    let mut key = diff.removed_jewels.clone();
                    key.sort_unstable();
                    let ji = lazy_entry(&set.jewel_equip_cache, &key, || {
                        let eq = equipment_without_plain_jewels(&set.equipment, &set.plain_jewels, &key)
                            .unwrap_or_else(|| snap.equipment_for(self.data.game, self.data.parser, &patch.apply(&set.tree_input), set.weapon_set));
                        build_plain_jewel_init_cache(&set.init_cache, &set.tree_input, Arc::new(eq))
                    });
                    if let Some(bm) = sweep_buff_mode {
                        if set.init_cache.can_bucket_diff_patch(patch, false, Some(&ji), bm, ws) {
                            return EditedSet {
                                tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics),
                                tree_input: Cow::Borrowed(&set.tree_input),
                                equipment: Arc::clone(&ji.equipment),
                                jewel_init: Some(ji),
                                tree_borrowed_for_patch: true,
                            };
                        }
                    }
                    let tin = patch.apply(&set.tree_input);
                    return EditedSet {
                        tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics),
                        tree_input: Cow::Owned(tin),
                        equipment: Arc::clone(&ji.equipment),
                        jewel_init: Some(ji),
                        tree_borrowed_for_patch: false,
                    };
                }
                let tin = patch.apply(&set.tree_input);
                let equipment = Arc::new(snap.equipment_for(self.data.game, self.data.parser, &tin, set.weapon_set));
                return EditedSet { tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics), tree_input: Cow::Owned(tin), equipment, jewel_init: None, tree_borrowed_for_patch: false };
            }
            // Structural / fallback diff already rebuilt `(diagnostics, tree_input)` once in
            // `tree_diff_full`: move it here instead of rebuilding `EffectiveTree` a second time.
            if let (Some(diff), Some((diags, tin))) = (self.diffs[i].as_ref(), self.rebuilt[i].borrow_mut().take()) {
                let reuse = !self.structural && !diff.structural && !set.equipment_read.any_can_affect(&diff.mods);
                let equipment = if reuse { Arc::clone(&set.equipment) } else { Arc::new(snap.equipment_for(self.data.game, self.data.parser, &tin, set.weapon_set)) };
                return EditedSet { tree_diagnostics: Cow::Owned(diags), tree_input: Cow::Owned(tin), equipment, jewel_init: None, tree_borrowed_for_patch: false };
            }
            let effective = self.edit.apply(self.data.parser, &set.effective);
            let tin = tree_input(&effective, Arc::clone(&set.tree_input.passive_catalog));
            let full;
            let diff = match &self.diffs[i] {
                Some(d) => d,
                None => {
                    full = snap.diff_inputs(&set.tree_input, &tin);
                    &full
                }
            };
            let reuse = !self.structural && !diff.structural && !set.equipment_read.any_can_affect(&diff.mods);
            let equipment = if reuse { Arc::clone(&set.equipment) } else { Arc::new(snap.equipment_for(self.data.game, self.data.parser, &tin, set.weapon_set)) };
            EditedSet { tree_diagnostics: Cow::Owned(effective.diagnostics), tree_input: Cow::Owned(tin), equipment, jewel_init: None, tree_borrowed_for_patch: false }
        })
    }
}
