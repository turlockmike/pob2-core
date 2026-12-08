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
    // @spec CAP-09#6.2
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.add_mode.is_empty() && self.remove.is_empty() && self.attr.is_empty() && self.grant.is_empty()
    }

    /// The what-if copy of `tree` ([`EffectiveTree::with_edited_nodes_modes`]): removals run first
    /// (clearing any prior mode), then `add` (mode 0) and `add_mode` (weapon-set bound modes).
    // @spec CAP-09#6.2, CAP-09#4, CAP-04#6.2
    pub fn apply(&self, parser: &ModParser, tree: &EffectiveTree) -> EffectiveTree {
        tree.with_edited_nodes_modes(parser, &self.add, &self.add_mode, &self.remove, &self.attr, &self.grant)
    }
}

/// Fresh [`crate::phase2::evaluate_build_phase2`] over the what-if tree of `edit` (the reference
/// the snapshot's fast path must equal bit for bit).
// @spec CAP-09#6.2, CAP-08#5
#[allow(clippy::too_many_arguments)]
pub fn evaluate_build_phase2_edited(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, edit: &TreeEdit) -> Phase2Evaluation {
    run_phase2(pack, game, parser, tree, cat, doc, opts, None, Some(edit))
}

/// Fresh [`crate::fulldps::evaluate_full_dps`] over the what-if tree of `edit` (sequential).
// @spec CAP-09#6.2, CAP-08#6.6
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
    // @spec CAP-09#6.2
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
    // @spec CAP-09#6.2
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
    // @spec CAP-09#6.2, CAP-08#6.1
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
    // @spec CAP-09#6.2
    pub fn is_empty(&self) -> bool {
        !self.structural && self.mods.is_empty() && self.nodes.is_empty() && self.removed_node_pos.is_empty() && self.removed_jewels.is_empty() && self.patch.is_none()
    }

    /// Short-circuit predicate over every mod touched by this diff (including zero-clone borrowed
    /// removed nodes, removed plain jewels, and `alloc_mode == 0` inserted patch nodes).
    // @spec CAP-09#6.2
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

/// Per-call state of [`BaseSnapshot::evaluate_tree_delta_req`]: the diffs and the lazily built
/// edited inputs (each weapon set at most once).
struct DeltaCtx<'s> {
    snap: &'s BaseSnapshot,
    game: &'s GameData,
    parser: &'s ModParser,
    cat: &'s SkillCatalog,
    edit: &'s TreeEdit,
    structural: bool,
    diffs: [Option<TreeDiff>; 2],
    rebuilt: [RebuiltTreeSlot; 2],
    cells: [OnceCell<EditedSet<'s>>; 2],
}

impl<'s> DeltaCtx<'s> {
    /// Short-circuit predicate over every delta mod across all active weapon-set diffs.
    // @spec CAP-09#6.2
    fn any_diff_mod(&self, mut f: impl FnMut(&Mod) -> bool) -> bool {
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
    // @spec CAP-09#6.2
    fn affects(&self, read: &ReadTrace) -> bool {
        self.structural || self.any_diff_mod(|m| self.snap.mod_can_affect(self.cat, read, m))
    }

    /// `true` when the edit may change a cached [`Pass1Snapshot`] under `read` and `guard`,
    /// checking both the read trace and `Pass1AttrGuard` (supporting both `Base` and `Inc`).
    // @spec CAP-09#6.2, CAP-06#6.2
    fn pass1_affects_with(&self, read: &ReadTrace, guard: Option<&Pass1AttrGuard>) -> bool {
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
    // @spec CAP-09#6.2, CAP-06#6.2
    fn pass1_attr_delta(&self, g: &Pass1AttrGuard) -> Option<[f64; 3]> {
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
    // @spec CAP-09#6.2, CAP-06#6.2
    fn pass1_affects(&self, p1: &Pass1Snapshot) -> bool {
        self.pass1_affects_with(&p1.read, p1.attr_guard.as_ref())
    }

    /// `true` when `self` may safely check `main_pass1_offdef_read` (which omits Spirit/Mana
    /// reservation pool queries when those pools are unread by `offence_defence`).
    // @spec CAP-09#6.2, CAP-09#7.3
    fn p1_offdef_safe(&self) -> bool {
        if self.structural {
            return false;
        }
        !self.any_diff_mod(|m| matches!(m.name.as_str(), "BloodMagicReserved" | "LifeReservePercentPerSpirit"))
    }

    /// `true` when every delta mod in `self.diffs` is safe to evaluate under `plan` without
    /// introducing a new dependency on any skipped defence/attribute/recovery block.
    // @spec CAP-09#6.2, CAP-09#7.3
    fn offdef_plan_safe(&self, plan: &OffDefPlan) -> bool {
        self.offdef_plan_safe_with(plan, &self.snap.main_offdef_read)
    }

    /// `true` when no changed mod in this edit can read or feed a stage skipped by `plan`
    /// relative to base trace `offdef_read`.
    // @spec CAP-09#6.2
    fn offdef_plan_safe_with(&self, plan: &OffDefPlan, offdef_read: &ReadTrace) -> bool {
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
    // @spec CAP-09#6.2
    fn set(&self, ws: u8) -> &EditedSet<'s> {
        self.set_ex(ws, None)
    }

    /// Materialized [`TreeInput`] for weapon set `ws`, applying its [`NodePatch`] if `cells[i]`
    /// was previously initialized via [`Self::set_ex`] with `tree_borrowed_for_patch = true`.
    // @spec CAP-09#6.2
    fn materialized_tree_input(&self, ws: u8) -> Cow<'_, TreeInput> {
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
    // @spec CAP-09#6.2
    fn set_ex(&self, ws: u8, sweep_buff_mode: Option<crate::perform::BuffMode>) -> &EditedSet<'s> {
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

impl BaseSnapshot {
    /// Evaluate `doc` once and keep every stage with its read trace (every stage runs on one
    /// thread so its thread-local trace sees that stage's reads only; Full DPS passes run in
    /// parallel and are kept in pass index order).
    // @spec CAP-09#6.2
    #[allow(clippy::too_many_arguments)]
    pub fn build(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, fulldps_sel: FullDpsSelection) -> Arc<BaseSnapshot> {
        let config = ConfigContext::resolve(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level);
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

    /// `true` when a `GemProperty` LIST mod matches at least one gem in this build (non-`GemProperty`
    /// mods always return `true`).
    // @spec CAP-09#6.2, CAP-06#6.2
    pub(crate) fn gem_property_can_affect(&self, cat: &SkillCatalog, m: &Mod) -> bool {
        if m.name != "GemProperty" || m.kind != ModKind::List {
            return true;
        }
        let Some(p) = crate::skills::gem_property(&m.value, m) else { return true };
        if p.keywords.is_empty() {
            return false;
        }
        self.build_gems.iter().any(|(gem, corrupted)| {
            let mut ok = p.keywords.iter().all(|k| crate::gem::gem_is_type(cat, gem, k, *corrupted, true));
            for (req, val) in &p.requirements {
                let have = match req.as_str() {
                    "reqStr" => gem.req_str,
                    "reqDex" => gem.req_dex,
                    "reqInt" => gem.req_int,
                    _ => 0.0,
                };
                ok = ok && have > *val;
            }
            ok
        })
    }

    /// Sound trace check augmented with build-gem pruning for `GemProperty` mods.
    // @spec CAP-09#6.2, CAP-06#6.2
    pub(crate) fn mod_can_affect(&self, cat: &SkillCatalog, trace: &ReadTrace, m: &Mod) -> bool {
        trace.mod_can_affect(m) && (m.name != "GemProperty" || self.gem_property_can_affect(cat, m))
    }

    /// Equipment of weapon set `ws` over tree input `tin` (cached parsed items and config).
    // @spec CAP-09#6.2, CAP-05#10.6
    fn equipment_for(&self, game: &GameData, parser: &ModParser, tin: &TreeInput, ws: u8) -> EquipmentState {
        equipment_state_parsed(game, parser, &self.doc, &self.parsed_items, tin, &self.config, &EquipmentOptions { weapon_set: ws, ..Default::default() })
    }

    /// The tree mods and structural facts `edit` changes in weapon set `ws` (1 or 2). A single
    /// plain node add / remove outside every radius jewel is diffed from its isolated mod list
    /// without rebuilding the tree; anything else falls back to [`Self::tree_diff_full`].
    // @spec CAP-09#6.2
    pub fn tree_diff(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit, false).unwrap_or_else(|| self.tree_diff_full(parser, ws, edit))
    }

    /// Zero-clone sweep variant of [`Self::tree_diff`]: keeps removed-node, plain-jewel, and
    /// `alloc_mode == 0` inserted mods borrowed via `removed_node_pos`/`removed_jewels`/`patch`.
    // @spec CAP-09#6.2
    fn tree_diff_sweep(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit, true).unwrap_or_else(|| self.tree_diff_full(parser, ws, edit))
    }

    /// The edited tree input of weapon set `ws` from the single-node fast path ([`NodePatch`]), or
    /// `None` when the edit needs a tree rebuild (or changes nothing). Equals
    /// `tree_input(&edit.apply(parser, &effective))` exactly.
    // @spec CAP-09#6.2
    pub fn fast_tree_input(&self, ws: u8, edit: &TreeEdit) -> Option<TreeInput> {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit, false)?.patch.map(|p| p.apply(&set.tree_input))
    }

    /// [`Self::tree_diff`] by applying the edit and diffing the full tree inputs (the reference).
    // @spec CAP-09#6.2
    pub fn tree_diff_full(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        let edited = edit.apply(parser, &set.effective);
        let tin = tree_input(&edited, Arc::clone(&set.tree_input.passive_catalog));
        let mut d = self.diff_inputs(&set.tree_input, &tin);
        d.rebuilt = Some((edited.diagnostics, tin));
        d
    }

    /// Plain-node fast diff for any add / remove / add_mode edit touching only plain nodes
    /// (outside radius jewels, not keystones, not socketed jewels, not granted passives, no
    /// non-local mods), or `None` when the edit needs [`Self::tree_diff_full`].
    // @spec CAP-09#6.2, CAP-04#6.2
    fn fast_node_diff(&self, set: &SetSnapshot, edit: &TreeEdit, borrow_mods: bool) -> Option<TreeDiff> {
        if !edit.attr.is_empty() || !edit.grant.is_empty() {
            return None;
        }
        if edit.add.is_empty() && edit.add_mode.is_empty() && edit.remove.is_empty() {
            return Some(TreeDiff::default());
        }
        let t = &set.effective;
        let g = &t.ctx.graph;

        // Simulate `with_edited_nodes_modes` transitions per touched graph index:
        // removals run first, then `add` (mode 0), then `add_mode`.
        let mut touched: Vec<(u32, (bool, Option<u8>))> = Vec::with_capacity(edit.remove.len() + edit.add.len() + edit.add_mode.len());
        let init_state = |idx: u32| (t.active.contains_key(&idx), t.mode.get(&idx).copied());
        for &h in &edit.remove {
            if let Some(idx) = g.index(h) {
                if let Some(e) = touched.iter_mut().find(|(k, _)| *k == idx) {
                    e.1 = (false, None);
                } else {
                    touched.push((idx, (false, None)));
                }
            }
        }
        for &h in &edit.add {
            if let Some(idx) = g.index(h) {
                let st = match touched.iter_mut().find(|(k, _)| *k == idx) {
                    Some(e) => &mut e.1,
                    None => {
                        touched.push((idx, init_state(idx)));
                        &mut touched.last_mut().expect("pushed").1
                    }
                };
                if !st.0 {
                    st.0 = true;
                }
                if st.1.is_none() {
                    st.1 = Some(0);
                }
            }
        }
        for &(h, mode) in &edit.add_mode {
            if let Some(idx) = g.index(h) {
                let st = match touched.iter_mut().find(|(k, _)| *k == idx) {
                    Some(e) => &mut e.1,
                    None => {
                        touched.push((idx, init_state(idx)));
                        &mut touched.last_mut().expect("pushed").1
                    }
                };
                if !st.0 {
                    st.0 = true;
                }
                if st.1.is_none() {
                    st.1 = Some(mode.min(2));
                }
            }
        }
        if touched.len() > 1 {
            touched.sort_unstable_by_key(|&(idx, _)| idx);
        }

        let non_local = |mods: &[Mod]| mods.iter().any(|m| NON_LOCAL_MODS.contains(&m.name.as_str()));
        let mut d = TreeDiff { borrowed_mods: borrow_mods, ..TreeDiff::default() };
        let base = &set.tree_input;
        let mut ops: Vec<PatchOp> = Vec::with_capacity(touched.len());
        let mut notable_delta: isize = 0;
        let mut mastery_delta: isize = 0;

        for (idx, (new_active, new_mode)) in touched {
            let (was_active, old_mode) = init_state(idx);
            if new_active == was_active && new_mode == old_mode {
                continue;
            }
            if !was_active && !new_active {
                // Removed an inactive node that had a stale mode entry.
                return None;
            }
            if was_active && new_active {
                // In-place weapon-set mode switch on an already-active node: fall back.
                return None;
            }
            let h = g.hash(idx);
            let ntype = g.node(idx).ntype;
            if ntype == NodeType::Socket && self.socketed_jewel_ids.contains(&h) {
                if !new_active {
                    if let Some(pj) = set.plain_jewels.get(&h) {
                        let pos = set.base_node_idx.partition_point(|&j| j < idx);
                        let old = base.nodes.get(pos).filter(|n| n.id == h)?;
                        if non_local(&old.mods) {
                            return None;
                        }
                        ops.push(PatchOp::Remove { pos });
                        if !borrow_mods {
                            d.nodes.insert(h);
                        }
                        d.removed_jewels.push(h);
                        if borrow_mods && old.alloc_mode == 0 {
                            d.removed_node_pos.push(pos);
                        } else {
                            d.mods.extend(TreeInput::node_mods(old, false));
                            if !borrow_mods {
                                d.mods.extend(pj.diff_mods.iter().cloned());
                            }
                        }
                        continue;
                    }
                }
                return None;
            }
            if ntype == NodeType::Keystone
                || h == NECROMANTIC_TALISMAN
                || self.granted_ids.contains(&h)
                || (!self.granted_names.is_empty() && self.granted_names.contains(&t.name(idx).trim().to_lowercase()))
                || set.in_radius_jewel.get(idx as usize).copied().unwrap_or(false)
            {
                return None;
            }
            if non_local(t.raw_mods(idx)) {
                return None;
            }
            let pos = set.base_node_idx.partition_point(|&j| j < idx);
            if new_active {
                let mode = new_mode.unwrap_or(0);
                let mods = t.isolated_node_mods(idx, true, mode, set.inc_small)?;
                if non_local(&mods) {
                    return None;
                }
                let node = node_input(t, idx, false, mode, mods);
                if node.kind == NodeKind::Notable && !node.granted {
                    notable_delta += 1;
                }
                if node.kind == NodeKind::Mastery {
                    mastery_delta += 1;
                }
                if !borrow_mods {
                    d.nodes.insert(h);
                }
                if !borrow_mods || node.alloc_mode != 0 {
                    self.note_node(&node, &mut d);
                }
                ops.push(PatchOp::Insert { pos, node });
            } else {
                let old = base.nodes.get(pos).filter(|n| n.id == h)?;
                if non_local(&old.mods) {
                    return None;
                }
                if old.kind == NodeKind::Notable && !old.granted {
                    notable_delta -= 1;
                }
                if old.kind == NodeKind::Mastery {
                    mastery_delta -= 1;
                }
                if !borrow_mods {
                    d.nodes.insert(h);
                }
                if borrow_mods && old.alloc_mode == 0 {
                    d.removed_node_pos.push(pos);
                } else {
                    self.note_node(old, &mut d);
                }
                ops.push(PatchOp::Remove { pos });
            }
        }

        if ops.is_empty() {
            return Some(d);
        }
        let shift = |n: usize, delta: isize| n.checked_add_signed(delta).unwrap_or(0);
        if notable_delta != 0 {
            let notable = base.allocated_notable_count();
            d.mods.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, notable as f64));
            d.mods.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, shift(notable, notable_delta) as f64));
        }
        if mastery_delta != 0 {
            let masteries = base.nodes.iter().filter(|n| n.kind == NodeKind::Mastery).count();
            d.mods.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, masteries as f64));
            d.mods.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, shift(masteries, mastery_delta) as f64));
        }
        d.patch = Some(if ops.len() == 1 {
            match ops.pop().expect("len == 1") {
                PatchOp::Insert { pos, node } => NodePatch::Insert { pos, node },
                PatchOp::Remove { pos } => NodePatch::Remove { pos },
            }
        } else {
            NodePatch::Batch(ops)
        });
        Some(d)
    }

    /// Diff two tree inputs (see [`TreeDiff`]).
    // @spec CAP-09#6.2
    pub fn diff_inputs(&self, base: &TreeInput, edited: &TreeInput) -> TreeDiff {
        let mut d = TreeDiff::default();
        let by_id = |t: &'_ TreeInput| -> BTreeMap<u32, usize> { t.nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect() };
        let (bm, em) = (by_id(base), by_id(edited));
        let ids: BTreeSet<u32> = bm.keys().chain(em.keys()).copied().collect();
        for id in ids {
            let old = bm.get(&id).map(|&i| &base.nodes[i]);
            let new = em.get(&id).map(|&i| &edited.nodes[i]);
            if old == new {
                continue;
            }
            d.nodes.insert(id);
            for n in old.into_iter().chain(new) {
                self.note_node(n, &mut d);
            }
        }
        if base.jewel_mods != edited.jewel_mods {
            d.mods.extend(base.jewel_mods.iter().cloned());
            d.mods.extend(edited.jewel_mods.iter().cloned());
        }
        let masteries = |t: &TreeInput| t.nodes.iter().filter(|n| n.kind == NodeKind::Mastery).count();
        for (name, b, e) in [("Multiplier:AllocatedNotable", base.allocated_notable_count(), edited.allocated_notable_count()), ("Multiplier:AllocatedMastery", masteries(base), masteries(edited))] {
            if b != e {
                d.mods.push(Mod::num(name, ModKind::Base, b as f64));
                d.mods.push(Mod::num(name, ModKind::Base, e as f64));
            }
        }
        if base.socketed_jewel_effect != edited.socketed_jewel_effect || base.tree_version != edited.tree_version {
            d.structural = true;
        }
        d
    }

    /// Fold one changed node into `d`: its mods as `initEnv` / `flag_db` add them, and the
    /// non-ModDB facts the engine reads by id, name or kind.
    // @spec CAP-09#6.2
    fn note_node(&self, n: &NodeInput, d: &mut TreeDiff) {
        if n.alloc_mode == 0 && n.kind != NodeKind::Keystone {
            d.mods.extend(n.mods.iter().cloned());
        } else {
            d.mods.extend(TreeInput::node_mods(n, false));
            if n.kind == NodeKind::Keystone {
                d.mods.extend(TreeInput::node_mods(n, true));
            }
        }
        let structural = n.kind == NodeKind::Keystone
            || (n.kind == NodeKind::JewelSocket && self.socketed_jewel_ids.contains(&n.id))
            || n.id == NECROMANTIC_TALISMAN
            || self.granted_ids.contains(&n.id)
            || (!self.granted_names.is_empty() && self.granted_names.contains(&n.name.trim().to_lowercase()));
        d.structural |= structural;
    }

    /// The diffs a delta call checks: set I, plus set II when some stage reads it.
    // @spec CAP-09#6.2
    pub fn diffs(&self, parser: &ModParser, edit: &TreeEdit) -> Vec<TreeDiff> {
        let mut v = vec![self.tree_diff(parser, 1, edit)];
        if self.uses_ws2 {
            v.push(self.tree_diff(parser, 2, edit));
        }
        v
    }

    /// `true` when `diffs` are provably inert for a stage with trace `read`.
    // @spec CAP-09#6.2
    pub fn stage_inert(diffs: &[TreeDiff], read: &ReadTrace) -> bool {
        !diffs.iter().any(|d| d.structural || read.any_can_affect(&d.mods))
    }

    /// [`Self::evaluate_tree_delta_req`] with the main stage requested.
    // @spec CAP-09#6.2
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_tree_delta(&self, pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, edit: &TreeEdit, need_ehp: bool, need_fulldps: bool) -> FastEvalResult {
        self.evaluate_tree_delta_req(pack, game, parser, tree, cat, edit, DeltaRequest { need_main: true, need_ehp, need_fulldps })
    }

    /// Evaluate the build with `edit` applied: each stage is reused when the edit is provably
    /// inert for it, else re-run over the edited tree input (reusing equipment and pass 1 when
    /// their own reads are inert). See [`FastEvalResult`] for the bit-exactness guarantee.
    // @spec CAP-09#6.2
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_tree_delta_req(&self, pack: &Pack, game: &GameData, parser: &ModParser, _tree: &TreeData, cat: &SkillCatalog, edit: &TreeEdit, req: DeltaRequest) -> FastEvalResult {
        let mut diffs = [Some(self.tree_diff(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = [RefCell::new(diffs[0].as_mut().and_then(|d| d.rebuilt.take())), RefCell::new(diffs[1].as_mut().and_then(|d| d.rebuilt.take()))];
        let cx = DeltaCtx { snap: self, game, parser, cat, edit, structural, diffs, rebuilt, cells: Default::default() };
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

    /// Lazily look up or build the deterministic [`AttrLevelEntry`] for a granted-skill level
    /// tuple `lv_key` on base inputs (only called ~10 times per build even when 1,500+ overlays
    /// cross `Pass1AttrGuard`).
    // @spec CAP-09#6.2, CAP-06#6.2
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_attr_level(
        &self,
        pack: &Pack,
        game: &GameData,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: [f64; 3],
    ) -> Arc<AttrLevelEntry> {
        let cell = {
            let hit = self.attr_level_cache.read().ok().and_then(|g| g.get(&lv_key).cloned());
            match hit {
                Some(c) => c,
                None => match self.attr_level_cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(lv_key).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        Arc::clone(cell.get_or_init(|| {
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            let base_set = &self.sets[ws_idx];
            let other = || {
                let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                (&o.tree_input, &*o.equipment)
            };
            let res_pools = [true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool];
            let pass1 = ReadTrace::isolated(|| {
                run_pass1_forced_attrs(
                    pack,
                    game,
                    cat,
                    &self.doc,
                    opts,
                    &self.config,
                    ws,
                    &base_set.tree_input,
                    &base_set.equipment,
                    &other,
                    forced_attrs,
                    Some(&base_set.init_cache),
                    Some(res_pools),
                    !self.main_pass1_needs_def_tail,
                )
            });
            Arc::new(AttrLevelEntry {
                pass1,
                forced_attrs,
                hits: std::sync::atomic::AtomicU32::new(0),
                p2_lazy: std::sync::OnceLock::new(),
            })
        }))
    }

    /// Lazily build and cache [`P1OverlayP2`] on an [`AttrLevelEntry`] starting on its 2nd hit so
    /// 1-hit attribute-level tuples skip Pass-2 cache + minion-base construction.
    // @spec CAP-09#6.2, CAP-08#5
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_attr_level_p2<'a>(
        &self,
        entry: &'a AttrLevelEntry,
        game: &GameData,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
    ) -> Option<&'a P1OverlayP2> {
        if let Some(cached) = entry.p2_lazy.get() {
            return cached.as_ref();
        }
        if entry.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        entry
            .p2_lazy
            .get_or_init(|| {
                let base_c = self.main_p2_cache.as_ref()?;
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let (c, off, min, minion_read) = ReadTrace::isolated(|| {
                    let (mut c, off, min, mread) = build_sweep_p2_cache_for_level(
                        game,
                        cat,
                        &self.doc,
                        opts,
                        &self.config,
                        ws,
                        &base_set.tree_input,
                        &base_set.equipment,
                        &entry.pass1,
                        Some(entry.forced_attrs),
                        &self.main_offdef_plan,
                        base_c,
                        &self.main_offdef_minion_read,
                        &self.eq_read,
                        Some(&base_set.init_cache),
                    );
                    if c.minion_base.is_some() {
                        let ropts = SweepRunOpts {
                            skip_minion_defence: true,
                            plan: &self.main_offdef_plan,
                            attr_base: Some(entry.forced_attrs),
                            run_poff: false,
                            run_minion: true,
                            init_cache: Some(&base_set.init_cache),
                            equip_reused: true,
                            jewel_init: None,
                            pure_add_nodes: Some(&[]),
                            node_patch: None,
                            skip_perform: true,
                            skip_pre_def: false,
                            run_wither: false,
                            run_exposure: false,
                            reuse_skills: true,
                            reuse_ailments: true,
                            use_fast_minion: true,
                            fast_minion_skip_pools: true,
                            fast_minion_skip_asm: true,
                            p2_cache: Some(&c),
                            base_offence: &off,
                            base_minion: min.as_ref(),
                        };
                        let check = run_pass2_sweep(game, cat, &self.doc, opts, &self.config, ws, &base_set.tree_input, &base_set.equipment, Cow::Borrowed(&entry.pass1), &ropts);
                        let ok = min.as_ref().and_then(|m| m.get("CombinedDPS")).map(f64::to_bits)
                            == check.minion_output("CombinedDPS").map(f64::to_bits);
                        if !ok {
                            c.minion_base = None;
                        }
                    }
                    (c, off, min, mread)
                });
                let base_poff_differs = off.get("CombinedDPS").map(f64::to_bits)
                    != self.main_no_ehp_eval.offence.output.get("CombinedDPS").map(f64::to_bits);
                Some(P1OverlayP2 { p2_cache: c, base_offence: off, base_minion: min, base_poff_differs, minion_read })
            })
            .as_ref()
    }

    /// Lazily look up or build the deterministic [`P1OverlayEntry`] for `(p1_key, lv_key)` on
    /// `base + p1_key` (with optional `forced_attrs` supplied solely to `granted_skill_level`).
    // @spec CAP-09#6.2, CAP-08#6.1
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_p1_overlay(
        &self,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
        p1_key: Vec<(bool, u32)>,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: Option<[f64; 3]>,
    ) -> Arc<P1OverlayEntry> {
        let cache_key = (p1_key, lv_key);
        let cell = {
            let hit = self.p1_overlay_cache.read().ok().and_then(|g| g.get(&cache_key).cloned());
            match hit {
                Some(c) => c,
                None => match self.p1_overlay_cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(cache_key.clone()).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        let p1_key = cache_key.0;
        Arc::clone(cell.get_or_init(|| {
            ReadTrace::isolated(|| {
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let mut p1_edit = TreeEdit::default();
                for &(is_ins, h) in &p1_key {
                    if is_ins {
                        p1_edit.add.push(h);
                    } else {
                        p1_edit.remove.push(h);
                    }
                }
                let p1_diff = self.tree_diff(parser, ws, &p1_edit);
                let p1_tin = match p1_diff.patch.as_ref() {
                    Some(p) => p.apply(&base_set.tree_input),
                    None => match p1_diff.rebuilt {
                        Some((_, t)) => t,
                        None => tree_input(&p1_edit.apply(parser, &base_set.effective), Arc::clone(&base_set.tree_input.passive_catalog)),
                    },
                };
                let p1_eq_reused = p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods);
                let p1_eq: Cow<'_, EquipmentState> = if p1_eq_reused {
                    Cow::Borrowed(&base_set.equipment)
                } else if !p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods) {
                    let mut key = p1_diff.removed_jewels.clone();
                    key.sort_unstable();
                    Cow::Owned(
                        equipment_without_plain_jewels(&base_set.equipment, &base_set.plain_jewels, &key)
                            .unwrap_or_else(|| self.equipment_for(game, parser, &p1_tin, base_set.weapon_set)),
                    )
                } else {
                    Cow::Owned(self.equipment_for(game, parser, &p1_tin, base_set.weapon_set))
                };
                let other = || {
                    let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                    (&o.tree_input, &*o.equipment)
                };
                let res_pools = [true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool];
                let ic_arg = Some((&base_set.init_cache, p1_eq_reused, p1_diff.patch.as_ref()));
                let (pass1, mut p1_trace, p1_guard) = run_pass1_traced_pools_out(pack, game, cat, &self.doc, opts, &self.config, ws, &p1_tin, &p1_eq, &other, res_pools, forced_attrs, ic_arg);
                p1_trace.merge(&self.eq_read);
                let same_as_base = pass1 == self.main_pass1.output;
                Arc::new(P1OverlayEntry {
                    pass1,
                    p1_trace,
                    p1_guard,
                    forced_attrs,
                    same_as_base,
                    hits: std::sync::atomic::AtomicU32::new(0),
                    p2_lazy: std::sync::OnceLock::new(),
                })
            })
        }))
    }

    /// Lazily build and cache [`P1OverlayP2`] on `entry` once a `!same_as_base` Pass-1 overlay key
    /// is hit repeatedly (`>= 2` times), skipping cache construction for 1-hit keys.
    // @spec CAP-09#6.2, CAP-08#5
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_p1_overlay_p2<'a>(
        &self,
        entry: &'a P1OverlayEntry,
        game: &GameData,
        cat: &SkillCatalog,
        opts: &Phase2Options,
        ws: u8,
    ) -> Option<&'a P1OverlayP2> {
        if let Some(cached) = entry.p2_lazy.get() {
            return cached.as_ref();
        }
        if entry.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        entry
            .p2_lazy
            .get_or_init(|| {
                let base_c = self.main_p2_cache.as_ref()?;
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let base_attrs = entry.forced_attrs.or_else(|| entry.p1_guard.as_ref().map(|g| g.bounds.base)).or_else(|| self.main_pass1.attr_guard.as_ref().map(|g| g.bounds.base));
                let (c, off, min, minion_read) = ReadTrace::isolated(|| {
                    let (mut c, off, min, mread) = build_sweep_p2_cache_for_level(
                        game,
                        cat,
                        &self.doc,
                        opts,
                        &self.config,
                        ws,
                        &base_set.tree_input,
                        &base_set.equipment,
                        &entry.pass1,
                        base_attrs,
                        &self.main_offdef_plan,
                        base_c,
                        &self.main_offdef_minion_read,
                        &self.eq_read,
                        Some(&base_set.init_cache),
                    );
                    if c.minion_base.is_some() {
                        let ropts = SweepRunOpts {
                            skip_minion_defence: true,
                            plan: &self.main_offdef_plan,
                            attr_base: base_attrs,
                            run_poff: false,
                            run_minion: true,
                            init_cache: Some(&base_set.init_cache),
                            equip_reused: true,
                            jewel_init: None,
                            pure_add_nodes: Some(&[]),
                            node_patch: None,
                            skip_perform: true,
                            skip_pre_def: false,
                            run_wither: false,
                            run_exposure: false,
                            reuse_skills: true,
                            reuse_ailments: true,
                            use_fast_minion: true,
                            fast_minion_skip_pools: true,
                            fast_minion_skip_asm: true,
                            p2_cache: Some(&c),
                            base_offence: &off,
                            base_minion: min.as_ref(),
                        };
                        let check = run_pass2_sweep(game, cat, &self.doc, opts, &self.config, ws, &base_set.tree_input, &base_set.equipment, Cow::Borrowed(&entry.pass1), &ropts);
                        let ok = min.as_ref().and_then(|m| m.get("CombinedDPS")).map(f64::to_bits)
                            == check.minion_output("CombinedDPS").map(f64::to_bits);
                        if !ok {
                            c.minion_base = None;
                        }
                    }
                    (c, off, min, mread)
                });
                let base_poff_differs = off.get("CombinedDPS").map(f64::to_bits)
                    != self.main_no_ehp_eval.offence.output.get("CombinedDPS").map(f64::to_bits);
                Some(P1OverlayP2 { p2_cache: c, base_offence: off, base_minion: min, base_poff_differs, minion_read })
            })
            .as_ref()
    }

    /// Lightweight sweep evaluation for main-stage-only sweeps (e.g. `offence/defence`, `TotalEHP`,
    /// `Life`, `CombinedDPS`, `Minion.CombinedDPS`) scoped to [`SweepChannel`] (`OffenceOnly` /
    /// `DefenceOnly` for factored `offence_defence` Power Report evaluation): returns `None` when
    /// the base evaluation is provably reused (zero work), else returns [`SweepOutputs`] computed
    /// via [`run_pass2_sweep`] with zero `ConfigContext` / diagnostics / `MinionEvaluation` `ModDB` clones.
    // @spec CAP-09#6.2, CAP-09#7.3, CAP-09#7.4
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_tree_delta_sweep_ex(
        &self,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        edit: &TreeEdit,
        need_ehp: bool,
        skip_minion_defence: bool,
        offdef_only: bool,
        channel: SweepChannel,
    ) -> Option<SweepOutputs> {
        let mut diffs = [Some(self.tree_diff_sweep(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff_sweep(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = [RefCell::new(diffs[0].as_mut().and_then(|d| d.rebuilt.take())), RefCell::new(diffs[1].as_mut().and_then(|d| d.rebuilt.take()))];
        let cx = DeltaCtx { snap: self, game, parser, cat, edit, structural, diffs, rebuilt, cells: Default::default() };

        let use_offdef_p1 = offdef_only && !need_ehp && cx.p1_offdef_safe();
        let (p1_read, p1_guard) = if use_offdef_p1 {
            (&self.main_pass1_offdef_read, self.main_pass1_offdef_attr_guard.as_ref())
        } else {
            (&self.main_pass1.read, self.main_pass1.attr_guard.as_ref())
        };
        let p1_trace_affected = cx.affects(p1_read);
        let p1_affected = p1_trace_affected || cx.pass1_affects_with(p1_read, p1_guard);
        let read = if need_ehp {
            &self.main_read
        } else if offdef_only {
            &self.main_offdef_read
        } else {
            &self.main_no_ehp_read
        };
        let active_hit = match channel {
            SweepChannel::DefenceOnly if offdef_only && !need_ehp => cx.affects(&self.main_offdef_def_read),
            SweepChannel::OffenceOnly if offdef_only && !need_ehp => cx.affects(&self.main_offdef_poff_read) || cx.affects(&self.main_offdef_minion_read),
            _ => cx.affects(read),
        };
        if !p1_affected && !active_hit {
            return None;
        }
        let opts = if need_ehp {
            Cow::Borrowed(&self.opts)
        } else {
            Cow::Owned(Phase2Options { build: BuildOptions { skip_ehp: true, ..self.opts.build.clone() }, ..self.opts.clone() })
        };
        let ws = eval_weapon_set(&self.doc, &opts);
        let ws_idx = usize::from(ws.clamp(1, 2) - 1);
        let cur = cx.set_ex(ws, Some(opts.build.perform.buff_mode));
        let equip_reused = Arc::ptr_eq(&cur.equipment, &self.sets[ws_idx].equipment);
        let plain_jewels_only = cx.diffs[ws_idx]
            .as_ref()
            .is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(&self.sets[ws_idx], |m| self.sets[ws_idx].equipment_read.mod_can_affect(m)));
        let equip_safe_for_cache = equip_reused || plain_jewels_only;

        // Attr-level cache: when Pass 1 only fired due to `Pass1AttrGuard` crossing a granted-skill
        // level threshold (no other Pass-1 read affected), reuse a deterministic per-level entry.
        let attr_level_entry: Option<(Arc<AttrLevelEntry>, [f64; 3])> = if !p1_trace_affected
            && p1_affected
            && use_offdef_p1
            && !cx.structural
            && equip_safe_for_cache
        {
            p1_guard.and_then(|g| {
                let new_attrs = cx.pass1_attr_delta(g)?;
                let lv_key = g.bounds.levels_for(new_attrs);
                Some((self.get_or_build_attr_level(pack, game, cat, &opts, ws, lv_key, new_attrs), new_attrs))
            })
        } else {
            None
        };
        let attr_level_p2: Option<&P1OverlayP2> = if let Some((entry, _)) = &attr_level_entry {
            self.get_or_build_attr_level_p2(entry, game, cat, &opts, ws)
        } else {
            None
        };
        let mut p1_uncached = p1_affected && attr_level_p2.is_none();

        // Effects-only Pass-1 fast path: when Pass 1 fired ONLY on `collect_effects` reads (e.g.
        // `CurseEffect`, `CurseEffectOnSelf`, `Magnitude`, `EnemyModifier`, `BuffEffect`,
        // `AuraEffect`) and Stage A (skill resolution + minion setups + reservations) is inert,
        // skip `p1_overlay_cache` and recompute only `collect_effects` over cached Stage-A skills.
        let p1_effects_only = p1_uncached
            && attr_level_entry.is_none()
            && use_offdef_p1
            && !cx.structural
            && equip_safe_for_cache
            && self.main_pass1_stage_a.as_ref().is_some_and(|sa| !cx.affects(&sa.read) && !cx.pass1_affects_with(&sa.read, p1_guard));

        // General Pass-1 overlay cache: when Pass 1 fired on a plain patch (e.g. `GemProperty`,
        // `CurseEffect`, `Magnitude`, `EnemyModifier` on repeated path prefixes), factor out ONLY
        // the `p1_read`-affecting nodes/jewels, cache `(Pass1Output, p1_trace, p1_guard, p2_cache)`
        // on `base + p1_key`, and reuse whenever the remaining non-`p1` mods are provably inert.
        let p1_overlay_entry: Option<Arc<P1OverlayEntry>> = if p1_uncached
            && attr_level_entry.is_none()
            && !p1_effects_only
            && use_offdef_p1
            && !cx.structural
            && equip_safe_for_cache
            && !self.uses_ws2
            && !p1_read.stats.contains_key("Multiplier:AllocatedNotable")
            && !p1_read.stats.contains_key("Multiplier:AllocatedMastery")
        {
            cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref()).and_then(|patch| {
                let base_set = &self.sets[ws_idx];
                let mut p1_key: Vec<(bool, u32)> = Vec::new();
                let mut rest_mods: Vec<&Mod> = Vec::new();
                let mut ok = true;
                enum OpRef<'a> { Insert(&'a NodeInput), Remove(usize) }
                let mut ops_buf: Vec<OpRef<'_>> = Vec::new();
                match patch {
                    NodePatch::Insert { node, .. } => ops_buf.push(OpRef::Insert(node)),
                    NodePatch::Remove { pos } => ops_buf.push(OpRef::Remove(*pos)),
                    NodePatch::Batch(ops) => {
                        ops_buf.reserve(ops.len());
                        for op in ops {
                            match op {
                                PatchOp::Insert { node, .. } => ops_buf.push(OpRef::Insert(node)),
                                PatchOp::Remove { pos } => ops_buf.push(OpRef::Remove(*pos)),
                            }
                        }
                    }
                }
                for op in ops_buf {
                    match op {
                        OpRef::Insert(node) => {
                            if node.alloc_mode != 0 || node.kind == NodeKind::Keystone {
                                ok = false;
                                break;
                            }
                            if node.mods.iter().any(|m| self.mod_can_affect(cat, p1_read, m)) {
                                p1_key.push((true, node.id));
                            } else {
                                rest_mods.extend(node.mods.iter());
                            }
                        }
                        OpRef::Remove(pos) => {
                            let Some(old) = base_set.tree_input.nodes.get(pos) else {
                                ok = false;
                                break;
                            };
                            if old.alloc_mode != 0 || old.kind == NodeKind::Keystone {
                                ok = false;
                                break;
                            }
                            let pj_mods: &[Mod] = base_set.plain_jewels.get(&old.id).map_or(&[], |pj| pj.diff_mods.as_slice());
                            if old.mods.iter().chain(pj_mods.iter()).any(|m| self.mod_can_affect(cat, p1_read, m)) {
                                p1_key.push((false, old.id));
                            } else {
                                rest_mods.extend(old.mods.iter());
                                rest_mods.extend(pj_mods.iter());
                            }
                        }
                    }
                }
                if !ok || p1_key.is_empty() || p1_key.len() > 16 {
                    return None;
                }
                p1_key.sort_unstable();
                // Gate `p1_overlay_cache` construction on 2nd+ hit of `p1_key`: 1-hit keys run
                // fast `run_pass1_cached` directly instead of paying for traced cache construction.
                let repeated = match self.p1_key_seen.lock() {
                    Ok(mut g) => g.insert(p1_key.clone(), ()).is_some(),
                    Err(_) => true,
                };
                if !repeated {
                    return None;
                }
                let entry = self.get_or_build_p1_overlay(pack, game, parser, cat, &opts, ws, p1_key.clone(), Vec::new(), None);
                if rest_mods.iter().any(|m| self.mod_can_affect(cat, &entry.p1_trace, m)) {
                    return None;
                }
                if let Some(g) = &entry.p1_guard {
                    let pure_add = edit.remove.is_empty() && edit.attr.is_empty();
                    let pure_rem = edit.add.is_empty() && edit.add_mode.is_empty() && edit.attr.is_empty() && edit.grant.is_empty();
                    match check_mods_attr_guard(g, &rest_mods, pure_add, pure_rem) {
                        AttrGuardCheck::Unchanged => {}
                        AttrGuardCheck::Unsupported => return None,
                        AttrGuardCheck::Crossed(new_attrs) => {
                            let lv_key = g.bounds.levels_for(new_attrs);
                            let lv_entry = self.get_or_build_p1_overlay(pack, game, parser, cat, &opts, ws, p1_key, lv_key, Some(new_attrs));
                            if rest_mods.iter().any(|m| self.mod_can_affect(cat, &lv_entry.p1_trace, m)) {
                                return None;
                            }
                            return Some(lv_entry);
                        }
                    }
                }
                Some(entry)
            })
        } else {
            None
        };
        let p1_overlay_p2: Option<&P1OverlayP2> = if let Some(entry) = &p1_overlay_entry {
            ReadTrace::record_merge(&entry.p1_trace);
            if let Some(g) = &entry.p1_guard {
                record_attr_guard_axes(g);
            }
            if entry.same_as_base {
                p1_uncached = false;
                if offdef_only && !need_ehp && !cx.affects(&self.main_offdef_p2_read) {
                    return None;
                }
                None
            } else {
                let p2 = self.get_or_build_p1_overlay_p2(entry, game, cat, &opts, ws);
                if p2.is_some() {
                    p1_uncached = false;
                }
                p2
            }
        } else {
            None
        };

        let other = || {
            let o = cx.set(3 - ws);
            (&*o.tree_input, &*o.equipment)
        };
        let node_patch = if cur.tree_borrowed_for_patch {
            cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref())
        } else {
            None
        };
        let pure_add_vec: Option<Vec<&NodeInput>> = if equip_reused && !cx.structural {
            match cx.diffs[ws_idx].as_ref() {
                Some(d) if d.is_empty() => Some(Vec::new()),
                Some(d) => match d.patch.as_ref() {
                    Some(NodePatch::Insert { node, .. }) => Some(vec![node]),
                    Some(NodePatch::Batch(ops)) if ops.iter().all(|op| matches!(op, PatchOp::Insert { .. })) => Some(
                        ops.iter()
                            .filter_map(|op| match op {
                                PatchOp::Insert { node, .. } => Some(node),
                                PatchOp::Remove { .. } => None,
                            })
                            .collect(),
                    ),
                    _ => None,
                },
                None => None,
            }
        } else {
            None
        };
        let mut p1_stage_a_reused = false;
        let mut p1_enemy_fx_only = false;
        let pass1: Cow<'_, Pass1Output> = if !p1_affected {
            Cow::Borrowed(&self.main_pass1.output)
        } else if let Some((entry, _)) = &attr_level_entry {
            Cow::Borrowed(&entry.pass1)
        } else if let Some(entry) = &p1_overlay_entry {
            if entry.same_as_base {
                Cow::Borrowed(&self.main_pass1.output)
            } else {
                Cow::Borrowed(&entry.pass1)
            }
        } else if p1_effects_only {
            let sa = self.main_pass1_stage_a.as_ref().expect("p1_effects_only");
            let skip_p1_def_tail = !self.main_pass1_needs_def_tail
                && !sa.def_tail_needed
                && !cx.any_diff_mod(|m| {
                    m.tags.iter().any(|t| {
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
                });
            let base_p1 = &self.main_pass1.output;
            let fresh_fx = run_pass1_effects_only(
                game,
                cat,
                &self.doc,
                &opts,
                &self.config,
                &cur.tree_input,
                &cur.equipment,
                sa,
                &base_p1.effects,
                Some(&self.sets[ws_idx].init_cache),
                equip_reused,
                cur.jewel_init.as_deref(),
                pure_add_vec.as_deref(),
                node_patch,
                skip_p1_def_tail,
            );
            if fresh_fx == base_p1.effects {
                p1_uncached = false;
                if offdef_only && !need_ehp && !cx.affects(&self.main_offdef_p2_read) {
                    return None;
                }
                Cow::Borrowed(base_p1)
            } else {
                p1_stage_a_reused = true;
                let base_fx = &base_p1.effects;
                p1_enemy_fx_only = fresh_fx.player_mods == base_fx.player_mods
                    && fresh_fx.player_conditions == base_fx.player_conditions
                    && fresh_fx.player_multipliers == base_fx.player_multipliers
                    && fresh_fx.minion_buffs == base_fx.minion_buffs
                    && fresh_fx.exposure == base_fx.exposure
                    && fresh_fx.frost_bomb_exposure_cap.to_bits() == base_fx.frost_bomb_exposure_cap.to_bits();
                let mut out = base_p1.clone();
                out.effects = fresh_fx;
                Cow::Owned(out)
            }
        } else {
            let p1_pools = (use_offdef_p1 && !cx.structural).then_some([true, !self.main_offdef_plan.skip_mana_pool, !self.main_offdef_plan.skip_spirit_pool]);
            let skip_p1_def_tail = use_offdef_p1
                && !cx.structural
                && !self.main_pass1_needs_def_tail
                && !cx.any_diff_mod(|m| {
                    m.tags.iter().any(|t| {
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
                });
            let fresh = run_pass1_cached(
                pack,
                game,
                cat,
                &self.doc,
                &opts,
                &self.config,
                ws,
                &cur.tree_input,
                &cur.equipment,
                &other,
                Some(&self.sets[ws_idx].init_cache),
                equip_reused,
                cur.jewel_init.as_deref(),
                pure_add_vec.as_deref(),
                node_patch,
                p1_pools,
                skip_p1_def_tail,
            );
            if fresh == self.main_pass1.output {
                p1_uncached = false;
                if offdef_only && !need_ehp && !cx.affects(&self.main_offdef_p2_read) {
                    return None;
                }
                Cow::Borrowed(&self.main_pass1.output)
            } else {
                Cow::Owned(fresh)
            }
        };

        let off_skip_perform_safe = channel == SweepChannel::OffenceOnly
            && offdef_only
            && !need_ehp
            && !self.main_offdef_plan.is_full()
            && !cx.any_diff_mod(|m| is_off_unsafe_mod_for(m, &self.main_offdef_poff_read) || is_off_unsafe_mod_for(m, &self.main_offdef_minion_read));
        let p1_player_fx_same = !p1_uncached
            || p1_enemy_fx_only
            || (pass1.effects.player_conditions == self.main_pass1.output.effects.player_conditions
                && (pass1.effects.player_mods == self.main_pass1.output.effects.player_mods
                    || !pass1.effects.player_mods.iter().any(|m| is_off_unsafe_mod_for(m, &self.main_offdef_poff_read) || is_off_unsafe_mod_for(m, &self.main_offdef_minion_read))));
        let plan = if offdef_only
            && !need_ehp
            && (!p1_uncached || p1_stage_a_reused || attr_level_entry.is_some() || (channel == SweepChannel::OffenceOnly && p1_player_fx_same))
            && cx.offdef_plan_safe(&self.main_offdef_plan)
        {
            if channel == SweepChannel::OffenceOnly && off_skip_perform_safe && self.main_off_plan.skip_defence_core && p1_player_fx_same {
                &self.main_off_plan
            } else {
                &self.main_offdef_plan
            }
        } else {
            &OffDefPlan::NONE
        };
        let base_eval = if need_ehp { &self.base_eval } else { &self.main_no_ehp_eval };
        let has_minion = base_eval.minion.is_some();
        let active_p2_ov = attr_level_p2.or(p1_overlay_p2);
        let (base_offence, base_minion): (&Output, Option<&Output>) = if let Some(p2) = active_p2_ov {
            (&p2.base_offence, p2.base_minion.as_ref())
        } else {
            (&base_eval.offence.output, base_eval.minion.as_ref().map(|m| &m.output))
        };
        let (run_poff, run_minion) = if channel == SweepChannel::DefenceOnly && offdef_only && !need_ehp {
            (false, false)
        } else if offdef_only && !need_ehp && !p1_uncached && !cx.structural {
            if let Some(p2) = active_p2_ov {
                (p2.base_poff_differs || cx.affects(&self.main_offdef_poff_read), has_minion && cx.affects(&p2.minion_read))
            } else {
                (cx.affects(&self.main_offdef_poff_read), has_minion && cx.affects(&self.main_offdef_minion_read))
            }
        } else {
            (true, true)
        };
        let p2_cache = if let Some(p2) = active_p2_ov {
            Some(&p2.p2_cache)
        } else if attr_level_entry.is_some() {
            None
        } else {
            self.main_p2_cache.as_ref()
        };
        let skip_perform = !p1_uncached
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.is_some_and(|c| !cx.affects(if off_skip_perform_safe { &c.off_perform_read } else { &c.perform_read }));
        let skip_pre_def = !skip_perform
            && !p1_uncached
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.is_some_and(|c| !cx.affects(&c.pre_def_read));
        let (run_wither, run_exposure) = if skip_perform || skip_pre_def {
            match p2_cache {
                Some(c) if c.wither_separable => (cx.affects(&c.wither_read), cx.affects(&c.exposure_read)),
                _ => (false, false),
            }
        } else {
            (false, false)
        };
        let reuse_skills = (!p1_uncached || p1_enemy_fx_only)
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.is_some_and(|c| !cx.affects(&c.skill_build_read));
        let reuse_ailments = reuse_skills
            && p2_cache.is_some_and(|c| {
                !cx.affects(&c.ailments_read)
                    && (!p1_enemy_fx_only
                        || (!pass1.effects.enemy_mods.iter().any(|m| c.ailments_read.mod_can_affect(m))
                            && !pass1.effects.enemy_conditions.iter().any(|cn| c.ailments_read.actor_conditions.contains(cn.as_str()))))
            });
        let use_fast_minion = skip_minion_defence
            && run_minion
            && (!p1_uncached || p1_enemy_fx_only)
            && !cx.structural
            && equip_safe_for_cache
            && p2_cache.and_then(|c| c.minion_base.as_ref()).is_some_and(|mb| {
                !cx.affects(&mb.extra_aura_read)
                    && !cx.any_diff_mod(|m| {
                        m.name == "MinionModifier"
                            && !matches!(&m.value, ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) if crate::minions::minion_inner_mod_fast_safe(mb, inner))
                    })
            });
        let attr_base = match &attr_level_entry {
            Some((_, new_attrs)) => Some(*new_attrs),
            None => match &p1_overlay_entry {
                Some(entry) => entry.forced_attrs.or_else(|| entry.p1_guard.as_ref().map(|g| g.bounds.base)),
                None if !p1_affected => self.main_pass1.attr_guard.as_ref().map(|g| g.bounds.base),
                None => None,
            },
        };
        let (fast_minion_skip_pools, fast_minion_skip_asm) = if use_fast_minion {
            if let Some(mb) = p2_cache.and_then(|c| c.minion_base.as_ref()) {
                let mut sp = mb.pools_skip_safe && !mb.off_reads_pools;
                let mut sa = sp && mb.asm_skip_safe;
                if sp {
                    cx.any_diff_mod(|m| {
                        if m.name != "MinionModifier" {
                            return false;
                        }
                        if let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) = &m.value {
                            if !crate::minions::minion_inner_mod_pool_skip_safe(inner) {
                                sp = false;
                                sa = false;
                                return true;
                            }
                            if sa && mb.asm_read.mod_can_affect(inner) {
                                sa = false;
                            }
                        } else {
                            sp = false;
                            sa = false;
                            return true;
                        }
                        false
                    });
                }
                (sp, sa)
            } else {
                (false, false)
            }
        } else {
            (false, false)
        };
        let ropts = SweepRunOpts {
            skip_minion_defence,
            plan,
            attr_base,
            run_poff,
            run_minion,
            init_cache: Some(&self.sets[ws_idx].init_cache),
            equip_reused,
            jewel_init: cur.jewel_init.as_deref(),
            pure_add_nodes: pure_add_vec.as_deref(),
            node_patch,
            skip_perform,
            skip_pre_def,
            run_wither,
            run_exposure,
            reuse_skills,
            reuse_ailments,
            use_fast_minion,
            fast_minion_skip_pools,
            fast_minion_skip_asm,
            p2_cache,
            base_offence,
            base_minion,
        };
        Some(run_pass2_sweep(game, cat, &self.doc, &opts, &self.config, ws, &cur.tree_input, &cur.equipment, pass1, &ropts))
    }

    /// Lazily look up or build the deterministic [`FullDpsP1Entry`] for a granted-skill level tuple
    /// `lv_key` on weapon set `ws` (for Full DPS overlays that only cross `Pass1AttrGuard`).
    // @spec CAP-09#6.2, CAP-08#6.6, CAP-06#6.2
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_fulldps_shared_attr_level(
        &self,
        f: &FullDpsSnapshot,
        pack: &Pack,
        game: &GameData,
        cat: &SkillCatalog,
        ws: u8,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: [f64; 3],
    ) -> Arc<FullDpsP1Entry> {
        let ws_idx = usize::from(ws.clamp(1, 2) - 1);
        let cache = &f.shared_attr_cache[ws_idx];
        let cell = {
            let hit = cache.read().ok().and_then(|g| g.get(&lv_key).cloned());
            match hit {
                Some(c) => c,
                None => match cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(lv_key).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        Arc::clone(cell.get_or_init(|| {
            ReadTrace::isolated(|| {
                let base_set = &self.sets[ws_idx];
                let other = || {
                    let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                    (&o.tree_input, &*o.equipment)
                };
                let (sh, mut p1_trace, p1_guard) = run_pass1_shared_traced_overlay(
                    pack,
                    game,
                    cat,
                    &f.doc,
                    &f.options.build,
                    &self.config,
                    ws,
                    &base_set.tree_input,
                    &base_set.equipment,
                    &other,
                    Some(forced_attrs),
                    Some((&base_set.init_cache, true, None)),
                );
                p1_trace.merge(&self.eq_read);
                let same_as_base = f.shared_base[ws_idx].as_ref().is_some_and(|b| b.base() == sh.base() && b.skills == sh.skills);
                let skills_same = sh.skills.iter().filter(|s| selected(s, &f.options.selection)).eq(f.skills.iter());
                Arc::new(FullDpsP1Entry {
                    p1_key: Vec::new(),
                    shared: sh,
                    p1_trace,
                    p1_guard,
                    same_as_base,
                    skills_same,
                    forced_attrs: Some(forced_attrs),
                    hits: std::sync::atomic::AtomicU32::new(0),
                    p2_lazy: std::sync::OnceLock::new(),
                })
            })
        }))
    }

    /// Lazily look up or build the deterministic [`FullDpsP1Entry`] for a repeated Pass-1 overlay
    /// `(p1_key, lv_key)` on `base + p1_key` (with optional `forced_attrs`).
    // @spec CAP-09#6.2, CAP-08#6.6, CAP-08#6.1
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_fulldps_p1_overlay(
        &self,
        f: &FullDpsSnapshot,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        ws: u8,
        p1_key: Vec<(bool, u32)>,
        lv_key: Vec<(usize, u32)>,
        forced_attrs: Option<[f64; 3]>,
    ) -> Arc<FullDpsP1Entry> {
        let ws_idx = usize::from(ws.clamp(1, 2) - 1);
        let cache = &f.shared_p1_overlay_cache[ws_idx];
        let cache_key = (p1_key, lv_key);
        let cell = {
            let hit = cache.read().ok().and_then(|g| g.get(&cache_key).cloned());
            match hit {
                Some(c) => c,
                None => match cache.write() {
                    Ok(mut g) => Arc::clone(g.entry(cache_key.clone()).or_insert_with(|| Arc::new(std::sync::OnceLock::new()))),
                    Err(_) => Arc::new(std::sync::OnceLock::new()),
                },
            }
        };
        let p1_key = cache_key.0;
        Arc::clone(cell.get_or_init(|| {
            ReadTrace::isolated(|| {
                let base_set = &self.sets[ws_idx];
                let mut p1_edit = TreeEdit::default();
                for &(is_ins, h) in &p1_key {
                    if is_ins {
                        p1_edit.add.push(h);
                    } else {
                        p1_edit.remove.push(h);
                    }
                }
                let p1_diff = self.tree_diff(parser, ws, &p1_edit);
                let p1_tin = match p1_diff.patch.as_ref() {
                    Some(p) => p.apply(&base_set.tree_input),
                    None => match p1_diff.rebuilt {
                        Some((_, t)) => t,
                        None => tree_input(&p1_edit.apply(parser, &base_set.effective), Arc::clone(&base_set.tree_input.passive_catalog)),
                    },
                };
                let p1_eq_reused = p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods);
                let p1_eq: Cow<'_, EquipmentState> = if p1_eq_reused {
                    Cow::Borrowed(&base_set.equipment)
                } else if !p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods) {
                    let mut key = p1_diff.removed_jewels.clone();
                    key.sort_unstable();
                    Cow::Owned(
                        equipment_without_plain_jewels(&base_set.equipment, &base_set.plain_jewels, &key)
                            .unwrap_or_else(|| self.equipment_for(game, parser, &p1_tin, base_set.weapon_set)),
                    )
                } else {
                    Cow::Owned(self.equipment_for(game, parser, &p1_tin, base_set.weapon_set))
                };
                let other = || {
                    let o = &self.sets[usize::from((3 - ws).clamp(1, 2) - 1)];
                    (&o.tree_input, &*o.equipment)
                };
                let ic_arg = Some((&base_set.init_cache, p1_eq_reused, p1_diff.patch.as_ref()));
                let (sh, mut p1_trace, p1_guard) = run_pass1_shared_traced_overlay(
                    pack,
                    game,
                    cat,
                    &f.doc,
                    &f.options.build,
                    &self.config,
                    ws,
                    &p1_tin,
                    &p1_eq,
                    &other,
                    forced_attrs,
                    ic_arg,
                );
                p1_trace.merge(&self.eq_read);
                let same_as_base = f.shared_base[ws_idx].as_ref().is_some_and(|b| b.base() == sh.base() && b.skills == sh.skills);
                let skills_same = sh.skills.iter().filter(|s| selected(s, &f.options.selection)).eq(f.skills.iter());
                Arc::new(FullDpsP1Entry {
                    p1_key,
                    shared: sh,
                    p1_trace,
                    p1_guard,
                    same_as_base,
                    skills_same,
                    forced_attrs,
                    hits: std::sync::atomic::AtomicU32::new(0),
                    p2_lazy: std::sync::OnceLock::new(),
                })
            })
        }))
    }

    /// Lazily build and cache [`FullDpsP1OverlayP2`] on a repeated [`FullDpsP1Entry`] starting on
    /// its 2nd hit so 1-hit Pass-1 keys skip Pass-2 cache construction.
    // @spec CAP-09#6.2, CAP-08#6.6, CAP-08#5
    #[allow(clippy::too_many_arguments)]
    fn get_or_build_fulldps_p1_p2<'a>(
        &self,
        f: &FullDpsSnapshot,
        entry: &'a FullDpsP1Entry,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        ws: u8,
    ) -> Option<&'a FullDpsP1OverlayP2> {
        if entry.same_as_base || !entry.skills_same {
            return None;
        }
        if let Some(cached) = entry.p2_lazy.get() {
            return cached.as_ref();
        }
        if entry.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        entry
            .p2_lazy
            .get_or_init(|| {
                let ws_idx = usize::from(ws.clamp(1, 2) - 1);
                let base_set = &self.sets[ws_idx];
                let p2 = ReadTrace::isolated(|| {
                    let p1_pair: Option<(TreeInput, EquipmentState)> = if entry.p1_key.is_empty() {
                        None
                    } else {
                        let mut p1_edit = TreeEdit::default();
                        for &(is_ins, h) in &entry.p1_key {
                            if is_ins {
                                p1_edit.add.push(h);
                            } else {
                                p1_edit.remove.push(h);
                            }
                        }
                        let p1_diff = self.tree_diff(parser, ws, &p1_edit);
                        let p1_tin = match p1_diff.patch.as_ref() {
                            Some(p) => p.apply(&base_set.tree_input),
                            None => match p1_diff.rebuilt {
                                Some((_, t)) => t,
                                None => tree_input(&p1_edit.apply(parser, &base_set.effective), Arc::clone(&base_set.tree_input.passive_catalog)),
                            },
                        };
                        let p1_eq_reused = p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods);
                        let p1_eq = if p1_eq_reused {
                            (*base_set.equipment).clone()
                        } else if !p1_diff.removed_jewels.is_empty() && !p1_diff.structural && !base_set.equipment_read.any_can_affect(&p1_diff.mods) {
                            let mut key = p1_diff.removed_jewels.clone();
                            key.sort_unstable();
                            equipment_without_plain_jewels(&base_set.equipment, &base_set.plain_jewels, &key)
                                .unwrap_or_else(|| self.equipment_for(game, parser, &p1_tin, base_set.weapon_set))
                        } else {
                            self.equipment_for(game, parser, &p1_tin, base_set.weapon_set)
                        };
                        Some((p1_tin, p1_eq))
                    };
                    build_fulldps_p1_overlay_p2(
                        game,
                        cat,
                        &f.doc,
                        &f.options.build,
                        &self.config,
                        ws,
                        &base_set.tree_input,
                        &base_set.equipment,
                        p1_pair.as_ref().map(|(t, _)| t),
                        p1_pair.as_ref().map(|(_, e)| e),
                        &base_set.init_cache,
                        &self.eq_read,
                        &f.groups,
                        &f.passes,
                        &entry.shared,
                        entry.forced_attrs,
                    )
                });
                Some(p2)
            })
            .as_ref()
    }

    /// Fast sweep evaluation for Full-DPS-only sweeps (`FullDPS`, `FullDotDPS`, `AllDPS` when
    /// `FullDPS` has rows): uses `tree_diff_sweep`, `PlainJewelInitCache`, cached `SharedPass1`
    /// (`AttrLevelCache` + `CachedPass1StageA` + `run_pass1_shared_cached`), shared per-`(ws, main_skill)`
    /// post-perform `Env`s with offence-only `off_plan` (`skip_defence_core`), and per-pass
    /// minimal traces + `CachedActiveSkill` / `CachedAilments` / `CachedMinionBase` + cached
    /// `InfernalLegion`. Returns `None` when the base [`FullDpsResult`] is provably reused.
    // @spec CAP-09#6.2, CAP-09#7.3, CAP-09#7.4, CAP-08#6.6
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn evaluate_fulldps_sweep(
        &self,
        pack: &Pack,
        game: &GameData,
        parser: &ModParser,
        cat: &SkillCatalog,
        edit: &TreeEdit,
    ) -> Option<Arc<FullDpsResult>> {
        let f = self.fulldps.as_ref()?;
        let mut diffs = [Some(self.tree_diff_sweep(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff_sweep(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let rebuilt = [RefCell::new(diffs[0].as_mut().and_then(|d| d.rebuilt.take())), RefCell::new(diffs[1].as_mut().and_then(|d| d.rebuilt.take()))];
        let cx = DeltaCtx { snap: self, game, parser, cat, edit, structural, diffs, rebuilt, cells: Default::default() };

        // Quick inert check across the skill list and every pass using minimal verified traces.
        let skills_affected = cx.pass1_affects_with(&f.skills_read, f.skills_guard.as_ref());
        let any_pass_hit = skills_affected
            || f.passes.iter().any(|p| match &p.fast {
                Some(pf) if pf.verified => cx.pass1_affects_with(&p.pass1.read, p.pass1.attr_guard.as_ref()) || cx.affects(&pf.p2_read),
                _ => cx.affects(&p.read),
            });
        if !any_pass_hit {
            return None;
        }

        // Lazy per-weapon-set `SharedPass1` computation using AttrLevelCache / CachedPass1StageA /
        // `shared_p1_overlay_cache` / cached Pass 1.
        struct WsShared {
            sh: Cow<'static, SharedPass1>,
            p1_enemy_fx_only: bool,
            p1_unchanged_from_base: bool,
            attr_base: Option<[f64; 3]>,
            entry: Option<Arc<FullDpsP1Entry>>,
        }
        let shared_cells: [OnceCell<WsShared>; 2] = [OnceCell::new(), OnceCell::new()];
        let get_shared = |ws: u8| -> &WsShared {
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            shared_cells[ws_idx].get_or_init(|| {
                let p1_read = &f.shared_read[ws_idx];
                let p1_guard = f.shared_guard[ws_idx].as_ref();
                let p1_trace_affected = cx.affects(p1_read);
                let p1_affected = p1_trace_affected || cx.pass1_affects_with(p1_read, p1_guard);
                if !p1_affected {
                    if let Some(base_sh) = f.shared_base[ws_idx].as_ref() {
                        return WsShared {
                            sh: Cow::Owned(base_sh.clone()),
                            p1_enemy_fx_only: false,
                            p1_unchanged_from_base: true,
                            attr_base: p1_guard.map(|g| g.bounds.base),
                            entry: None,
                        };
                    }
                }
                let cur = cx.set_ex(ws, Some(f.options.build.perform.buff_mode));
                let equip_reused = Arc::ptr_eq(&cur.equipment, &self.sets[ws_idx].equipment);
                let plain_jewels_only = cx.diffs[ws_idx]
                    .as_ref()
                    .is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(&self.sets[ws_idx], |m| self.sets[ws_idx].equipment_read.mod_can_affect(m)));
                let equip_safe = equip_reused || plain_jewels_only;

                // 1. AttrLevelCache when Pass 1 only crossed `Pass1AttrGuard`.
                if !p1_trace_affected && p1_affected && !cx.structural && equip_safe {
                    if let Some((new_attrs, lv_key)) = p1_guard.and_then(|g| {
                        let na = cx.pass1_attr_delta(g)?;
                        Some((na, g.bounds.levels_for(na)))
                    }) {
                        let entry = self.get_or_build_fulldps_shared_attr_level(f, pack, game, cat, ws, lv_key, new_attrs);
                        ReadTrace::record_merge(&entry.p1_trace);
                        return WsShared {
                            sh: Cow::Owned(entry.shared.clone()),
                            p1_enemy_fx_only: false,
                            p1_unchanged_from_base: entry.same_as_base,
                            attr_base: Some(new_attrs),
                            entry: Some(entry),
                        };
                    }
                }

                let node_patch = if cur.tree_borrowed_for_patch {
                    cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref())
                } else {
                    None
                };
                let pure_add_vec: Option<Vec<&NodeInput>> = if equip_reused && !cx.structural {
                    match cx.diffs[ws_idx].as_ref() {
                        Some(d) if d.is_empty() => Some(Vec::new()),
                        Some(d) => match d.patch.as_ref() {
                            Some(NodePatch::Insert { node, .. }) => Some(vec![node]),
                            Some(NodePatch::Batch(ops)) if ops.iter().all(|op| matches!(op, PatchOp::Insert { .. })) => Some(
                                ops.iter()
                                    .filter_map(|op| match op {
                                        PatchOp::Insert { node, .. } => Some(node),
                                        PatchOp::Remove { .. } => None,
                                    })
                                    .collect(),
                            ),
                            _ => None,
                        },
                        None => None,
                    }
                } else {
                    None
                };
                let skip_p1_def_tail = !cx.structural
                    && !f.shared_def_needed[ws_idx]
                    && !cx.any_diff_mod(|m| {
                        m.tags.iter().any(|t| {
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
                    });

                // 2. Stage-A effects-only fast path (`CurseEffect`, `AuraEffect`, `BuffEffect`, `Magnitude`, `EnemyModifier`).
                if !cx.structural && equip_safe {
                    if let (Some(base_sh), Some(sa)) = (f.shared_base[ws_idx].as_ref(), f.shared_stage_a[ws_idx].as_ref()) {
                        if !cx.affects(&sa.read) && !cx.pass1_affects_with(&sa.read, p1_guard) {
                            let popts = Phase2Options { build: BuildOptions { weapon_set: Some(ws), ..f.options.build.clone() }, main_socket_group: None, main_active_skill: None };
                            let fresh_fx = run_pass1_effects_only(
                                game,
                                cat,
                                &f.doc,
                                &popts,
                                &self.config,
                                &cur.tree_input,
                                &cur.equipment,
                                sa,
                                &base_sh.base().effects,
                                Some(&self.sets[ws_idx].init_cache),
                                equip_reused,
                                cur.jewel_init.as_deref(),
                                pure_add_vec.as_deref(),
                                node_patch,
                                skip_p1_def_tail && !sa.def_tail_needed,
                            );
                            if fresh_fx == base_sh.base().effects {
                                return WsShared {
                                    sh: Cow::Owned(base_sh.clone()),
                                    p1_enemy_fx_only: false,
                                    p1_unchanged_from_base: true,
                                    attr_base: p1_guard.map(|g| g.bounds.base),
                                    entry: None,
                                };
                            }
                            let base_fx = &base_sh.base().effects;
                            let enemy_only = fresh_fx.player_mods == base_fx.player_mods
                                && fresh_fx.player_conditions == base_fx.player_conditions
                                && fresh_fx.player_multipliers == base_fx.player_multipliers
                                && fresh_fx.minion_buffs == base_fx.minion_buffs
                                && fresh_fx.exposure == base_fx.exposure
                                && fresh_fx.frost_bomb_exposure_cap.to_bits() == base_fx.frost_bomb_exposure_cap.to_bits();
                            return WsShared {
                                sh: Cow::Owned(base_sh.with_effects(fresh_fx)),
                                p1_enemy_fx_only: enemy_only,
                                p1_unchanged_from_base: false,
                                attr_base: p1_guard.map(|g| g.bounds.base),
                                entry: None,
                            };
                        }
                    }
                }

                // 3. Repeated Pass-1 overlay cache: factor out ONLY `p1_read`-affecting nodes/jewels
                //    from plain path overlays and cache `(SharedPass1, p1_trace, p1_guard, p2_lazy)`.
                if !cx.structural
                    && equip_safe
                    && !self.uses_ws2
                    && !p1_read.stats.contains_key("Multiplier:AllocatedNotable")
                    && !p1_read.stats.contains_key("Multiplier:AllocatedMastery")
                {
                    let ovr_entry: Option<Arc<FullDpsP1Entry>> = cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref()).and_then(|patch| {
                        let base_set = &self.sets[ws_idx];
                        let mut p1_key: Vec<(bool, u32)> = Vec::new();
                        let mut rest_mods: Vec<&Mod> = Vec::new();
                        let mut ok = true;
                        enum OpRef<'a> { Insert(&'a NodeInput), Remove(usize) }
                        let mut ops_buf: Vec<OpRef<'_>> = Vec::new();
                        match patch {
                            NodePatch::Insert { node, .. } => ops_buf.push(OpRef::Insert(node)),
                            NodePatch::Remove { pos } => ops_buf.push(OpRef::Remove(*pos)),
                            NodePatch::Batch(ops) => {
                                ops_buf.reserve(ops.len());
                                for op in ops {
                                    match op {
                                        PatchOp::Insert { node, .. } => ops_buf.push(OpRef::Insert(node)),
                                        PatchOp::Remove { pos } => ops_buf.push(OpRef::Remove(*pos)),
                                    }
                                }
                            }
                        }
                        for op in ops_buf {
                            match op {
                                OpRef::Insert(node) => {
                                    if node.alloc_mode != 0 || node.kind == NodeKind::Keystone {
                                        ok = false;
                                        break;
                                    }
                                    if node.mods.iter().any(|m| self.mod_can_affect(cat, p1_read, m)) {
                                        p1_key.push((true, node.id));
                                    } else {
                                        rest_mods.extend(node.mods.iter());
                                    }
                                }
                                OpRef::Remove(pos) => {
                                    let Some(old) = base_set.tree_input.nodes.get(pos) else {
                                        ok = false;
                                        break;
                                    };
                                    if old.alloc_mode != 0 || old.kind == NodeKind::Keystone {
                                        ok = false;
                                        break;
                                    }
                                    let pj_mods: &[Mod] = base_set.plain_jewels.get(&old.id).map_or(&[], |pj| pj.diff_mods.as_slice());
                                    if old.mods.iter().chain(pj_mods.iter()).any(|m| self.mod_can_affect(cat, p1_read, m)) {
                                        p1_key.push((false, old.id));
                                    } else {
                                        rest_mods.extend(old.mods.iter());
                                        rest_mods.extend(pj_mods.iter());
                                    }
                                }
                            }
                        }
                        if !ok || p1_key.is_empty() || p1_key.len() > 16 {
                            return None;
                        }
                        p1_key.sort_unstable();
                        let repeated = match f.shared_p1_key_seen[ws_idx].lock() {
                            Ok(mut g) => g.insert(p1_key.clone(), ()).is_some(),
                            Err(_) => true,
                        };
                        if !repeated {
                            return None;
                        }
                        let entry = self.get_or_build_fulldps_p1_overlay(f, pack, game, parser, cat, ws, p1_key.clone(), Vec::new(), None);
                        if rest_mods.iter().any(|m| self.mod_can_affect(cat, &entry.p1_trace, m)) {
                            return None;
                        }
                        if let Some(g) = &entry.p1_guard {
                            let pure_add = edit.remove.is_empty() && edit.attr.is_empty();
                            let pure_rem = edit.add.is_empty() && edit.add_mode.is_empty() && edit.attr.is_empty() && edit.grant.is_empty();
                            match check_mods_attr_guard(g, &rest_mods, pure_add, pure_rem) {
                                AttrGuardCheck::Unchanged => {}
                                AttrGuardCheck::Unsupported => return None,
                                AttrGuardCheck::Crossed(new_attrs) => {
                                    let lv_key = g.bounds.levels_for(new_attrs);
                                    let lv_entry = self.get_or_build_fulldps_p1_overlay(f, pack, game, parser, cat, ws, p1_key, lv_key, Some(new_attrs));
                                    if rest_mods.iter().any(|m| self.mod_can_affect(cat, &lv_entry.p1_trace, m)) {
                                        return None;
                                    }
                                    return Some(lv_entry);
                                }
                            }
                        }
                        Some(entry)
                    });
                    if let Some(entry) = ovr_entry {
                        ReadTrace::record_merge(&entry.p1_trace);
                        if let Some(g) = &entry.p1_guard {
                            record_attr_guard_axes(g);
                        }
                        let attr_base = entry.forced_attrs.or_else(|| entry.p1_guard.as_ref().map(|g| g.bounds.base));
                        return WsShared {
                            sh: Cow::Owned(entry.shared.clone()),
                            p1_enemy_fx_only: false,
                            p1_unchanged_from_base: entry.same_as_base,
                            attr_base,
                            entry: Some(entry),
                        };
                    }
                }

                // 4. Cached `run_pass1_shared_cached`.
                let other_tin: OnceCell<Cow<'_, TreeInput>> = OnceCell::new();
                let other = || {
                    let o = cx.set(3 - ws);
                    let ot = other_tin.get_or_init(|| cx.materialized_tree_input(3 - ws));
                    (ot.as_ref(), &*o.equipment)
                };
                let fresh = run_pass1_shared_cached(
                    pack,
                    game,
                    cat,
                    &f.doc,
                    &f.options.build,
                    &self.config,
                    ws,
                    &cur.tree_input,
                    &cur.equipment,
                    &other,
                    Some(&self.sets[ws_idx].init_cache),
                    equip_reused,
                    cur.jewel_init.as_deref(),
                    pure_add_vec.as_deref(),
                    node_patch,
                    skip_p1_def_tail,
                );
                let unchanged = f.shared_base[ws_idx].as_ref().is_some_and(|b| b.base() == fresh.base() && b.skills == fresh.skills);
                WsShared {
                    sh: Cow::Owned(fresh),
                    p1_enemy_fx_only: false,
                    p1_unchanged_from_base: unchanged,
                    attr_base: None,
                    entry: None,
                }
            })
        };

        // Helper for rare full-pass fallback (`run_pass2_with_pass1`).
        let run_full_fallback = |s: &FullDpsSkill, cached: Option<&PassSnapshot>| -> (Pass, Vec<Diagnostic>) {
            let popts = pass_options(&f.options.build, s);
            let ws = eval_weapon_set(&f.doc, &popts);
            let cur = cx.set(ws);
            let tin = cx.materialized_tree_input(ws);
            let other_tin: OnceCell<Cow<'_, TreeInput>> = OnceCell::new();
            let other = || {
                let o = cx.set(3 - ws);
                let ot = other_tin.get_or_init(|| cx.materialized_tree_input(3 - ws));
                (ot.as_ref(), &*o.equipment)
            };
            let pass1 = match cached.map(|p| &p.pass1).filter(|p| !cx.pass1_affects(p)) {
                Some(p) => Cow::Borrowed(&p.output),
                None => match get_shared(ws).sh.for_skill(s.group, s.active_skill) {
                    Some(p) => Cow::Owned(p),
                    None => Cow::Owned(run_pass1(pack, game, cat, &f.doc, &popts, &self.config, ws, tin.as_ref(), &cur.equipment, &other)),
                },
            };
            let eval = run_pass2_with_pass1(game, cat, &f.doc, &popts, Cow::Borrowed(&self.config), ws, &cur.tree_diagnostics, tin.as_ref(), &cur.equipment, pass1, None, Pass2Skills::Needed);
            finish_pass(cat, s, &eval)
        };

        let skills: Cow<'_, [FullDpsSkill]> = if skills_affected {
            Cow::Owned(get_shared(f.weapon_set).sh.skills.iter().filter(|s| selected(s, &f.options.selection)).cloned().collect())
        } else {
            Cow::Borrowed(&f.skills)
        };
        let list_changed = skills.len() != f.passes.len() || skills.iter().zip(&f.passes).any(|(s, p)| *s != p.skill);
        if list_changed {
            let rows: Vec<(Pass, Vec<Diagnostic>)> = skills
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let cached = f.passes.get(i).filter(|p| p.skill == *s);
                    match cached {
                        Some(p) if !cx.affects(&p.read) => (p.pass.clone(), p.diagnostics.clone()),
                        _ => run_full_fallback(s, cached),
                    }
                })
                .collect();
            return Some(Arc::new(merge_passes(&rows, f.dot_cap)));
        }

        // Helper: check whether any overlay mod outside `skip_p1_key` satisfies `pred`.
        // Used when `FullDpsPassP2Override` already baked `p1_key`'s edits into its cached skills,
        // ailments, and `base_pass`.
        let any_rest_mod = |ws: u8, skip_p1_key: &[(bool, u32)], pred: &dyn Fn(&Mod) -> bool| -> bool {
            if skip_p1_key.is_empty() {
                return cx.any_diff_mod(pred);
            }
            if cx.structural || self.uses_ws2 {
                return true;
            }
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            let base_set = &self.sets[ws_idx];
            let Some(patch) = cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref()) else {
                return cx.any_diff_mod(pred);
            };
            let in_key = |is_ins: bool, id: u32| skip_p1_key.binary_search(&(is_ins, id)).is_ok();
            let mut rest_notable = false;
            let mut rest_mastery = false;
            let check_insert = |node: &NodeInput, rest_notable: &mut bool, rest_mastery: &mut bool| -> bool {
                if in_key(true, node.id) {
                    return false;
                }
                if node.kind == NodeKind::Notable && !node.granted {
                    *rest_notable = true;
                }
                if node.kind == NodeKind::Mastery {
                    *rest_mastery = true;
                }
                node.mods.iter().any(pred)
            };
            let check_remove = |pos: usize, rest_notable: &mut bool, rest_mastery: &mut bool| -> bool {
                let Some(old) = base_set.tree_input.nodes.get(pos) else {
                    return true;
                };
                if in_key(false, old.id) {
                    return false;
                }
                if old.kind == NodeKind::Notable && !old.granted {
                    *rest_notable = true;
                }
                if old.kind == NodeKind::Mastery {
                    *rest_mastery = true;
                }
                let pj_mods: &[Mod] = base_set.plain_jewels.get(&old.id).map_or(&[], |pj| pj.diff_mods.as_slice());
                old.mods.iter().chain(pj_mods.iter()).any(pred)
            };
            let hit = match patch {
                NodePatch::Insert { node, .. } => check_insert(node, &mut rest_notable, &mut rest_mastery),
                NodePatch::Remove { pos } => check_remove(*pos, &mut rest_notable, &mut rest_mastery),
                NodePatch::Batch(ops) => ops.iter().any(|op| match op {
                    PatchOp::Insert { node, .. } => check_insert(node, &mut rest_notable, &mut rest_mastery),
                    PatchOp::Remove { pos } => check_remove(*pos, &mut rest_notable, &mut rest_mastery),
                }),
            };
            if hit {
                return true;
            }
            if rest_notable && pred(&Mod::num("Multiplier:AllocatedNotable", ModKind::Base, 1.0)) {
                return true;
            }
            if rest_mastery && pred(&Mod::num("Multiplier:AllocatedMastery", ModKind::Base, 1.0)) {
                return true;
            }
            false
        };
        let rest_affects = |ws: u8, skip_p1_key: &[(bool, u32)], trace: &ReadTrace| -> bool {
            if skip_p1_key.is_empty() {
                return cx.affects(trace);
            }
            if cx.structural || trace.queried_all {
                return cx.affects(trace);
            }
            any_rest_mod(ws, skip_p1_key, &|m| self.mod_can_affect(cat, trace, m))
        };

        // Helper: check whether any overlay mod (optionally excluding `skip_p1_key`) can affect a
        // minion pass, filtering untagged `MinionModifier` payloads against this minion's
        // `template_id` and `minion_inner_read`.
        let minion_pass_affected = |pf: &FullDpsPassFast, outer_read: &ReadTrace, skip_p1_key: &[(bool, u32)]| -> bool {
            if cx.structural || outer_read.queried_all || pf.minion_inner_read.queried_all {
                return rest_affects(pf.ws, skip_p1_key, outer_read);
            }
            any_rest_mod(pf.ws, skip_p1_key, &|m| {
                if m.name == "MinionModifier" {
                    if !m.tags.is_empty() {
                        return true;
                    }
                    match &m.value {
                        ModValue::List(pob2_mods::ListPayload::Wrapped { inner, fields }) => {
                            if let Some(pob2_mods::Lit::Str(t)) = fields.get("type") {
                                if pf.minion_template_id.as_deref() != Some(t.as_str()) {
                                    return false;
                                }
                            }
                            inner.name == "EnemyModifier" || pf.minion_inner_read.mod_can_affect(inner)
                        }
                        _ => true,
                    }
                } else {
                    self.mod_can_affect(cat, outer_read, m)
                }
            })
        };

        // Partition affected passes by `FullDpsPerformGroup` so each group builds its shared `Env` at most once.
        struct GroupPassHit<'a> {
            pass_idx: usize,
            pass1: Cow<'a, Pass1Output>,
            p1_changed: bool,
            p1_enemy_fx_only: bool,
            minion_setup_same: bool,
            attr_base: Option<[f64; 3]>,
            p1_entry: Option<Arc<FullDpsP1Entry>>,
        }
        let mut out_rows: Vec<Option<(Pass, Vec<Diagnostic>)>> = vec![None; f.passes.len()];
        let mut group_hits: Vec<Vec<GroupPassHit<'_>>> = (0..f.groups.len()).map(|_| Vec::new()).collect();
        let mut any_changed = false;

        for (i, p) in f.passes.iter().enumerate() {
            let Some(pf) = p.fast.as_ref().filter(|pf| pf.verified) else {
                if !cx.affects(&p.read) {
                    out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                } else {
                    any_changed = true;
                    out_rows[i] = Some(run_full_fallback(&p.skill, Some(p)));
                }
                continue;
            };
            let p1_affected = cx.pass1_affects_with(&p.pass1.read, p.pass1.attr_guard.as_ref());
            let (pass1_cow, p1_changed, p1_enemy_fx_only, attr_base, p1_entry) = if !p1_affected {
                (Cow::Borrowed(&p.pass1.output), false, false, p.pass1.attr_guard.as_ref().map(|g| g.bounds.base), None)
            } else {
                let ws_sh = get_shared(pf.ws);
                if ws_sh.p1_unchanged_from_base {
                    (Cow::Borrowed(&p.pass1.output), false, false, ws_sh.attr_base, None)
                } else if let Some(proj) = ws_sh.sh.for_skill(p.skill.group, p.skill.active_skill) {
                    let base_p1 = &p.pass1.output;
                    let minion_same = proj.main_minion == base_p1.main_minion
                        && proj.main_minion.and_then(|m| proj.minion_setups.get(m)) == base_p1.main_minion.and_then(|m| base_p1.minion_setups.get(m));
                    let same = proj.popts == base_p1.popts
                        && proj.effects == base_p1.effects
                        && proj.reservations == base_p1.reservations
                        && proj.gem_requirements == base_p1.gem_requirements
                        && minion_same;
                    if same {
                        (Cow::Borrowed(base_p1), false, false, ws_sh.attr_base, None)
                    } else {
                        (Cow::Owned(proj), true, ws_sh.p1_enemy_fx_only, ws_sh.attr_base, ws_sh.entry.clone())
                    }
                } else {
                    any_changed = true;
                    out_rows[i] = Some(run_full_fallback(&p.skill, Some(p)));
                    continue;
                }
            };
            if !p1_changed && !cx.affects(&pf.p2_read) {
                out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                continue;
            }
            if !p1_changed && pf.has_minion && !cx.affects(&pf.poff_read) && !minion_pass_affected(pf, &pf.minion_read, &[]) {
                out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                continue;
            }
            let base_p1 = &p.pass1.output;
            // Pure non-damaging skills (curses, offerings, auras/buffs without hit/dot/damage/cull)
            // cannot change when `p1_changed` only altered other skills, reservations, or enemy mods.
            if !pf.has_minion
                && pf.poff_short
                && !cx.structural
                && pass1_cow.popts == base_p1.popts
                && !cx.affects(&pf.poff_read)
                && !pass1_cow.effects.player_mods.iter().any(|m| pf.poff_read.mod_can_affect(m))
                && !pass1_cow.effects.player_conditions.iter().any(|cn| pf.poff_read.actor_conditions.contains(cn.as_str()))
            {
                out_rows[i] = Some((p.pass.clone(), p.diagnostics.clone()));
                continue;
            }
            // If this pass came from a repeated `FullDpsP1Entry` with a verified `FullDpsPassP2Override`
            // and the remaining mods outside `entry.p1_key` are inert to `ovr.p2_read`, reuse `ovr.base_pass` directly.
            if let Some(entry) = &p1_entry {
                if !cx.structural {
                    let ws_idx = usize::from(pf.ws.clamp(1, 2) - 1);
                    let eq_ok = !cx.affects(&self.sets[ws_idx].equipment_read);
                    if eq_ok {
                        if let Some(ovr) = self.get_or_build_fulldps_p1_p2(f, entry, game, parser, cat, pf.ws).and_then(|o| o.passes[i].as_ref()) {
                            let skip = entry.p1_key.as_slice();
                            let ovr_hit = if pf.has_minion {
                                rest_affects(pf.ws, skip, &pf.poff_read) || minion_pass_affected(pf, &ovr.p2_read, skip)
                            } else {
                                rest_affects(pf.ws, skip, &ovr.p2_read)
                            };
                            if !ovr_hit {
                                ReadTrace::record_merge(&ovr.p2_read);
                                any_changed = true;
                                out_rows[i] = Some((ovr.base_pass.clone(), p.diagnostics.clone()));
                                continue;
                            }
                        }
                    }
                }
            }
            any_changed = true;
            let minion_setup_same = pass1_cow.main_minion == base_p1.main_minion
                && pass1_cow.main_minion.and_then(|m| pass1_cow.minion_setups.get(m)) == base_p1.main_minion.and_then(|m| base_p1.minion_setups.get(m));
            group_hits[pf.group_idx].push(GroupPassHit {
                pass_idx: i,
                pass1: pass1_cow,
                p1_changed,
                p1_enemy_fx_only,
                minion_setup_same,
                attr_base,
                p1_entry,
            });
        }

        if !any_changed {
            return None;
        }

        for (gi, hits) in group_hits.into_iter().enumerate() {
            if hits.is_empty() {
                continue;
            }
            let grp = &f.groups[gi];
            let ws = grp.ws;
            let ws_idx = usize::from(ws.clamp(1, 2) - 1);
            let cur = cx.set_ex(ws, Some(f.options.build.perform.buff_mode));
            let equip_reused = Arc::ptr_eq(&cur.equipment, &self.sets[ws_idx].equipment);
            let plain_jewels_only = cx.diffs[ws_idx]
                .as_ref()
                .is_some_and(|d| !d.removed_jewels.is_empty() && !d.any_mod(&self.sets[ws_idx], |m| self.sets[ws_idx].equipment_read.mod_can_affect(m)));
            let equip_safe = equip_reused || plain_jewels_only;
            let node_patch = if cur.tree_borrowed_for_patch {
                cx.diffs[ws_idx].as_ref().and_then(|d| d.patch.as_ref())
            } else {
                None
            };
            let pure_add_vec: Option<Vec<&NodeInput>> = if equip_reused && !cx.structural {
                match cx.diffs[ws_idx].as_ref() {
                    Some(d) if d.is_empty() => Some(Vec::new()),
                    Some(d) => match d.patch.as_ref() {
                        Some(NodePatch::Insert { node, .. }) => Some(vec![node]),
                        Some(NodePatch::Batch(ops)) if ops.iter().all(|op| matches!(op, PatchOp::Insert { .. })) => Some(
                            ops.iter()
                                .filter_map(|op| match op {
                                    PatchOp::Insert { node, .. } => Some(node),
                                    PatchOp::Remove { .. } => None,
                                })
                                .collect(),
                        ),
                        _ => None,
                    },
                    None => None,
                }
            } else {
                None
            };

            // Group-level player `Pass1Output` consistency: every pass in `grp` shares the same
            // `popts.main_skill`, `effects`, `reservations`, `gem_requirements` (from `SharedPass1`).
            let first_p1 = &hits[0].pass1;
            let first_base_p1 = &f.passes[hits[0].pass_idx].pass1.output;
            let first_entry = hits[0].p1_entry.as_ref();
            let grp_ovr_p2: Option<&FullDpsP1OverlayP2> = first_entry.and_then(|e| self.get_or_build_fulldps_p1_p2(f, e, game, parser, cat, ws));
            let ovr_grp_cache = grp_ovr_p2.and_then(|o| o.groups[gi].as_ref());
            let grp_p1_enemy_fx_only = hits[0].p1_enemy_fx_only;
            let raw_grp_p1_changed = hits[0].p1_changed
                && (first_p1.popts != first_base_p1.popts
                    || first_p1.effects != first_base_p1.effects
                    || first_p1.reservations != first_base_p1.reservations
                    || first_p1.gem_requirements != first_base_p1.gem_requirements);
            let p1_player_fx_same = !raw_grp_p1_changed
                || grp_p1_enemy_fx_only
                || (first_p1.effects.player_conditions == first_base_p1.effects.player_conditions
                    && (first_p1.effects.player_mods == first_base_p1.effects.player_mods
                        || !first_p1.effects.player_mods.iter().any(|m| is_off_unsafe_mod_for(m, &grp.group_read))));
            let off_unsafe_edit = cx.any_diff_mod(|m| is_off_unsafe_mod_for(m, &grp.group_read));
            let off_skip_perform_safe = !grp.plan.is_full() && !off_unsafe_edit && p1_player_fx_same;
            let plan = if cx.offdef_plan_safe_with(&grp.plan, &grp.group_read) && p1_player_fx_same {
                if off_skip_perform_safe && grp.off_plan.skip_defence_core {
                    &grp.off_plan
                } else {
                    &grp.plan
                }
            } else {
                &OffDefPlan::NONE
            };
            let skip_res_pools = plan.skip_defence_core && plan.skip_mana_pool && plan.skip_spirit_pool;
            let support_reqs_same = first_p1.gem_requirements.iter().find(|r| r.support_gems) == first_base_p1.gem_requirements.iter().find(|r| r.support_gems);
            let grp_p1_changed_for_cache = ovr_grp_cache.is_none()
                && hits[0].p1_changed
                && (first_p1.popts != first_base_p1.popts
                    || first_p1.effects != first_base_p1.effects
                    || (!skip_res_pools && first_p1.reservations != first_base_p1.reservations)
                    || (!plan.skip_requirements && first_p1.gem_requirements != first_base_p1.gem_requirements)
                    || !support_reqs_same);
            let p2_cache = ovr_grp_cache.or(grp.p2_cache.as_ref());
            let skip_perform = !grp_p1_changed_for_cache
                && !cx.structural
                && equip_safe
                && p2_cache.is_some_and(|c| !cx.affects(if off_skip_perform_safe { &c.off_perform_read } else { &c.perform_read }));
            let skip_pre_def = !skip_perform
                && !grp_p1_changed_for_cache
                && !cx.structural
                && equip_safe
                && p2_cache.is_some_and(|c| !cx.affects(&c.pre_def_read));
            let (run_wither, run_exposure) = if skip_perform || skip_pre_def {
                match p2_cache {
                    Some(c) if c.wither_separable => (cx.affects(&c.wither_read), cx.affects(&c.exposure_read)),
                    _ => (false, false),
                }
            } else {
                (false, false)
            };

            let gopts = FullDpsGroupEnvOpts {
                plan,
                init_cache: Some(&self.sets[ws_idx].init_cache),
                equip_reused,
                jewel_init: cur.jewel_init.as_deref(),
                pure_add_nodes: pure_add_vec.as_deref(),
                node_patch,
                skip_perform,
                skip_pre_def,
                run_wither,
                run_exposure,
                p2_cache,
            };
            let mut env = build_fulldps_group_env(game, &f.doc, &self.config, &cur.tree_input, &cur.equipment, first_p1.as_ref(), &gopts);
            let hits_len = hits.len();
            let mut saved_enemy: Option<pob2_mods::ModDB<'static>> = None;
            let mut saved_output: Option<Output> = None;
            let mut enemy_out_dirty = false;

            for (hi, hit) in hits.into_iter().enumerate() {
                let GroupPassHit { pass_idx: pi, pass1: pass1_cow, p1_changed, p1_enemy_fx_only, minion_setup_same, attr_base, p1_entry } = hit;
                if enemy_out_dirty {
                    if let Some(se) = &saved_enemy {
                        env.enemy = se.clone();
                        env.enemy.set_traced(true);
                    }
                    if let Some(so) = &saved_output {
                        env.output = so.clone();
                    }
                    enemy_out_dirty = false;
                }
                if hi > 0 {
                    env.minion = None;
                }
                let p = &f.passes[pi];
                let pf = p.fast.as_ref().expect("verified fast pass");
                let popts = pass_options(&f.options.build, &p.skill);
                let pass_ovr_p2 = p1_entry.as_ref().and_then(|e| self.get_or_build_fulldps_p1_p2(f, e, game, parser, cat, ws));
                let ovr_pass = pass_ovr_p2.and_then(|o| o.passes[pi].as_ref()).filter(|o| o.fast_verified);
                let ovr_ready = ovr_pass.is_some();
                let skip_key: &[(bool, u32)] = if ovr_ready {
                    p1_entry.as_ref().map_or(&[], |e| e.p1_key.as_slice())
                } else {
                    &[]
                };
                let run_poff = if (!p1_changed || ovr_ready) && !cx.structural {
                    if pf.poff_short {
                        rest_affects(ws, skip_key, &pf.poff_read)
                    } else if let Some(o) = ovr_pass {
                        rest_affects(ws, skip_key, &o.p2_read)
                    } else {
                        cx.affects(&pf.poff_read)
                    }
                } else {
                    true
                };
                let run_minion = pf.has_minion
                    && if (!p1_changed || ovr_ready) && !cx.structural {
                        if let Some(o) = ovr_pass { minion_pass_affected(pf, &o.p2_read, skip_key) } else { minion_pass_affected(pf, &pf.minion_read, &[]) }
                    } else {
                        true
                    };
                let reuse_skills = (ovr_ready || ((!p1_changed || p1_enemy_fx_only) && minion_setup_same))
                    && !cx.structural
                    && equip_safe
                    && !rest_affects(ws, skip_key, &pf.skill_build_read);
                let reuse_ailments = reuse_skills
                    && !rest_affects(ws, skip_key, &pf.ailments_read)
                    && (ovr_ready
                        || !p1_enemy_fx_only
                        || (!pass1_cow.effects.enemy_mods.iter().any(|m| pf.ailments_read.mod_can_affect(m))
                            && !pass1_cow.effects.enemy_conditions.iter().any(|cn| pf.ailments_read.actor_conditions.contains(cn.as_str()))));
                let active_ailments = ovr_pass.map_or(&pf.ailments, |o| &o.ailments);
                let p1_minion_fx_same = !p1_changed
                    || p1_enemy_fx_only
                    || (pass1_cow.effects.minion_buffs == p.pass1.output.effects.minion_buffs
                        && pass1_cow.effects.player_mods == p.pass1.output.effects.player_mods
                        && pass1_cow.effects.player_conditions == p.pass1.output.effects.player_conditions
                        && pass1_cow.effects.player_multipliers == p.pass1.output.effects.player_multipliers);
                let active_mb = ovr_pass.map_or(pf.minion_base.as_ref(), |o| o.minion_base.as_ref());
                let use_fast_minion = run_minion
                    && (ovr_ready || (p1_minion_fx_same && minion_setup_same))
                    && !cx.structural
                    && equip_safe
                    && active_mb.is_some_and(|mb| {
                        !cx.affects(&mb.extra_aura_read)
                            && !cx.any_diff_mod(|m| {
                                m.name == "MinionModifier"
                                    && !matches!(&m.value, ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) if crate::minions::minion_inner_mod_fast_safe(mb, inner))
                            })
                    });
                let mutates_enemy_out = !reuse_ailments || !active_ailments.is_empty() || (pf.has_minion && run_minion && !use_fast_minion);
                if mutates_enemy_out && hi + 1 < hits_len {
                    if saved_enemy.is_none() {
                        saved_enemy = Some(env.enemy.clone());
                        saved_output = Some(env.output.clone());
                    }
                    enemy_out_dirty = true;
                }
                let (fast_minion_skip_pools, fast_minion_skip_asm) = if use_fast_minion {
                    if let Some(mb) = active_mb {
                        let mut sp = mb.pools_skip_safe;
                        let mut sa = sp && mb.asm_skip_safe;
                        if sp {
                            cx.any_diff_mod(|m| {
                                if m.name != "MinionModifier" {
                                    return false;
                                }
                                if let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) = &m.value {
                                    if !crate::minions::minion_inner_mod_pool_skip_safe(inner)
                                        || ((mb.off_reads_pools || pf.has_il) && mb.pools_read.mod_can_affect(inner))
                                    {
                                        sp = false;
                                        sa = false;
                                        return true;
                                    }
                                    if sa && mb.asm_read.mod_can_affect(inner) {
                                        sa = false;
                                    }
                                } else {
                                    sp = false;
                                    sa = false;
                                    return true;
                                }
                                false
                            });
                        }
                        (sp, sa)
                    } else {
                        (false, false)
                    }
                } else {
                    (false, false)
                };

                let pass_opt = eval_fulldps_pass_on_env(
                    &mut env,
                    game,
                    cat,
                    &f.doc,
                    &popts,
                    &self.config,
                    ws,
                    &cur.equipment,
                    pass1_cow.as_ref(),
                    &p.skill,
                    pf,
                    ovr_pass,
                    run_poff,
                    run_minion,
                    reuse_skills,
                    reuse_ailments,
                    use_fast_minion,
                    fast_minion_skip_pools,
                    fast_minion_skip_asm,
                    if equip_reused { pure_add_vec.as_deref() } else { None },
                    attr_base,
                );
                match pass_opt {
                    Some(pass) => out_rows[pi] = Some((pass, p.diagnostics.clone())),
                    None => out_rows[pi] = Some(run_full_fallback(&p.skill, Some(p))),
                }
            }
        }

        let rows: Vec<(Pass, Vec<Diagnostic>)> = out_rows.into_iter().map(|r| r.expect("every pass filled")).collect();
        Some(Arc::new(merge_passes(&rows, f.dot_cap)))
    }

    /// `true` when `edit` is provably inert for the main evaluation (and, with `need_fulldps`,
    /// for the Full DPS skill list and every pass): its result would be the base result.
    // @spec CAP-09#6.2
    pub fn is_inert(&self, parser: &ModParser, edit: &TreeEdit, need_ehp: bool, need_fulldps: bool) -> bool {
        let diffs = self.diffs(parser, edit);
        let inert = |r: &ReadTrace| Self::stage_inert(&diffs, r);
        inert(if need_ehp { &self.main_read } else { &self.main_no_ehp_read }) && (!need_fulldps || self.fulldps_inert(&diffs))
    }

    /// `true` when `diffs` are inert for the Full DPS skill list and every pass.
    // @spec CAP-09#6.2
    pub fn fulldps_inert(&self, diffs: &[TreeDiff]) -> bool {
        self.fulldps.as_ref().is_none_or(|f| Self::stage_inert(diffs, &f.skills_read) && f.passes.iter().all(|p| Self::stage_inert(diffs, &p.read)))
    }
}

/// Record the attribute stats guarded by `g` into the active [`ReadTrace::scope`] so callers
/// verifying stripped plain nodes against the recorded trace (without access to `g`) see every
/// attribute axis that could cross a Pass-1 granted-skill level threshold.
// @spec CAP-09#6.2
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
// @spec CAP-09#6.2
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
// @spec CAP-09#6.2, CAP-06#6.2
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
// @spec CAP-09#6.2, CAP-09#7.3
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
// @spec CAP-09#6.2, CAP-05#6.4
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
// @spec CAP-09#6.2, CAP-05#6.4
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
// @spec CAP-09#6.2, CAP-08#10.6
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
