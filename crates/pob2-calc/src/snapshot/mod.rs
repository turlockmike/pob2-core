//! Immutable base snapshot for fast what-if tree evaluation (CAP-09 §6.2).
//!
//! [`BaseSnapshot::build`] evaluates a build once inside [`ReadTrace::scope`]s (each Full DPS
//! pass wholly on one worker thread, traces being thread-local; wasm32 runs sequentially): the per-weapon-set equipment setup, pass 1 and pass 2 of the main
//! Phase 2 evaluation (with and without EHP), the Full DPS skill list and pass 1 / pass 2 of every
//! Full DPS pass each keep the exact set of ModDB reads they made. A tree edit ([`TreeEdit`]:
//! PoB's `override.addNodes` / `removeNodes`, attribute switches, granted passives) changes the
//! engine's inputs only through the per-weapon-set [`TreeInput`]; the snapshot diffs the edited
//! tree input against the base one (a single plain node is diffed straight from its isolated mod
//! list, without rebuilding the tree) and:
//!
//! - when every changed tree mod is provably inert for a stage ([`ReadTrace::mod_can_affect`] is
//!   `false` for all of them) and no structural tree fact that stage reads outside the ModDB
//!   changed, the stage's base result is reused as is — it is bit-identical by the trace's
//!   soundness theorem;
//! - otherwise the stage is re-run over the edited tree input, reusing the cached config, parsed
//!   items, equipment (when its own reads are inert) and pass-1 output (when pass 1's reads are
//!   inert), so the computed outputs always equal a fresh evaluation bit for bit.
//!
//! Every stage's trace includes the reads of the equipment setup it consumed (item flags such as
//! `GiantsBlood` / `CanUseBonded` come from tree mods), so an edit that changes equipment is never
//! wrongly skipped.
//!
//! The snapshot is `Send + Sync` and read-only after build (no locks on the hot path); results
//! are `Arc`-shared so a reused stage costs a pointer copy.

mod delta;
mod evaluate;
mod fulldps;
mod tree_diff;

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_data::{Diagnostic, Pack};
use pob2_model::{Attribute, BuildDoc};
use pob2_mods::{Mod, ModKind, ModParser, ModValue, ReadEntry, ReadTrace};
use pob2_tree::{EffectiveTree, NodeType};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state_parsed, parse_build_items, EquipmentOptions, EquipmentState, ParsedItemTable};
use crate::fulldps::{finish_pass, merge_passes, pass_options, selected, selected_doc, skill_list_weapon_set, FullDpsOptions, FullDpsResult, FullDpsSelection, FullDpsSkill, FullDpsTotals, Pass, DOT_DPS_CAP};
use crate::gem::SkillCatalog;
use crate::perform::{build_init_env_cache, build_plain_jewel_init_cache, InitEnvCache, MainSkillFacts, OffDefPlan, Output, PlainJewelInitCache};
use crate::phase1::{node_input, tree_input, BuildOptions, TreeData};
use crate::phase2::{analyze_fulldps_group, build_fulldps_group_env, build_fulldps_p1_overlay_p2, build_sweep_p2_cache_for_level, eval_fulldps_pass_on_env, eval_weapon_set, run_pass1, run_pass1_cached, run_pass1_effects_only, run_pass1_forced_attrs, run_pass1_shared, run_pass1_shared_cached, run_pass1_shared_traced_full, run_pass1_shared_traced_overlay, run_pass1_traced, run_pass1_traced_pools, run_pass1_traced_pools_out, run_pass2_offdef_traced, run_pass2_sweep, run_pass2_with_pass1, run_phase2, CachedPass1StageA, FullDpsGroupEnvOpts, FullDpsGroupMember, FullDpsP1OverlayP2, FullDpsPassFast, FullDpsPerformGroup, OffDefAnalysis, Pass1AttrGuard, Pass1Output, Pass2Skills, Phase2Evaluation, Phase2Options, SharedPass1, SweepOutputs, SweepPass2Cache, SweepRunOpts};
use crate::tree::{NodeInput, NodeKind, TreeInput};

use delta::DeltaCtx;

/// Node id of "Necromantic Talisman", read by name/id in the equipment setup.
const NECROMANTIC_TALISMAN: u32 = 39935;

/// Mods whose change reaches beyond the node carrying them (other nodes' lists, socketed jewels).
const NON_LOCAL_MODS: [&str; 3] = ["SmallPassiveSkillEffect", "SocketedJewelEffect", "JewelEffect"];

/// A what-if edit of the active passive set (node hashes), applied without pathing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeEdit {
    /// `override.addNodes`: activated as-is (mode 0), never pruned.
    pub add: Vec<u32>,
    /// `override.addNodes` bound to a weapon set: `(node hash, alloc mode)` with mode 1 = Weapon
    /// Set I, 2 = Weapon Set II (mode 0 entries behave exactly like [`Self::add`]).
    pub add_mode: Vec<(u32, u8)>,
    /// `override.removeNodes`.
    pub remove: Vec<u32>,
    /// Attribute switches (`SwitchAttributeNode`).
    pub attr: Vec<(u32, Attribute)>,
    /// Item-granted passives (anoint / `Allocates X` previews).
    pub grant: Vec<u32>,
}

impl TreeEdit {
    /// `true` when the edit changes nothing.
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.add_mode.is_empty() && self.remove.is_empty() && self.attr.is_empty() && self.grant.is_empty()
    }

    /// The what-if copy of `tree` ([`EffectiveTree::with_edited_nodes_modes`]): removals run first
    /// (clearing any prior mode), then `add` (mode 0) and `add_mode` (weapon-set bound modes).
    pub fn apply(&self, parser: &ModParser, tree: &EffectiveTree) -> EffectiveTree {
        tree.with_edited_nodes_modes(parser, &self.add, &self.add_mode, &self.remove, &self.attr, &self.grant)
    }
}

/// Fresh [`crate::phase2::evaluate_build_phase2`] over the what-if tree of `edit` (the reference
/// the snapshot's fast path must equal bit for bit).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_build_phase2_edited(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, edit: &TreeEdit) -> Phase2Evaluation {
    run_phase2(pack, game, parser, tree, cat, doc, opts, None, Some(edit))
}

/// Fresh [`crate::fulldps::evaluate_full_dps`] over the what-if tree of `edit` (sequential).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_full_dps_edited(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &FullDpsOptions, edit: &TreeEdit) -> FullDpsResult {
    crate::fulldps::evaluate_full_dps_reference(pack, game, parser, tree, cat, doc, opts, Some(edit))
}

/// Precomputed diff info for an allocated non-radius socketed jewel whose removal only disables
/// its `Jewel <hash>` equipment slot (and any unique unallocated `GrantedPassive` it supplies),
/// without changing any other tree node's mod list.
#[derive(Debug, Clone)]
pub(crate) struct PlainJewelInfo {
    /// Exact ModDB delta caused by removing this socketed jewel (coerced item mods, with any
    /// untagged unique `GrantedPassive` expanded into its resolved passive node's mods).
    pub(crate) diff_mods: Vec<Mod>,
    /// Exact slice range of this jewel's mods inside `SetSnapshot::equipment.item_mods` (for
    /// fast plain-jewel stripping without re-running `equipment_state_parsed`).
    pub(crate) item_mod_range: Option<std::ops::Range<usize>>,
}

/// Cached Pass-1 output and Pass-2 COW caches for one distinct granted-skill level tuple
/// (`Vec<(group, level)>`), built deterministically on base inputs when an overlay crosses
/// `Pass1AttrGuard` without affecting any other Pass-1 read.
#[derive(Debug)]
pub(crate) struct AttrLevelEntry {
    pub pass1: Pass1Output,
    pub forced_attrs: [f64; 3],
    pub hits: std::sync::atomic::AtomicU32,
    pub p2_lazy: std::sync::OnceLock<Option<P1OverlayP2>>,
}

/// Lazily-built Pass-2 cache for a repeatedly-hit `!same_as_base` [`P1OverlayEntry`].
#[derive(Debug)]
pub(crate) struct P1OverlayP2 {
    pub p2_cache: SweepPass2Cache,
    pub base_offence: Output,
    pub base_minion: Option<Output>,
    pub base_poff_differs: bool,
    /// Exact read trace guarding reuse of `base_minion` for overlays sharing this `P1OverlayEntry`.
    pub minion_read: ReadTrace,
}

/// Cached Pass-1 output and dynamic Pass-1 read trace/guard for one distinct Pass-1-relevant
/// plain node/jewel subset (`p1_overlay_cache`), built deterministically on `base + p1_subset`
/// so repeated path prefixes touching the same `GemProperty`/`CurseEffect`/`Magnitude`/
/// `EnemyModifier` node or jewel share one Pass-1 evaluation.
#[derive(Debug)]
pub(crate) struct P1OverlayEntry {
    pub pass1: Pass1Output,
    pub p1_trace: ReadTrace,
    pub p1_guard: Option<Pass1AttrGuard>,
    pub forced_attrs: Option<[f64; 3]>,
    pub same_as_base: bool,
    pub hits: std::sync::atomic::AtomicU32,
    pub p2_lazy: std::sync::OnceLock<Option<P1OverlayP2>>,
}

/// Base inputs of one weapon set.
#[derive(Debug, Clone)]
pub struct SetSnapshot {
    pub weapon_set: u8,
    pub effective: EffectiveTree,
    pub tree_input: TreeInput,
    pub equipment: Arc<EquipmentState>,
    /// Reads the equipment setup made (tree flags such as `GiantsBlood`, `CanUseBonded`).
    pub equipment_read: ReadTrace,
    /// [`EffectiveTree::small_passive_inc`] of the base tree.
    pub inc_small: f64,
    /// Graph indices parallel to `tree_input.nodes` (strictly ascending) for `O(log N)` lookup.
    pub(crate) base_node_idx: Vec<u32>,
    /// Per-graph-node flag: `true` when covered by any active non-sinister radius jewel.
    pub(crate) in_radius_jewel: Vec<bool>,
    /// Allocated non-radius socketed jewels (keyed by socket node hash) that can be removed via
    /// the plain fast-diff path without rebuilding `EffectiveTree` or marking `structural`.
    pub(crate) plain_jewels: BTreeMap<u32, PlainJewelInfo>,
    /// Pre-built COW `ModDB` snapshots for fast [`crate::perform::init_env_cached`].
    pub(crate) init_cache: InitEnvCache,
    /// Lazy cache of [`PlainJewelInitCache`] keyed by sorted removed plain-jewel hashes
    /// (`OnceLock` per key ensures at most one thread builds each subset under concurrency).
    pub(crate) jewel_equip_cache: Arc<LazyCacheMap<Vec<u32>, PlainJewelInitCache>>,
}

/// A cached pass-1 output with the reads that produced it (equipment reads merged in).
#[derive(Debug, Clone)]
pub struct Pass1Snapshot {
    pub(crate) output: Pass1Output,
    pub read: ReadTrace,
    pub(crate) attr_guard: Option<Pass1AttrGuard>,
}

impl Pass1Snapshot {
    /// The env had a paired other-weapon-set env.
    pub fn has_paired_env(&self) -> bool {
        self.output.has_paired_env
    }
}

/// One cached Full DPS pass with the reads it made.
#[derive(Debug, Clone)]
pub struct PassSnapshot {
    pub skill: FullDpsSkill,
    pub pass: Pass,
    pub diagnostics: Vec<Diagnostic>,
    pub pass1: Pass1Snapshot,
    /// Reads of the whole pass (pass 1 + pass 2 + equipment).
    pub read: ReadTrace,
    /// Minimal offence-only traces and cached skills/minion state for fast Full DPS sweeps.
    pub(crate) fast: Option<FullDpsPassFast>,
}

/// Cached [`SharedPass1`] (plus trace, guard, and lazy per-group/per-pass Pass-2 caches built on
/// the 2nd hit) for a repeated Full DPS Pass-1 overlay or granted-skill attribute level tuple.
#[derive(Debug)]
pub(crate) struct FullDpsP1Entry {
    pub p1_key: Vec<(bool, u32)>,
    pub shared: SharedPass1,
    pub p1_trace: ReadTrace,
    pub p1_guard: Option<Pass1AttrGuard>,
    pub same_as_base: bool,
    pub skills_same: bool,
    pub forced_attrs: Option<[f64; 3]>,
    pub hits: std::sync::atomic::AtomicU32,
    pub p2_lazy: std::sync::OnceLock<Option<FullDpsP1OverlayP2>>,
}

/// The cached Full DPS evaluation.
#[derive(Debug)]
pub struct FullDpsSnapshot {
    pub options: FullDpsOptions,
    /// The BuildDoc as Full DPS sees it (selection applied).
    pub doc: BuildDoc,
    /// Weapon set of the initial env that lists the skills.
    pub weapon_set: u8,
    /// The skill-list env had a paired other-weapon-set env.
    pub paired_env: bool,
    pub skills: Vec<FullDpsSkill>,
    /// Reads of the initial env that produced the skill list.
    pub skills_read: ReadTrace,
    /// Attribute threshold guard for `skills_read` (granted skill levels).
    pub(crate) skills_guard: Option<Pass1AttrGuard>,
    /// Per-weapon-set cached `SharedPass1`, traces, guards, and Stage-A effect caches.
    pub(crate) shared_base: [Option<SharedPass1>; 2],
    pub(crate) shared_read: [ReadTrace; 2],
    pub(crate) shared_guard: [Option<Pass1AttrGuard>; 2],
    pub(crate) shared_def_needed: [bool; 2],
    pub(crate) shared_stage_a: [Option<CachedPass1StageA>; 2],
    pub(crate) shared_attr_cache: [Arc<LazyCacheMap<AttrLevelKey, FullDpsP1Entry>>; 2],
    pub(crate) shared_p1_overlay_cache: [Arc<LazyCacheMap<P1OverlayCacheKey, FullDpsP1Entry>>; 2],
    pub(crate) shared_p1_key_seen: [Arc<P1KeySeenSet>; 2],
    /// Shared `(weapon_set, main_skill)` post-perform groups for fast Full DPS sweeps.
    pub(crate) groups: Vec<FullDpsPerformGroup>,
    /// `true` when every pass in `passes` has a bit-exact verified [`FullDpsPassFast`].
    pub(crate) all_fast_verified: bool,
    pub passes: Vec<PassSnapshot>,
    pub result: Arc<FullDpsResult>,
    pub dot_cap: f64,
}

/// Lazy concurrent cache mapping a sorted key `K` to an `Arc<V>` built at most once.
type LazyCacheMap<K, V> = std::sync::RwLock<BTreeMap<K, Arc<std::sync::OnceLock<Arc<V>>>>>;
type AttrLevelKey = Vec<(usize, u32)>;
type P1Key = Vec<(bool, u32)>;
type P1KeySeenSet = std::sync::Mutex<BTreeMap<P1Key, ()>>;
type P1OverlayCacheKey = (P1Key, AttrLevelKey);
type RebuiltTreeSlot = RefCell<Option<(Vec<Diagnostic>, TreeInput)>>;

/// Which half of an `offence_defence` sweep evaluation is requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum SweepChannel {
    Both,
    OffenceOnly,
    DefenceOnly,
}

/// Immutable, `Arc`-shared base state of one build (CAP-09 §6.2).
#[derive(Debug)]
pub struct BaseSnapshot {
    pub doc: BuildDoc,
    pub opts: Phase2Options,
    pub fulldps_sel: FullDpsSelection,
    pub config: ConfigContext,
    /// `parse_build_items` of `doc`, shared by every equipment rebuild.
    pub parsed_items: Arc<ParsedItemTable>,
    /// Weapon sets I and II.
    pub sets: [SetSnapshot; 2],
    /// Weapon set of the main evaluation.
    pub weapon_set: u8,
    /// Some stage reads weapon set II inputs (main or pass set II, or a paired env); when
    /// `false` only set I is diffed.
    pub uses_ws2: bool,
    pub base_eval: Arc<Phase2Evaluation>,
    pub main_read: ReadTrace,
    pub main_no_ehp_eval: Arc<Phase2Evaluation>,
    pub main_no_ehp_read: ReadTrace,
    /// Selector-scoped `offence_defence` skip plan and minimal backward-dataflow read trace.
    pub(crate) main_offdef_plan: OffDefPlan,
    /// Tighter skip plan for [`SweepChannel::OffenceOnly`] (skips `defence_core` when unobserved).
    pub(crate) main_off_plan: OffDefPlan,
    pub main_offdef_read: ReadTrace,
    /// Pass-2-only `offence_defence` read trace (before merging `main_pass1_offdef_read`).
    pub(crate) main_offdef_p2_read: ReadTrace,
    /// Independent Pass-2 sub-traces for player defence, player offence, and minion offence in `offence_defence`.
    pub(crate) main_offdef_def_read: ReadTrace,
    pub(crate) main_offdef_poff_read: ReadTrace,
    pub(crate) main_offdef_minion_read: ReadTrace,
    /// Pass 1 read trace restricted to pools observed by `offence_defence` (e.g. omitting Spirit
    /// `ReservationEfficiency` when Spirit is unread).
    pub(crate) main_pass1_offdef_read: ReadTrace,
    /// Pass 1 attribute guard filtered to groups contributing to `offence_defence` Pass 1.
    pub(crate) main_pass1_offdef_attr_guard: Option<Pass1AttrGuard>,
    /// `true` when Pass-1 consumers observe any write of `perform_defence_tail` on the base build.
    pub(crate) main_pass1_needs_def_tail: bool,
    /// Cached Stage-A Pass-1 skills/buffs for fast effects-only Pass-1 recomputation.
    pub(crate) main_pass1_stage_a: Option<CachedPass1StageA>,
    /// Cached Pass-2 resolved skills, ailment writes, and base minion `ModDB` for sweep reuse.
    pub(crate) main_p2_cache: Option<SweepPass2Cache>,
    /// Merged equipment read trace across used weapon sets (reused when building `AttrLevelEntry`).
    pub(crate) eq_read: ReadTrace,
    /// Lazy, deterministic cache of `(group, granted_skill_level)` Pass-1/Pass-2 states for
    /// overlays that only cross `Pass1AttrGuard` (`OnceLock` per key prevents duplicate builds).
    pub(crate) attr_level_cache: LazyCacheMap<Vec<(usize, u32)>, AttrLevelEntry>,
    /// Seen-once filter for `p1_overlay_cache`: 1-hit Pass-1 keys run `run_pass1_cached` directly
    /// without paying for traced overlay cache construction; 2nd+ hits populate `p1_overlay_cache`.
    pub(crate) p1_key_seen: std::sync::Mutex<pob2_mods::db::FxHashMap<Vec<(bool, u32)>, ()>>,
    /// Lazy, deterministic cache of Pass-1/Pass-2 states keyed by `(p1_key, lv_key)` where `p1_key`
    /// is the sorted Pass-1-relevant plain `(is_insert, node_hash)` subset and `lv_key` is the
    /// optional granted-skill level tuple when remaining mods also cross `p1_guard`.
    pub(crate) p1_overlay_cache: LazyCacheMap<P1OverlayCacheKey, P1OverlayEntry>,
    /// Pass 1 of the main evaluation (shared by the EHP and no-EHP runs).
    pub main_pass1: Pass1Snapshot,
    pub fulldps: Option<FullDpsSnapshot>,
    /// Superset of the `GrantedPassive` names (lower-case) and their catalog node ids: a changed
    /// node among them changes `initEnv`'s granted-passive resolution.
    pub granted_names: BTreeSet<String>,
    pub granted_ids: BTreeSet<u32>,
    /// Socket node hashes that actually hold a socketed jewel (empty jewel sockets are plain).
    pub socketed_jewel_ids: BTreeSet<u32>,
    /// Distinct `(GemData, corrupted)` pairs present in the build's socket groups and equipment
    /// granted skills, used to prune non-matching `GemProperty` mods soundly.
    pub(crate) build_gems: Vec<(crate::gem::GemData, bool)>,
}

/// Which stages [`BaseSnapshot::evaluate_tree_delta_req`] answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeltaRequest {
    /// Evaluate the main Phase 2 stage (`false`: [`FastEvalResult::eval`] is `None`).
    pub need_main: bool,
    /// Main stage with EHP (`false`: the `skip_ehp` evaluation).
    pub need_ehp: bool,
    pub need_fulldps: bool,
}

/// Result of [`BaseSnapshot::evaluate_tree_delta_req`].
///
/// Guarantee: every computed output — `player`, `offence`, `main_skill`, `reservations`,
/// `minion.{output, offence, derived}` and `fulldps` — is bit-identical (`f64::to_bits`) to a
/// fresh [`evaluate_build_phase2_edited`] / [`evaluate_full_dps_edited`]. A reused stage is the
/// base `Arc`, so the raw ModDBs it carries (`MinionEvaluation::{parent_db, enemy_db, mod_db}`)
/// are the base build's, not the edited one's; callers that need the edited ModDBs themselves
/// call [`evaluate_build_phase2_edited`].
#[derive(Debug, Clone)]
pub struct FastEvalResult {
    pub eval: Option<Arc<Phase2Evaluation>>,
    pub fulldps: Option<Arc<FullDpsResult>>,
    /// The main evaluation was reused from the snapshot (edit provably inert for it), or not
    /// requested.
    pub main_reused: bool,
    /// Re-run stages (main or Full DPS pass) that reused their cached pass-1 output.
    pub pass1_reused: usize,
    /// Full DPS passes reused / total.
    pub passes_reused: usize,
    pub passes_total: usize,
}

impl FastEvalResult {
    /// `true` when nothing was re-evaluated.
    pub fn fully_reused(&self) -> bool {
        self.main_reused && self.passes_reused == self.passes_total
    }
}

/// What an edit changes in one weapon set's tree input.
#[derive(Debug, Default)]
pub struct TreeDiff {
    /// Every tree mod that differs (old and new versions, keystone mods included).
    pub mods: Vec<Mod>,
    /// A tree fact read outside the ModDB changed (keystone / socketed jewel / granted passive /
    /// socketed jewel effect / Necromantic Talisman): no stage may be reused.
    pub structural: bool,
    /// Changed node ids.
    pub nodes: BTreeSet<u32>,
    /// Set by the plain-node fast diff: the edited tree input is the base one with these nodes
    /// inserted / removed ([`NodePatch::apply`]), so no tree rebuild is needed.
    pub patch: Option<NodePatch>,
    /// Socket hashes of plain (non-radius) allocated jewels removed by this diff (so equipment
    /// is rebuilt without marking `structural = true`).
    pub(crate) removed_jewels: Vec<u32>,
    /// Base `tree_input.nodes` positions removed with `alloc_mode == 0` when `borrowed_mods` is
    /// set (avoids cloning `old.mods` and `pj.diff_mods` into `self.mods` during sweeps).
    pub(crate) removed_node_pos: Vec<usize>,
    /// `true` when `removed_node_pos`, `removed_jewels`, and `patch` inserts hold the zero-clone
    /// mod sources instead of copying them into `self.mods`.
    pub(crate) borrowed_mods: bool,
    /// Set by [`BaseSnapshot::tree_diff_full`]: the rebuilt diagnostics and [`TreeInput`],
    /// retained so [`DeltaCtx`] does not rebuild the effective tree a second time.
    pub(crate) rebuilt: Option<(Vec<Diagnostic>, TreeInput)>,
}

/// One node operation in a [`NodePatch::Batch`], ordered by base graph index.
#[derive(Debug, Clone, PartialEq)]
pub enum PatchOp {
    /// Insert `node` immediately before base position `pos`.
    Insert { pos: usize, node: NodeInput },
    /// Remove the node at base position `pos`.
    Remove { pos: usize },
}

/// Plain-node edits applied directly to a base [`TreeInput`] (`tree_input` lists the active
/// nodes in graph-index order).
#[derive(Debug, Clone, PartialEq)]
pub enum NodePatch {
    /// Insert one `node` at position `pos` of the base node list.
    Insert { pos: usize, node: NodeInput },
    /// Remove one node at position `pos` of the base node list.
    Remove { pos: usize },
    /// Apply multiple inserts / removals sorted by ascending `pos` (inserts sorted by graph index).
    Batch(Vec<PatchOp>),
}

impl NodePatch {
    /// The base tree input with this patch applied.
    pub fn apply(&self, base: &TreeInput) -> TreeInput {
        let mut nodes = match self {
            NodePatch::Insert { pos, node } => {
                let mut v = Vec::with_capacity(base.nodes.len() + 1);
                v.extend_from_slice(&base.nodes[..*pos]);
                v.push(node.clone());
                v.extend_from_slice(&base.nodes[*pos..]);
                v
            }
            NodePatch::Remove { pos } => {
                let mut v = Vec::with_capacity(base.nodes.len().saturating_sub(1));
                v.extend_from_slice(&base.nodes[..*pos]);
                v.extend_from_slice(&base.nodes[*pos + 1..]);
                v
            }
            NodePatch::Batch(ops) => {
                let mut v = Vec::with_capacity(base.nodes.len() + ops.len());
                let mut cur = 0usize;
                for op in ops {
                    match op {
                        PatchOp::Insert { pos, node } => {
                            if cur < *pos {
                                v.extend_from_slice(&base.nodes[cur..*pos]);
                                cur = *pos;
                            }
                            v.push(node.clone());
                        }
                        PatchOp::Remove { pos } => {
                            if cur < *pos {
                                v.extend_from_slice(&base.nodes[cur..*pos]);
                            }
                            cur = *pos + 1;
                        }
                    }
                }
                if cur < base.nodes.len() {
                    v.extend_from_slice(&base.nodes[cur..]);
                }
                v
            }
        };
        let _ = &mut nodes;
        TreeInput { tree_version: base.tree_version.clone(), nodes, jewel_mods: base.jewel_mods.clone(), socketed_jewel_effect: base.socketed_jewel_effect.clone(), passive_catalog: Arc::clone(&base.passive_catalog) }
    }
}

impl TreeDiff {
    /// `true` when the edited tree input equals the base one.
    pub fn is_empty(&self) -> bool {
        !self.structural && self.mods.is_empty() && self.nodes.is_empty() && self.removed_node_pos.is_empty() && self.removed_jewels.is_empty() && self.patch.is_none()
    }

    /// Short-circuit predicate over every mod touched by this diff (including zero-clone borrowed
    /// removed nodes, removed plain jewels, and `alloc_mode == 0` inserted patch nodes).
    pub(crate) fn any_mod(&self, set: &SetSnapshot, mut f: impl FnMut(&Mod) -> bool) -> bool {
        if self.mods.iter().any(&mut f) {
            return true;
        }
        if !self.borrowed_mods {
            return false;
        }
        for &pos in &self.removed_node_pos {
            if let Some(old) = set.tree_input.nodes.get(pos) {
                if old.mods.iter().any(&mut f) {
                    return true;
                }
            }
        }
        for h in &self.removed_jewels {
            if let Some(pj) = set.plain_jewels.get(h) {
                if pj.diff_mods.iter().any(&mut f) {
                    return true;
                }
            }
        }
        match self.patch.as_ref() {
            Some(NodePatch::Insert { node, .. }) if node.alloc_mode == 0 => {
                if node.mods.iter().any(&mut f) {
                    return true;
                }
            }
            Some(NodePatch::Batch(ops)) => {
                for op in ops {
                    if let PatchOp::Insert { node, .. } = op {
                        if node.alloc_mode == 0 && node.mods.iter().any(&mut f) {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
        false
    }
}

/// Edited inputs of one weapon set for one delta call.
struct EditedSet<'s> {
    tree_diagnostics: Cow<'s, [Diagnostic]>,
    tree_input: Cow<'s, TreeInput>,
    equipment: Arc<EquipmentState>,
    /// Cached [`PlainJewelInitCache`] for a plain-jewel-stripped equipment subset (when applicable).
    jewel_init: Option<Arc<PlainJewelInitCache>>,
    /// `true` when `tree_input` borrows `&set.tree_input` (skipping `NodePatch::apply`) because
    /// `init_env_cached` will apply `diff.patch` directly via bucket-diff.
    tree_borrowed_for_patch: bool,
}

impl BaseSnapshot {
    /// Evaluate `doc` once and keep every stage with its read trace (every stage runs on one
    /// thread so its thread-local trace sees that stage's reads only; Full DPS passes run in
    /// parallel and are kept in pass index order).
    #[allow(clippy::too_many_arguments)]
    pub fn build(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, fulldps_sel: FullDpsSelection) -> Arc<BaseSnapshot> {
        let skip_legacy_quests = crate::phase1::doc_has_tree_quest_nodes(&tree.ctx.graph, doc);
        let config = ConfigContext::resolve_ex(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level, skip_legacy_quests);
        let parsed_items = Arc::new(parse_build_items(game, parser, doc));
        let rules = opts.build.perform.rules.unwrap_or_else(|| game.default_rules());
        let radius_scale = (rules.is_1_0() && !game.default_rules().is_1_0()).then_some(0.7);
        let quality_cap = rules.is_1_0().then_some(50.0);
        let mk = |ws: u8| {
            let (effective, tree_input) = crate::phase2::set_tree_for(pack, parser, tree, doc, &config, ws, None, radius_scale);
            let (equipment, equipment_read) = ReadTrace::scope(|| equipment_state_parsed(game, parser, doc, &parsed_items, &tree_input, &config, &EquipmentOptions { weapon_set: ws, quality_cap, ..Default::default() }));
            let inc_small = effective.small_passive_inc();
            let base_node_idx = tree_input.nodes.iter().map(|n| effective.ctx.graph.index(n.id).unwrap_or(u32::MAX)).collect();
            let in_radius_jewel = {
                let g = &effective.ctx.graph;
                let mut cov = vec![false; g.len()];
                for j in &effective.jewels {
                    if !j.active || (j.facts.funcs.is_empty() && j.facts.conquered_by.is_none() && j.facts.corrupted_inc_effect.is_empty()) {
                        continue;
                    }
                    if let Some(r) = j.facts.radius {
                        for &ni in g.in_radius_scaled(j.socket, r, effective.options.radius_scale).iter() {
                            if let Some(slot) = cov.get_mut(ni as usize) {
                                *slot = true;
                            }
                        }
                    }
                }
                cov
            };
            let plain_jewels = compute_plain_jewels(&effective, &tree_input, &equipment, &config);
            let init_cache = build_init_env_cache(game, doc, &tree_input, &config, &equipment, opts.build.perform.buff_mode, opts.build.perform.rules);
            let jewel_equip_cache = Arc::new(std::sync::RwLock::new(BTreeMap::new()));
            SetSnapshot { weapon_set: ws, effective, tree_input, equipment: Arc::new(equipment), equipment_read, inc_small, base_node_idx, in_radius_jewel, plain_jewels, init_cache, jewel_equip_cache }
        };
        let sets = [mk(1), mk(2)];
        let inputs = |ws: u8| {
            let s = &sets[usize::from(ws.clamp(1, 2) - 1)];
            (&s.tree_input, &*s.equipment)
        };

        // One stage over the base inputs: pass 1 and pass 2 traced separately.
        let stage = |doc: &BuildDoc, opts: &Phase2Options, pass1: Option<&Pass1Snapshot>| -> (Phase2Evaluation, Option<Pass1Snapshot>, ReadTrace, bool, Option<CachedPass1StageA>) {
            let ws = eval_weapon_set(doc, opts);
            let (tin, eq) = inputs(ws);
            let other = || inputs(3 - ws);
            let mut def_needed = true;
            let mut stage_a = None;
            let fresh = pass1.is_none().then(|| {
                let (output, read, attr_guard, dn, sa) = run_pass1_traced(pack, game, cat, doc, opts, &config, ws, tin, eq, &other);
                def_needed = dn;
                stage_a = sa;
                Pass1Snapshot { output, read, attr_guard }
            });
            let p1 = pass1.or(fresh.as_ref()).expect("pass 1");
            let diags = &sets[usize::from(ws - 1)].effective.diagnostics;
            let (eval, mut read) = ReadTrace::scope(|| run_pass2_with_pass1(game, cat, doc, opts, Cow::Borrowed(&config), ws, diags, tin, eq, Cow::Borrowed(&p1.output), None, Pass2Skills::Needed));
            read.merge(&p1.read);
            (eval, fresh, read, def_needed, stage_a)
        };

        let weapon_set = eval_weapon_set(doc, opts);
        let (base_eval, main_pass1, mut main_read, main_p1_def_needed, main_p1_stage_a) = stage(doc, opts, None);
        let mut main_pass1 = main_pass1.expect("main pass 1");
        let no_ehp = Phase2Options { build: BuildOptions { skip_ehp: true, ..opts.build.clone() }, ..opts.clone() };
        let (main_no_ehp_eval, _, mut main_no_ehp_read, _, _) = stage(doc, &no_ehp, Some(&main_pass1));

        // Selector-scoped `offence_defence` plan + minimal backward-dataflow read trace,
        // independent `poff`/`minion` sub-traces, and Pass-2 COW caches — verified bit-for-bit on
        // the base build.
        let (main_offdef_plan, main_off_plan, mut main_offdef_read, mut main_offdef_p2_read, mut main_offdef_def_read, mut main_offdef_poff_read, mut main_offdef_minion_read, mut main_pass1_offdef_read, main_pass1_offdef_attr_guard, main_pass1_needs_def_tail, mut main_pass1_stage_a, mut main_p2_cache) = {
            let (tin, eq) = inputs(weapon_set);
            let other = || inputs(3 - weapon_set);
            let OffDefAnalysis { plan, off_plan, mut read, def_read, poff_read, minion_read, mut p2_cache } = run_pass2_offdef_traced(game, cat, doc, &no_ehp, &config, weapon_set, tin, eq, &main_pass1.output);
            let p2_only_read = read.clone();
            let (p1_offdef, p1_offdef_guard, p1_def_needed, p1_stage_a) = if plan.skip_mana_pool || plan.skip_spirit_pool {
                run_pass1_traced_pools(pack, game, cat, doc, &no_ehp, &config, weapon_set, tin, eq, &other, [true, !plan.skip_mana_pool, !plan.skip_spirit_pool])
            } else {
                (main_pass1.read.clone(), main_pass1.attr_guard.clone(), main_p1_def_needed, main_p1_stage_a)
            };
            read.merge(&p1_offdef);
            let ws_idx = usize::from(weapon_set.clamp(1, 2) - 1);
            let attr_base = main_pass1.attr_guard.as_ref().map(|g| g.bounds.base);
            let has_minion = main_no_ehp_eval.minion.is_some();
            let verify = |plan: &OffDefPlan, cache: Option<&SweepPass2Cache>, use_fast_minion: bool, offence_only: bool| -> (bool, bool) {
                let run_check = |skip_perform: bool, skip_pre_def: bool, pure_add: Option<&[&NodeInput]>| -> (bool, bool) {
                    let ropts = SweepRunOpts {
                        skip_minion_defence: true,
                        plan,
                        attr_base,
                        run_poff: true,
                        run_minion: has_minion,
                        init_cache: Some(&sets[ws_idx].init_cache),
                        equip_reused: true,
                        jewel_init: None,
                        pure_add_nodes: pure_add,
                        node_patch: None,
                        skip_perform,
                        skip_pre_def,
                        run_wither: false,
                        run_exposure: false,
                        reuse_skills: cache.is_some(),
                        reuse_ailments: cache.is_some(),
                        use_fast_minion,
                        fast_minion_skip_pools: use_fast_minion,
                        fast_minion_skip_asm: use_fast_minion,
                        p2_cache: cache,
                        base_offence: &main_no_ehp_eval.offence.output,
                        base_minion: main_no_ehp_eval.minion.as_ref().map(|m| &m.output),
                    };
                    let check = run_pass2_sweep(game, cat, doc, &no_ehp, &config, weapon_set, tin, eq, Cow::Borrowed(&main_pass1.output), &ropts);
                    let eq_opt = |a: Option<f64>, b: Option<f64>| a.map(f64::to_bits) == b.map(f64::to_bits);
                    let keys_ok = if offence_only {
                        eq_opt(main_no_ehp_eval.output("CombinedDPS"), check.output("CombinedDPS"))
                    } else {
                        ["LifeUnreserved", "Life", "Armour", "EnergyShieldRecoveryCap", "EnergyShield", "Evasion", "LifeRegenRecovery", "EnergyShieldRegenRecovery", "CombinedDPS"]
                            .iter()
                            .all(|k| eq_opt(main_no_ehp_eval.output(k), check.output(k)))
                    };
                    let minion_ok = eq_opt(
                        main_no_ehp_eval.minion.as_ref().and_then(|m| m.output.get("CombinedDPS")),
                        check.minion_output("CombinedDPS"),
                    );
                    (keys_ok, minion_ok)
                };
                if cache.is_some() {
                    // Verify Fast Path A (post-perform COW), Fast Path B (EnvDelta full perform),
                    // and Fast Path C (PreDefDelta + defence core).
                    let (ka, ma) = run_check(true, false, Some(&[]));
                    let (kb, mb) = run_check(true, false, None);
                    let (kc, mc) = run_check(false, true, None);
                    (ka && kb && kc, ma && mb && mc)
                } else {
                    run_check(false, false, Some(&[]))
                }
            };
            let (mut keys_ok, mut minion_ok) = verify(&plan, Some(&p2_cache), p2_cache.minion_base.is_some(), false);
            if keys_ok && !minion_ok && p2_cache.minion_base.is_some() {
                p2_cache.minion_base = None;
                (keys_ok, minion_ok) = verify(&plan, Some(&p2_cache), false, false);
            }
            let off_plan = if off_plan.skip_defence_core {
                let (ok_o, ok_m) = verify(&off_plan, None, false, true);
                if ok_o && ok_m { off_plan } else { plan }
            } else {
                plan
            };
            if keys_ok && minion_ok {
                (plan, off_plan, read, p2_only_read, def_read, poff_read, minion_read, p1_offdef, p1_offdef_guard, p1_def_needed, p1_stage_a, Some(p2_cache))
            } else {
                let (k2, m2) = verify(&plan, None, false, false);
                if k2 && m2 {
                    (plan, off_plan, read, p2_only_read, def_read, poff_read, minion_read, p1_offdef, p1_offdef_guard, p1_def_needed, p1_stage_a, None)
                } else {
                    (OffDefPlan::NONE, OffDefPlan::NONE, main_no_ehp_read.clone(), main_no_ehp_read.clone(), main_no_ehp_read.clone(), main_no_ehp_read.clone(), main_no_ehp_read.clone(), main_pass1.read.clone(), main_pass1.attr_guard.clone(), true, None, None)
                }
            }
        };

        let mut fulldps = (fulldps_sel != FullDpsSelection::None).then(|| {
            let options = FullDpsOptions { build: opts.build.clone(), selection: fulldps_sel.clone(), threads: 1 };
            let fdoc = selected_doc(doc, &fulldps_sel).unwrap_or_else(|| doc.clone());
            let sl_ws = skill_list_weapon_set(&fdoc, &options.build);
            // Shared Pass 1 for `sl_ws` produces the exact same skill list as `full_dps_skill_list_inputs`
            // (asserted by `shared_pass1_mismatches`) with a minimal traced `ReadTrace` + `Pass1AttrGuard`.
            let sl_shared = {
                let (tin, eq) = inputs(sl_ws);
                let other = || inputs(3 - sl_ws);
                run_pass1_shared_traced_full(pack, game, cat, &fdoc, &options.build, &config, sl_ws, tin, eq, &other)
            };
            let paired_env = sl_shared.0.base().has_paired_env;
            let skills_read = sl_shared.1.clone();
            let skills_guard = sl_shared.2.clone();
            let skills: Vec<FullDpsSkill> = sl_shared.0.skills.iter().filter(|s| selected(s, &fulldps_sel)).cloned().collect();
            let pass_ws: Vec<u8> = skills.iter().map(|s| eval_weapon_set(&fdoc, &pass_options(&options.build, s))).collect();
            let other_ws = 3 - sl_ws;
            let other_shared = pass_ws.contains(&other_ws).then(|| {
                let (tin, eq) = inputs(other_ws);
                let other = || inputs(3 - other_ws);
                run_pass1_shared_traced_full(pack, game, cat, &fdoc, &options.build, &config, other_ws, tin, eq, &other)
            });
            let mut shared_opt = [None, None];
            shared_opt[usize::from(sl_ws - 1)] = Some(sl_shared);
            shared_opt[usize::from(other_ws - 1)] = other_shared;

            // Passes are independent (P7): each runs wholly on one worker (read traces are
            // thread-local) and the results are kept in pass index order.
            let mut passes: Vec<PassSnapshot> = par_ordered(&skills, |s| {
                let popts = pass_options(&options.build, s);
                let (sh, sh_read, sh_guard, _, _) = shared_opt[usize::from(eval_weapon_set(&fdoc, &popts) - 1)].as_ref().expect("shared pass 1");
                let projected = sh.for_skill(s.group, s.active_skill).map(|output| Pass1Snapshot { output, read: sh_read.clone(), attr_guard: sh_guard.clone() });
                let (eval, p1, mut read, _, _) = stage(&fdoc, &popts, projected.as_ref());
                let ((pass, diagnostics), fin_read) = ReadTrace::scope(|| finish_pass(cat, s, &eval));
                read.merge(&fin_read);
                let pass1 = p1.or(projected).expect("pass 1");
                PassSnapshot { skill: s.clone(), pass, diagnostics, pass1, read, fast: None }
            });
            let dot_cap = game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP);
            let rows: Vec<(Pass, Vec<Diagnostic>)> = passes.iter().map(|p| (p.pass.clone(), p.diagnostics.clone())).collect();
            let result = Arc::new(merge_passes(&rows, dot_cap));

            // Group passes by `(weapon_set, main_skill)` and build shared post-perform + minimal
            // offence-only caches once per group (verified bit-for-bit against `p.pass`).
            let mut group_keys: Vec<(u8, Option<MainSkillFacts>)> = Vec::new();
            let mut group_indices: Vec<Vec<usize>> = Vec::new();
            for (pi, p) in passes.iter().enumerate() {
                let ws = eval_weapon_set(&fdoc, &pass_options(&options.build, &p.skill));
                let key = (ws, p.pass1.output.popts.main_skill);
                if let Some(gi) = group_keys.iter().position(|k| *k == key) {
                    group_indices[gi].push(pi);
                } else {
                    group_keys.push(key);
                    group_indices.push(vec![pi]);
                }
            }
            let eq_read_full = {
                let mut er = sets[0].equipment_read.clone();
                if sl_ws == 2 || paired_env || shared_opt[1].is_some() {
                    er.merge(&sets[1].equipment_read);
                }
                er
            };
            let analyzed: Vec<(FullDpsPerformGroup, Vec<(usize, FullDpsPassFast)>)> = par_ordered(
                &(0..group_keys.len()).collect::<Vec<_>>(),
                |&gi| {
                    let (ws, _) = group_keys[gi];
                    let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                    let set_s = &sets[ws_idx];
                    let attr_b = shared_opt[ws_idx].as_ref().and_then(|s| s.2.as_ref().map(|g| g.bounds.base));
                    let mems: Vec<FullDpsGroupMember<'_>> = group_indices[gi]
                        .iter()
                        .map(|&pi| {
                            let p = &passes[pi];
                            FullDpsGroupMember {
                                skill: &p.skill,
                                popts: pass_options(&options.build, &p.skill),
                                pass1: &p.pass1.output,
                                base_pass: &p.pass,
                                p1_read: &p.pass1.read,
                            }
                        })
                        .collect();
                    let (grp, fasts) = analyze_fulldps_group(
                        game,
                        cat,
                        &fdoc,
                        &config,
                        ws,
                        gi,
                        &set_s.tree_input,
                        &set_s.equipment,
                        &set_s.init_cache,
                        &eq_read_full,
                        attr_b,
                        &mems,
                    );
                    let tagged = group_indices[gi].iter().copied().zip(fasts).collect();
                    (grp, tagged)
                },
            );
            let mut groups = Vec::with_capacity(analyzed.len());
            for (grp, tagged) in analyzed {
                groups.push(grp);
                for (pi, pf) in tagged {
                    passes[pi].fast = Some(pf);
                }
            }
            let all_fast_verified = !passes.is_empty() && passes.iter().all(|p| p.fast.as_ref().is_some_and(|pf| pf.verified));

            let mut shared_base: [Option<SharedPass1>; 2] = [None, None];
            let mut shared_read: [ReadTrace; 2] = [ReadTrace::default(), ReadTrace::default()];
            let mut shared_guard: [Option<Pass1AttrGuard>; 2] = [None, None];
            let mut shared_def_needed: [bool; 2] = [true, true];
            let mut shared_stage_a: [Option<CachedPass1StageA>; 2] = [None, None];
            for (i, slot) in shared_opt.into_iter().enumerate() {
                if let Some((sh, r, g, dn, sa)) = slot {
                    shared_base[i] = Some(sh);
                    shared_read[i] = r;
                    shared_guard[i] = g;
                    shared_def_needed[i] = dn;
                    shared_stage_a[i] = sa;
                }
            }
            FullDpsSnapshot {
                options,
                doc: fdoc,
                weapon_set: sl_ws,
                paired_env,
                skills,
                skills_read,
                skills_guard,
                shared_base,
                shared_read,
                shared_guard,
                shared_def_needed,
                shared_stage_a,
                shared_attr_cache: [Arc::new(std::sync::RwLock::new(BTreeMap::new())), Arc::new(std::sync::RwLock::new(BTreeMap::new()))],
                shared_p1_overlay_cache: [Arc::new(std::sync::RwLock::new(BTreeMap::new())), Arc::new(std::sync::RwLock::new(BTreeMap::new()))],
                shared_p1_key_seen: [Arc::new(std::sync::Mutex::new(BTreeMap::new())), Arc::new(std::sync::Mutex::new(BTreeMap::new()))],
                groups,
                all_fast_verified,
                passes,
                result,
                dot_cap,
            }
        });
        let fulldps_uses_ws2 = fulldps.as_ref().is_some_and(|f| f.weapon_set == 2 || f.paired_env || f.passes.iter().any(|p| eval_weapon_set(&f.doc, &pass_options(&f.options.build, &p.skill)) == 2 || p.pass1.has_paired_env()));
        let uses_ws2 = weapon_set == 2 || main_pass1.has_paired_env() || fulldps_uses_ws2;

        // Soundness: every stage consumed the cached equipment, so its reads are the stage's.
        let mut eq_read = sets[0].equipment_read.clone();
        if uses_ws2 {
            eq_read.merge(&sets[1].equipment_read);
        }
        for r in [&mut main_read, &mut main_no_ehp_read, &mut main_offdef_read, &mut main_offdef_p2_read, &mut main_offdef_def_read, &mut main_offdef_poff_read, &mut main_offdef_minion_read, &mut main_pass1_offdef_read, &mut main_pass1.read] {
            r.merge(&eq_read);
        }
        if let Some(sa) = main_pass1_stage_a.as_mut() {
            sa.read.merge(&eq_read);
        }
        if let Some(c) = main_p2_cache.as_mut() {
            c.pre_def_read.merge(&eq_read);
            c.perform_read.merge(&eq_read);
            c.off_perform_read.merge(&eq_read);
            c.skill_build_read.merge(&eq_read);
            c.ailments_read.merge(&eq_read);
            if let Some(mb) = c.minion_base.as_mut() {
                mb.extra_aura_read.merge(&eq_read);
            }
        }
        if let Some(f) = fulldps.as_mut() {
            f.skills_read.merge(&eq_read);
            for ws_i in 0..2 {
                f.shared_read[ws_i].merge(&eq_read);
                if let Some(sa) = f.shared_stage_a[ws_i].as_mut() {
                    sa.read.merge(&eq_read);
                }
            }
            for p in &mut f.passes {
                p.pass1.read.merge(&eq_read);
                p.read.merge(&eq_read);
                if let Some(pf) = p.fast.as_mut() {
                    pf.read.merge(&eq_read);
                    pf.p2_read.merge(&eq_read);
                }
            }
        }

        // `GrantedPassive` names from every non-tree source (raw values: a superset of what the
        // tag-evaluated `List` query returns); tree-sourced ones are covered by the read trace.
        let mut granted_names = BTreeSet::new();
        let non_tree = sets.iter().flat_map(|s| s.equipment.player_mods.iter().chain(s.equipment.item_mods.iter())).chain(config.player_mods.iter());
        for m in non_tree.filter(|m| m.name == "GrantedPassive") {
            if let ModValue::Str(s) = &m.value {
                granted_names.insert(s.trim().to_lowercase());
            }
        }
        let granted_ids = granted_names.iter().filter_map(|n| sets[0].tree_input.lookup_passive(n).map(|x| x.id)).collect();
        let mut socketed_jewel_ids: BTreeSet<u32> = doc.passives.jewel_sockets.iter().filter(|(_, &item)| item != 0).map(|(&node, _)| node).collect();
        for s in &sets {
            let g = &s.effective.ctx.graph;
            for j in &s.effective.jewels {
                socketed_jewel_ids.insert(g.hash(j.socket));
            }
        }

        let mut build_gems = crate::skills::build_gem_list(cat, doc, &sets[0].equipment, opts.main_socket_group);
        if uses_ws2 {
            for (gem, corr) in crate::skills::build_gem_list(cat, doc, &sets[1].equipment, opts.main_socket_group) {
                if !build_gems.iter().any(|(g, c)| g.id == gem.id && *c == corr) {
                    build_gems.push((gem, corr));
                }
            }
        }

        Arc::new(BaseSnapshot {
            doc: doc.clone(),
            opts: opts.clone(),
            fulldps_sel,
            config,
            parsed_items,
            sets,
            weapon_set,
            uses_ws2,
            base_eval: Arc::new(base_eval),
            main_read,
            main_no_ehp_eval: Arc::new(main_no_ehp_eval),
            main_no_ehp_read,
            main_offdef_plan,
            main_off_plan,
            main_offdef_read,
            main_offdef_p2_read,
            main_offdef_def_read,
            main_offdef_poff_read,
            main_offdef_minion_read,
            main_pass1_offdef_read,
            main_pass1_offdef_attr_guard,
            main_pass1_needs_def_tail,
            main_pass1_stage_a,
            main_p2_cache,
            eq_read,
            attr_level_cache: std::sync::RwLock::new(BTreeMap::new()),
            p1_key_seen: std::sync::Mutex::new(Default::default()),
            p1_overlay_cache: std::sync::RwLock::new(BTreeMap::new()),
            main_pass1,
            fulldps,
            granted_names,
            granted_ids,
            socketed_jewel_ids,
            build_gems,
        })
    }

    /// `true` when `edit` is provably inert for the main evaluation (and, with `need_fulldps`,
    /// for the Full DPS skill list and every pass): its result would be the base result.
    pub fn is_inert(&self, parser: &ModParser, edit: &TreeEdit, need_ehp: bool, need_fulldps: bool) -> bool {
        let diffs = self.diffs(parser, edit);
        let inert = |r: &ReadTrace| Self::stage_inert(&diffs, r);
        inert(if need_ehp { &self.main_read } else { &self.main_no_ehp_read }) && (!need_fulldps || self.fulldps_inert(&diffs))
    }

    /// `true` when `diffs` are inert for the Full DPS skill list and every pass.
    pub fn fulldps_inert(&self, diffs: &[TreeDiff]) -> bool {
        self.fulldps.as_ref().is_none_or(|f| Self::stage_inert(diffs, &f.skills_read) && f.passes.iter().all(|p| Self::stage_inert(diffs, &p.read)))
    }
}

/// Record the attribute stats guarded by `g` into the active [`ReadTrace::scope`] so callers
/// verifying stripped plain nodes against the recorded trace (without access to `g`) see every
/// attribute axis that could cross a Pass-1 granted-skill level threshold.
fn record_attr_guard_axes(g: &Pass1AttrGuard) {
    if !ReadTrace::is_recording() || !g.bounds.used.iter().any(|&u| u) {
        return;
    }
    let mut extra = ReadTrace::default();
    let entry = ReadEntry { kinds_mask: 0xFF, any_flags: true, any_kw: true, ..ReadEntry::default() };
    for (axis, name) in [(0usize, "Str"), (1, "Dex"), (2, "Int")] {
        if g.bounds.used[axis] {
            extra.stats.insert(name.to_string(), entry);
        }
    }
    extra.stats.insert("AllAttributes".to_string(), entry);
    extra.stats.insert("Attributes".to_string(), entry);
    ReadTrace::record_merge(&extra);
}

/// `true` when `m` can introduce a new read of player defence pools, attributes, or defence
/// conditions (preventing offence-only `skip_perform` / `skip_defence_core` fast paths).
/// Tags on stats never queried by `read` (e.g. `StunThreshold` / `AilmentThreshold` carrying
/// `PerStat("EnergyShield")`) are never evaluated and remain safe.
fn is_off_unsafe_mod_for(m: &Mod, read: &ReadTrace) -> bool {
    let n = m.name.as_str();
    let is_def_cond = |v: &str| {
        matches!(
            v,
            "LowLife"
                | "FullLife"
                | "LowEnergyShield"
                | "FullEnergyShield"
                | "LowMana"
                | "FullMana"
                | "LowSpirit"
                | "AffectedByArcaneSurge"
                | "CanGainLife"
                | "CanGainEnergyShield"
                | "CanGainMana"
                | "CanGainRage"
                | "CanGainWard"
                | "TwoHighestAttributesEqual"
                | "DexHigherThanInt"
                | "StrHigherThanInt"
                | "IntHigherThanDex"
                | "StrHigherThanDex"
                | "IntHigherThanStr"
                | "DexHigherThanStr"
                | "StrHighestAttribute"
                | "IntHighestAttribute"
                | "DexHighestAttribute"
                | "IntSingleHighestAttribute"
                | "DexSingleHighestAttribute"
        )
    };
    let bad_tag = |t: &pob2_mods::Tag| match t.kind {
        Some(pob2_mods::TagKind::PerStat | pob2_mods::TagKind::PercentStat | pob2_mods::TagKind::StatThreshold) => t.str("actor") != Some("enemy"),
        Some(pob2_mods::TagKind::Condition | pob2_mods::TagKind::ActorCondition) => {
            if t.str("actor") == Some("enemy") {
                return false;
            }
            if t.str("var").is_some_and(is_def_cond) {
                return true;
            }
            if let Some(pob2_mods::Lit::Table(tbl)) = t.params.get("varList") {
                return tbl.seq.iter().any(|x| x.as_str().is_none_or(is_def_cond));
            }
            false
        }
        _ => false,
    };
    if n.starts_with("Transfiguration") || n.contains("ArcaneSurge") {
        return true;
    }
    let may_query = read.queried_all
        || read.stats.contains_key(n)
        || n.starts_with("Condition:")
        || n.starts_with("Multiplier:")
        || n.starts_with("Extra")
        || matches!(n, "MinionModifier" | "EnemyModifier" | "Keystone" | "GrantedPassive");
    if !may_query {
        return false;
    }
    matches!(m.value, ModValue::List(pob2_mods::ListPayload::Custom(_)))
        || m.tags.iter().any(bad_tag)
        || matches!(&m.value, ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) if {
            if n == "MinionModifier" {
                inner.tags.iter().any(|t| matches!(t.str("actor"), Some("parent" | "player")) && bad_tag(t))
            } else {
                inner.tags.iter().any(bad_tag)
            }
        })
}

/// Outcome of checking whether `mods` cross a [`Pass1AttrGuard`]'s granted-skill bounds.
enum AttrGuardCheck {
    Unchanged,
    Crossed([f64; 3]),
    Unsupported,
}

/// Evaluate whether plain attribute mods in `mods` stay within `g`'s granted-skill bounds or
/// cross to a known exact `(Str, Dex, Int)` tuple under a pure add or pure remove.
fn check_mods_attr_guard(g: &Pass1AttrGuard, mods: &[&Mod], pure_add: bool, pure_rem: bool) -> AttrGuardCheck {
    let mut flat = [0.0f64; 3];
    let mut inc = [0.0f64; 3];
    let mut touched = [false; 3];
    for m in mods {
        let axes: [bool; 3] = match m.name.as_str() {
            "Str" => [true, false, false],
            "Dex" => [false, true, false],
            "Int" => [false, false, true],
            "AllAttributes" | "Attributes" => [true, true, true],
            _ => continue,
        };
        if !(0..3).any(|a| axes[a] && g.bounds.used[a]) {
            continue;
        }
        if !pure_add && !pure_rem {
            return AttrGuardCheck::Unsupported;
        }
        if !matches!(m.kind, ModKind::Base | ModKind::Inc) || !m.tags.is_empty() || m.flags != pob2_mods::ModFlags::NONE || m.keyword_flags != pob2_mods::KeywordFlags::NONE {
            return AttrGuardCheck::Unsupported;
        }
        let Some(v) = m.value.as_f64().filter(|x| x.is_finite() && *x >= 0.0) else {
            return AttrGuardCheck::Unsupported;
        };
        for a in 0..3 {
            if axes[a] && g.bounds.used[a] {
                if g.has_override[a] {
                    return AttrGuardCheck::Unsupported;
                }
                touched[a] = true;
                if m.kind == ModKind::Base {
                    flat[a] += v;
                } else {
                    inc[a] += v;
                }
            }
        }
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
    if crossed {
        AttrGuardCheck::Crossed(new_attrs)
    } else {
        AttrGuardCheck::Unchanged
    }
}

/// `true` when a mod tag never reads an output of any block skipped by `plan`.
fn tag_safe_for_offdef(t: &pob2_mods::Tag, plan: &OffDefPlan) -> bool {
    use pob2_mods::TagKind;
    let cond_skipped = |var: &str| {
        (plan.skip_mana_pool && var == "LowMana")
            || (plan.skip_spirit_pool && var == "LowSpirit")
            || (plan.skip_buff_radii && matches!(var, "EnemyInPresence" | "Surrounded"))
            || (plan.skip_attr_meta
                && matches!(
                    var,
                    "TwoHighestAttributesEqual"
                        | "DexHigherThanInt"
                        | "StrHigherThanInt"
                        | "IntHigherThanDex"
                        | "StrHigherThanDex"
                        | "IntHigherThanStr"
                        | "DexHigherThanStr"
                        | "StrHighestAttribute"
                        | "IntHighestAttribute"
                        | "DexHighestAttribute"
                        | "IntSingleHighestAttribute"
                        | "DexSingleHighestAttribute"
                ))
    };
    let stat_computed = |stat: &str| {
        matches!(stat, "Life" | "LifeUnreserved" | "Armour" | "EnergyShield" | "Evasion" | "Str" | "Level" | "LifeRegen" | "EnergyShieldRegen" | "Accuracy")
            || (!plan.skip_dex_attrib && stat == "Dex")
            || (!plan.skip_int_attrib && stat == "Int")
            || (!plan.skip_mana_pool && matches!(stat, "Mana" | "ManaUnreserved"))
            || (!plan.skip_spirit_pool && matches!(stat, "Spirit" | "SpiritUnreserved"))
    };
    match t.kind {
        Some(
            TagKind::Global
            | TagKind::SlotName
            | TagKind::SlotNumber
            | TagKind::InSlot
            | TagKind::SkillName
            | TagKind::SkillId
            | TagKind::SkillPart
            | TagKind::SkillType
            | TagKind::GemTag
            | TagKind::BaseFlag
            | TagKind::ModFlagOr
            | TagKind::KeywordFlagAnd
            | TagKind::MonsterTag
            | TagKind::SocketedIn
            | TagKind::ItemCondition
            | TagKind::DistanceRamp
            | TagKind::Limit
            | TagKind::Multiplier
            | TagKind::MultiplierThreshold,
        ) => true,
        Some(TagKind::Condition | TagKind::ActorCondition) => {
            if t.str("actor") == Some("enemy") {
                return true;
            }
            if let Some(v) = t.str("var") {
                if cond_skipped(v) {
                    return false;
                }
            }
            if let Some(pob2_mods::Lit::Table(tbl)) = t.params.get("varList") {
                if tbl.seq.iter().any(|x| x.as_str().is_none_or(cond_skipped)) {
                    return false;
                }
            }
            t.str("var").is_some() || t.params.get("varList").is_some()
        }
        Some(TagKind::PerStat | TagKind::PercentStat | TagKind::StatThreshold) => {
            t.str("actor") == Some("enemy") || t.str("stat").is_some_and(stat_computed)
        }
        _ => false,
    }
}

/// Strip removed plain (non-radius) jewel slots directly from a base [`EquipmentState`] in O(items)
/// instead of re-running [`equipment_state_parsed`] over all 15+ equipped slots.
fn equipment_without_plain_jewels(base: &EquipmentState, plain_jewels: &BTreeMap<u32, PlainJewelInfo>, removed: &[u32]) -> Option<EquipmentState> {
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(removed.len());
    for &h in removed {
        let r = plain_jewels.get(&h)?.item_mod_range.as_ref()?.clone();
        ranges.push(r);
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let mut eq = base.clone();
    let is_removed = |slot: &str| {
        slot.strip_prefix("Jewel ")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|h| removed.contains(&h))
    };
    eq.items.retain(|s| !is_removed(&s.slot));
    eq.requirements.retain(|r| !is_removed(&r.slot));
    for &h in removed {
        eq.multipliers.remove(&format!("RunesSocketedInJewel {h}"));
    }
    // Splice out the removed jewel ranges from `item_mods` in a single pass.
    let mut new_mods = Vec::with_capacity(base.item_mods.len());
    let mut cur = 0usize;
    for r in ranges {
        if r.start > cur {
            new_mods.extend_from_slice(&base.item_mods[cur..r.start]);
        }
        cur = r.end;
    }
    if cur < base.item_mods.len() {
        new_mods.extend_from_slice(&base.item_mods[cur..]);
    }
    eq.item_mods = new_mods;
    Some(eq)
}

/// Identify allocated non-radius socketed jewels whose removal only disables their `Jewel <hash>`
/// equipment slot (and any unique unallocated `GrantedPassive` they carry) without affecting any
/// other tree node or item disabler / jewel-limit interaction.
fn compute_plain_jewels(effective: &EffectiveTree, tree_input: &TreeInput, equipment: &EquipmentState, config: &ConfigContext) -> BTreeMap<u32, PlainJewelInfo> {
    let mut out = BTreeMap::new();
    if equipment.diagnostics.iter().any(|d| d.code == "item.jewel_limit_exceeded" || d.code == "item.disabled_by_item") {
        return out;
    }
    if equipment.items.iter().any(|s| s.item.mods.iter().any(|m| m.tags.iter().any(|t| t.kind == Some(pob2_mods::TagKind::DisablesItem)))) {
        return out;
    }
    // Verify jewel mod ranges when all `Jewel *` slots sit contiguously at the tail of `item_mods`.
    let mut jewel_ranges: BTreeMap<u32, std::ops::Range<usize>> = BTreeMap::new();
    if let Some(fj) = equipment.items.iter().position(|s| s.slot.starts_with("Jewel ")) {
        if equipment.items[fj..].iter().all(|s| s.slot.starts_with("Jewel ") && s.scale == 1.0) {
            let jewel_mod_len: usize = equipment.items[fj..].iter().map(|s| s.item.mods.len()).sum();
            if let Some(non_jewel_len) = equipment.item_mods.len().checked_sub(jewel_mod_len) {
                let mut cursor = non_jewel_len;
                let mut exact = true;
                let mut tmp = Vec::new();
                for s in &equipment.items[fj..] {
                    let end = cursor + s.item.mods.len();
                    if equipment.item_mods.get(cursor..end) != Some(s.item.mods.as_slice()) {
                        exact = false;
                        break;
                    }
                    if let Some(h) = s.slot.strip_prefix("Jewel ").and_then(|n| n.parse::<u32>().ok()) {
                        tmp.push((h, cursor..end));
                    }
                    cursor = end;
                }
                if exact {
                    for (h, r) in tmp {
                        jewel_ranges.insert(h, r);
                    }
                }
            }
        }
    }
    // Count how many non-tree sources grant each passive name so we only expand a `GrantedPassive`
    // that belongs exclusively to a single plain jewel.
    let mut granted_counts: BTreeMap<String, usize> = BTreeMap::new();
    let count_granted = |mods: &[Mod], map: &mut BTreeMap<String, usize>| {
        for m in mods.iter().filter(|m| m.name == "GrantedPassive") {
            if let ModValue::Str(s) = &m.value {
                *map.entry(s.trim().to_lowercase()).or_default() += 1;
            }
        }
    };
    count_granted(&config.player_mods, &mut granted_counts);
    count_granted(&equipment.player_mods, &mut granted_counts);
    count_granted(&equipment.item_mods, &mut granted_counts);

    let g = &effective.ctx.graph;
    let non_local = |mods: &[Mod]| mods.iter().any(|m| NON_LOCAL_MODS.contains(&m.name.as_str()));

    for slot in &equipment.items {
        let Some(h) = slot.slot.strip_prefix("Jewel ").and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Some(idx) = g.index(h) else { continue };
        if !effective.active.contains_key(&idx) {
            continue;
        }
        if tree_input.socketed_jewel_effect.contains_key(&h) || slot.scale != 1.0 {
            continue;
        }
        if slot.parsed.base.sub_type.as_deref() == Some("Abyss")
            || slot.item.class_restriction.is_some()
            || slot.item.charm_limit.is_some()
            || slot.item.spirit_value.is_some()
            || !slot.parsed.granted_skills.is_empty()
            || slot.item.requirements.str != 0.0
            || slot.item.requirements.dex != 0.0
            || slot.item.requirements.int != 0.0
            || slot.item.name.starts_with("The Adorned")
            || slot.item.runes.iter().take(slot.item.socket_count).any(|r| !r.is_empty() && r != "None")
        {
            continue;
        }
        let Some(j) = effective.jewels.iter().find(|j| j.socket == idx) else { continue };
        if !j.facts.funcs.is_empty() || j.facts.conquered_by.is_some() || !j.facts.corrupted_inc_effect.is_empty() || j.facts.alternate_class_start.is_some() {
            continue;
        }
        let mut diff_mods = Vec::new();
        let mut ok = true;
        for m in &slot.item.mods {
            if m.name == "GrantedPassive" {
                if !m.tags.is_empty() {
                    ok = false;
                    break;
                }
                let ModValue::Str(name) = &m.value else {
                    ok = false;
                    break;
                };
                let key = name.trim().to_lowercase();
                if granted_counts.get(&key).copied().unwrap_or(0) != 1 {
                    ok = false;
                    break;
                }
                let Some(node) = tree_input.lookup_passive(&key) else {
                    ok = false;
                    break;
                };
                if node.kind == NodeKind::Keystone || node.id == NECROMANTIC_TALISMAN || non_local(&node.mods) {
                    ok = false;
                    break;
                }
                // When `EffectiveTree` already placed this granted passive in `tree_input.nodes`,
                // `init_env` skipped the `GrantedPassive` mod on the base build and continues to
                // skip it on every edit that does not also remove `node.id` (`granted_ids` guards
                // any edit touching `node.id`).
                if !tree_input.is_allocated(node.id) {
                    diff_mods.extend(TreeInput::node_mods(node, false).into_iter().map(crate::perform::lua_coerce));
                }
            } else {
                diff_mods.push(crate::perform::lua_coerce(m.clone()));
            }
        }
        if !ok || non_local(&diff_mods) {
            continue;
        }
        out.insert(h, PlainJewelInfo { diff_mods, item_mod_range: jewel_ranges.get(&h).cloned() });
    }
    out
}

/// `items.iter().map(f)` on up to `available_parallelism` scoped workers (interleaved), results
/// in item order; sequential on `wasm32` or with one item / one core.
fn par_ordered<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    #[cfg(target_arch = "wasm32")]
    let threads = 1;
    #[cfg(not(target_arch = "wasm32"))]
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len());
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let mut slots: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|w| {
                let f = &f;
                scope.spawn(move || items.iter().enumerate().skip(w).step_by(threads).map(|(i, x)| (i, f(x))).collect::<Vec<_>>())
            })
            .collect();
        for w in workers {
            for (i, r) in w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)) {
                slots[i] = Some(r);
            }
        }
    });
    slots.into_iter().map(|r| r.expect("every item ran")).collect()
}
