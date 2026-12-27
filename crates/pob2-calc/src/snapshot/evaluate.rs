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
        let cx = DeltaCtx::new(self, SweepData { pack, game, parser, cat }, edit);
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
}
