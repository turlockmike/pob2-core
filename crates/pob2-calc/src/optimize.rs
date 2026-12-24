//! Phase 10 multi-slot optimizers (CAP-09 §14), built on CAP-09 overlays over a
//! [`BaseSnapshot`] — the static PoB2 evaluation is never changed.
//!
//! - [`optimize_links`]: Optimal Support-Gem links for one socket group. Candidates are the
//!   group's own supports plus the best-ranked eligible supports (CAP-06 `can_support` via
//!   [`support_pool`], ranked by their marginal value); a deterministic beam search fills the
//!   group's support slots one at a time. Constraints: Lineage supports once per character,
//!   one gem per gem family in the group, support eligibility, and no new Red Flag (Spirit
//!   over-reservation, attributes) and no unaffordable Mana cost.
//! - [`optimize_respec`]: K-point tree respec. Greedily refunds the K allocated leaf nodes whose
//!   removal costs the least (a leaf orphans nothing, so connectivity holds by construction,
//!   checked with `pob2-tree` after every step), then greedily allocates K frontier nodes with
//!   the best gain, optionally refusing steps that raise a Red Flag. The final allocation is
//!   rebuilt with `pob2-tree` and must keep every node connected and the point count unchanged.
//!
//! Both are fully deterministic: candidates are evaluated with the fixed-order parallel runner
//! and ties break on name / node hash.

#![allow(clippy::result_large_err)]

use std::collections::BTreeSet;

use pob2_data::{Diagnostic, Severity};
use pob2_data::model::node_flags;
use pob2_tree::{Allocation, EffectiveTree, NodeType, TreeItems};
use serde::{Deserialize, Serialize};

use crate::combo::gem_effect;
use crate::overlay::{overlay_main_eval, red_flags, whatif, Engine, OverlayEdit, RedFlag, WhatifOptions};
use crate::snapshot::BaseSnapshot;
use crate::sweep::{par_run, support_pool, SweepControl};
use crate::CAP09;

/// Default beam width of the links solver.
pub const DEFAULT_BEAM: usize = 3;
/// Default number of ranked new supports kept as candidates (the group's own supports are added).
pub const DEFAULT_TOP: usize = 10;
/// Largest K of the respec solver.
pub const MAX_RESPEC_POINTS: u32 = 20;

/// Links solver options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkOptions {
    /// 1-based socket group.
    pub group: u32,
    /// Maximized selector (`FullDPS`, `AllDPS`, `IL`, `Minion.<key>`, an output key).
    pub stat: String,
    pub beam: usize,
    pub top: usize,
    /// Refuse sets that add a Red Flag or whose Mana cost exceeds the unreserved Mana.
    pub gate: bool,
    /// Exclude Lineage supports not already socketed in this group.
    #[serde(default)]
    pub no_lineage: bool,
    /// Case-insensitive support gem names to exclude from candidate consideration.
    #[serde(default)]
    pub exclude: Vec<String>,
    pub threads: usize,
}

impl Default for LinkOptions {
    fn default() -> Self {
        LinkOptions { group: 1, stat: "FullDPS".into(), beam: DEFAULT_BEAM, top: DEFAULT_TOP, gate: true, no_lineage: false, exclude: Vec::new(), threads: 1 }
    }
}

/// One ranked candidate support.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkCandidate {
    pub name: String,
    /// Marginal gain when added to the current links (`None` for a current support).
    pub gain: Option<f64>,
    pub current: bool,
    pub lineage: bool,
}

/// Links solver result.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LinkResult {
    pub group: u32,
    pub skill: String,
    pub stat: String,
    /// 1-based gem indices of the support slots that were optimized.
    pub slots: Vec<u32>,
    pub before: f64,
    pub after: f64,
    pub delta: f64,
    /// `true` only when the best legal set is strictly better than the current one.
    pub improved: bool,
    /// Current supports in slot order.
    pub original: Vec<String>,
    /// Best legal supports in slot order (= `original` when not improved).
    pub best: Vec<String>,
    /// Overlay edits that apply `best`.
    pub edits: Vec<OverlayEdit>,
    pub candidates: Vec<LinkCandidate>,
    /// Lineage supports socketed in other groups (never offered).
    pub lineage_elsewhere: Vec<String>,
    pub red_flags: Vec<RedFlag>,
    pub evaluated: u32,
    pub diagnostics: Vec<Diagnostic>,
}

/// Respec solver options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RespecOptions {
    /// Points to refund and re-allocate.
    pub points: u32,
    pub stat: String,
    /// Refuse steps that add a Red Flag.
    pub gate: bool,
    pub threads: usize,
}

impl Default for RespecOptions {
    fn default() -> Self {
        RespecOptions { points: 2, stat: "FullDPS".into(), gate: true, threads: 1 }
    }
}

/// A passive node reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RespecNode {
    pub id: u32,
    pub name: String,
    /// Selector value change of this step (removal: loss is negative).
    pub step: f64,
}

/// Respec solver result.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RespecResult {
    pub stat: String,
    pub points: u32,
    pub before: f64,
    pub after: f64,
    pub delta: f64,
    pub improved: bool,
    pub removed: Vec<RespecNode>,
    pub added: Vec<RespecNode>,
    pub edits: Vec<OverlayEdit>,
    /// Allocated non-ascendancy points before / after (always equal).
    pub points_before: u32,
    pub points_after: u32,
    /// The final allocation rebuilt with `pob2-tree` keeps every node (connected, no orphans).
    pub connected: bool,
    pub red_flags: Vec<RedFlag>,
    pub evaluated: u32,
    pub diagnostics: Vec<Diagnostic>,
}

// ---------------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------------

/// Selector value after `edits` (and the red-flag codes the after-state raises when `gate`).
fn value(eng: &Engine<'_>, snap: &BaseSnapshot, stat: &str, edits: &[OverlayEdit], gate: bool) -> Result<(f64, Vec<RedFlag>), Diagnostic> {
    let mut stats = vec![stat.to_string()];
    if gate {
        // A main-skill selector makes the overlay evaluate the main env, which the flags read.
        stats.push("Life".into());
    }
    let r = whatif(eng, snap, edits, &WhatifOptions { stats, fulldps: true, ehp: None, scorecard: false, debug_verify: false })?;
    let v = r.after.get(stat).copied().flatten().unwrap_or(0.0);
    Ok((if v.is_finite() { v } else { 0.0 }, r.red_flags))
}

/// Red-flag codes (`code:subject`) a state raises beyond the base.
fn new_flags(base: &BTreeSet<String>, flags: &[RedFlag]) -> Vec<String> {
    flags.iter().filter(|f| f.severity != Severity::Info).map(flag_key).filter(|k| !base.contains(k)).collect()
}

fn flag_key(f: &RedFlag) -> String {
    format!("{}:{}", f.code, f.subject.clone().unwrap_or_default())
}

fn cancelled() -> Diagnostic {
    Diagnostic::error("sweep.cancelled", CAP09, "optimize", "optimization was cancelled")
}

/// Collect `par_run` slots or fail on the first error / cancellation.
fn collect<T>(v: Vec<Option<Result<T, Diagnostic>>>) -> Result<Vec<T>, Diagnostic> {
    v.into_iter().map(|r| r.unwrap_or_else(|| Err(cancelled()))).collect()
}

// ---------------------------------------------------------------------------------------------
// Support-gem links
// ---------------------------------------------------------------------------------------------

/// Optimal support links of one socket group (beam search, see the module docs).
pub fn optimize_links(eng: &Engine<'_>, snap: &BaseSnapshot, opts: &LinkOptions, ctl: &SweepControl<'_>) -> Result<LinkResult, Diagnostic> {
    let cat = eng.cat;
    let groups = snap.doc.groups();
    let gi = (opts.group as usize).wrapping_sub(1);
    let grp = groups.get(gi).ok_or_else(|| Diagnostic::error("optimize.bad_group", CAP09, opts.group.to_string(), format!("no socket group {}", opts.group)))?;
    let mut slots: Vec<u32> = Vec::new();
    let mut original: Vec<String> = Vec::new();
    let mut skill = String::new();
    for (i, g) in grp.gems.iter().enumerate() {
        let (gem, eff) = gem_effect(cat, g);
        let support = eff.map_or(g.support, |e| e.support);
        if support && g.enabled {
            slots.push(i as u32 + 1);
            original.push(gem.map_or_else(|| g.name_spec.clone(), |x| x.name.clone()));
        } else if !support && g.enabled && skill.is_empty() {
            skill = if g.name_spec.is_empty() { eff.map(|e| e.name.clone()).unwrap_or_default() } else { g.name_spec.clone() };
        }
    }
    if slots.is_empty() {
        return Err(Diagnostic::error("optimize.no_supports", CAP09, opts.group.to_string(), format!("socket group {} has no enabled support slots", opts.group)));
    }
    let k = slots.len();
    let beam_w = opts.beam.max(1);
    let base_flags: BTreeSet<String> = red_flags(&snap.base_eval).iter().filter(|f| f.severity != Severity::Info).map(flag_key).collect();
    let lineage_of = |name: &str| cat.gem_for_display_name(name).and_then(|g| cat.effect(&g.granted_effect_id)).is_some_and(|e| e.is_lineage);
    let natural_level = |name: &str| cat.gem_for_display_name(name).map_or(1, |g| g.natural_max_level.max(1));
    let family_of = |name: &str| cat.gem_for_display_name(name).and_then(|g| cat.effect(&g.granted_effect_id)).map(|e| e.gem_family.clone()).unwrap_or_default();
    // Lineage supports already used by another group (1 per character).
    let lineage_elsewhere: BTreeSet<String> = groups
        .iter()
        .enumerate()
        .filter(|(j, g)| *j != gi && g.enabled)
        .flat_map(|(_, g)| g.gems.iter().filter(|x| x.enabled))
        .filter_map(|x| {
            let (gem, eff) = gem_effect(cat, x);
            eff.filter(|e| e.is_lineage).map(|_| gem.map_or_else(|| x.name_spec.clone(), |g| g.name.clone()))
        })
        .collect();
    let mut diagnostics = Vec::new();
    let mut excluded_lower: BTreeSet<String> = opts.exclude.iter().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
    // Automatic PoE2 1.0 anti-synergy guard when `gate` is enabled:
    // `Exploit Weakness` consumes Fully Broken Armour immediately, dropping `Uruk's Smelting`
    // uptime (+30% Ele as Extra vs Fully Broken Armour) on any group using it.
    if opts.gate {
        let all_enabled_supports: BTreeSet<String> = groups
            .iter()
            .filter(|g| g.enabled)
            .flat_map(|g| g.gems.iter().filter(|x| x.enabled))
            .map(|x| {
                let (gem, _) = gem_effect(cat, x);
                gem.map_or_else(|| x.name_spec.clone(), |g| g.name.clone()).to_ascii_lowercase()
            })
            .collect();
        let orig_lower: BTreeSet<String> = original.iter().map(|s| s.to_ascii_lowercase()).collect();
        if all_enabled_supports.contains("uruk's smelting") && !orig_lower.contains("exploit weakness") {
            excluded_lower.insert("exploit weakness".to_owned());
            diagnostics.push(Diagnostic::info(
                "optimize.anti_synergy",
                CAP09,
                "Exploit Weakness",
                "excluded: consumes Fully Broken Armour immediately, dropping Uruk's Smelting uptime",
            ));
        }
        if all_enabled_supports.contains("exploit weakness") && !orig_lower.contains("uruk's smelting") {
            excluded_lower.insert("uruk's smelting".to_owned());
            diagnostics.push(Diagnostic::info(
                "optimize.anti_synergy",
                CAP09,
                "Uruk's Smelting",
                "excluded: Exploit Weakness consumes Fully Broken Armour immediately, breaking Uruk's Smelting uptime",
            ));
        }
    }
    let pool = support_pool(eng, snap, opts.group, None)?;
    let fresh: Vec<String> = pool
        .names
        .into_iter()
        .filter(|n| !lineage_elsewhere.contains(n))
        .filter(|n| !(opts.no_lineage && lineage_of(n)))
        .filter(|n| !excluded_lower.contains(&n.to_ascii_lowercase()))
        .collect();
    let (before, _) = value(eng, snap, &opts.stat, &[], false)?;
    // Rank the new supports by their marginal value on the current links.
    let ranked: Vec<f64> = collect(par_run(fresh.len(), opts.threads, ctl, |i| value(eng, snap, &opts.stat, &[OverlayEdit::AddSupport { group: opts.group, gem: fresh[i].clone(), level: None }], false).map(|v| v.0 - before)))?;
    let mut evaluated = 1 + fresh.len() as u32;
    let mut order: Vec<usize> = (0..fresh.len()).collect();
    order.sort_by(|&a, &b| ranked[b].total_cmp(&ranked[a]).then(fresh[a].cmp(&fresh[b])));
    let mut candidates: Vec<LinkCandidate> = original.iter().map(|n| LinkCandidate { name: n.clone(), gain: None, current: true, lineage: lineage_of(n) }).collect();
    for &i in order.iter().take(opts.top) {
        if !original.contains(&fresh[i]) {
            candidates.push(LinkCandidate { name: fresh[i].clone(), gain: Some(ranked[i]), current: false, lineage: lineage_of(&fresh[i]) });
        }
    }
    let names: Vec<String> = candidates.iter().map(|c| c.name.clone()).collect();
    let fam: Vec<Vec<String>> = names.iter().map(|n| family_of(n)).collect();
    let legal_with = |set: &[usize], c: usize| -> bool {
        !set.contains(&c) && set.iter().all(|&s| fam[s].is_empty() || fam[c].is_empty() || !fam[s].iter().any(|f| fam[c].contains(f)))
    };
    // Edits for a (partial) set: kept supports stay in their slots, new ones fill the freed slots
    // in set order at their natural maximum level (quality 0), unfilled slots are disabled.
    let edits_for = |set: &[usize]| -> Vec<OverlayEdit> {
        let chosen: Vec<&String> = set.iter().map(|&c| &names[c]).collect();
        let placed = place(&original, &chosen);
        slots
            .iter()
            .zip(&placed)
            .zip(&original)
            .filter(|((_, p), o)| p.as_deref() != Some(o.as_str()))
            .map(|((&idx, p), _)| match p {
                Some(n) => OverlayEdit::SetGem { group: opts.group, index: idx, gem: Some(n.clone()), level: Some(natural_level(n)), quality: Some(0), enabled: Some(true) },
                None => OverlayEdit::SetGem { group: opts.group, index: idx, gem: None, level: None, quality: None, enabled: Some(false) },
            })
            .collect()
    };
    // Beam over sorted candidate sets.
    let mut beam: Vec<(Vec<usize>, f64)> = vec![(Vec::new(), f64::NEG_INFINITY)];
    for _ in 0..k {
        let mut next: BTreeSet<Vec<usize>> = BTreeSet::new();
        for (set, _) in &beam {
            for c in 0..names.len() {
                if legal_with(set, c) {
                    let mut s = set.clone();
                    s.push(c);
                    s.sort_unstable();
                    next.insert(s);
                }
            }
        }
        let sets: Vec<Vec<usize>> = next.into_iter().collect();
        if sets.is_empty() {
            break;
        }
        let vals: Vec<f64> = collect(par_run(sets.len(), opts.threads, ctl, |i| value(eng, snap, &opts.stat, &edits_for(&sets[i]), false).map(|v| v.0)))?;
        evaluated += sets.len() as u32;
        let mut scored: Vec<(Vec<usize>, f64)> = sets.into_iter().zip(vals).collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| set_names(&a.0, &names).cmp(&set_names(&b.0, &names))));
        scored.truncate(beam_w.max(if beam.len() == 1 && beam[0].0.is_empty() { beam_w } else { 0 }));
        beam = scored;
    }
    // Finalists best-first; the first that passes the gate wins; never worse than the original.
    let mut best: Option<(Vec<usize>, f64, Vec<RedFlag>)> = None;
    for (set, v) in beam.iter().filter(|(s, _)| s.len() == k) {
        if *v <= before + 1e-9 {
            break;
        }
        let edits = edits_for(set);
        let (v2, flags) = value(eng, snap, &opts.stat, &edits, opts.gate)?;
        evaluated += 1;
        if opts.gate {
            let added = new_flags(&base_flags, &flags);
            if !added.is_empty() {
                diagnostics.push(Diagnostic::info("optimize.gated", CAP09, set_names(set, &names).join(", "), format!("rejected: raises {}", added.join(", "))));
                continue;
            }
            let main = overlay_main_eval(eng, snap, &[edits.clone(), vec![OverlayEdit::SetMain { group: opts.group }]].concat())?;
            evaluated += 1;
            let cost = main.output("ManaCost").unwrap_or(0.0);
            let pool = main.output("ManaUnreserved").or_else(|| main.output("Mana")).unwrap_or(f64::INFINITY);
            if cost > pool + 1e-9 {
                diagnostics.push(Diagnostic::info("optimize.gated", CAP09, set_names(set, &names).join(", "), format!("rejected: Mana cost {cost} exceeds unreserved Mana {pool}")));
                continue;
            }
        }
        best = Some((set.clone(), v2, flags));
        break;
    }
    let mut res = LinkResult { group: opts.group, skill, stat: opts.stat.clone(), slots: slots.clone(), before, after: before, original: original.clone(), best: original.clone(), candidates, lineage_elsewhere: lineage_elsewhere.into_iter().collect(), ..Default::default() };
    if let Some((set, v, flags)) = best.filter(|b| b.1 > before + 1e-9) {
        let chosen: Vec<&String> = set.iter().map(|&c| &names[c]).collect();
        res.best = place(&original, &chosen).into_iter().map(Option::unwrap_or_default).collect();
        res.edits = edits_for(&set);
        res.after = v;
        res.improved = true;
        res.red_flags = flags;
    }
    res.delta = res.after - res.before;
    res.evaluated = evaluated;
    res.diagnostics = diagnostics;
    Ok(res)
}

/// Slot placement of `chosen`: current supports keep their slot, new ones fill the freed slots
/// in order; `None` = slot left empty (disabled).
fn place(original: &[String], chosen: &[&String]) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = original.iter().map(|o| chosen.contains(&o).then(|| o.clone())).collect();
    let mut fresh = chosen.iter().filter(|c| !original.contains(c));
    for s in out.iter_mut() {
        if s.is_none() {
            *s = fresh.next().map(|c| (*c).clone());
        }
    }
    out
}

/// Candidate names of a set, sorted (deterministic tie-break).
fn set_names(set: &[usize], names: &[String]) -> Vec<String> {
    let mut v: Vec<String> = set.iter().map(|&i| names[i].clone()).collect();
    v.sort();
    v
}

// ---------------------------------------------------------------------------------------------
// K-point respec
// ---------------------------------------------------------------------------------------------

/// The main env's effective tree.
fn main_tree(snap: &BaseSnapshot) -> &EffectiveTree {
    &snap.sets[usize::from(snap.weapon_set.clamp(1, 2) - 1)].effective
}

/// Rebuild the effective tree of an allocation.
fn rebuild(eng: &Engine<'_>, base: &EffectiveTree, items: &TreeItems, alloc: Allocation) -> EffectiveTree {
    EffectiveTree::build(&base.ctx, eng.parser, alloc, items, base.options.clone())
}

/// A refundable node: allocated for both weapon sets, actually costs a passive point (not
/// `FREE_ALLOCATE` campaign tattoos/rewards), not class start / ascendancy / image-only,
/// not a socket holding a jewel, and a leaf (its removal orphans nothing else).
fn refundable(t: &EffectiveTree, idx: u32) -> bool {
    let g = &t.ctx.graph;
    let n = g.node(idx);
    t.is_allocated(idx)
        && !t.is_granted(idx)
        && n.asc == 0
        && !n.has(node_flags::FREE_ALLOCATE)
        && matches!(n.ntype, NodeType::Normal | NodeType::Notable | NodeType::Keystone | NodeType::Socket)
        && t.alloc.nodes.get(&n.hash) == Some(&0)
        && !t.alloc.jewels.contains_key(&n.hash)
        && t.orphans_if_removed(idx).len() == 1
}

/// An allocatable frontier node: unallocated, adjacent to the allocation, costs a passive point,
/// with stats, not ascendancy / class start / socket / attribute travel.
fn frontier(t: &EffectiveTree, idx: u32, banned: &BTreeSet<u32>) -> bool {
    let g = &t.ctx.graph;
    let n = g.node(idx);
    !t.is_allocated(idx)
        && !banned.contains(&n.hash)
        && n.asc == 0
        && !n.has(node_flags::FREE_ALLOCATE)
        && !n.is_attribute
        && !n.stats.is_empty()
        && matches!(n.ntype, NodeType::Normal | NodeType::Notable | NodeType::Keystone)
        && t.path_dist(idx) == Some(1)
}

/// K-point respec (see the module docs).
pub fn optimize_respec(eng: &Engine<'_>, snap: &BaseSnapshot, opts: &RespecOptions, ctl: &SweepControl<'_>) -> Result<RespecResult, Diagnostic> {
    if opts.points == 0 || opts.points > MAX_RESPEC_POINTS {
        return Err(Diagnostic::error("optimize.bad_points", CAP09, opts.points.to_string(), format!("points must be in 1..={MAX_RESPEC_POINTS}")));
    }
    let base_tree = main_tree(snap);
    let g = &base_tree.ctx.graph;
    let items = TreeItems::from_doc(eng.pack, g, eng.parser, &snap.doc);
    let base_flags: BTreeSet<String> = red_flags(&snap.base_eval).iter().filter(|f| f.severity != Severity::Info).map(flag_key).collect();
    let (before, _) = value(eng, snap, &opts.stat, &[], false)?;
    let mut evaluated = 1u32;
    let mut diagnostics = Vec::new();
    let mut removed: Vec<RespecNode> = Vec::new();
    let mut added: Vec<RespecNode> = Vec::new();
    let mut tree = base_tree.clone();
    let mut current = before;
    let edits_of = |rem: &[RespecNode], add: &[RespecNode]| -> Vec<OverlayEdit> {
        let mut v = Vec::new();
        if !rem.is_empty() {
            v.push(OverlayEdit::RemoveNodes { ids: rem.iter().map(|n| n.id).collect() });
        }
        if !add.is_empty() {
            v.push(OverlayEdit::AddNodes { ids: add.iter().map(|n| n.id).collect(), mode: 0 });
        }
        v
    };
    // Pick the best candidate by `score` (max), ties on hash; gated candidates are skipped.
    let pick = |cands: &[u32], rem: &[RespecNode], add: &[RespecNode], removing: bool, evaluated: &mut u32| -> Result<Option<(u32, f64)>, Diagnostic> {
        let edits: Vec<Vec<OverlayEdit>> = cands
            .iter()
            .map(|&h| {
                let step = RespecNode { id: h, name: String::new(), step: 0.0 };
                if removing {
                    edits_of(&[rem, std::slice::from_ref(&step)].concat(), add)
                } else {
                    edits_of(rem, &[add, std::slice::from_ref(&step)].concat())
                }
            })
            .collect();
        let vals = collect(par_run(edits.len(), opts.threads, ctl, |i| value(eng, snap, &opts.stat, &edits[i], opts.gate)))?;
        *evaluated += vals.len() as u32;
        let mut order: Vec<usize> = (0..cands.len()).collect();
        order.sort_by(|&a, &b| vals[b].0.total_cmp(&vals[a].0).then(cands[a].cmp(&cands[b])));
        Ok(order.into_iter().find(|&i| !opts.gate || new_flags(&base_flags, &vals[i].1).is_empty()).map(|i| (cands[i], vals[i].0)))
    };
    // 1. Refund K leaves (least loss first).
    for _ in 0..opts.points {
        let cands: Vec<u32> = (0..g.len() as u32).filter(|&i| refundable(&tree, i)).map(|i| g.hash(i)).collect();
        let Some((h, v)) = pick(&cands, &removed, &added, true, &mut evaluated)? else {
            diagnostics.push(Diagnostic::warning("optimize.no_refund", CAP09, "respec", "no refundable leaf node left"));
            break;
        };
        removed.push(RespecNode { id: h, name: g.index(h).map(|i| g.node(i).name.clone()).unwrap_or_default(), step: v - current });
        current = v;
        let (alloc, _) = tree.deallocate(&[h]);
        tree = rebuild(eng, base_tree, &items, alloc);
    }
    // 2. Allocate up to `removed.len()` frontier nodes (best gain first).
    let banned: BTreeSet<u32> = removed.iter().map(|n| n.id).collect();
    for _ in 0..removed.len() {
        let cands: Vec<u32> = (0..g.len() as u32).filter(|&i| frontier(&tree, i, &banned)).map(|i| g.hash(i)).collect();
        let Some((h, v)) = pick(&cands, &removed, &added, false, &mut evaluated)? else {
            diagnostics.push(Diagnostic::warning("optimize.no_frontier", CAP09, "respec", "no allocatable frontier node"));
            break;
        };
        added.push(RespecNode { id: h, name: g.index(h).map(|i| g.node(i).name.clone()).unwrap_or_default(), step: v - current });
        current = v;
        let mut alloc = tree.alloc.clone();
        alloc.nodes.insert(h, 0);
        tree = rebuild(eng, base_tree, &items, alloc);
    }
    // 3. Keep the shortest equal-point prefix `1..=max_m` that strictly achieves the peak target
    //    stat (never padding with trailing 0-gain arbitrary-hash swaps once no remaining step
    //    strictly improves the stat, while still allowing multi-hop bridging to a better notable).
    let max_m = removed.len().min(added.len());
    let mut best_m = 0usize;
    let mut best_after = before;
    let mut best_flags: Vec<RedFlag> = Vec::new();
    for m in 1..=max_m {
        let edits_m = edits_of(&removed[..m], &added[..m]);
        let (v, flags_m) = value(eng, snap, &opts.stat, &edits_m, true)?;
        evaluated += 1;
        let gated_m = opts.gate && !new_flags(&base_flags, &flags_m).is_empty();
        if !gated_m && v > best_after + 1e-9 {
            best_after = v;
            best_m = m;
            best_flags = flags_m;
        }
    }
    let mut res = RespecResult { stat: opts.stat.clone(), points: opts.points, before, after: before, points_before: base_tree.points.allocated, points_after: base_tree.points.allocated, connected: true, evaluated, ..Default::default() };
    if best_m > 0 {
        removed.truncate(best_m);
        added.truncate(best_m);
        let mut alloc = base_tree.alloc.clone();
        for n in &removed {
            alloc.nodes.remove(&n.id);
        }
        for n in &added {
            alloc.nodes.insert(n.id, 0);
        }
        tree = rebuild(eng, base_tree, &items, alloc);
        // Verify every intended node survives a fresh pob2-tree build (connected) and point count is unchanged.
        let want: BTreeSet<u32> = tree.alloc.nodes.keys().copied().collect();
        let got: BTreeSet<u32> = tree.allocated().into_iter().map(|i| g.hash(i)).collect();
        let connected = want.iter().all(|h| got.contains(h))
            && added.len() == removed.len()
            && tree.points.allocated == base_tree.points.allocated;
        if connected {
            res.after = best_after;
            res.improved = true;
            res.edits = edits_of(&removed, &added);
            res.removed = removed;
            res.added = added;
            res.points_after = tree.points.allocated;
            res.red_flags = best_flags;
        } else {
            diagnostics.push(Diagnostic::warning("optimize.disconnected", CAP09, "respec", "the respec left a node disconnected; returning the current tree"));
        }
    }
    res.delta = res.after - res.before;
    res.diagnostics = diagnostics;
    Ok(res)
}
