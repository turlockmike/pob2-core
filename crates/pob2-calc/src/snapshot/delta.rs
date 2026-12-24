//! What a tree edit changed, and whether a stage could notice.

use super::*;

/// Per-call state of [`BaseSnapshot::evaluate_tree_delta_req`]: the diffs and the lazily built
/// edited inputs (each weapon set at most once).
pub(super) struct DeltaCtx<'s> {
    pub(super) snap: &'s BaseSnapshot,
    pub(super) game: &'s GameData,
    pub(super) parser: &'s ModParser,
    pub(super) cat: &'s SkillCatalog,
    pub(super) edit: &'s TreeEdit,
    pub(super) structural: bool,
    pub(super) diffs: [Option<TreeDiff>; 2],
    pub(super) rebuilt: [RebuiltTreeSlot; 2],
    pub(super) cells: [OnceCell<EditedSet<'s>>; 2],
}

impl<'s> DeltaCtx<'s> {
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
        self.structural || self.any_diff_mod(|m| self.snap.mod_can_affect(self.cat, read, m))
    }

    /// `true` when the edit may change a cached [`Pass1Snapshot`] under `read` and `guard`,
    /// checking both the read trace and `Pass1AttrGuard` (supporting both `Base` and `Inc`).
    pub(super) fn pass1_affects_with(&self, read: &ReadTrace, guard: Option<&Pass1AttrGuard>) -> bool {
        if self.affects(read) {
            return true;
        }
        let Some(g) = guard else { return false };
        let pure_add = self.edit.remove.is_empty() && self.edit.attr.is_empty();
        let pure_rem = self.edit.add.is_empty() && self.edit.add_mode.is_empty() && self.edit.attr.is_empty() && self.edit.grant.is_empty();
        let mut flat = [0.0f64; 3];
        let mut inc = [0.0f64; 3];
        let mut touched = [false; 3];
        let aborted = self.any_diff_mod(|m| {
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
            if !pure_add && !pure_rem {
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
        if aborted {
            return true;
        }
        for a in 0..3 {
            if !touched[a] {
                continue;
            }
            if pure_add {
                if g.bounds.next_req[a].is_finite() {
                    let mult = (1.0 + (g.base_inc[a] + inc[a]) / 100.0) * g.base_more[a];
                    let new_v = pob2_mods::round::round0((g.base_sum[a] + flat[a]) * mult).max(0.0);
                    if new_v >= g.bounds.next_req[a] {
                        return true;
                    }
                }
            } else {
                let mult = (1.0 + (g.base_inc[a] - inc[a]) / 100.0) * g.base_more[a];
                let new_v = pob2_mods::round::round0((g.base_sum[a] - flat[a]) * mult).max(0.0);
                if new_v < g.bounds.min_req[a] {
                    return true;
                }
            }
        }
        false
    }

    /// Compute the exact new `(Str, Dex, Int)` when every attribute mod touching a `guard`-used
    /// axis is a plain untagged non-negative `Base` or `Inc` mod under a pure add or pure remove,
    /// returning `Some(new_attrs)` only if it actually crosses `guard.bounds`.
    pub(super) fn pass1_attr_delta(&self, g: &Pass1AttrGuard) -> Option<[f64; 3]> {
        let pure_add = self.edit.remove.is_empty() && self.edit.attr.is_empty();
        let pure_rem = self.edit.add.is_empty() && self.edit.add_mode.is_empty() && self.edit.attr.is_empty() && self.edit.grant.is_empty();
        if !pure_add && !pure_rem {
            return None;
        }
        let mut flat = [0.0f64; 3];
        let mut inc = [0.0f64; 3];
        let mut touched = [false; 3];
        let aborted = self.any_diff_mod(|m| {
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
            if !matches!(m.kind, ModKind::Base | ModKind::Inc)
                || !m.tags.is_empty()
                || m.flags != pob2_mods::ModFlags::NONE
                || m.keyword_flags != pob2_mods::KeywordFlags::NONE
            {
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
        if aborted {
            return None;
        }
        let mut new_attrs = g.bounds.base;
        let mut crossed = false;
        for a in 0..3 {
            if !touched[a] {
                continue;
            }
            let new_v = if pure_add {
                let mult = (1.0 + (g.base_inc[a] + inc[a]) / 100.0) * g.base_more[a];
                let v = pob2_mods::round::round0((g.base_sum[a] + flat[a]) * mult).max(0.0);
                if g.bounds.next_req[a].is_finite() && v >= g.bounds.next_req[a] {
                    crossed = true;
                }
                v
            } else {
                let mult = (1.0 + (g.base_inc[a] - inc[a]) / 100.0) * g.base_more[a];
                let v = pob2_mods::round::round0((g.base_sum[a] - flat[a]) * mult).max(0.0);
                if v < g.bounds.min_req[a] {
                    crossed = true;
                }
                v
            };
            new_attrs[a] = new_v;
        }
        crossed.then_some(new_attrs)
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

    /// Materialized [`TreeInput`] for weapon set `ws`, applying its [`NodePatch`] if `cells[i]`
    /// was previously initialized via [`Self::set_ex`] with `tree_borrowed_for_patch = true`.
    pub(super) fn materialized_tree_input(&self, ws: u8) -> Cow<'_, TreeInput> {
        let i = usize::from(ws.clamp(1, 2) - 1);
        let cur = self.set(ws);
        if cur.tree_borrowed_for_patch {
            if let Some(patch) = self.diffs[i].as_ref().and_then(|d| d.patch.as_ref()) {
                return Cow::Owned(patch.apply(&cur.tree_input));
            }
        }
        Cow::Borrowed(&cur.tree_input)
    }

    /// Edited inputs of weapon set `ws`; when `sweep_buff_mode` is `Some(bm)` and the diff has a
    /// bucket-diff-safe plain [`NodePatch`], borrows `&set.tree_input` directly to avoid cloning
    /// all ~115 `NodeInput`s.
    pub(super) fn set_ex(&self, ws: u8, sweep_buff_mode: Option<crate::perform::BuffMode>) -> &EditedSet<'s> {
        let i = usize::from(ws.clamp(1, 2) - 1);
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
                    let cell = {
                        let hit = set.jewel_equip_cache.read().ok().and_then(|g| g.get(&key).cloned());
                        match hit {
                            Some(c) => c,
                            None => match set.jewel_equip_cache.write() {
                                Ok(mut g) => Arc::clone(g.entry(key.clone()).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                                Err(_) => Arc::new(std::sync::OnceLock::new()),
                            },
                        }
                    };
                    let ji = Arc::clone(cell.get_or_init(|| {
                        let eq = equipment_without_plain_jewels(&set.equipment, &set.plain_jewels, &key)
                            .unwrap_or_else(|| {
                                let tin_tmp = patch.apply(&set.tree_input);
                                snap.equipment_for(self.game, self.parser, &tin_tmp, set.weapon_set)
                            });
                        Arc::new(build_plain_jewel_init_cache(&set.init_cache, &set.tree_input, Arc::new(eq)))
                    }));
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
                let equipment = Arc::new(snap.equipment_for(self.game, self.parser, &tin, set.weapon_set));
                return EditedSet { tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics), tree_input: Cow::Owned(tin), equipment, jewel_init: None, tree_borrowed_for_patch: false };
            }
            // Structural / fallback diff already rebuilt `(diagnostics, tree_input)` once in
            // `tree_diff_full`: move it here instead of rebuilding `EffectiveTree` a second time.
            if let (Some(diff), Some((diags, tin))) = (self.diffs[i].as_ref(), self.rebuilt[i].borrow_mut().take()) {
                let reuse = !self.structural && !diff.structural && !set.equipment_read.any_can_affect(&diff.mods);
                let equipment = if reuse { Arc::clone(&set.equipment) } else { Arc::new(snap.equipment_for(self.game, self.parser, &tin, set.weapon_set)) };
                return EditedSet { tree_diagnostics: Cow::Owned(diags), tree_input: Cow::Owned(tin), equipment, jewel_init: None, tree_borrowed_for_patch: false };
            }
            let effective = self.edit.apply(self.parser, &set.effective);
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
            let equipment = if reuse { Arc::clone(&set.equipment) } else { Arc::new(snap.equipment_for(self.game, self.parser, &tin, set.weapon_set)) };
            EditedSet { tree_diagnostics: Cow::Owned(effective.diagnostics), tree_input: Cow::Owned(tin), equipment, jewel_init: None, tree_borrowed_for_patch: false }
        })
    }
}
