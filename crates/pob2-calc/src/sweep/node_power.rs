//! Node Power sweep evaluation, selector planning, row ranking and heatmap quantile scale
//! (CAP-09 §7.3, §7.5, §8).

use pob2_data::{Diagnostic, Pack};
use pob2_mods::ModParser;

use super::candidates::{select_candidates, Candidate};
use super::{cancelled, clock_elapsed_ms, clock_start, par_run, thread_count, AscRef, HeatmapScale, SweepResult, SweepRow, SweepSpec, PAIR};
use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::overlay::{offence_defence, Engine, StatSelector, StatSource};
use crate::phase1::TreeData;
use crate::phase2::{Phase2Evaluation, SweepOutputs};
use crate::snapshot::{BaseSnapshot, DeltaRequest, TreeEdit};
use crate::CAP09;

// ---- Stat plumbing ----------------------------------------------------------------------------

/// The selectors of a sweep with the stage request they need and the base values they read.
pub(super) struct StatPlan<'s> {
    sels: Vec<StatSelector>,
    req: DeltaRequest,
    before_eval: &'s Phase2Evaluation,
    before: StatSource<'s>,
    base_values: Vec<f64>,
}

/// One measured selector: `value` (`offence` for the pair) and the pair's `defence`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Measure {
    pub(super) value: f64,
    pub(super) defence: Option<f64>,
}

/// Validate selectors (`sweep.unknown_stat`, `sweep.stat_needs_fulldps`) and build the
/// [`DeltaRequest`] exactly like [`crate::overlay::whatif`] does: `need_ehp` when a selector
/// reads an EHP output or a key the EHP stage rewrites on this snapshot.
// @spec CAP-09#4, CAP-09#5, CAP-09#7.3, CAP-09#11
pub(super) fn stat_plan<'s>(snap: &'s BaseSnapshot, names: &[String], fulldps: bool) -> Result<StatPlan<'s>, Diagnostic> {
    let sels: Vec<StatSelector> = names.iter().map(|s| StatSelector::parse(s)).collect();
    let used_full_dps = snap.fulldps.as_ref().is_some_and(|f| f.result.has_rows());
    let base_src = StatSource { eval: Some(&snap.base_eval), fulldps: snap.fulldps.as_ref().map(|f| &*f.result), used_full_dps };
    for s in &sels {
        if s.needs_fulldps() {
            if !fulldps || snap.fulldps.is_none() {
                return Err(Diagnostic::error("sweep.stat_needs_fulldps", CAP09, s.name(), format!("{} needs fulldps = true", s.name())));
            }
        } else {
            s.read_stat(&base_src)?;
        }
    }
    let differs = |s: &StatSelector| match s {
        StatSelector::Key(k) => snap.base_eval.output(k).map(f64::to_bits) != snap.main_no_ehp_eval.output(k).map(f64::to_bits),
        StatSelector::Minion(k) => {
            let m = |e: &Phase2Evaluation| e.minion.as_ref().and_then(|x| x.output.get(k)).map(f64::to_bits);
            m(&snap.base_eval) != m(&snap.main_no_ehp_eval)
        }
        _ => false,
    };
    let need_ehp = sels.iter().any(|s| s.needs_ehp() || differs(s));
    let req = DeltaRequest { need_main: sels.iter().any(StatSelector::needs_main), need_ehp, need_fulldps: sels.iter().any(StatSelector::needs_fulldps) };
    let before_eval: &Phase2Evaluation = if need_ehp { &snap.base_eval } else { &snap.main_no_ehp_eval };
    let before = StatSource { eval: Some(before_eval), ..base_src };
    let base_values = sels.iter().map(|s| s.read_stat(&before).ok().flatten().unwrap_or(0.0)).collect();
    Ok(StatPlan { sels, req, before_eval, before, base_values })
}

/// `offence_defence` computed directly from a lightweight [`SweepOutputs`] (bit-identical to
/// [`crate::overlay::offence_defence`]).
// @spec CAP-09#7.3
fn offence_defence_sweep(before: &Phase2Evaluation, after: &SweepOutputs) -> (f64, f64) {
    let nb = |k: &str| before.output(k).unwrap_or(0.0);
    let na = |k: &str| after.output(k).unwrap_or(0.0);
    let es_b = before.output("EnergyShieldRecoveryCap").unwrap_or_else(|| nb("EnergyShield"));
    let es_a = after.output("EnergyShieldRecoveryCap").unwrap_or_else(|| na("EnergyShield"));
    let defence = (na("LifeUnreserved") - nb("LifeUnreserved")) / f64::max(3000.0, nb("Life"))
        + (na("Armour") - nb("Armour")) / f64::max(10000.0, nb("Armour"))
        + (es_a - es_b) / f64::max(3000.0, es_b)
        + (na("Evasion") - nb("Evasion")) / f64::max(10000.0, nb("Evasion"))
        + (na("LifeRegenRecovery") - nb("LifeRegenRecovery")) / 500.0
        + (na("EnergyShieldRegenRecovery") - nb("EnergyShieldRegenRecovery")) / 1000.0;
    let md = nb("CombinedDPS") + before.minion.as_ref().map_or(0.0, |x| x.output.get("CombinedDPS").unwrap_or(0.0));
    let ad = na("CombinedDPS") + after.minion_output("CombinedDPS").unwrap_or(0.0);
    ((ad - md) / md, defence)
}

impl StatPlan<'_> {
    /// Stage request needed by this plan.
    // @spec CAP-09#7.3, CAP-09#7.4
    pub(super) fn req(&self) -> DeltaRequest {
        self.req
    }

    /// `true` when this plan requests ONLY the `offence/defence` scorecard pair (so the
    /// selector-scoped [`crate::perform::OffDefPlan`] and `main_offdef_read` trace apply).
    // @spec CAP-09#7.3, CAP-09#7.4
    pub(super) fn is_offdef_only(&self) -> bool {
        self.sels.len() == 1 && matches!(self.sels[0], StatSelector::OffenceDefence)
    }

    /// `true` when this plan only needs `FullDPS` (no main-stage evaluation), so it can use
    /// [`BaseSnapshot::evaluate_fulldps_sweep`] and minimal per-pass offence-only traces.
    // @spec CAP-09#7.3, CAP-09#7.4
    pub(super) fn is_fulldps_only(&self) -> bool {
        !self.req.need_main && self.req.need_fulldps
    }

    /// `true` when every selector in `self.sels` can be answered from [`SweepOutputs`] without
    /// `FullDPS`, `InfernalLegion`, minion defence, or `Minion.LifeInc`/`LifeMore`/`LifeNetScaling`.
    // @spec CAP-09#7.3, CAP-09#7.4
    fn can_use_fast_sweep(&self) -> bool {
        self.req.need_main
            && !self.req.need_fulldps
            && self.sels.iter().all(|s| match s {
                StatSelector::OffenceDefence | StatSelector::Key(_) => true,
                StatSelector::AllDps => !self.before.used_full_dps,
                StatSelector::Minion(k) => matches!(k.as_str(), "CombinedDPS" | "TotalDPS" | "AverageDamage" | "Speed" | "Life"),
                StatSelector::Il => false,
            })
    }

    /// Exact zero-delta measures for a provably-inert overlay (preserving `-0.0` on flipped
    /// `offence/defence` removals to match [`Self::measure`] bit for bit).
    // @spec CAP-09#7.3, CAP-09#7.4
    pub(super) fn zero_measures(&self, flip: bool) -> Vec<Measure> {
        self.sels
            .iter()
            .map(|s| match s {
                StatSelector::OffenceDefence => {
                    if flip {
                        Measure { value: -0.0, defence: Some(-0.0) }
                    } else {
                        Measure { value: 0.0, defence: Some(0.0) }
                    }
                }
                _ => Measure { value: 0.0, defence: None },
            })
            .collect()
    }

    /// Evaluate one tree overlay and measure every selector (`after − base`; the pair is
    /// `CalculateCombinedOffDefStat`, sign-flipped for removals when `flip`).
    // @spec CAP-09#7.3, CAP-09#6.2
    pub(super) fn measure(&self, eng: &Engine<'_>, snap: &BaseSnapshot, edit: &TreeEdit, flip: bool) -> Vec<Measure> {
        self.measure_channel(eng, snap, edit, flip, crate::snapshot::SweepChannel::Both)
    }

    /// [`Self::measure`] scoped to [`crate::snapshot::SweepChannel`] for factored `offence/defence`
    /// evaluation.
    // @spec CAP-09#7.3, CAP-09#7.4, CAP-09#6.2
    pub(super) fn measure_channel(
        &self,
        eng: &Engine<'_>,
        snap: &BaseSnapshot,
        edit: &TreeEdit,
        flip: bool,
        channel: crate::snapshot::SweepChannel,
    ) -> Vec<Measure> {
        if self.can_use_fast_sweep() {
            let Some(after) = snap.evaluate_tree_delta_sweep_ex(eng.pack, eng.game, eng.parser, eng.cat, edit, self.req.need_ehp, true, self.is_offdef_only(), channel) else {
                return self.zero_measures(flip);
            };
            return self
                .sels
                .iter()
                .zip(&self.base_values)
                .map(|(s, &b)| match s {
                    StatSelector::OffenceDefence => {
                        let (o, d) = offence_defence_sweep(self.before_eval, &after);
                        let o = if o.is_finite() { o } else { 0.0 };
                        let d = if d.is_finite() { d } else { 0.0 };
                        match channel {
                            crate::snapshot::SweepChannel::OffenceOnly => {
                                if flip {
                                    Measure { value: -o, defence: Some(-0.0) }
                                } else {
                                    Measure { value: o, defence: Some(0.0) }
                                }
                            }
                            crate::snapshot::SweepChannel::DefenceOnly => {
                                if flip {
                                    Measure { value: -0.0, defence: Some(-d) }
                                } else {
                                    Measure { value: 0.0, defence: Some(d) }
                                }
                            }
                            crate::snapshot::SweepChannel::Both => {
                                if flip {
                                    Measure { value: -o, defence: Some(-d) }
                                } else {
                                    Measure { value: o, defence: Some(d) }
                                }
                            }
                        }
                    }
                    StatSelector::AllDps => {
                        let p = after.output("CombinedDPS").filter(|v| v.is_finite()).unwrap_or(0.0);
                        let m = after.minion_output("CombinedDPS").filter(|v| v.is_finite()).unwrap_or(0.0);
                        Measure { value: (p + m) - b, defence: None }
                    }
                    StatSelector::Key(k) => Measure { value: after.output(k).unwrap_or(0.0) - b, defence: None },
                    StatSelector::Minion(k) => Measure { value: after.minion_output(k).unwrap_or(0.0) - b, defence: None },
                    StatSelector::Il => Measure { value: 0.0, defence: None },
                })
                .collect();
        }
        if self.is_fulldps_only() {
            let Some(fd) = snap.evaluate_fulldps_sweep(eng.pack, eng.game, eng.parser, eng.cat, edit) else {
                return self.zero_measures(flip);
            };
            let after = StatSource { eval: None, fulldps: Some(&fd), used_full_dps: self.before.used_full_dps };
            return self
                .sels
                .iter()
                .zip(&self.base_values)
                .map(|(s, &b)| Measure { value: s.read_stat(&after).ok().flatten().unwrap_or(0.0) - b, defence: None })
                .collect();
        }
        let r = snap.evaluate_tree_delta_req(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, edit, self.req);
        let after = StatSource { eval: r.eval.as_deref(), fulldps: r.fulldps.as_deref(), used_full_dps: self.before.used_full_dps };
        self.sels
            .iter()
            .zip(&self.base_values)
            .map(|(s, &b)| match s {
                StatSelector::OffenceDefence => {
                    let (o, d) = after.eval.map_or((0.0, 0.0), |a| offence_defence(self.before_eval, a));
                    let o = if o.is_finite() { o } else { 0.0 };
                    let d = if d.is_finite() { d } else { 0.0 };
                    if flip {
                        Measure { value: -o, defence: Some(-d) }
                    } else {
                        Measure { value: o, defence: Some(d) }
                    }
                }
                _ => Measure { value: s.read_stat(&after).ok().flatten().unwrap_or(0.0) - b, defence: None },
            })
            .collect()
    }
}

/// `(alloc ? remove_nodes : add_nodes)` over `ids` (added in weapon set `mode`).
// @spec CAP-09#7.3, CAP-09#7.4
pub(super) fn set_edit(alloc: bool, ids: &[u32], mode: u8) -> TreeEdit {
    if alloc {
        TreeEdit { remove: ids.to_vec(), ..Default::default() }
    } else if mode == 0 {
        TreeEdit { add: ids.to_vec(), ..Default::default() }
    } else {
        TreeEdit { add_mode: ids.iter().map(|&h| (h, mode)).collect(), ..Default::default() }
    }
}

/// `perPoint = value / dist` when `dist > 0`, else `value`.
// @spec CAP-09#7.3, CAP-09#7.5
fn per_point(v: f64, dist: u32) -> f64 {
    if dist > 0 {
        v / f64::from(dist)
    } else {
        v
    }
}

/// Sort key of a value: NaN last, `-0.0 == 0.0` (Lua `>` semantics for the oracle's rows).
// @spec CAP-09#7.5
pub(super) fn rank_key(v: Option<f64>) -> f64 {
    match v {
        Some(x) if x.is_nan() => f64::NEG_INFINITY,
        Some(0.0) => 0.0,
        Some(x) => x,
        None => f64::NEG_INFINITY,
    }
}

/// CAP-09 §7.5 total order (value DESC, id ASC), 1-based `rank`, then `limit`.
// @spec CAP-09#7.5
pub(super) fn rank_rows(rows: &mut Vec<SweepRow>, by: impl Fn(&SweepRow) -> Option<f64>, limit: Option<usize>) {
    rows.sort_by(|a, b| rank_key(by(b)).total_cmp(&rank_key(by(a))).then(a.id.cmp(&b.id)));
    for (i, r) in rows.iter_mut().enumerate() {
        r.rank = Some(i as u32 + 1);
    }
    if let Some(l) = limit {
        rows.truncate(l);
    }
}

/// The row skeleton of a candidate.
// @spec CAP-09#4, CAP-09#7.3
pub(super) fn base_row(c: &Candidate) -> SweepRow {
    SweepRow { id: c.id, name: c.name.clone(), node_type: Some(c.node_type.clone()), alloc: c.alloc, dist: c.dist, asc: Some(c.asc.clone().map(AscRef::Name)), ..Default::default() }
}

/// The selector names a spec asks for (`None` = the pair).
// @spec CAP-09#7.3
pub(super) fn spec_stat(spec: &SweepSpec<'_>) -> String {
    spec.stat.clone().unwrap_or_else(|| PAIR.to_string())
}

// ---- Node Power -------------------------------------------------------------------------------

/// CAP-09 §7 Node Power for one selector (`spec.stat`, default `offence/defence`).
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#7.3, CAP-09#7.5, CAP-09#8
pub fn node_power(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<SweepResult, Diagnostic> {
    let eng = Engine { pack, game, parser, tree, cat };
    Ok(node_power_multi(&eng, snap, spec, &[spec_stat(spec)])?.remove(0))
}

/// Node Power for several selectors sharing one evaluation per Patch-0002 cache key (one
/// [`SweepResult`] per selector, in `stats` order).
// @spec CAP-09#7.2, CAP-09#7.3, CAP-09#7.5, CAP-09#8
pub fn node_power_multi(eng: &Engine<'_>, snap: &BaseSnapshot, spec: &SweepSpec<'_>, stats: &[String]) -> Result<Vec<SweepResult>, Diagnostic> {
    let t0 = clock_start();
    let plan = stat_plan(snap, stats, spec.fulldps)?;
    let set = select_candidates(snap, spec)?;
    let members = set.members();
    let threads = thread_count(spec.threads);
    let slots = par_run(set.cache_keys.len(), threads, &spec.control, |k| {
        let c = &set.rows[members[k][0]];
        plan.measure(eng, snap, &c.tree_edit(), c.alloc)
    });
    let evals = slots.iter().filter(|s| s.is_some()).count();
    let partial = evals < slots.len();
    let ms = clock_elapsed_ms(t0);
    let mut out = Vec::new();
    for (si, name) in stats.iter().enumerate() {
        let mut rows = Vec::new();
        for (r, c) in set.rows.iter().enumerate() {
            let Some(m) = slots[set.key_of[r]].as_ref().map(|v| v[si]) else { continue };
            let mut row = base_row(c);
            row.value = Some(m.value);
            row.per_point = Some(per_point(m.value, c.dist));
            if let Some(d) = m.defence {
                row.offence = Some(Some(m.value));
                row.defence = Some(Some(d));
            }
            rows.push(row);
        }
        let candidates = set.rows.len() as u64;
        rank_rows(&mut rows, |r| r.value, spec.limit);
        out.push(SweepResult {
            stat: name.clone(),
            rows,
            candidates,
            evals: evals as u64,
            unique_keys: Some(set.unique_keys as u64),
            ms: Some(ms),
            threads: Some(threads as u32),
            partial: partial.then_some(true),
            diagnostics: if partial { vec![cancelled(evals, set.cache_keys.len())] } else { Vec::new() },
        });
    }
    Ok(out)
}

/// Heatmap scale over the rows' `value` (or `perPoint`): min, max and nearest-rank p50 / p95 of
/// the finite values (`None` for an empty sweep).
// @spec CAP-09#7.5, CAP-11#5.3
pub fn compute_heatmap_scale(rows: &[SweepRow], per_point: bool) -> HeatmapScale {
    let mut v: Vec<f64> = rows.iter().filter_map(|r| if per_point { r.per_point } else { r.value }).filter(|x| x.is_finite()).collect();
    let field = Some(if per_point { "perPoint" } else { "value" }.to_string());
    if v.is_empty() {
        return HeatmapScale { field, ..Default::default() };
    }
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
    HeatmapScale { min: Some(v[0]), max: Some(v[v.len() - 1]), p50: Some(q(0.5)), p95: Some(q(0.95)), field }
}
