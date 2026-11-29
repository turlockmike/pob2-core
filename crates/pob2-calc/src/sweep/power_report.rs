//! Power Report and path-power evaluation with shared travel-prefix deduplication and cumulative
//! `path_steps` (CAP-09 §7.4, §8).

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::{Diagnostic, Pack};
use pob2_mods::ModParser;

use super::candidates::{main_tree, select_candidates, Candidate};
use super::node_power::{base_row, rank_rows, set_edit, spec_stat, stat_plan, Measure};
use super::{cancelled, clock_elapsed_ms, clock_start, par_run, thread_count, PowerReportPathStep, SweepResult, SweepSpec};
use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::overlay::Engine;
use crate::phase1::TreeData;
use crate::snapshot::BaseSnapshot;

/// How a Power Report target's path value is formed (oracle `path_power.kind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathKind {
    /// `pathValue = value` (dist ≤ 1, ascendancy, or ≤ 1 dependent).
    Single,
    /// Unallocated, non-ascendancy, dist > 1: `add_nodes{node.path}`.
    Path,
    /// Allocated, non-ascendancy, > 1 dependent: `remove_nodes{node.depends}`.
    Depends,
}

/// One Power Report target: its kind and the node order its steps follow (root side first for
/// a path; the node itself first for an orphan set).
#[derive(Debug, Clone, PartialEq)]
pub struct PathTarget {
    pub kind: PathKind,
    pub order: Vec<u32>,
}

/// CAP-09 §7.4 path set of a candidate (oracle `path_power`).
// @spec CAP-09#7.4
pub fn path_target(snap: &BaseSnapshot, c: &Candidate) -> PathTarget {
    let t = main_tree(snap);
    let g = &t.ctx.graph;
    let single = PathTarget { kind: PathKind::Single, order: vec![c.id] };
    if c.asc.is_some() {
        return single;
    }
    if !c.alloc && c.dist > 1 {
        if let Some(p) = t.path_to(c.idx, 0) {
            let mut order: Vec<u32> = p.nodes.iter().map(|&i| g.hash(i)).collect();
            order.reverse();
            return PathTarget { kind: PathKind::Path, order };
        }
    } else if c.alloc {
        let deps = t.orphans_if_removed(c.idx);
        if deps.len() > 1 {
            let mut rest: Vec<u32> = deps.iter().map(|&i| g.hash(i)).filter(|&h| h != c.id).collect();
            rest.sort_unstable();
            return PathTarget { kind: PathKind::Depends, order: std::iter::once(c.id).chain(rest).collect() };
        }
    }
    single
}

/// CAP-09 §7.4 Power Report for one selector: per target `value` (node alone), `pathValue` (whole
/// path / orphan set), `perPoint = pathValue / |path|`, `path` (sorted ids) and, with
/// `spec.path_steps`, the cumulative `path_steps`. Targets: `spec.ids`, else every candidate.
// @spec CAP-09#7.4, CAP-09#8
pub fn power_report(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<SweepResult, Diagnostic> {
    let eng = Engine { pack, game, parser, tree, cat };
    Ok(power_report_multi(&eng, snap, spec, &[spec_stat(spec)])?.remove(0))
}

/// Alias of [`power_report`] for explicit targets (CAP-09 §5 `path_power`).
// @spec CAP-09#7.4
pub fn path_power(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<SweepResult, Diagnostic> {
    power_report(pack, game, parser, tree, cat, snap, spec)
}

/// Power Report for several selectors. Every overlay a target needs (the node alone, each path
/// prefix, the whole path) is a sorted node set; the distinct sets across all targets are
/// evaluated once each, in parallel, so shared travel prefixes cost one evaluation.
// @spec CAP-09#7.4, CAP-09#8
pub fn power_report_multi(eng: &Engine<'_>, snap: &BaseSnapshot, spec: &SweepSpec<'_>, stats: &[String]) -> Result<Vec<SweepResult>, Diagnostic> {
    let t0 = clock_start();
    let plan = stat_plan(snap, stats, spec.fulldps)?;
    let set = select_candidates(snap, &SweepSpec { allocated: spec.allocated || spec.ids.is_some(), ..spec.clone() })?;
    let targets: Vec<PathTarget> = set.rows.iter().map(|c| path_target(snap, c)).collect();
    let sorted = |ids: &[u32]| {
        let mut v = ids.to_vec();
        v.sort_unstable();
        v
    };
    // Every node set each target needs: (alloc, add_mode, sorted ids).
    let mut wanted: BTreeSet<(bool, u8, Vec<u32>)> = BTreeSet::new();
    for (c, t) in set.rows.iter().zip(&targets) {
        wanted.insert((c.alloc, c.add_mode, vec![c.id]));
        wanted.insert((c.alloc, c.add_mode, sorted(&t.order)));
        if spec.path_steps {
            for k in 1..=t.order.len() {
                wanted.insert((c.alloc, c.add_mode, sorted(&t.order[..k])));
            }
        }
    }
    let sets: Vec<(bool, u8, Vec<u32>)> = wanted.into_iter().collect();
    let threads = thread_count(spec.threads);
    let slots = par_run(sets.len(), threads, &spec.control, |i| {
        let (alloc, add_mode, ids) = &sets[i];
        plan.measure(eng, snap, &set_edit(*alloc, ids, *add_mode), *alloc)
    });
    let evals = slots.iter().filter(|s| s.is_some()).count();
    let partial = evals < slots.len();
    let index: BTreeMap<&(bool, u8, Vec<u32>), usize> = sets.iter().enumerate().map(|(i, s)| (s, i)).collect();
    let get = |alloc: bool, add_mode: u8, ids: &[u32]| -> Option<&Vec<Measure>> { slots[index[&(alloc, add_mode, sorted(ids))]].as_ref() };
    let names: BTreeMap<u32, String> = {
        let t = main_tree(snap);
        let g = &t.ctx.graph;
        targets.iter().flat_map(|t| t.order.iter()).filter_map(|&h| g.index(h).map(|i| (h, t.name(i).to_string()))).collect()
    };
    let ms = clock_elapsed_ms(t0);
    let mut out = Vec::new();
    for (si, name) in stats.iter().enumerate() {
        let mut rows = Vec::new();
        for (c, t) in set.rows.iter().zip(&targets) {
            let (Some(single), Some(whole)) = (get(c.alloc, c.add_mode, &[c.id]), get(c.alloc, c.add_mode, &t.order)) else { continue };
            let (v, pv) = (single[si], whole[si]);
            let mut row = base_row(c);
            row.value = Some(v.value);
            row.path_value = Some(Some(pv.value));
            row.per_point = Some(pv.value / t.order.len().max(1) as f64);
            if let Some(d) = v.defence {
                row.offence = Some(Some(v.value));
                row.defence = Some(Some(d));
            }
            row.path = Some(sorted(&t.order));
            if spec.path_steps {
                let mut steps = Vec::new();
                let mut prev = 0.0;
                let mut complete = true;
                for k in 1..=t.order.len() {
                    let Some(m) = get(c.alloc, c.add_mode, &t.order[..k]) else {
                        complete = false;
                        break;
                    };
                    let cum = m[si].value;
                    let h = t.order[k - 1];
                    steps.push(PowerReportPathStep { id: h, name: names.get(&h).cloned(), value: Some(cum - prev), cumulative: Some(cum), dist: Some(k as u32) });
                    prev = cum;
                }
                if !complete {
                    continue;
                }
                row.path_steps = Some(steps);
            }
            rows.push(row);
        }
        let candidates = set.rows.len() as u64;
        rank_rows(&mut rows, |r| r.path_value.flatten(), spec.limit);
        out.push(SweepResult {
            stat: name.clone(),
            rows,
            candidates,
            evals: evals as u64,
            unique_keys: Some(set.unique_keys as u64),
            ms: Some(ms),
            threads: Some(threads as u32),
            partial: partial.then_some(true),
            diagnostics: if partial { vec![cancelled(evals, sets.len())] } else { Vec::new() },
        });
    }
    Ok(out)
}
