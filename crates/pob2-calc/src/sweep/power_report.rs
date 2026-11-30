//! Power Report and path-power evaluation with shared travel-prefix deduplication and cumulative
//! `path_steps` (CAP-09 §7.4, §8).

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use pob2_data::{Diagnostic, Pack};
use pob2_mods::{KeywordFlags, Mod, ModFlags, ModKind, ModParser, ReadTrace};
use pob2_tree::NodeType;

use super::candidates::{format_mod, main_tree, select_candidates_for_report, Candidate};
use super::node_power::{base_row, rank_rows, set_edit, spec_stat, stat_plan, Measure};
use super::{cancelled, clock_elapsed_ms, clock_start, par_run, par_run_chunked, thread_count, PowerReportPathStep, SweepResult, SweepSpec};

/// Fast non-cryptographic hasher for internal index/dedup maps (never iterated: deterministic
/// `Vec`s carry all ordering, preserving C2 determinism).
#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    // @spec CAP-09#7.4
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517cc1b727220a95;
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let w = u64::from_ne_bytes(c.try_into().expect("8 bytes"));
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
        }
        for &b in chunks.remainder() {
            h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
        self.0 = h;
    }

    // @spec CAP-09#7.4
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517cc1b727220a95);
    }

    // @spec CAP-09#7.4
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517cc1b727220a95);
    }

    // @spec CAP-09#7.4
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517cc1b727220a95);
    }

    // @spec CAP-09#7.4
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::overlay::Engine;
use crate::phase1::TreeData;
use crate::snapshot::{BaseSnapshot, DeltaRequest, SweepChannel, TreeEdit};
use crate::tree::NodeKind;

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

/// Mods whose change reaches beyond the node carrying them (mirroring `snapshot::NON_LOCAL_MODS`).
const NON_LOCAL_MODS: [&str; 3] = ["SmallPassiveSkillEffect", "SocketedJewelEffect", "JewelEffect"];

/// Node id of "Necromantic Talisman" (mirroring `snapshot::NECROMANTIC_TALISMAN`).
const NECROMANTIC_TALISMAN: u32 = 39935;

/// Precomputed per-graph-node summary for sound mod-delta deduplication on plain weapon-set-1
/// overlays (`power_report_multi`).
///
/// Soundness:
/// - An overlay where **every** node is base-inert (`!any_active`) cannot change any base read, so
///   no new engine branch can be entered and the delta is provably zero (0 evaluations).
/// - Once **any** node in an overlay is active, it may open a new branch (e.g. `BleedChance`
///   going `0 -> >0` unlocking `BleedMagnitude`, or `Inspiring Ally` unlocking `CompanionDamage`),
///   so the dedup key and representative edit retain **all** mods of every node in the overlay
///   (same-sign exact integer untagged `Base`/`Inc` scalars summed; all other mods preserved in
///   ascending graph-index order).
#[derive(Debug, Default)]
struct PlainNodeInfo {
    /// `true` when adding/removing this node is provably plain (no keystone, socketed jewel,
    /// radius jewel, granted passive, or non-local mod).
    plain: bool,
    /// `true` when at least one mod (or Notable/Mastery count) on this node can affect the
    /// active [`StatPlan`]'s base [`ReadTrace`]s.
    any_active: bool,
    /// When `offence/defence` factoring is active: whether this node can affect `offence`
    /// (`poff_read ∪ minion_read ∪ p1_read ∪ eq_read`) or `defence` (`def_read ∪ p1_read ∪ eq_read`).
    affects_off: bool,
    affects_def: bool,
    /// Exact integer untagged/unflagged `Base`/`Inc` mods: `(interned_stat_id, is_inc, is_neg, val)`.
    int_scalars: Vec<(u32, bool, bool, i64)>,
    /// Any other mod of this node (interned canonical key id), preserved in node order.
    other_mods: Vec<u32>,
    /// Raw mods retained for nodes that may be stripped from an overlay (either base-inert or
    /// omitted from an `OffenceOnly`/`DefenceOnly` half) so dynamic trace verification is exact.
    inert_raw_mods: Vec<Mod>,
    /// Counts toward `Multiplier:AllocatedNotable`.
    is_notable: bool,
    /// Counts toward `Multiplier:AllocatedMastery`.
    is_mastery: bool,
    /// Flat untagged non-negative `Str`/`Dex`/`Int` contribution tracked for `Pass1AttrGuard`.
    attr_flat: [f64; 3],
    /// `true` when this node has an attribute mod on an `attr_guard`-tracked axis that is not a
    /// plain non-negative `Base` scalar (conservatively treated as active).
    attr_nonplain: bool,
}

/// Canonical deduplication key of one overlay `(alloc, add_mode, ids)` in [`power_report_multi`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum DedupKey {
    /// Plain (or mixed non-plain + plain) active overlay canonicalized by its non-plain node IDs
    /// and complete plain mod-delta (same-sign integer scalars summed, other mods preserved in
    /// ascending graph-index order).
    PlainActive {
        alloc: bool,
        non_plain_ids: Vec<u32>,
        int_scalars: Vec<(u32, bool, bool, i64)>,
        other_mods: Vec<u32>,
        notables: u32,
        masteries: u32,
    },
    /// Non-plain overlay (touches keystone, socketed jewel, radius jewel, `add_mode != 0`, or
    /// multi-weapon-set snapshot): keyed by raw `(alloc, add_mode, sorted_ids)`.
    Raw { alloc: bool, add_mode: u8, ids: Vec<u32> },
}

/// Collect the [`ReadTrace`] slices that a [`DeltaRequest`] can observe.
// @spec CAP-09#7.4, CAP-09#6.2
fn plan_traces(snap: &BaseSnapshot, req: DeltaRequest, offdef_only: bool) -> Vec<&ReadTrace> {
    let mut traces = Vec::new();
    if req.need_main {
        traces.push(if req.need_ehp {
            &snap.main_read
        } else if offdef_only {
            &snap.main_offdef_read
        } else {
            &snap.main_no_ehp_read
        });
    }
    if req.need_fulldps {
        if let Some(f) = &snap.fulldps {
            traces.push(&f.skills_read);
            for p in &f.passes {
                if !req.need_main {
                    if let Some(pf) = p.fast.as_ref().filter(|pf| pf.verified) {
                        traces.push(&pf.read);
                        continue;
                    }
                }
                traces.push(&p.read);
            }
        }
    }
    traces
}

/// Precompute [`PlainNodeInfo`] for every touched node of weapon set 1's graph once per sweep.
// @spec CAP-09#7.4, CAP-09#6.2
fn precompute_plain_nodes(
    snap: &BaseSnapshot,
    cat: &crate::gem::SkillCatalog,
    merged_trace: &ReadTrace,
    offdef_factor: bool,
    guard: Option<&crate::phase2::Pass1AttrGuard>,
    touched: &[bool],
    threads: usize,
) -> Vec<PlainNodeInfo> {
    let set0 = &snap.sets[0];
    let eff = &set0.effective;
    let g = &eff.ctx.graph;
    let base = &set0.tree_input;
    let off_traces: [&ReadTrace; 4] = [&snap.main_offdef_poff_read, &snap.main_offdef_minion_read, &snap.main_pass1_offdef_read, &set0.equipment_read];
    let def_traces: [&ReadTrace; 3] = [&snap.main_offdef_def_read, &snap.main_pass1_offdef_read, &set0.equipment_read];
    let mod_active = |m: &Mod| snap.mod_can_affect(cat, merged_trace, m);
    let mod_off = |m: &Mod| off_traces.iter().any(|tr| snap.mod_can_affect(cat, tr, m));
    let mod_def = |m: &Mod| def_traces.iter().any(|tr| snap.mod_can_affect(cat, tr, m));
    let notable_mod = Mod::num("Multiplier:AllocatedNotable", ModKind::Base, 1.0);
    let mastery_mod = Mod::num("Multiplier:AllocatedMastery", ModKind::Base, 1.0);
    let notable_read = mod_active(&notable_mod);
    let mastery_read = mod_active(&mastery_mod);
    let notable_off = offdef_factor && mod_off(&notable_mod);
    let mastery_off = offdef_factor && mod_off(&mastery_mod);
    let notable_def = offdef_factor && mod_def(&notable_mod);
    let mastery_def = offdef_factor && mod_def(&mastery_mod);
    let non_local = |mods: &[Mod]| mods.iter().any(|m| NON_LOCAL_MODS.contains(&m.name.as_str()));
    let has_granted_names = !snap.granted_names.is_empty();

    #[derive(Default)]
    struct RawPlainNode {
        plain: bool,
        any_active: bool,
        affects_off: bool,
        affects_def: bool,
        int_scalars: Vec<(String, bool, bool, i64)>,
        other_mods: Vec<String>,
        inert_raw_mods: Vec<Mod>,
        is_notable: bool,
        is_mastery: bool,
        attr_flat: [f64; 3],
        attr_nonplain: bool,
    }

    let compute_one = |i: usize| -> RawPlainNode {
        if !touched[i] {
            return RawPlainNode::default();
        }
        let idx = i as u32;
        let h = g.hash(idx);
        let ntype = g.node(idx).ntype;
        let plain_jewel = if ntype == NodeType::Socket && snap.socketed_jewel_ids.contains(&h) { set0.plain_jewels.get(&h) } else { None };
        let is_struct = ntype == NodeType::Keystone
            || (ntype == NodeType::Socket && snap.socketed_jewel_ids.contains(&h) && plain_jewel.is_none())
            || h == NECROMANTIC_TALISMAN
            || snap.granted_ids.contains(&h)
            || (has_granted_names && snap.granted_names.contains(&eff.name(idx).trim().to_lowercase()))
            || set0.in_radius_jewel.get(idx as usize).copied().unwrap_or(false)
            || non_local(eff.raw_mods(idx));
        if is_struct {
            return RawPlainNode::default();
        }
        let active = eff.active.contains_key(&idx);
        let (mods, is_notable, is_mastery) = if active {
            let pos = set0.base_node_idx.partition_point(|&j| j < idx);
            let Some(old) = base.nodes.get(pos).filter(|n| n.id == h) else {
                return RawPlainNode::default();
            };
            if non_local(&old.mods) {
                return RawPlainNode::default();
            }
            if let Some(pj) = plain_jewel {
                let mut combined = old.mods.clone();
                combined.extend(pj.diff_mods.iter().cloned());
                (std::borrow::Cow::Owned(combined), false, false)
            } else {
                (std::borrow::Cow::Borrowed(old.mods.as_slice()), old.kind == NodeKind::Notable && !old.granted, old.kind == NodeKind::Mastery)
            }
        } else {
            if eff.mode.contains_key(&idx) {
                return RawPlainNode::default();
            }
            let Some(m) = eff.isolated_node_mods(idx, true, 0, set0.inc_small) else {
                return RawPlainNode::default();
            };
            if non_local(&m) {
                return RawPlainNode::default();
            }
            (std::borrow::Cow::Owned(m), ntype == NodeType::Notable, false)
        };

        let mut int_scalars = Vec::new();
        let mut other_mods = Vec::new();
        let mut any_active = (is_notable && notable_read) || (is_mastery && mastery_read);
        let mut affects_off = (is_notable && notable_off) || (is_mastery && mastery_off);
        let mut affects_def = (is_notable && notable_def) || (is_mastery && mastery_def);
        let mut attr_flat = [0.0f64; 3];
        let mut attr_nonplain = false;
        for m in mods.iter() {
            if offdef_factor {
                let o = mod_off(m);
                let d = mod_def(m);
                affects_off |= o;
                affects_def |= d;
                if o || d || mod_active(m) {
                    any_active = true;
                }
            } else if mod_active(m) {
                any_active = true;
            }
            if let Some(g) = guard {
                let axes: [bool; 3] = match m.name.as_str() {
                    "Str" => [true, false, false],
                    "Dex" => [false, true, false],
                    "Int" => [false, false, true],
                    "AllAttributes" | "Attributes" => [true, true, true],
                    _ => [false, false, false],
                };
                if (0..3).any(|a| axes[a] && g.bounds.used[a]) {
                    let plain_base = m.kind == ModKind::Base && m.tags.is_empty() && m.flags == ModFlags::NONE && m.keyword_flags == KeywordFlags::NONE;
                    match m.value.as_f64().filter(|x| plain_base && x.is_finite() && *x >= 0.0) {
                        Some(v) => {
                            for a in 0..3 {
                                if axes[a] && g.bounds.used[a] {
                                    if g.has_override[a] {
                                        attr_nonplain = true;
                                    } else {
                                        attr_flat[a] += v;
                                    }
                                }
                            }
                        }
                        None => attr_nonplain = true,
                    }
                }
            }
            if m.tags.is_empty() && m.flags == ModFlags::NONE && m.keyword_flags == KeywordFlags::NONE && matches!(m.kind, ModKind::Base | ModKind::Inc) {
                if let Some(v) = m.value.as_f64() {
                    if v.is_finite() && v == libm::trunc(v) && v.abs() < 1e12 {
                        let iv = v as i64;
                        if iv != 0 {
                            int_scalars.push((m.name.clone(), m.kind == ModKind::Inc, iv < 0, iv));
                        }
                        continue;
                    }
                }
            }
            if plain_jewel.is_some() {
                other_mods.push(format!("J:{}", format_mod(m)));
            } else {
                other_mods.push(format_mod(m));
            }
        }
        let keep_raw = if offdef_factor { !affects_off || !affects_def } else { !any_active && !attr_nonplain };
        let inert_raw_mods = if keep_raw { mods.into_owned() } else { Vec::new() };
        RawPlainNode {
            plain: true,
            any_active,
            affects_off,
            affects_def,
            int_scalars,
            other_mods,
            inert_raw_mods,
            is_notable,
            is_mastery,
            attr_flat,
            attr_nonplain,
        }
    };

    let raw: Vec<RawPlainNode> = if threads > 1 && g.len() > 256 {
        let no_ctl = super::SweepControl::default();
        par_run_chunked(g.len(), threads, 64, &no_ctl, compute_one).into_iter().map(|x| x.expect("uncancelled")).collect()
    } else {
        (0..g.len()).map(compute_one).collect()
    };
    let mut stat_intern: FxHashMap<String, u32> = FxHashMap::with_capacity_and_hasher(512, Default::default());
    let mut other_intern: FxHashMap<String, u32> = FxHashMap::with_capacity_and_hasher(512, Default::default());
    raw.into_iter()
        .map(|r| {
            if !r.plain {
                return PlainNodeInfo::default();
            }
            let int_scalars = r
                .int_scalars
                .into_iter()
                .map(|(name, is_inc, is_neg, iv)| {
                    let next = stat_intern.len() as u32;
                    let id = *stat_intern.entry(name).or_insert(next);
                    (id, is_inc, is_neg, iv)
                })
                .collect();
            let other_mods = r
                .other_mods
                .into_iter()
                .map(|s| {
                    let next = other_intern.len() as u32;
                    *other_intern.entry(s).or_insert(next)
                })
                .collect();
            PlainNodeInfo {
                plain: true,
                any_active: r.any_active,
                affects_off: r.affects_off,
                affects_def: r.affects_def,
                int_scalars,
                other_mods,
                inert_raw_mods: r.inert_raw_mods,
                is_notable: r.is_notable,
                is_mastery: r.is_mastery,
                attr_flat: r.attr_flat,
                attr_nonplain: r.attr_nonplain,
            }
        })
        .collect()
}

/// Build a [`DedupKey::PlainActive`] and representative [`TreeEdit`] from optional sorted
/// `non_plain_ids` and a sorted, deduplicated list of plain `(graph_idx, hash)` pairs (zero
/// `String` or `BTreeMap` heap allocations).
// @spec CAP-09#7.4, CAP-09#6.2
fn build_plain_key_edit(table: &[PlainNodeInfo], alloc: bool, non_plain_ids: &[u32], idxs: &[(u32, u32)]) -> (DedupKey, TreeEdit) {
    let mut int_scalars: Vec<(u32, bool, bool, i64)> = Vec::new();
    let mut other_mods: Vec<u32> = Vec::new();
    let mut notables = 0u32;
    let mut masteries = 0u32;
    let mut kept_ids: Vec<u32> = Vec::with_capacity(non_plain_ids.len() + idxs.len());
    kept_ids.extend_from_slice(non_plain_ids);

    for &(idx, h) in idxs {
        let info = &table[idx as usize];
        if info.int_scalars.is_empty() && info.other_mods.is_empty() && !info.is_notable && !info.is_mastery {
            continue;
        }
        kept_ids.push(h);
        int_scalars.extend_from_slice(&info.int_scalars);
        other_mods.extend_from_slice(&info.other_mods);
        if info.is_notable {
            notables += 1;
        }
        if info.is_mastery {
            masteries += 1;
        }
    }

    if int_scalars.len() > 1 {
        int_scalars.sort_unstable_by_key(|&(id, inc, neg, _)| (id, inc, neg));
        let mut w = 0usize;
        for r in 1..int_scalars.len() {
            if int_scalars[w].0 == int_scalars[r].0 && int_scalars[w].1 == int_scalars[r].1 && int_scalars[w].2 == int_scalars[r].2 {
                int_scalars[w].3 += int_scalars[r].3;
            } else {
                w += 1;
                int_scalars[w] = int_scalars[r];
            }
        }
        int_scalars.truncate(w + 1);
    }
    let key = DedupKey::PlainActive { alloc, non_plain_ids: non_plain_ids.to_vec(), int_scalars, other_mods, notables, masteries };
    let edit = set_edit(alloc, &kept_ids, 0);
    (key, edit)
}

/// `true` when cumulative flat attribute deltas `flat` cross `g`'s exact requirement bounds.
// @spec CAP-09#7.4, CAP-09#6.2
fn crosses_attr_guard(g: &crate::phase2::Pass1AttrGuard, alloc: bool, flat: [f64; 3]) -> bool {
    for (a, &df) in flat.iter().enumerate() {
        if df == 0.0 {
            continue;
        }
        let mult = (1.0 + g.base_inc[a] / 100.0) * g.base_more[a];
        if !alloc {
            if g.bounds.next_req[a].is_finite() {
                let new_v = pob2_mods::round::round0((g.base_sum[a] + df) * mult).max(0.0);
                if new_v >= g.bounds.next_req[a] {
                    return true;
                }
            }
        } else {
            let new_v = pob2_mods::round::round0((g.base_sum[a] - df) * mult).max(0.0);
            if new_v < g.bounds.min_req[a] {
                return true;
            }
        }
    }
    false
}

/// Boxed payload for [`ClassifiedOverlay::Factored`] to keep the enum compact.
struct FactoredOverlay {
    off_key: DedupKey,
    off_edit: TreeEdit,
    off_stripped: Vec<u32>,
    def_key: DedupKey,
    def_edit: TreeEdit,
    def_stripped: Vec<u32>,
    full_non_plain: Vec<u32>,
    full_idxs: Vec<(u32, u32)>,
}

/// Classification of one overlay `(alloc, add_mode, ids)` for two-level trace-verified dedup
/// and factored `offence/defence` evaluation.
#[allow(clippy::large_enum_variant)]
enum ClassifiedOverlay {
    Inert,
    Single {
        channel: SweepChannel,
        key: DedupKey,
        edit: TreeEdit,
        /// Stripped node graph indices (empty when the full overlay is already in `edit`).
        stripped_idxs: Vec<u32>,
        /// Non-plain node IDs when `stripped_idxs` is non-empty (for rare fallback).
        full_non_plain: Vec<u32>,
        /// All plain `(graph_idx, hash)` nodes when `stripped_idxs` is non-empty (for rare fallback).
        full_idxs: Vec<(u32, u32)>,
    },
    Factored(Box<FactoredOverlay>),
}

/// Classify one overlay `(alloc, add_mode, ids)` into its active-only / factored [`DedupKey`],
/// representative [`TreeEdit`], and stripped nodes for dynamic trace verification.
/// When `offdef_factor && !needs_defence`, only `offence` is needed (multi-node `path_value` /
/// `path_steps` never read `defence`), so defence-only nodes are stripped and verified dynamically.
// @spec CAP-09#7.4, CAP-09#6.2
#[allow(clippy::too_many_arguments)]
fn classify_overlay(
    snap: &BaseSnapshot,
    table: &[PlainNodeInfo],
    guard: Option<&crate::phase2::Pass1AttrGuard>,
    offdef_factor: bool,
    needs_defence: bool,
    alloc: bool,
    add_mode: u8,
    ids: &[u32],
) -> ClassifiedOverlay {
    let raw_channel = if offdef_factor && !needs_defence { SweepChannel::OffenceOnly } else { SweepChannel::Both };
    if snap.uses_ws2 || add_mode != 0 {
        return ClassifiedOverlay::Single {
            channel: raw_channel,
            key: DedupKey::Raw { alloc, add_mode, ids: ids.to_vec() },
            edit: set_edit(alloc, ids, add_mode),
            stripped_idxs: Vec::new(),
            full_non_plain: Vec::new(),
            full_idxs: Vec::new(),
        };
    }
    let eff = &snap.sets[0].effective;
    let g = &eff.ctx.graph;
    let mut non_plain: Vec<u32> = Vec::new();
    let mut idxs: Vec<(u32, u32)> = Vec::with_capacity(ids.len());
    for &h in ids {
        let Some(idx) = g.index(h) else { continue };
        if eff.active.contains_key(&idx) != alloc {
            continue;
        }
        let info = &table[idx as usize];
        if !info.plain {
            non_plain.push(h);
        } else {
            idxs.push((idx, h));
        }
    }
    if non_plain.len() > 1 {
        non_plain.sort_unstable();
        non_plain.dedup();
    }
    idxs.sort_unstable_by_key(|&(idx, _)| idx);
    idxs.dedup_by_key(|&mut (idx, _)| idx);

    let has_non_plain = !non_plain.is_empty();
    let has_attr_nonplain = idxs.iter().any(|&(idx, _)| table[idx as usize].attr_nonplain);
    let mut total_flat = [0.0f64; 3];
    for &(idx, _) in &idxs {
        for (dst, &src) in total_flat.iter_mut().zip(&table[idx as usize].attr_flat) {
            *dst += src;
        }
    }
    let total_crosses_guard = ((has_non_plain || has_attr_nonplain) && guard.is_some()) || guard.is_some_and(|g| crosses_attr_guard(g, alloc, total_flat));

    if offdef_factor {
        let keeps_attr = |info: &PlainNodeInfo| total_crosses_guard && (info.attr_flat[0] != 0.0 || info.attr_flat[1] != 0.0 || info.attr_flat[2] != 0.0);
        let mut off_idxs: Vec<(u32, u32)> = Vec::with_capacity(idxs.len());
        let mut off_stripped: Vec<u32> = Vec::new();
        for &(idx, h) in &idxs {
            let info = &table[idx as usize];
            if info.affects_off || (has_non_plain && info.affects_def) || info.attr_nonplain || keeps_attr(info) {
                off_idxs.push((idx, h));
            } else if !info.inert_raw_mods.is_empty() || info.is_notable || info.is_mastery {
                off_stripped.push(idx);
            }
        }
        if !needs_defence {
            if !has_non_plain && off_idxs.is_empty() {
                return ClassifiedOverlay::Inert;
            }
            let (key, edit) = build_plain_key_edit(table, alloc, &non_plain, &off_idxs);
            let (full_non_plain, full_idxs) = if off_stripped.is_empty() { (Vec::new(), Vec::new()) } else { (non_plain, idxs) };
            return ClassifiedOverlay::Single {
                channel: SweepChannel::OffenceOnly,
                key,
                edit,
                stripped_idxs: off_stripped,
                full_non_plain,
                full_idxs,
            };
        }
        let mut def_idxs: Vec<(u32, u32)> = Vec::with_capacity(idxs.len());
        let mut def_stripped: Vec<u32> = Vec::new();
        for &(idx, h) in &idxs {
            let info = &table[idx as usize];
            if info.affects_def || info.attr_nonplain || keeps_attr(info) {
                def_idxs.push((idx, h));
            } else if !info.inert_raw_mods.is_empty() || info.is_notable || info.is_mastery {
                def_stripped.push(idx);
            }
        }
        if !has_non_plain && off_idxs.is_empty() && def_idxs.is_empty() {
            return ClassifiedOverlay::Inert;
        }
        if !has_non_plain && def_idxs.is_empty() {
            let (key, edit) = build_plain_key_edit(table, alloc, &non_plain, &off_idxs);
            let (full_non_plain, full_idxs) = if off_stripped.is_empty() { (Vec::new(), Vec::new()) } else { (non_plain, idxs) };
            return ClassifiedOverlay::Single { channel: SweepChannel::OffenceOnly, key, edit, stripped_idxs: off_stripped, full_non_plain, full_idxs };
        }
        if !has_non_plain && off_idxs.is_empty() {
            let (key, edit) = build_plain_key_edit(table, alloc, &non_plain, &def_idxs);
            let (full_non_plain, full_idxs) = if def_stripped.is_empty() { (Vec::new(), Vec::new()) } else { (non_plain, idxs) };
            return ClassifiedOverlay::Single { channel: SweepChannel::DefenceOnly, key, edit, stripped_idxs: def_stripped, full_non_plain, full_idxs };
        }
        if off_idxs == def_idxs {
            let (key, edit) = build_plain_key_edit(table, alloc, &non_plain, &off_idxs);
            let (full_non_plain, full_idxs) = if off_stripped.is_empty() { (Vec::new(), Vec::new()) } else { (non_plain, idxs) };
            return ClassifiedOverlay::Single { channel: SweepChannel::Both, key, edit, stripped_idxs: off_stripped, full_non_plain, full_idxs };
        }
        let (off_key, off_edit) = build_plain_key_edit(table, alloc, &non_plain, &off_idxs);
        let (def_key, def_edit) = build_plain_key_edit(table, alloc, &non_plain, &def_idxs);
        return ClassifiedOverlay::Factored(Box::new(FactoredOverlay {
            off_key,
            off_edit,
            off_stripped,
            def_key,
            def_edit,
            def_stripped,
            full_non_plain: non_plain,
            full_idxs: idxs,
        }));
    }

    let has_active = has_non_plain || idxs.iter().any(|&(idx, _)| table[idx as usize].any_active || table[idx as usize].attr_nonplain);
    if !has_active && !total_crosses_guard {
        return ClassifiedOverlay::Inert;
    }
    if !has_active || (!has_non_plain && total_crosses_guard) {
        let (key, edit) = build_plain_key_edit(table, alloc, &non_plain, &idxs);
        return ClassifiedOverlay::Single { channel: SweepChannel::Both, key, edit, stripped_idxs: Vec::new(), full_non_plain: Vec::new(), full_idxs: Vec::new() };
    }

    let keeps_attr = |info: &PlainNodeInfo| total_crosses_guard && (info.attr_flat[0] != 0.0 || info.attr_flat[1] != 0.0 || info.attr_flat[2] != 0.0);
    let mut active_idxs: Vec<(u32, u32)> = Vec::with_capacity(idxs.len());
    let mut inert_idxs: Vec<u32> = Vec::new();
    for &(idx, h) in &idxs {
        let info = &table[idx as usize];
        if info.any_active || info.attr_nonplain || keeps_attr(info) {
            active_idxs.push((idx, h));
        } else if !info.inert_raw_mods.is_empty() || info.is_notable || info.is_mastery {
            inert_idxs.push(idx);
        }
    }
    let (key, edit) = build_plain_key_edit(table, alloc, &non_plain, &active_idxs);
    let (full_non_plain, full_idxs) = if inert_idxs.is_empty() { (Vec::new(), Vec::new()) } else { (non_plain, idxs) };
    ClassifiedOverlay::Single { channel: SweepChannel::Both, key, edit, stripped_idxs: inert_idxs, full_non_plain, full_idxs }
}

/// Power Report for several selectors. Every overlay a target needs (the node alone, each path
/// prefix, the whole path) is deduplicated by its active mod-delta signature (inert overlays need
/// zero evaluations; equivalent plain overlays share one evaluation in parallel).
// @spec CAP-09#7.4, CAP-09#8
pub fn power_report_multi(eng: &Engine<'_>, snap: &BaseSnapshot, spec: &SweepSpec<'_>, stats: &[String]) -> Result<Vec<SweepResult>, Diagnostic> {
    let t0 = clock_start();
    let threads = thread_count(spec.threads);
    let plan = stat_plan(snap, stats, spec.fulldps)?;
    let set = select_candidates_for_report(snap, &SweepSpec { allocated: spec.allocated || spec.ids.is_some(), ..spec.clone() })?;
    let no_ctl = super::SweepControl::default();
    let targets: Vec<PathTarget> = set.rows.iter().map(|c| path_target(snap, c)).collect();

    // Every node set each target needs: (alloc, add_mode, sorted ids), stored in a single flat
    // `ids_arena` and deduplicated via hash-bucketed exact slice matching (zero per-set `Vec<u32>`
    // heap allocations; deterministic first-seen order).
    let g = &main_tree(snap).ctx.graph;
    let mut touched = vec![false; g.len()];
    let mut ids_arena: Vec<u32> = Vec::with_capacity(set.rows.len() * 24);
    let mut sets: Vec<(bool, u8, u32, u32)> = Vec::with_capacity(set.rows.len() * 4);
    let mut next_in_bucket: Vec<u32> = Vec::with_capacity(set.rows.len() * 4);
    let mut bucket_head: FxHashMap<u64, u32> = FxHashMap::with_capacity_and_hasher(set.rows.len() * 6, Default::default());
    let mut target_solo: Vec<usize> = Vec::with_capacity(set.rows.len());
    let mut target_whole: Vec<usize> = Vec::with_capacity(set.rows.len());
    let mut target_steps: Vec<usize> = Vec::with_capacity(if spec.path_steps { set.rows.len() * 6 } else { 0 });
    let mut target_step_range: Vec<(usize, usize)> = Vec::with_capacity(set.rows.len());
    let mut scratch: Vec<u32> = Vec::new();
    let mut intern = |alloc: bool, add_mode: u8, ids: &[u32], scratch: &mut Vec<u32>| -> usize {
        scratch.clear();
        scratch.extend_from_slice(ids);
        if scratch.len() > 1 {
            scratch.sort_unstable();
        }
        const K: u64 = 0x517cc1b727220a95;
        let mut h = ((alloc as u64) << 8) ^ (add_mode as u64) ^ ((scratch.len() as u64) << 16);
        for &id in scratch.iter() {
            h = (h.rotate_left(5) ^ (id as u64)).wrapping_mul(K);
        }
        if let Some(&head) = bucket_head.get(&h) {
            let mut cur = head;
            while cur != u32::MAX {
                let (a, m, lo, hi) = sets[cur as usize];
                if a == alloc && m == add_mode && &ids_arena[lo as usize..hi as usize] == scratch.as_slice() {
                    return cur as usize;
                }
                cur = next_in_bucket[cur as usize];
            }
        }
        let idx = sets.len();
        let lo = ids_arena.len() as u32;
        ids_arena.extend_from_slice(scratch);
        let hi = ids_arena.len() as u32;
        sets.push((alloc, add_mode, lo, hi));
        let prev = bucket_head.insert(h, idx as u32).unwrap_or(u32::MAX);
        next_in_bucket.push(prev);
        idx
    };
    for (c, t) in set.rows.iter().zip(&targets) {
        if let Some(gi) = g.index(c.id) {
            touched[gi as usize] = true;
        }
        for &h in &t.order {
            if let Some(gi) = g.index(h) {
                touched[gi as usize] = true;
            }
        }
        let solo = intern(c.alloc, c.add_mode, &[c.id], &mut scratch);
        let whole = if t.order.len() == 1 && t.order[0] == c.id {
            solo
        } else {
            intern(c.alloc, c.add_mode, &t.order, &mut scratch)
        };
        target_solo.push(solo);
        target_whole.push(whole);
        let start = target_steps.len();
        if spec.path_steps {
            for k in 1..=t.order.len() {
                let si = if k == t.order.len() {
                    whole
                } else if k == 1 && t.order[0] == c.id {
                    solo
                } else {
                    intern(c.alloc, c.add_mode, &t.order[..k], &mut scratch)
                };
                target_steps.push(si);
            }
        }
        target_step_range.push((start, target_steps.len()));
    }
    drop(bucket_head);
    drop(next_in_bucket);

    // Two-level trace-verified active-only + factored `offence/defence` deduplication:
    // 1. For `offence/defence` sweeps, only `target_solo` rows read `.defence`; multi-node
    //    `target_whole` / `target_steps` overlays only read `.value` (`offence`), so defence-only
    //    nodes can be stripped from them and dynamically verified against `ReadTrace`.
    // 2. Evaluate each unique `(channel, key)` once inside `ReadTrace::scope` when it has
    //    followers with stripped nodes.
    // 3. Verify dynamically that each follower's stripped nodes cannot affect the executed trace;
    //    any rare branch-opening or cross-coupled follower runs a fallback `SweepChannel::Both`
    //    evaluation over its full overlay for 100% bit-exact results.
    let offdef_factor = plan.is_offdef_only() && !plan.req().need_ehp && !snap.uses_ws2;
    let mut set_needs_def = vec![false; sets.len()];
    if offdef_factor {
        for &solo_si in &target_solo {
            set_needs_def[solo_si] = true;
        }
    }
    let traces = plan_traces(snap, plan.req(), plan.is_offdef_only());
    let merged_trace: std::borrow::Cow<'_, ReadTrace> = if traces.len() == 1 {
        std::borrow::Cow::Borrowed(traces[0])
    } else {
        let mut union = ReadTrace::default();
        for tr in &traces {
            union.merge(tr);
        }
        std::borrow::Cow::Owned(union)
    };
    let attr_guard = if plan.is_offdef_only() && !plan.req().need_ehp {
        snap.main_pass1_offdef_attr_guard.as_ref()
    } else if plan.is_fulldps_only() {
        snap.fulldps.as_ref().and_then(|f| f.skills_guard.as_ref())
    } else {
        snap.main_pass1.attr_guard.as_ref()
    };
    let plain_table = if !snap.uses_ws2 { precompute_plain_nodes(snap, eng.cat, &merged_trace, offdef_factor, attr_guard, &touched, threads) } else { Vec::new() };
    let classified: Vec<ClassifiedOverlay> = if threads > 1 && sets.len() > 256 {
        par_run_chunked(sets.len(), threads, 64, &no_ctl, |si| {
            let (alloc, add_mode, lo, hi) = sets[si];
            classify_overlay(snap, &plain_table, attr_guard, offdef_factor, set_needs_def[si], alloc, add_mode, &ids_arena[lo as usize..hi as usize])
        })
        .into_iter()
        .map(|x| x.expect("uncancelled"))
        .collect()
    } else {
        sets.iter()
            .enumerate()
            .map(|(si, &(alloc, add_mode, lo, hi))| {
                classify_overlay(snap, &plain_table, attr_guard, offdef_factor, set_needs_def[si], alloc, add_mode, &ids_arena[lo as usize..hi as usize])
            })
            .collect()
    };

    #[derive(Clone, Copy)]
    enum SetBinding {
        Inert,
        Single(usize),
        Factored { off: usize, def: usize },
    }
    struct Follower {
        si: usize,
        slot: usize,
        channel: SweepChannel,
        alloc: bool,
        stripped: Vec<u32>,
        full_non_plain: Vec<u32>,
        full_idxs: Vec<(u32, u32)>,
    }

    let mut key_to_work: FxHashMap<(SweepChannel, DedupKey), usize> = FxHashMap::with_capacity_and_hasher(sets.len() / 2, Default::default());
    let mut work: Vec<(SweepChannel, bool, TreeEdit, bool, bool)> = Vec::new();
    let mut set_binding: Vec<SetBinding> = Vec::with_capacity(sets.len());
    let mut followers: Vec<Follower> = Vec::new();
    for (si, cl) in classified.into_iter().enumerate() {
        let alloc = sets[si].0;
        match cl {
            ClassifiedOverlay::Inert => {
                set_binding.push(SetBinding::Inert);
            }
            ClassifiedOverlay::Single { channel, key, edit, stripped_idxs, full_non_plain, full_idxs } => {
                let is_raw = match &key {
                    DedupKey::Raw { .. } => true,
                    DedupKey::PlainActive { non_plain_ids, .. } => !non_plain_ids.is_empty(),
                };
                let has_stripped = !stripped_idxs.is_empty();
                let slot = if !has_stripped && channel != SweepChannel::Both {
                    if let Some(&both_slot) = key_to_work.get(&(SweepChannel::Both, key.clone())) {
                        both_slot
                    } else {
                        *key_to_work.entry((channel, key)).or_insert_with(|| {
                            let id = work.len();
                            work.push((channel, alloc, edit, false, is_raw));
                            id
                        })
                    }
                } else {
                    *key_to_work.entry((channel, key)).or_insert_with(|| {
                        let id = work.len();
                        work.push((channel, alloc, edit, false, is_raw));
                        id
                    })
                };
                if has_stripped {
                    work[slot].3 = true;
                    followers.push(Follower { si, slot, channel, alloc, stripped: stripped_idxs, full_non_plain, full_idxs });
                }
                set_binding.push(SetBinding::Single(slot));
            }
            ClassifiedOverlay::Factored(f) => {
                let FactoredOverlay { off_key, off_edit, off_stripped, def_key, def_edit, def_stripped, full_non_plain, full_idxs } = *f;
                let is_raw = !full_non_plain.is_empty();
                let off_slot = *key_to_work.entry((SweepChannel::OffenceOnly, off_key)).or_insert_with(|| {
                    let id = work.len();
                    work.push((SweepChannel::OffenceOnly, alloc, off_edit, false, is_raw));
                    id
                });
                let def_slot = *key_to_work.entry((SweepChannel::DefenceOnly, def_key)).or_insert_with(|| {
                    let id = work.len();
                    work.push((SweepChannel::DefenceOnly, alloc, def_edit, false, is_raw));
                    id
                });
                if !off_stripped.is_empty() {
                    work[off_slot].3 = true;
                    followers.push(Follower { si, slot: off_slot, channel: SweepChannel::OffenceOnly, alloc, stripped: off_stripped, full_non_plain: full_non_plain.clone(), full_idxs: full_idxs.clone() });
                }
                if !def_stripped.is_empty() {
                    work[def_slot].3 = true;
                    followers.push(Follower { si, slot: def_slot, channel: SweepChannel::DefenceOnly, alloc, stripped: def_stripped, full_non_plain, full_idxs });
                }
                set_binding.push(SetBinding::Factored { off: off_slot, def: def_slot });
            }
        }
    }
    // Longest-Processing-Time-first execution order: schedule structural/Raw and large `alloc = true`
    // overlays before cheap 1-node `alloc = false` overlays to eliminate multi-thread straggler tails.
    let mut exec_order: Vec<usize> = (0..work.len()).collect();
    exec_order.sort_by_key(|&i| {
        let (_, alloc, ref edit, need_trace, is_raw) = work[i];
        let edit_len = edit.add.len() + edit.remove.len() + edit.add_mode.len();
        (std::cmp::Reverse(is_raw), std::cmp::Reverse(alloc), std::cmp::Reverse(need_trace), std::cmp::Reverse(edit_len), i)
    });

    let ordered_results = par_run(exec_order.len(), threads, &spec.control, |pos| {
        let i = exec_order[pos];
        let (channel, alloc, edit, need_trace, _) = &work[i];
        if *need_trace {
            let (m, tr) = ReadTrace::scope(|| plan.measure_channel(eng, snap, edit, *alloc, *channel));
            (i, m, Some(tr))
        } else {
            (i, plan.measure_channel(eng, snap, edit, *alloc, *channel), None)
        }
    });
    let mut slots: Vec<Option<Vec<Measure>>> = vec![None; work.len()];
    let mut work_traces: Vec<Option<ReadTrace>> = vec![None; work.len()];
    for (i, m, tr) in ordered_results.into_iter().flatten() {
        slots[i] = Some(m);
        work_traces[i] = tr;
    }

    // Verify stripped nodes against each representative key's dynamic ReadTrace; schedule full-overlay
    // `SweepChannel::Both` fallback only for rare branch-opening or cross-coupled overlays.
    const DEFENCE_ACTOR_STATS: [&str; 20] = [
        "Life",
        "LifeUnreserved",
        "EnergyShield",
        "MaximumEnergyShield",
        "EnergyShieldRecoveryCap",
        "Armour",
        "Evasion",
        "Ward",
        "LifeRegen",
        "EnergyShieldRegen",
        "Mana",
        "Spirit",
        "ActionSpeedMod",
        "Str",
        "Dex",
        "Int",
        "LowestAttribute",
        "TotalAttr",
        "Devotion",
        "Tribute",
    ];
    const DEFENCE_ACTOR_CONDS: [&str; 6] = [
        "LowLife",
        "FullLife",
        "LowEnergyShield",
        "FullEnergyShield",
        "LowMana",
        "LowSpirit",
    ];
    let mut fallback_work: Vec<(bool, TreeEdit)> = Vec::new();
    let mut fallback_map: FxHashMap<DedupKey, usize> = FxHashMap::default();
    let mut fallback_sets: Vec<(usize, usize)> = Vec::new();
    let mut already_fb: Vec<bool> = vec![false; sets.len()];
    if !followers.is_empty() {
        let notable_mod = Mod::num("Multiplier:AllocatedNotable", ModKind::Base, 1.0);
        let mastery_mod = Mod::num("Multiplier:AllocatedMastery", ModKind::Base, 1.0);
        let eq_read = &snap.sets[0].equipment_read;
        let fulldps_off_only = plan.is_fulldps_only() && snap.fulldps.as_ref().is_some_and(|f| f.all_fast_verified);
        let p1_read = if plan.is_offdef_only() && !plan.req().need_ehp {
            &snap.main_pass1_offdef_read
        } else if fulldps_off_only {
            &snap.fulldps.as_ref().expect("fulldps").skills_read
        } else {
            &snap.main_pass1.read
        };
        let poff_base = &snap.main_offdef_poff_read;
        let minion_base = &snap.main_offdef_minion_read;
        for f in followers {
            if already_fb[f.si] {
                continue;
            }
            let Some(tr) = work_traces[f.slot].as_ref() else { continue };
            let off_read_def_state = if f.channel == SweepChannel::OffenceOnly {
                tr.queried_all
                    || DEFENCE_ACTOR_STATS
                        .iter()
                        .any(|s| tr.actor_stats.contains(*s) && !poff_base.actor_stats.contains(*s) && !minion_base.actor_stats.contains(*s))
                    || DEFENCE_ACTOR_CONDS.iter().any(|c| {
                        tr.actor_conditions.contains(*c)
                            && !poff_base.actor_conditions.contains(*c)
                            && !minion_base.actor_conditions.contains(*c)
                            && !p1_read.actor_conditions.contains(*c)
                    })
            } else if fulldps_off_only {
                tr.queried_all
                    || DEFENCE_ACTOR_STATS.iter().any(|s| tr.actor_stats.contains(*s) && !merged_trace.actor_stats.contains(*s))
                    || DEFENCE_ACTOR_CONDS.iter().any(|c| tr.actor_conditions.contains(*c) && !merged_trace.actor_conditions.contains(*c))
            } else {
                false
            };
            let affected = f.stripped.iter().any(|&idx| {
                let info = &plain_table[idx as usize];
                (off_read_def_state
                    && (fulldps_off_only
                        || info.affects_def
                        || info.attr_flat != [0.0; 3]
                        || info.inert_raw_mods.iter().any(|m| matches!(m.name.as_str(), "Str" | "Dex" | "Int" | "AllAttributes" | "Attributes"))))
                    || tr.any_can_affect(&info.inert_raw_mods)
                    || eq_read.any_can_affect(&info.inert_raw_mods)
                    || p1_read.any_can_affect(&info.inert_raw_mods)
                    || (info.is_notable && tr.mod_can_affect(&notable_mod))
                    || (info.is_mastery && tr.mod_can_affect(&mastery_mod))
            });
            if affected {
                already_fb[f.si] = true;
                let (full_key, full_edit) = build_plain_key_edit(&plain_table, f.alloc, &f.full_non_plain, &f.full_idxs);
                let fb_slot = *fallback_map.entry(full_key).or_insert_with(|| {
                    let id = fallback_work.len();
                    fallback_work.push((f.alloc, full_edit));
                    id
                });
                fallback_sets.push((f.si, fb_slot));
            }
        }
    }
    let fb_offset = slots.len();
    if !fallback_work.is_empty() {
        let fb_threads = if fallback_work.len() <= 16 { 1 } else { threads };
        let fb_slots = par_run(fallback_work.len(), fb_threads, &spec.control, |i| {
            let (alloc, edit) = &fallback_work[i];
            plan.measure_channel(eng, snap, edit, *alloc, SweepChannel::Both)
        });
        slots.extend(fb_slots);
        for (si, fb_slot) in fallback_sets {
            set_binding[si] = SetBinding::Single(fb_offset + fb_slot);
        }
    }

    let evals = slots.iter().filter(|s| s.is_some()).count();
    let partial = evals < slots.len();
    let zero_add = plan.zero_measures(false);
    let zero_rem = plan.zero_measures(true);
    let get_si = |alloc: bool, si: usize, stat_idx: usize| -> Option<Measure> {
        match set_binding[si] {
            SetBinding::Inert => Some(if alloc { zero_rem[stat_idx] } else { zero_add[stat_idx] }),
            SetBinding::Single(w) => slots[w].as_deref().map(|v| v[stat_idx]),
            SetBinding::Factored { off, def } => {
                let om = slots[off].as_deref()?[stat_idx];
                let dm = slots[def].as_deref()?[stat_idx];
                Some(Measure { value: om.value, defence: dm.defence })
            }
        }
    };
    let names: FxHashMap<u32, String> = {
        let t = main_tree(snap);
        let mut map = FxHashMap::with_capacity_and_hasher(set.rows.len() * 2, Default::default());
        for (gi, &used) in touched.iter().enumerate() {
            if used {
                let idx = gi as u32;
                map.insert(g.hash(idx), t.name(idx).to_string());
            }
        }
        map
    };
    let ms = clock_elapsed_ms(t0);
    let mut out = Vec::new();
    for (si, name) in stats.iter().enumerate() {
        let mut rows = Vec::new();
        for (ti, (c, t)) in set.rows.iter().zip(&targets).enumerate() {
            let (Some(v), Some(pv)) = (get_si(c.alloc, target_solo[ti], si), get_si(c.alloc, target_whole[ti], si)) else { continue };
            let mut row = base_row(c);
            row.value = Some(v.value);
            row.path_value = Some(Some(pv.value));
            row.per_point = Some(pv.value / t.order.len().max(1) as f64);
            if let Some(d) = v.defence {
                row.offence = Some(Some(v.value));
                row.defence = Some(Some(d));
            }
            let mut path_sorted = t.order.clone();
            if path_sorted.len() > 1 {
                path_sorted.sort_unstable();
            }
            row.path = Some(path_sorted);
            if spec.path_steps {
                let (s_lo, s_hi) = target_step_range[ti];
                let mut steps = Vec::with_capacity(s_hi - s_lo);
                let mut prev = 0.0;
                let mut complete = true;
                for (k_idx, &step_set_idx) in target_steps[s_lo..s_hi].iter().enumerate() {
                    let Some(m) = get_si(c.alloc, step_set_idx, si) else {
                        complete = false;
                        break;
                    };
                    let cum = m.value;
                    let h = t.order[k_idx];
                    steps.push(PowerReportPathStep { id: h, name: names.get(&h).cloned(), value: Some(cum - prev), cumulative: Some(cum), dist: Some((k_idx + 1) as u32) });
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
            diagnostics: if partial { vec![cancelled(evals, work.len())] } else { Vec::new() },
        });
    }
    Ok(out)
}
