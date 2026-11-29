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
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_data::{Diagnostic, Pack};
use pob2_model::{Attribute, BuildDoc};
use pob2_mods::{Mod, ModKind, ModParser, ModValue, ReadTrace};
use pob2_tree::{EffectiveTree, NodeType};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state_parsed, parse_build_items, EquipmentOptions, EquipmentState, ParsedItemTable};
use crate::fulldps::{finish_pass, full_dps_skill_list_inputs, merge_passes, pass_options, selected, selected_doc, skill_list_weapon_set, FullDpsOptions, FullDpsResult, FullDpsSelection, FullDpsSkill, FullDpsTotals, Pass, DOT_DPS_CAP};
use crate::gem::SkillCatalog;
use crate::phase1::{node_input, tree_input, BuildOptions, TreeData};
use crate::phase2::{eval_weapon_set, run_pass1, run_pass1_shared, run_pass2_with_pass1, run_phase2, set_tree, Pass1Output, Pass2Skills, Phase2Evaluation, Phase2Options, SharedPass1};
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
}

/// A cached pass-1 output with the reads that produced it (equipment reads merged in).
#[derive(Debug, Clone)]
pub struct Pass1Snapshot {
    pub(crate) output: Pass1Output,
    pub read: ReadTrace,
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
}

/// The cached Full DPS evaluation.
#[derive(Debug, Clone)]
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
    pub passes: Vec<PassSnapshot>,
    pub result: Arc<FullDpsResult>,
    pub dot_cap: f64,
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
    /// Pass 1 of the main evaluation (shared by the EHP and no-EHP runs).
    pub main_pass1: Pass1Snapshot,
    pub fulldps: Option<FullDpsSnapshot>,
    /// Superset of the `GrantedPassive` names (lower-case) and their catalog node ids: a changed
    /// node among them changes `initEnv`'s granted-passive resolution.
    pub granted_names: BTreeSet<String>,
    pub granted_ids: BTreeSet<u32>,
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
    /// A tree fact read outside the ModDB changed (keystone / jewel socket / granted passive /
    /// socketed jewel effect / Necromantic Talisman): no stage may be reused.
    pub structural: bool,
    /// Changed node ids.
    pub nodes: BTreeSet<u32>,
    /// Set by the single-node fast diff: the edited tree input is the base one with this one
    /// node inserted / removed ([`NodePatch::apply`]), so no tree rebuild is needed.
    pub patch: Option<NodePatch>,
}

/// One node inserted into / removed from a base [`TreeInput`] (`tree_input` lists the active
/// nodes in graph-index order).
#[derive(Debug, Clone, PartialEq)]
pub enum NodePatch {
    /// Insert `node` at position `pos` of the base node list.
    Insert { pos: usize, node: NodeInput },
    /// Remove the node at position `pos` of the base node list.
    Remove { pos: usize },
}

impl NodePatch {
    /// The base tree input with this patch applied.
    // @spec CAP-09#6.2, CAP-08#6.1
    pub fn apply(&self, base: &TreeInput) -> TreeInput {
        let mut nodes = Vec::with_capacity(base.nodes.len() + 1);
        match self {
            NodePatch::Insert { pos, node } => {
                nodes.extend_from_slice(&base.nodes[..*pos]);
                nodes.push(node.clone());
                nodes.extend_from_slice(&base.nodes[*pos..]);
            }
            NodePatch::Remove { pos } => {
                nodes.extend_from_slice(&base.nodes[..*pos]);
                nodes.extend_from_slice(&base.nodes[*pos + 1..]);
            }
        }
        TreeInput { tree_version: base.tree_version.clone(), nodes, jewel_mods: base.jewel_mods.clone(), socketed_jewel_effect: base.socketed_jewel_effect.clone(), passive_catalog: Arc::clone(&base.passive_catalog) }
    }
}

impl TreeDiff {
    /// `true` when the edited tree input equals the base one.
    // @spec CAP-09#6.2
    pub fn is_empty(&self) -> bool {
        !self.structural && self.mods.is_empty() && self.nodes.is_empty()
    }
}

/// Edited inputs of one weapon set for one delta call.
struct EditedSet<'s> {
    tree_diagnostics: Cow<'s, [Diagnostic]>,
    tree_input: Cow<'s, TreeInput>,
    equipment: Arc<EquipmentState>,
}

/// Per-call state of [`BaseSnapshot::evaluate_tree_delta_req`]: the diffs and the lazily built
/// edited inputs (each weapon set at most once).
struct DeltaCtx<'s> {
    snap: &'s BaseSnapshot,
    game: &'s GameData,
    parser: &'s ModParser,
    edit: &'s TreeEdit,
    structural: bool,
    diffs: [Option<TreeDiff>; 2],
    cells: [OnceCell<EditedSet<'s>>; 2],
}

impl<'s> DeltaCtx<'s> {
    /// `true` when the edit may change a stage with trace `read`.
    // @spec CAP-09#6.2
    fn affects(&self, read: &ReadTrace) -> bool {
        self.structural || self.diffs.iter().flatten().any(|d| read.any_can_affect(&d.mods))
    }

    /// Edited inputs of weapon set `ws`.
    // @spec CAP-09#6.2
    fn set(&self, ws: u8) -> &EditedSet<'s> {
        let i = usize::from(ws.clamp(1, 2) - 1);
        self.cells[i].get_or_init(|| {
            let snap = self.snap;
            let set = &snap.sets[i];
            if !self.structural && self.diffs[i].as_ref().is_some_and(TreeDiff::is_empty) {
                return EditedSet { tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics), tree_input: Cow::Borrowed(&set.tree_input), equipment: Arc::clone(&set.equipment) };
            }
            // Single plain node: patch the base tree input (a single add / remove keeps the base
            // tree's diagnostics and every other node's list, see `fast_node_diff`).
            if let Some((diff, patch)) = self.diffs[i].as_ref().and_then(|d| d.patch.as_ref().map(|p| (d, p))) {
                let tin = patch.apply(&set.tree_input);
                let reuse = !self.structural && !diff.structural && !set.equipment_read.any_can_affect(&diff.mods);
                let equipment = if reuse { Arc::clone(&set.equipment) } else { Arc::new(snap.equipment_for(self.game, self.parser, &tin, set.weapon_set)) };
                return EditedSet { tree_diagnostics: Cow::Borrowed(&set.effective.diagnostics), tree_input: Cow::Owned(tin), equipment };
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
            EditedSet { tree_diagnostics: Cow::Owned(effective.diagnostics), tree_input: Cow::Owned(tin), equipment }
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
        let mk = |ws: u8| {
            let (effective, tree_input) = set_tree(pack, parser, tree, doc, &config, ws, None);
            let (equipment, equipment_read) = ReadTrace::scope(|| equipment_state_parsed(game, parser, doc, &parsed_items, &tree_input, &config, &EquipmentOptions { weapon_set: ws, ..Default::default() }));
            let inc_small = effective.small_passive_inc();
            SetSnapshot { weapon_set: ws, effective, tree_input, equipment: Arc::new(equipment), equipment_read, inc_small }
        };
        let sets = [mk(1), mk(2)];
        let inputs = |ws: u8| {
            let s = &sets[usize::from(ws.clamp(1, 2) - 1)];
            (&s.tree_input, &*s.equipment)
        };

        // One stage over the base inputs: pass 1 and pass 2 traced separately.
        let stage = |doc: &BuildDoc, opts: &Phase2Options, pass1: Option<&Pass1Snapshot>| -> (Phase2Evaluation, Option<Pass1Snapshot>, ReadTrace) {
            let ws = eval_weapon_set(doc, opts);
            let (tin, eq) = inputs(ws);
            let other = || inputs(3 - ws);
            let fresh = pass1.is_none().then(|| {
                let (output, read) = ReadTrace::scope(|| run_pass1(pack, game, cat, doc, opts, &config, ws, tin, eq, &other));
                Pass1Snapshot { output, read }
            });
            let p1 = pass1.or(fresh.as_ref()).expect("pass 1");
            let diags = &sets[usize::from(ws - 1)].effective.diagnostics;
            let (eval, mut read) = ReadTrace::scope(|| run_pass2_with_pass1(game, cat, doc, opts, Cow::Borrowed(&config), ws, diags, tin, eq, Cow::Borrowed(&p1.output), None, Pass2Skills::Needed));
            read.merge(&p1.read);
            (eval, fresh, read)
        };

        let weapon_set = eval_weapon_set(doc, opts);
        let (base_eval, main_pass1, mut main_read) = stage(doc, opts, None);
        let mut main_pass1 = main_pass1.expect("main pass 1");
        let no_ehp = Phase2Options { build: BuildOptions { skip_ehp: true, ..opts.build.clone() }, ..opts.clone() };
        let (main_no_ehp_eval, _, mut main_no_ehp_read) = stage(doc, &no_ehp, Some(&main_pass1));

        let mut fulldps = (fulldps_sel != FullDpsSelection::None).then(|| {
            let options = FullDpsOptions { build: opts.build.clone(), selection: fulldps_sel.clone(), threads: 1 };
            let fdoc = selected_doc(doc, &fulldps_sel).unwrap_or_else(|| doc.clone());
            let sl_ws = skill_list_weapon_set(&fdoc, &options.build);
            let (tin, eq) = inputs(sl_ws);
            let other = || inputs(3 - sl_ws);
            let ((all, paired_env), skills_read) = ReadTrace::scope(|| full_dps_skill_list_inputs(game, cat, &fdoc, &options.build, &config, sl_ws, tin, eq, &other));
            let skills: Vec<FullDpsSkill> = all.into_iter().filter(|s| selected(s, &fulldps_sel)).collect();
            // Pass 1 once per weapon set, projected per pass (P1); the projection's reads equal a
            // fresh pass 1's (tests/phase12_pipeline.rs), else a fresh pass 1 runs.
            let pass_ws: Vec<u8> = skills.iter().map(|s| eval_weapon_set(&fdoc, &pass_options(&options.build, s))).collect();
            let shared: [Option<(SharedPass1, ReadTrace)>; 2] = [1u8, 2].map(|ws| {
                pass_ws.contains(&ws).then(|| {
                    let (tin, eq) = inputs(ws);
                    let other = || inputs(3 - ws);
                    ReadTrace::scope(|| run_pass1_shared(pack, game, cat, &fdoc, &options.build, &config, ws, tin, eq, &other))
                })
            });
            // Passes are independent (P7): each runs wholly on one worker (read traces are
            // thread-local) and the results are kept in pass index order.
            let passes: Vec<PassSnapshot> = par_ordered(&skills, |s| {
                let popts = pass_options(&options.build, s);
                let (sh, sh_read) = shared[usize::from(eval_weapon_set(&fdoc, &popts) - 1)].as_ref().expect("shared pass 1");
                let projected = sh.for_skill(s.group, s.active_skill).map(|output| Pass1Snapshot { output, read: sh_read.clone() });
                let (eval, p1, mut read) = stage(&fdoc, &popts, projected.as_ref());
                let ((pass, diagnostics), fin_read) = ReadTrace::scope(|| finish_pass(cat, s, &eval));
                read.merge(&fin_read);
                let pass1 = p1.or(projected).expect("pass 1");
                PassSnapshot { skill: s.clone(), pass, diagnostics, pass1, read }
            });
            let dot_cap = game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP);
            let rows: Vec<(Pass, Vec<Diagnostic>)> = passes.iter().map(|p| (p.pass.clone(), p.diagnostics.clone())).collect();
            let result = Arc::new(merge_passes(&rows, dot_cap));
            FullDpsSnapshot { options, doc: fdoc, weapon_set: sl_ws, paired_env, skills, skills_read, passes, result, dot_cap }
        });
        let fulldps_uses_ws2 = fulldps.as_ref().is_some_and(|f| f.weapon_set == 2 || f.paired_env || f.passes.iter().any(|p| eval_weapon_set(&f.doc, &pass_options(&f.options.build, &p.skill)) == 2 || p.pass1.has_paired_env()));
        let uses_ws2 = weapon_set == 2 || main_pass1.has_paired_env() || fulldps_uses_ws2;

        // Soundness: every stage consumed the cached equipment, so its reads are the stage's.
        let mut eq_read = sets[0].equipment_read.clone();
        if uses_ws2 {
            eq_read.merge(&sets[1].equipment_read);
        }
        for r in [&mut main_read, &mut main_no_ehp_read, &mut main_pass1.read] {
            r.merge(&eq_read);
        }
        if let Some(f) = fulldps.as_mut() {
            f.skills_read.merge(&eq_read);
            for p in &mut f.passes {
                p.pass1.read.merge(&eq_read);
                p.read.merge(&eq_read);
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
            main_pass1,
            fulldps,
            granted_names,
            granted_ids,
        })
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
        self.fast_node_diff(set, edit).unwrap_or_else(|| self.tree_diff_full(parser, ws, edit))
    }

    /// The edited tree input of weapon set `ws` from the single-node fast path ([`NodePatch`]), or
    /// `None` when the edit needs a tree rebuild (or changes nothing). Equals
    /// `tree_input(&edit.apply(parser, &effective))` exactly.
    // @spec CAP-09#6.2
    pub fn fast_tree_input(&self, ws: u8, edit: &TreeEdit) -> Option<TreeInput> {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        self.fast_node_diff(set, edit)?.patch.map(|p| p.apply(&set.tree_input))
    }

    /// [`Self::tree_diff`] by applying the edit and diffing the full tree inputs (the reference).
    // @spec CAP-09#6.2
    pub fn tree_diff_full(&self, parser: &ModParser, ws: u8, edit: &TreeEdit) -> TreeDiff {
        let set = &self.sets[usize::from(ws.clamp(1, 2) - 1)];
        let edited = edit.apply(parser, &set.effective);
        let tin = tree_input(&edited, Arc::clone(&set.tree_input.passive_catalog));
        self.diff_inputs(&set.tree_input, &tin)
    }

    /// The single-node fast diff, or `None` when the edit needs the full diff.
    // @spec CAP-09#6.2, CAP-04#6.2
    fn fast_node_diff(&self, set: &SetSnapshot, edit: &TreeEdit) -> Option<TreeDiff> {
        if !edit.attr.is_empty() || !edit.grant.is_empty() || !edit.add_mode.is_empty() || edit.add.len() + edit.remove.len() != 1 {
            return None;
        }
        let (id, adding) = edit.add.first().map(|&h| (h, true)).or_else(|| edit.remove.first().map(|&h| (h, false)))?;
        let t = &set.effective;
        let g = &t.ctx.graph;
        // Unknown hashes are ignored by `with_edited_nodes`.
        let Some(idx) = g.index(id) else { return Some(TreeDiff::default()) };
        let active = t.active.contains_key(&idx);
        if adding && active || !adding && !active && !t.mode.contains_key(&idx) {
            return Some(TreeDiff::default());
        }
        if matches!(g.node(idx).ntype, NodeType::Keystone | NodeType::Socket) || id == NECROMANTIC_TALISMAN || self.granted_ids.contains(&id) || self.granted_names.contains(&t.name(idx).trim().to_lowercase()) {
            return None;
        }
        let non_local = |mods: &[Mod]| mods.iter().any(|m| NON_LOCAL_MODS.contains(&m.name.as_str()));
        if non_local(t.raw_mods(idx)) {
            return None;
        }
        let mut d = TreeDiff::default();
        let base = &set.tree_input;
        let notable = base.allocated_notable_count();
        let masteries = base.nodes.iter().filter(|n| n.kind == NodeKind::Mastery).count();
        // `tree_input` order: graph index of the active nodes.
        let pos = base.nodes.partition_point(|n| g.index(n.id).is_some_and(|j| j < idx));
        let (node, delta): (Cow<'_, NodeInput>, isize) = if adding {
            // `with_edited_nodes` keeps a mode already recorded for the node (`or_insert(0)`).
            let mode = t.mode.get(&idx).copied().unwrap_or(0);
            let mods = t.isolated_node_mods(idx, true, mode, set.inc_small)?;
            if non_local(&mods) {
                return None;
            }
            let node = node_input(t, idx, false, mode, mods);
            d.patch = Some(NodePatch::Insert { pos, node: node.clone() });
            (Cow::Owned(node), 1)
        } else {
            if active && !t.affecting_radius_jewels(idx).is_empty() || !active {
                return None;
            }
            let old = base.nodes.get(pos).filter(|n| n.id == id)?;
            if non_local(&old.mods) {
                return None;
            }
            d.patch = Some(NodePatch::Remove { pos });
            (Cow::Borrowed(old), -1)
        };
        d.nodes.insert(id);
        self.note_node(&node, &mut d);
        let shift = |n: usize| n.checked_add_signed(delta).unwrap_or(0);
        if node.kind == NodeKind::Notable && !node.granted {
            d.mods.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, notable as f64));
            d.mods.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, shift(notable) as f64));
        }
        if node.kind == NodeKind::Mastery {
            d.mods.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, masteries as f64));
            d.mods.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, shift(masteries) as f64));
        }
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
        d.mods.extend(TreeInput::node_mods(n, false));
        d.mods.extend(TreeInput::node_mods(n, true));
        let structural = matches!(n.kind, NodeKind::Keystone | NodeKind::JewelSocket)
            || n.id == NECROMANTIC_TALISMAN
            || self.granted_ids.contains(&n.id)
            || self.granted_names.contains(&n.name.trim().to_lowercase());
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
        let diffs = [Some(self.tree_diff(parser, 1, edit)), self.uses_ws2.then(|| self.tree_diff(parser, 2, edit))];
        let structural = diffs.iter().flatten().any(|d| d.structural);
        let cx = DeltaCtx { snap: self, game, parser, edit, structural, diffs, cells: Default::default() };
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
            let pass1 = match cached.filter(|p| !cx.affects(&p.read)) {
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
