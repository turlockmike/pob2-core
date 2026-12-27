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
    /// Protect mechanically essential QoL Notables (AoE, duration, movement speed, reservation
    /// efficiency, freeze/chill/clear utility) that read 0 on single-target DPS.
    #[serde(default)]
    pub protect_qol: bool,
    pub threads: usize,
}

impl Default for RespecOptions {
    fn default() -> Self {
        RespecOptions { points: 2, stat: "FullDPS".into(), gate: true, protect_qol: false, threads: 1 }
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
    let lineage_of = |name: &str| cat.support_for_display_name(name).and_then(|g| cat.effect(&g.granted_effect_id)).is_some_and(|e| e.is_lineage);
    let natural_level = |name: &str| cat.support_for_display_name(name).map_or(1, |g| g.natural_max_level.max(1));
    let family_of = |name: &str| cat.support_for_display_name(name).and_then(|g| cat.effect(&g.granted_effect_id)).map(|e| e.gem_family.clone()).unwrap_or_default();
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

/// Maximum number of multi-hop Notable/Keystone bridge targets evaluated per allocation step
/// (keeps runtime deterministic and fast on large trees while covering all nearby clusters).
const MAX_BRIDGE_TARGETS: usize = 160;

/// Returns `true` when `idx` is a Notable whose stats provide mechanically essential QoL
/// (AoE, duration, movement speed, reservation efficiency, spirit, freeze/chill/clear utility)
/// that often reads `0` on single-target boss DPS.
pub fn is_qol_notable(t: &EffectiveTree, idx: u32) -> bool {
    let g = &t.ctx.graph;
    let n = g.node(idx);
    if n.ntype != NodeType::Notable {
        return false;
    }
    let has_qol_mod = t.raw_mods(idx).iter().any(|m| {
        matches!(
            m.name.as_str(),
            "AreaOfEffect"
                | "Duration"
                | "MovementSpeed"
                | "SpiritReservationEfficiency"
                | "ReservationEfficiency"
                | "ManaReservationEfficiency"
                | "LifeReservationEfficiency"
                | "Spirit"
                | "EnemyFreezeTime"
                | "FreezeChance"
                | "ChillEffect"
                | "EnemyChillDuration"
                | "MeleeSplash"
                | "ChainCountMax"
                | "PierceCount"
                | "ForkCount"
                | "PresenceAreaOfEffect"
                | "CurseAreaOfEffect"
                | "BannerAreaOfEffect"
                | "Onslaught"
        )
    });
    if has_qol_mod {
        return true;
    }
    n.stats.iter().any(|line| {
        let low = line.to_ascii_lowercase();
        low.contains("area of effect")
            || low.contains("presence area")
            || low.contains("duration")
            || low.contains("movement speed")
            || low.contains("reservation efficiency")
            || low.contains("spirit")
            || low.contains("freeze")
            || low.contains("chill")
            || low.contains("melee splash")
            || low.contains("chain")
            || low.contains("pierce")
            || low.contains("fork")
            || low.contains("explode")
            || low.contains("onslaught")
            || low.contains("proliferat")
    })
}

/// A single node eligible to be part of a refunded leaf or dead-end subtree: allocated for both
/// weapon sets, costs a passive point (not `FREE_ALLOCATE` campaign rewards), not class start /
/// ascendancy / image-only, not a socket holding a jewel, and not QoL-protected when enabled.
fn refundable_node(t: &EffectiveTree, idx: u32, protect_qol: bool) -> bool {
    let g = &t.ctx.graph;
    let n = g.node(idx);
    t.is_allocated(idx)
        && !t.is_granted(idx)
        && n.asc == 0
        && !n.has(node_flags::FREE_ALLOCATE)
        && matches!(n.ntype, NodeType::Normal | NodeType::Notable | NodeType::Keystone | NodeType::Socket)
        && t.alloc.nodes.get(&n.hash) == Some(&0)
        && !t.alloc.jewels.contains_key(&n.hash)
        && !(protect_qol && is_qol_notable(t, idx))
}

/// Collect candidate dead-end refund subtrees (`1..=max_pts` nodes) rooted at any allocated node
/// whose entire `orphans_if_removed` dependency set is refundable.
fn refund_subtrees(t: &EffectiveTree, max_pts: usize, protect_qol: bool) -> Vec<(u32, Vec<u32>)> {
    let g = &t.ctx.graph;
    let mut seen: BTreeSet<Vec<u32>> = BTreeSet::new();
    let mut out = Vec::new();
    for idx in 0..g.len() as u32 {
        if !t.is_allocated(idx) {
            continue;
        }
        let orphans = t.orphans_if_removed(idx);
        if orphans.is_empty() || orphans.len() > max_pts {
            continue;
        }
        if !orphans.iter().all(|&o| refundable_node(t, o, protect_qol)) {
            continue;
        }
        let mut hashes: Vec<u32> = orphans.iter().map(|&o| g.hash(o)).collect();
        hashes.sort_unstable();
        if seen.insert(hashes.clone()) {
            out.push((g.hash(idx), hashes));
        }
    }
    out
}

/// An allocatable single-hop frontier node: unallocated, adjacent to the allocation, costs a
/// passive point, with stats, not ascendancy / class start / socket / attribute travel.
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

/// Collect allocatable candidates within `max_pts` budget: all `dist == 1` frontier nodes plus
/// multi-hop frontier bridges (`2..=max_pts` via `pob2-tree` BFS shortest path) to reachable
/// unallocated Notables and Keystones. Each returned path is ordered root-to-target.
fn frontier_and_bridges(t: &EffectiveTree, max_pts: usize, banned: &BTreeSet<u32>) -> Vec<(u32, Vec<u32>)> {
    let g = &t.ctx.graph;
    let mut out: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut seen_paths: BTreeSet<Vec<u32>> = BTreeSet::new();
    // 1. All dist == 1 frontier nodes.
    for idx in 0..g.len() as u32 {
        if frontier(t, idx, banned) {
            let h = g.hash(idx);
            let p = vec![h];
            if seen_paths.insert(p.clone()) {
                out.push((h, p));
            }
        }
    }
    if max_pts < 2 {
        return out;
    }
    // 2. Multi-hop BFS bridges to reachable Notables and Keystones within `2..=max_pts`.
    let mut bridges: Vec<(u32, u32, Vec<u32>)> = Vec::new();
    for idx in 0..g.len() as u32 {
        let n = g.node(idx);
        if t.is_allocated(idx)
            || banned.contains(&n.hash)
            || n.asc != 0
            || n.has(node_flags::FREE_ALLOCATE)
            || n.stats.is_empty()
            || !matches!(n.ntype, NodeType::Notable | NodeType::Keystone)
        {
            continue;
        }
        let Some(d) = t.path_dist(idx) else {
            continue;
        };
        if d < 2 || usize::from(d) > max_pts {
            continue;
        }
        let Some(path) = t.path_to(idx, 0) else {
            continue;
        };
        if path.nodes.is_empty() || path.nodes.len() > max_pts || path.cost as usize > max_pts {
            continue;
        }
        let valid_path = path.nodes.iter().all(|&pi| {
            let pn = g.node(pi);
            !t.is_allocated(pi)
                && !banned.contains(&pn.hash)
                && pn.asc == 0
                && !pn.has(node_flags::FREE_ALLOCATE)
                && matches!(pn.ntype, NodeType::Normal | NodeType::Notable | NodeType::Keystone | NodeType::Socket)
        });
        if !valid_path {
            continue;
        }
        // `path.nodes` is target-first; reverse to root-to-target so every prefix is connected.
        let hashes: Vec<u32> = path.nodes.iter().rev().map(|&pi| g.hash(pi)).collect();
        bridges.push((path.cost, n.hash, hashes));
    }
    bridges.sort_by_key(|(cost, hash, _)| (*cost, *hash));
    bridges.truncate(MAX_BRIDGE_TARGETS);
    for (_, target_hash, hashes) in bridges {
        let mut sorted_key = hashes.clone();
        sorted_key.sort_unstable();
        if seen_paths.insert(sorted_key) {
            out.push((target_hash, hashes));
        }
    }
    out
}

/// Subtree-aware K-point respec: refunds dead-end leaves or multi-node subtrees (`1..=points`),
/// then allocates `dist == 1` frontier nodes or multi-hop BFS bridges to high-value notables,
/// with optional `--protect-qol` protection and RedFlag gating.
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
    let mut removed_boundaries: Vec<usize> = Vec::new();
    let mut added_boundaries: Vec<usize> = Vec::new();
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

    // 1. Subtree-aware refund phase: refund up to `opts.points` in single-leaf or multi-node
    //    dead-end subtrees, choosing least stat loss per refunded point.
    while removed.len() < opts.points as usize {
        let rem_budget = opts.points as usize - removed.len();
        let cands = refund_subtrees(&tree, rem_budget, opts.protect_qol);
        if cands.is_empty() {
            diagnostics.push(Diagnostic::warning("optimize.no_refund", CAP09, "respec", "no refundable leaf or dead-end subtree left"));
            break;
        }
        let edits: Vec<Vec<OverlayEdit>> = cands
            .iter()
            .map(|(_, hashes)| {
                let mut rem = removed.clone();
                rem.extend(hashes.iter().map(|&h| RespecNode { id: h, name: String::new(), step: 0.0 }));
                edits_of(&rem, &added)
            })
            .collect();
        let vals = collect(par_run(edits.len(), opts.threads, ctl, |i| value(eng, snap, &opts.stat, &edits[i], opts.gate)))?;
        evaluated += vals.len() as u32;
        let mut order: Vec<usize> = (0..cands.len()).collect();
        order.sort_by(|&a, &b| {
            let pa = (vals[a].0 - current) / (cands[a].1.len() as f64);
            let pb = (vals[b].0 - current) / (cands[b].1.len() as f64);
            pb.total_cmp(&pa)
                .then(cands[a].1.len().cmp(&cands[b].1.len()))
                .then(cands[a].0.cmp(&cands[b].0))
        });
        let Some(best_i) = order.into_iter().find(|&i| !opts.gate || new_flags(&base_flags, &vals[i].1).is_empty()) else {
            diagnostics.push(Diagnostic::warning("optimize.no_refund", CAP09, "respec", "no gated refundable leaf or dead-end subtree left"));
            break;
        };
        let (root_hash, ref subtree_hashes) = cands[best_i];
        let v = vals[best_i].0;
        let per_node_step = (v - current) / (subtree_hashes.len() as f64);
        for &h in subtree_hashes {
            removed.push(RespecNode {
                id: h,
                name: g.index(h).map(|i| g.node(i).name.clone()).unwrap_or_default(),
                step: per_node_step,
            });
        }
        removed_boundaries.push(removed.len());
        current = v;
        let (alloc, _) = tree.deallocate(&[root_hash]);
        tree = rebuild(eng, base_tree, &items, alloc);
    }

    // 2. Multi-hop frontier bridging allocation phase: allocate up to `removed.len()` points via
    //    `dist == 1` frontier nodes or `2..=remaining` BFS shortest-path bridges to Notables/Keystones.
    let banned: BTreeSet<u32> = removed.iter().map(|n| n.id).collect();
    while added.len() < removed.len() {
        let add_budget = removed.len() - added.len();
        let cands = frontier_and_bridges(&tree, add_budget, &banned);
        if cands.is_empty() {
            diagnostics.push(Diagnostic::warning("optimize.no_frontier", CAP09, "respec", "no allocatable frontier node or bridge target"));
            break;
        }
        let edits: Vec<Vec<OverlayEdit>> = cands
            .iter()
            .map(|(_, hashes)| {
                let mut add = added.clone();
                add.extend(hashes.iter().map(|&h| RespecNode { id: h, name: String::new(), step: 0.0 }));
                edits_of(&removed, &add)
            })
            .collect();
        let vals = collect(par_run(edits.len(), opts.threads, ctl, |i| value(eng, snap, &opts.stat, &edits[i], opts.gate)))?;
        evaluated += vals.len() as u32;
        let mut order: Vec<usize> = (0..cands.len()).collect();
        order.sort_by(|&a, &b| {
            let da = vals[a].0 - current;
            let db = vals[b].0 - current;
            let pa = da / (cands[a].1.len() as f64);
            let pb = db / (cands[b].1.len() as f64);
            pb.total_cmp(&pa)
                .then(db.total_cmp(&da))
                .then(cands[a].1.len().cmp(&cands[b].1.len()))
                .then(cands[a].0.cmp(&cands[b].0))
        });
        let Some(best_i) = order.into_iter().find(|&i| !opts.gate || new_flags(&base_flags, &vals[i].1).is_empty()) else {
            diagnostics.push(Diagnostic::warning("optimize.no_frontier", CAP09, "respec", "no gated allocatable frontier node or bridge target"));
            break;
        };
        let (_, ref path_hashes) = cands[best_i];
        let v = vals[best_i].0;
        let per_node_step = (v - current) / (path_hashes.len() as f64);
        let mut alloc = tree.alloc.clone();
        for &h in path_hashes {
            added.push(RespecNode {
                id: h,
                name: g.index(h).map(|i| g.node(i).name.clone()).unwrap_or_default(),
                step: per_node_step,
            });
            alloc.nodes.insert(h, 0);
        }
        added_boundaries.push(added.len());
        current = v;
        tree = rebuild(eng, base_tree, &items, alloc);
    }

    // 3. Evaluate valid equal-point prefix pairs (where both `removed[..m]` and `added[..m]` end
    //    on step boundaries so every refunded subtree and every allocated bridge is complete and
    //    connected). Pick the shortest equal-point prefix that strictly achieves the peak stat.
    let rem_set: BTreeSet<usize> = removed_boundaries.into_iter().collect();
    let add_set: BTreeSet<usize> = added_boundaries.into_iter().collect();
    let max_m = removed.len().min(added.len());
    let mut valid_ms: Vec<usize> = rem_set
        .intersection(&add_set)
        .copied()
        .filter(|&m| m > 0 && m <= max_m)
        .collect();
    if max_m > 0 && !valid_ms.contains(&max_m) {
        valid_ms.push(max_m);
    }
    valid_ms.sort_unstable();

    let mut best_m = 0usize;
    let mut best_after = before;
    let mut best_flags: Vec<RedFlag> = Vec::new();
    for m in valid_ms {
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
    let mut res = RespecResult {
        stat: opts.stat.clone(),
        points: opts.points,
        before,
        after: before,
        points_before: base_tree.points.allocated,
        points_after: base_tree.points.allocated,
        connected: true,
        evaluated,
        ..Default::default()
    };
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

#[cfg(test)]
mod respec_tests {
    use super::*;
    use crate::constants::{GameData, RulesVersion};
    use crate::phase1::TreeData;
    use crate::perform::PerformOptions;
    use pob2_data::Pack;
    use pob2_mods::ModParser;
    use std::path::Path;

    fn load_1_0() -> Option<(Pack, GameData, ModParser, TreeData, crate::gem::SkillCatalog)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        if !pack_path.is_file() {
            return None;
        }
        let pack = Pack::open(&pack_path).ok()?;
        let rules = pack.embedded_parser_rules().ok().flatten()?;
        let parser = ModParser::from_rules_bytes(rules).ok()?.with_poe2_extensions(true);
        let cfg_rules = pack.embedded_config_rules().ok().flatten()?;
        let game = GameData::from_pack(&pack).ok()?.with_config_rules_bytes(cfg_rules).ok()?;
        let tree = TreeData::new(&pack, "1_0", &parser).ok()?;
        let cat = crate::gem::SkillCatalog::from_pack(&pack).ok()?;
        Some((pack, game, parser, tree, cat))
    }

    #[test]
    fn protect_qol_identifies_aoe_ms_reservation_notables_and_blocks_refunding_them() {
        let Some((pack, _game, parser, tree, _cat)) = load_1_0() else {
            return;
        };
        let g = &tree.ctx.graph;
        let base_alloc = Allocation { tree_version: "1_0".into(), class: "Witch".into(), ..Default::default() };
        let empty_items = TreeItems::default();
        let et = EffectiveTree::build(&tree.ctx, &parser, base_alloc, &empty_items, pob2_tree::TreeOptions::default());
        // Find a reachable QoL notable (e.g. Movement Speed, Area of Effect, or Reservation Efficiency).
        let (qol_idx, path) = (0..g.len() as u32)
            .filter(|&i| is_qol_notable(&et, i))
            .filter_map(|i| et.path_to(i, 0).map(|p| (i, p)))
            .min_by_key(|(_, p)| p.cost)
            .expect("pack has reachable QoL notable");
        let qol_hash = g.hash(qol_idx);
        let mut alloc = et.alloc.clone();
        for &ni in &path.nodes {
            alloc.nodes.insert(g.hash(ni), 0);
        }
        let et2 = EffectiveTree::build(&tree.ctx, &parser, alloc, &empty_items, pob2_tree::TreeOptions::default());
        assert!(et2.is_allocated(qol_idx));
        // Without protect_qol, the QoL notable leaf is refundable.
        let unprot = refund_subtrees(&et2, path.nodes.len(), false);
        assert!(unprot.iter().any(|(_, hs)| hs.contains(&qol_hash)), "expected QoL notable to be refundable when protect_qol=false");
        // With protect_qol=true, NO candidate refund subtree may contain the QoL notable!
        let prot = refund_subtrees(&et2, path.nodes.len(), true);
        assert!(!prot.iter().any(|(_, hs)| hs.contains(&qol_hash)), "protect_qol=true must block refunding QoL notable or any subtree containing it");
        let _ = pack;
    }

    #[test]
    fn subtree_refund_and_multihop_bridge_stay_connected() {
        let Some((pack, game, parser, tree, cat)) = load_1_0() else {
            return;
        };
        let g = &tree.ctx.graph;
        let base_alloc = Allocation { tree_version: "1_0".into(), class: "Witch".into(), ..Default::default() };
        let empty_items = TreeItems::default();
        let et = EffectiveTree::build(&tree.ctx, &parser, base_alloc, &empty_items, pob2_tree::TreeOptions::default());
        // Allocate a 4-node path to a notable, then verify refund_subtrees finds multi-node subtrees (>1 node)
        // and frontier_and_bridges finds multi-hop (>1 node) bridge targets.
        let (_, path) = (0..g.len() as u32)
            .filter(|&i| g.node(i).ntype == NodeType::Notable && g.node(i).asc == 0)
            .filter_map(|i| et.path_to(i, 0).map(|p| (i, p)))
            .find(|(_, p)| p.cost >= 3 && p.cost <= 5)
            .expect("pack has notable 3-5 hops from Witch start");
        let nodes_csv: Vec<String> = path.nodes.iter().map(|&i| g.hash(i).to_string()).collect();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" classId="3" ascendClassId="0" nodes="{}"/></Tree>
  <Items activeItemSet="1"><ItemSet id="1"/></Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" includeInFullDPS="true"><Gem nameSpec="Skeletal Arsonist" level="18" enabled="true"/></Skill>
  </SkillSet></Skills>
</PathOfBuilding2>"#,
            nodes_csv.join(",")
        );
        let doc = pob2_model::import(&xml, Some(&pack), &Default::default()).unwrap();
        let opts = crate::Phase2Options {
            build: crate::BuildOptions { perform: PerformOptions { rules: Some(RulesVersion::V1_0), ..Default::default() }, ..Default::default() },
            main_socket_group: Some(1),
            main_active_skill: None,
        };
        let snap = BaseSnapshot::build(&pack, &game, &parser, &tree, &cat, &doc, &opts, crate::FullDpsSelection::Saved);
        let eng = Engine { pack: &pack, game: &game, parser: &parser, tree: &tree, cat: &cat };
        let subtrees = refund_subtrees(main_tree(&snap), 3, false);
        assert!(subtrees.iter().any(|(_, hs)| hs.len() >= 2), "expected multi-node dead-end subtrees");
        let bridges = frontier_and_bridges(main_tree(&snap), 3, &BTreeSet::new());
        assert!(bridges.iter().any(|(_, hs)| hs.len() >= 2), "expected multi-hop frontier bridge candidates");

        let ctl = SweepControl::default();
        let res = optimize_respec(
            &eng,
            &snap,
            &RespecOptions { points: 3, stat: "AllDPS".into(), gate: true, protect_qol: true, threads: 1 },
            &ctl,
        )
        .unwrap();
        assert!(res.connected);
        assert_eq!(res.points_before, res.points_after);
    }
}
