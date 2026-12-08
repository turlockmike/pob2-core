//! Cached overlay evaluation fast paths, [`whatif`], [`overlay_doc`], [`overlay_full_dps`],
//! [`overlay_main_eval`] and bit-exact `debug_verify` cross-checking (CAP-09 §5, §6).

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::ModParser;

use super::edits::{plan, OverlayEdit};
use super::scorecard::{offence_defence, red_flags, scorecard, RedFlag, Scorecard, StatSelector, StatSource, DEFAULT_STATS};
use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state_parsed, EquipOverrides, EquipmentOptions, EquipmentState};
use crate::fulldps::{finish_pass, merge_passes, pass_options, selected, selected_doc, skill_list_weapon_set, FullDpsOptions, FullDpsResult, FullDpsSelection, FullDpsSkill, FullDpsTotals, Pass, DOT_DPS_CAP};
use crate::gem::SkillCatalog;
use crate::phase1::{BuildOptions, TreeData};
use crate::phase2::{eval_weapon_set, run_pass1, run_pass1_shared, run_pass2_with_pass1, Pass1Output, Pass2Skills, Phase2Evaluation, Phase2Options, SharedPass1};
use crate::snapshot::{evaluate_build_phase2_edited, evaluate_full_dps_edited, BaseSnapshot, DeltaRequest, TreeEdit};
use crate::tree::TreeInput;
use crate::CAP09;

/// `whatif` options (CAP-09 §5).
#[derive(Debug, Clone)]
pub struct WhatifOptions {
    /// Stat selectors; empty = [`DEFAULT_STATS`].
    pub stats: Vec<String>,
    /// Allow Full DPS (default `true`); `false` with a Full DPS selector is
    /// `sweep.stat_needs_fulldps`. Full DPS runs only when a selector (or the scorecard) reads it.
    pub fulldps: bool,
    /// Force the EHP stage on / off; `None` = only when a selector (or the scorecard) needs it.
    pub ehp: Option<bool>,
    /// Attach the 5-Dimension Scorecard (and the Red Flags).
    pub scorecard: bool,
    /// Re-evaluate the edited BuildDoc from scratch and compare every output bit for bit.
    pub debug_verify: bool,
}

impl Default for WhatifOptions {
    // @spec CAP-09#5
    fn default() -> Self {
        WhatifOptions { stats: Vec::new(), fulldps: true, ehp: None, scorecard: false, debug_verify: false }
    }
}

/// Which evaluation path answered a [`whatif`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhatifPath {
    /// Empty overlay: the snapshot's own outputs.
    Base,
    /// [`BaseSnapshot::evaluate_tree_delta_req`].
    Tree,
    /// Item fast path (config, tree and parsed items reused).
    Item,
    /// Cloned BuildDoc / options.
    General,
}

/// The innate item-skill notices of an item swap (CAP-06 §8), from the evaluation diagnostics
/// before and after it: every `skill.innate_*` (group re-bound to the new item's skill, or disabled
/// because the item grants none) plus the `skill.support_ineligible` notices that are new — the
/// kept supports that cannot support the re-bound skill. Shared by `whatif` and the session
/// `replace_item` edit.
// @spec CAP-06#8, CAP-09#4
pub fn innate_swap_diagnostics(before: &[Diagnostic], after: &[Diagnostic]) -> Vec<Diagnostic> {
    let seen: BTreeSet<(&str, &str)> = before.iter().map(|d| (d.code.as_str(), d.message.as_str())).collect();
    after.iter().filter(|d| d.code.starts_with("skill.innate_") || (d.code == "skill.support_ineligible" && !seen.contains(&(d.code.as_str(), d.message.as_str())))).cloned().collect()
}

/// CAP-09 DeltaResult of one overlay: per selector `before` / `after` / `delta` / `pct`
/// (absent → value 0 plus a `sweep.stat_absent` info; `pct = None` when `before = 0`), the
/// scorecard, the Red Flags of the edited build and the diagnostics.
#[derive(Debug, Clone, Default)]
pub struct WhatifResult {
    pub before: BTreeMap<String, Option<f64>>,
    pub after: BTreeMap<String, Option<f64>>,
    pub delta: BTreeMap<String, Option<f64>>,
    pub pct: BTreeMap<String, Option<f64>>,
    pub scorecard: Option<Scorecard>,
    pub red_flags: Vec<RedFlag>,
    pub diagnostics: Vec<Diagnostic>,
    /// Path taken (`None` only for a default value).
    pub path: Option<WhatifPath>,
}

/// Engine handles a [`whatif`] reads (all owned by the caller, shared across calls).
#[derive(Debug, Clone, Copy)]
pub struct Engine<'a> {
    pub pack: &'a Pack,
    pub game: &'a GameData,
    pub parser: &'a ModParser,
    pub tree: &'a TreeData,
    pub cat: &'a SkillCatalog,
}

/// Inputs of one weapon set for an overlay evaluation.
struct SetIn<'s> {
    diags: Cow<'s, [Diagnostic]>,
    tin: Cow<'s, TreeInput>,
    eq: Cow<'s, EquipmentState>,
}

/// Overlay evaluation over cached snapshot layers (item fast path and general path).
struct OverlayEval<'s> {
    eng: Engine<'s>,
    snap: &'s BaseSnapshot,
    doc: &'s BuildDoc,
    config: Cow<'s, ConfigContext>,
    /// Reuse the snapshot's effective tree / tree input.
    reuse_tree: bool,
    /// Reuse the snapshot's equipment as well.
    reuse_eq: bool,
    tree_edit: Option<&'s TreeEdit>,
    overrides: &'s EquipOverrides,
    sets: [OnceCell<SetIn<'s>>; 2],
}

impl<'s> OverlayEval<'s> {
    /// Inputs of weapon set `ws` (built at most once).
    // @spec CAP-09#6.1, CAP-09#6.2
    fn set(&self, ws: u8) -> &SetIn<'s> {
        let i = usize::from(ws.clamp(1, 2) - 1);
        self.sets[i].get_or_init(|| {
            let base = &self.snap.sets[i];
            let rules = self.snap.opts.build.perform.rules.unwrap_or_else(|| self.eng.game.default_rules());
            let radius_scale = (rules.is_1_0() && !self.eng.game.default_rules().is_1_0()).then_some(0.7);
            let (diags, tin): (Cow<'s, [Diagnostic]>, Cow<'s, TreeInput>) = if self.reuse_tree {
                (Cow::Borrowed(&base.effective.diagnostics[..]), Cow::Borrowed(&base.tree_input))
            } else {
                let (eff, tin) = crate::phase2::set_tree_for(self.eng.pack, self.eng.parser, self.eng.tree, self.doc, &self.config, base.weapon_set, self.tree_edit, radius_scale);
                (Cow::Owned(eff.diagnostics), Cow::Owned(tin))
            };
            let eq = if self.reuse_eq {
                Cow::Borrowed(&*base.equipment)
            } else {
                Cow::Owned(equipment_state_parsed(self.eng.game, self.eng.parser, self.doc, &self.snap.parsed_items, &tin, &self.config, &EquipmentOptions { weapon_set: base.weapon_set, quality_cap: rules.is_1_0().then_some(50.0), overrides: self.overrides.clone() }))
            };
            SetIn { diags, tin, eq }
        })
    }

    /// One Phase 2 evaluation (pass 1 + pass 2) over the overlay inputs.
    // @spec CAP-09#6.1, CAP-08#5
    fn stage(&self, doc: &BuildDoc, opts: &Phase2Options) -> Phase2Evaluation {
        self.stage_with(doc, opts, None)
    }

    /// [`Self::stage`] with an already computed pass 1 (`None`: run it).
    // @spec CAP-09#6.1, CAP-08#5
    fn stage_with(&self, doc: &BuildDoc, opts: &Phase2Options, pass1: Option<Pass1Output>) -> Phase2Evaluation {
        let ws = eval_weapon_set(doc, opts);
        let cur = self.set(ws);
        let other = || {
            let o = self.set(3 - ws);
            (&*o.tin, &*o.eq)
        };
        let pass1 = pass1.unwrap_or_else(|| run_pass1(self.eng.pack, self.eng.game, self.eng.cat, doc, opts, &self.config, ws, &cur.tin, &cur.eq, &other));
        run_pass2_with_pass1(self.eng.game, self.eng.cat, doc, opts, Cow::Borrowed(&*self.config), ws, &cur.diags, &cur.tin, &cur.eq, Cow::Owned(pass1), None, Pass2Skills::Needed)
    }

    /// `calcs.calcFullDPS` over the overlay inputs (sequential, list order).
    // @spec CAP-09#6.3, CAP-08#6.6
    fn fulldps(&self, build: &BuildOptions, sel: &FullDpsSelection) -> FullDpsResult {
        let dot_cap = self.eng.game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP);
        if *sel == FullDpsSelection::None {
            return FullDpsTotals::default().finish(dot_cap);
        }
        let owned = selected_doc(self.doc, sel);
        let fdoc = owned.as_ref().unwrap_or(self.doc);
        // Pass 1 once per weapon set (P1): it lists the skills and projects per pass.
        let shared_cells: [OnceCell<SharedPass1>; 2] = [OnceCell::new(), OnceCell::new()];
        let shared = |ws: u8| {
            shared_cells[usize::from(ws - 1)].get_or_init(|| {
                let cur = self.set(ws);
                let other = || {
                    let o = self.set(3 - ws);
                    (&*o.tin, &*o.eq)
                };
                run_pass1_shared(self.eng.pack, self.eng.game, self.eng.cat, fdoc, build, &self.config, ws, &cur.tin, &cur.eq, &other)
            })
        };
        let skills: Vec<FullDpsSkill> = shared(skill_list_weapon_set(fdoc, build)).skills.iter().filter(|s| selected(s, sel)).cloned().collect();
        let rows: Vec<(Pass, Vec<Diagnostic>)> = skills
            .iter()
            .map(|s| {
                let popts = pass_options(build, s);
                let pass1 = shared(eval_weapon_set(fdoc, &popts)).for_skill(s.group, s.active_skill);
                finish_pass(self.eng.cat, s, &self.stage_with(fdoc, &popts, pass1))
            })
            .collect();
        merge_passes(&rows, dot_cap)
    }
}

/// `opts` with `skip_ehp` set.
// @spec CAP-09#5
fn with_ehp(opts: &Phase2Options, ehp: bool) -> Phase2Options {
    Phase2Options { build: BuildOptions { skip_ehp: !ehp, ..opts.build.clone() }, ..opts.clone() }
}

/// Bit patterns of every computed output of a main evaluation.
// @spec CAP-09#6.2
fn eval_bits(e: &Phase2Evaluation) -> BTreeMap<String, Option<u64>> {
    let mut m = BTreeMap::new();
    for (k, v) in e.player.iter() {
        m.insert(format!("player.{k}"), Some(v.to_bits()));
    }
    for (k, v) in e.offence.output.iter() {
        m.insert(format!("offence.{k}"), Some(v.to_bits()));
    }
    if let Some(mn) = &e.minion {
        for (k, v) in mn.output.iter() {
            m.insert(format!("minion.{k}"), Some(v.to_bits()));
        }
    }
    m
}

/// Bit patterns of a Full DPS result (totals and rows).
// @spec CAP-09#6.3
fn fulldps_bits(f: &FullDpsResult) -> BTreeMap<String, Option<u64>> {
    let mut m = BTreeMap::new();
    for (k, v) in [("FullDPS", f.full_dps), ("FullDotDPS", f.full_dot_dps), ("TotalDotDPS", f.total_dot_dps), ("dotDPS", f.dot_dps), ("cull", f.cull_multiplier), ("impale", f.impale_dps), ("decay", f.decay_dps)] {
        m.insert(format!("fulldps.{k}"), Some(v.to_bits()));
    }
    for (i, r) in f.skills.iter().enumerate() {
        m.insert(format!("fulldps.row{i}.{}.dps", r.source), Some(r.dps.to_bits()));
        m.insert(format!("fulldps.row{i}.{}.count", r.source), Some(r.count.to_bits()));
    }
    for (k, b) in &f.best_ailments {
        m.insert(format!("fulldps.best.{k}"), Some(b.dps.to_bits()));
    }
    m
}

/// Keys whose bit patterns differ between two maps (presence counts).
// @spec CAP-09#6.2
fn diff_bits(a: &BTreeMap<String, Option<u64>>, b: &BTreeMap<String, Option<u64>>) -> Vec<String> {
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter().filter(|k| a.get(*k).copied().flatten() != b.get(*k).copied().flatten()).cloned().collect()
}

/// The BuildDoc an overlay produces (every non-tree edit applied; tree edits stay overlays),
/// for callers that inspect the edited socket groups (CAP-08 §6.10 combo inventory).
// @spec CAP-09#4, CAP-08#6.10
#[allow(clippy::result_large_err)]
pub fn overlay_doc(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit]) -> Result<BuildDoc, Diagnostic> {
    if edits.is_empty() {
        return Ok(snap.doc.clone());
    }
    Ok(plan(eng, snap, edits)?.edited_doc(eng, snap))
}

/// The full Full DPS result (per-actor rows and best ailments, not just the scalar selectors
/// [`whatif`] reports) after an overlay, through the general overlay path. `None` when the
/// snapshot was built without Full DPS.
// @spec CAP-09#4, CAP-09#6.3, CAP-08#6.10
#[allow(clippy::result_large_err)]
pub fn overlay_full_dps(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit]) -> Result<Option<FullDpsResult>, Diagnostic> {
    let Some(base) = snap.fulldps.as_ref() else {
        return Ok(None);
    };
    if edits.is_empty() {
        return Ok(Some((*base.result).clone()));
    }
    let p = plan(eng, snap, edits)?;
    let (eopts, esel) = p.options(snap);
    let doc = p.edited_doc(eng, snap);
    let config = if p.config_changed {
        Cow::Owned(ConfigContext::resolve(&eng.game.config, eng.parser, doc.active_config_set(), &doc.config.quest_stats, &eopts.build.overrides, doc.character.level))
    } else {
        Cow::Borrowed(&snap.config)
    };
    let tree_same = p.tree_edit.is_empty() && !p.item_tree_change && config.flag("ignoreJewelLimits") == snap.config.flag("ignoreJewelLimits");
    let no_items = !p.has_item && !edits.iter().any(|e| matches!(e, OverlayEdit::GrantPassive { .. }));
    let empty = EquipOverrides::default();
    let ev = OverlayEval { eng: *eng, snap, doc: &doc, config, reuse_tree: tree_same, reuse_eq: tree_same && no_items && !p.config_changed, tree_edit: Some(&p.tree_edit), overrides: &empty, sets: Default::default() };
    let f = ev.fulldps(&eopts.build, &esel);
    drop(ev);
    Ok(Some(f))
}

/// The main-skill evaluation after an overlay (EHP stage off) through the general overlay path
/// (a `set_main` edit reads any group's outputs, CAP-08 §6.10 cadence).
// @spec CAP-09#4, CAP-08#6.10
#[allow(clippy::result_large_err)]
pub fn overlay_main_eval(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit]) -> Result<Phase2Evaluation, Diagnostic> {
    if edits.is_empty() {
        return Ok((*snap.main_no_ehp_eval).clone());
    }
    let p = plan(eng, snap, edits)?;
    let (eopts, _) = p.options(snap);
    let doc = p.edited_doc(eng, snap);
    let config = if p.config_changed {
        Cow::Owned(ConfigContext::resolve(&eng.game.config, eng.parser, doc.active_config_set(), &doc.config.quest_stats, &eopts.build.overrides, doc.character.level))
    } else {
        Cow::Borrowed(&snap.config)
    };
    let tree_same = p.tree_edit.is_empty() && !p.item_tree_change && config.flag("ignoreJewelLimits") == snap.config.flag("ignoreJewelLimits");
    let no_items = !p.has_item && !edits.iter().any(|e| matches!(e, OverlayEdit::GrantPassive { .. }));
    let empty = EquipOverrides::default();
    let ev = OverlayEval { eng: *eng, snap, doc: &doc, config, reuse_tree: tree_same, reuse_eq: tree_same && no_items && !p.config_changed, tree_edit: Some(&p.tree_edit), overrides: &empty, sets: Default::default() };
    let e = ev.stage(&doc, &with_ehp(&eopts, false));
    drop(ev);
    Ok(e)
}

/// CAP-09 §5 `whatif(snapshot, overlay, stats, opts)`.
///
/// Errors (`Err`) are request-level: an invalid edit (`overlay.invalid_edit`,
/// `overlay.unknown_item`, `sweep.unknown_node`), an unknown selector (`sweep.unknown_stat`) or
/// a Full DPS selector without Full DPS (`sweep.stat_needs_fulldps`).
// @spec CAP-09#4, CAP-09#5, CAP-09#6.1, CAP-09#6.2, CAP-09#10, CAP-09#11
#[allow(clippy::result_large_err)]
pub fn whatif(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit], opts: &WhatifOptions) -> Result<WhatifResult, Diagnostic> {
    let names: Vec<String> = if opts.stats.is_empty() { DEFAULT_STATS.iter().map(|s| s.to_string()).collect() } else { opts.stats.clone() };
    let sels: Vec<StatSelector> = names.iter().map(|s| StatSelector::parse(s)).collect();
    let base_src = StatSource { eval: Some(&snap.base_eval), fulldps: snap.fulldps.as_ref().map(|f| &*f.result), used_full_dps: snap.fulldps.as_ref().is_some_and(|f| f.result.has_rows()) };
    for s in &sels {
        if s.needs_fulldps() {
            if !opts.fulldps {
                return Err(Diagnostic::error("sweep.stat_needs_fulldps", CAP09, s.name(), format!("{} needs fulldps = true", s.name())));
            }
            if snap.fulldps.is_none() {
                return Err(Diagnostic::error("sweep.stat_needs_fulldps", CAP09, s.name(), format!("{} needs a snapshot built with Full DPS", s.name())));
            }
        } else {
            s.read_stat(&base_src)?;
        }
    }
    let p = plan(eng, snap, edits)?;

    let need_fulldps = opts.fulldps && snap.fulldps.is_some() && (sels.iter().any(StatSelector::needs_fulldps) || opts.scorecard);
    let need_ehp = opts.ehp.unwrap_or_else(|| {
        opts.scorecard
            || sels.iter().any(|s| {
                s.needs_ehp()
                    || match s {
                        StatSelector::Key(k) => snap.base_eval.output(k).map(f64::to_bits) != snap.main_no_ehp_eval.output(k).map(f64::to_bits),
                        StatSelector::Minion(k) => {
                            let m = |e: &Phase2Evaluation| e.minion.as_ref().and_then(|x| x.output.get(k)).map(f64::to_bits);
                            m(&snap.base_eval) != m(&snap.main_no_ehp_eval)
                        }
                        _ => false,
                    }
            })
    });
    let need_main = opts.scorecard || sels.iter().any(StatSelector::needs_main);
    let before_eval = if need_ehp { &snap.base_eval } else { &snap.main_no_ehp_eval };

    let path = if edits.is_empty() {
        WhatifPath::Base
    } else if edits.iter().all(OverlayEdit::is_tree) {
        WhatifPath::Tree
    } else if edits.iter().all(OverlayEdit::is_item) && p.item_fast && !p.item_tree_change {
        WhatifPath::Item
    } else {
        WhatifPath::General
    };

    let (eopts, esel) = p.options(snap);
    let mut diagnostics = Vec::new();
    // `(main, fulldps)` after the overlay.
    let (after_eval, after_fd): (Option<Cow<'_, Phase2Evaluation>>, Option<Cow<'_, FullDpsResult>>) = match path {
        WhatifPath::Base => (need_main.then_some(Cow::Borrowed(&**before_eval)), need_fulldps.then(|| Cow::Borrowed(&*snap.fulldps.as_ref().expect("fulldps").result))),
        WhatifPath::Tree => {
            let r = snap.evaluate_tree_delta_req(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &p.tree_edit, DeltaRequest { need_main, need_ehp, need_fulldps });
            (r.eval.map(|e| Cow::Owned(std::sync::Arc::unwrap_or_clone(e))), r.fulldps.map(|f| Cow::Owned(std::sync::Arc::unwrap_or_clone(f))))
        }
        WhatifPath::Item => {
            let ev = OverlayEval { eng: *eng, snap, doc: &snap.doc, config: Cow::Borrowed(&snap.config), reuse_tree: true, reuse_eq: false, tree_edit: None, overrides: &p.overrides, sets: Default::default() };
            let main = need_main.then(|| Cow::Owned(ev.stage(&snap.doc, &with_ehp(&snap.opts, need_ehp))));
            let fd = need_fulldps.then(|| Cow::Owned(ev.fulldps(&snap.opts.build, &snap.fulldps_sel)));
            (main, fd)
        }
        WhatifPath::General => {
            let doc = p.edited_doc(eng, snap);
            let config = if p.config_changed {
                Cow::Owned(ConfigContext::resolve(&eng.game.config, eng.parser, doc.active_config_set(), &doc.config.quest_stats, &eopts.build.overrides, doc.character.level))
            } else {
                Cow::Borrowed(&snap.config)
            };
            let tree_same = p.tree_edit.is_empty() && !p.item_tree_change && config.flag("ignoreJewelLimits") == snap.config.flag("ignoreJewelLimits");
            let no_items = !p.has_item && !edits.iter().any(|e| matches!(e, OverlayEdit::GrantPassive { .. }));
            let empty = EquipOverrides::default();
            let ev = OverlayEval { eng: *eng, snap, doc: &doc, config, reuse_tree: tree_same, reuse_eq: tree_same && no_items && !p.config_changed, tree_edit: Some(&p.tree_edit), overrides: &empty, sets: Default::default() };
            let main = need_main.then(|| Cow::Owned(ev.stage(&doc, &with_ehp(&eopts, need_ehp))));
            let fd = need_fulldps.then(|| {
                let f = ev.fulldps(&eopts.build, &esel);
                Cow::Owned(f)
            });
            drop(ev);
            (main, fd)
        }
    };

    let after_src = StatSource { eval: after_eval.as_deref(), fulldps: after_fd.as_deref(), used_full_dps: after_fd.as_deref().is_some_and(FullDpsResult::has_rows) };
    let before_src = StatSource { eval: Some(before_eval), ..base_src };
    let mut res = WhatifResult { path: Some(path), ..Default::default() };
    for s in &sels {
        let name = s.name();
        if let StatSelector::OffenceDefence = s {
            let (o, d) = after_eval.as_deref().map_or((0.0, 0.0), |a| offence_defence(before_eval, a));
            for (k, v) in [("offence", o), ("defence", d)] {
                let v = v.is_finite().then_some(v);
                res.before.insert(k.into(), Some(0.0));
                res.after.insert(k.into(), v);
                res.delta.insert(k.into(), v);
                res.pct.insert(k.into(), None);
            }
            continue;
        }
        let b = s.read_stat(&before_src)?;
        let a = s.read_stat(&after_src)?;
        if b.is_none() && a.is_none() {
            res.diagnostics.push(Diagnostic::info("sweep.stat_absent", CAP09, name.clone(), format!("{name} is absent before and after the overlay")));
        }
        let (bv, av) = (b.unwrap_or(0.0), a.unwrap_or(0.0));
        let d = av - bv;
        res.before.insert(name.clone(), Some(bv));
        res.after.insert(name.clone(), Some(av));
        res.delta.insert(name.clone(), Some(d));
        res.pct.insert(name, (bv != 0.0).then(|| d / bv.abs() * 100.0));
    }
    if opts.scorecard {
        res.scorecard = Some(scorecard(&before_src, &after_src));
    }
    if let Some(a) = after_eval.as_deref() {
        res.red_flags = red_flags(a);
        // Innate item-skill notices of a `replace_item` swap (CAP-06 §8): the group re-bound to the
        // new item's skill or disabled, plus supports newly ineligible for the re-bound skill.
        if edits.iter().any(|e| matches!(e, OverlayEdit::ReplaceItem { .. })) {
            res.diagnostics.extend(innate_swap_diagnostics(&before_eval.diagnostics, &a.diagnostics));
        }
    }

    if opts.debug_verify && path != WhatifPath::Base {
        let doc = if p.has_item || p.has_general { Cow::Owned(p.edited_doc(eng, snap)) } else { Cow::Borrowed(&snap.doc) };
        let mut mismatch = Vec::new();
        if let Some(a) = after_eval.as_deref() {
            let fresh = evaluate_build_phase2_edited(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &doc, &with_ehp(&eopts, need_ehp), &p.tree_edit);
            mismatch.extend(diff_bits(&eval_bits(a), &eval_bits(&fresh)));
        }
        if let Some(f) = after_fd.as_deref() {
            let fopts = FullDpsOptions { build: eopts.build.clone(), selection: esel.clone(), threads: 1 };
            let fresh = evaluate_full_dps_edited(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, &doc, &fopts, &p.tree_edit);
            mismatch.extend(diff_bits(&fulldps_bits(f), &fulldps_bits(&fresh)));
        }
        if !mismatch.is_empty() {
            diagnostics.push(
                Diagnostic::error("cache.reuse_mismatch", CAP09, format!("{path:?}"), format!("incremental result differs from a fresh recalc in {} outputs (first: {})", mismatch.len(), mismatch[0]))
                    .with_data(serde_json::json!({ "path": format!("{path:?}"), "keys": mismatch.iter().take(50).collect::<Vec<_>>() })),
            );
        }
    }
    res.diagnostics.extend(diagnostics);
    Ok(res)
}
