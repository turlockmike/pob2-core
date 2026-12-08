//! The end-to-end Phase 1 pipeline (CAP-08 §5): BuildDoc → CAP-10 [`ConfigContext`] → CAP-04
//! [`EffectiveTree`] → [`TreeInput`] → CAP-05 [`EquipmentState`] → player pools / attributes /
//! defences / resistances, in pure Rust with no oracle data.
//!
//! [`tree_input`] is the CAP-04 → CAP-08 adapter: every active node of the effective tree
//! (allocated, class starts, granted sockets and item-granted passives) with its final
//! `node.finalModList` (radius jewels applied, `Condition: WeaponSet<n>` already tagged), the
//! radius-jewel finish mods, the `SocketedJewelEffect` of socket-bearing nodes and the shared
//! notable / keystone catalog ([`passive_catalog`]). [`TreeData`] holds the per-version tree
//! context and catalog so many evaluations share one parse of the tree.

use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::{Mod, ModKind, ModParser};
use pob2_tree::{EffectiveTree, NodeSource, NodeType, TreeContext, TreeItems, TreeOptions};

use crate::config::{ConfigContext, ConfigOverrides};
use crate::constants::GameData;
use crate::equipment::{equipment_state, EquipmentOptions, EquipmentState};
use crate::perform::{evaluate_phase1, PerformOptions, Phase1Result};
use crate::tree::{apply_weapon_set_tags, NodeInput, NodeKind, TreeInput};

/// Calculation node kind of a tree node type (`node.type`).
// @spec CAP-08#4, CAP-04#4.1
pub fn node_kind(t: NodeType) -> NodeKind {
    match t {
        NodeType::Normal => NodeKind::Normal,
        NodeType::Notable => NodeKind::Notable,
        NodeType::Keystone => NodeKind::Keystone,
        NodeType::Socket => NodeKind::JewelSocket,
        NodeType::ClassStart | NodeType::AscendClassStart | NodeType::OnlyImage => NodeKind::Other,
    }
}

/// `notableMap` then `keystoneMap` of a tree (lower-case names) with each node's base
/// `node.modList`: the catalog item-granted passives and item-granted keystones resolve against.
// @spec CAP-04#6.4, CAP-05#6.4, CAP-08#6.1
pub fn passive_catalog(ctx: &TreeContext) -> BTreeMap<String, NodeInput> {
    let g = &ctx.graph;
    let mut out = BTreeMap::new();
    for (name, &i) in g.notable_by_name.iter().chain(g.keystone_by_name.iter()) {
        let n = g.node(i);
        out.entry(name.clone()).or_insert_with(|| NodeInput {
            id: n.hash,
            name: n.name.clone(),
            kind: node_kind(n.ntype),
            alloc_mode: 0,
            is_attribute: n.is_attribute,
            ascendancy: g.ascendancy_name(i).map(str::to_string),
            mods: ctx.catalog.base(i).mods.clone(),
            granted: false,
        });
    }
    out
}

/// Parsed tree context plus passive catalog for one tree version, shared read-only.
#[derive(Debug, Clone)]
pub struct TreeData {
    pub ctx: Arc<TreeContext>,
    pub catalog: Arc<BTreeMap<String, NodeInput>>,
}

impl TreeData {
    /// Build the graph, parse every node of `version` and index its notables / keystones.
    // @spec CAP-04#4.1, CAP-04#8, CAP-08#4
    #[allow(clippy::result_large_err)]
    pub fn new(pack: &Pack, version: &str, parser: &ModParser) -> Result<TreeData, Diagnostic> {
        let ctx = Arc::new(TreeContext::new(pack, version, parser)?);
        let catalog = Arc::new(passive_catalog(&ctx));
        Ok(TreeData { ctx, catalog })
    }
}

/// Mods the calculation receives for one active node: the effective `finalModList`; for a
/// keystone, its `node.modList` (merged later through the `Keystone` marker, `mergeKeystones`)
/// plus whatever radius jewels added besides the marker.
// @spec CAP-08#6.1, CAP-04#6.2, CAP-04#6.5
fn node_mods_for_calc(t: &EffectiveTree, idx: u32) -> Vec<Mod> {
    let effective = t.effective_mods(idx).unwrap_or(&[]);
    if t.ctx.graph.node(idx).ntype != NodeType::Keystone {
        return effective.to_vec();
    }
    let mut mods = t.raw_mods(idx).to_vec();
    apply_weapon_set_tags(t.mode.get(&idx).copied().unwrap_or(0), &mut mods);
    mods.extend(effective.iter().filter(|m| !(m.name == "Keystone" && m.kind == ModKind::List)).cloned());
    mods
}

/// `SocketedJewelEffect` INC of a node's mods (`containJewelSocket` nodes).
// @spec CAP-04#6.5, CAP-08#6.1
pub(crate) fn socketed_jewel_inc(mods: &[Mod]) -> f64 {
    mods.iter().filter(|m| m.name == "SocketedJewelEffect" && m.kind == ModKind::Inc).filter_map(Mod::number).sum()
}

/// The [`NodeInput`] of node index `i` with the given calculation mods.
// @spec CAP-08#6.1, CAP-04#4.3
pub(crate) fn node_input(t: &EffectiveTree, i: u32, granted: bool, alloc_mode: u8, mods: Vec<Mod>) -> NodeInput {
    let g = &t.ctx.graph;
    let n = g.node(i);
    NodeInput { id: n.hash, name: t.name(i).to_string(), kind: node_kind(n.ntype), alloc_mode, is_attribute: n.is_attribute, ascendancy: g.ascendancy_name(i).map(str::to_string), mods, granted }
}

/// The CAP-04 → CAP-08 adapter: [`TreeInput`] of an effective tree (node ids are tree hashes).
// @spec CAP-08#6.1, CAP-04#4.3, CAP-04#6.2, CAP-04#6.4, CAP-04#6.5
pub fn tree_input(t: &EffectiveTree, catalog: Arc<BTreeMap<String, NodeInput>>) -> TreeInput {
    let g = &t.ctx.graph;
    let mut nodes = Vec::with_capacity(t.active.len());
    let mut socketed = BTreeMap::new();
    for (&i, &src) in &t.active {
        let n = node_input(t, i, src == NodeSource::Granted, t.mode.get(&i).copied().unwrap_or(0), node_mods_for_calc(t, i));
        let inc = socketed_jewel_inc(&n.mods);
        if inc != 0.0 {
            socketed.insert(n.id, inc);
        }
        nodes.push(n);
    }
    TreeInput { tree_version: g.version.clone(), nodes, jewel_mods: t.jewel_mods.clone(), socketed_jewel_effect: socketed, passive_catalog: catalog }
}

/// Weapon set a BuildDoc evaluates with when none is requested (`useSecondWeaponSet`).
// @spec CAP-05#6.1, CAP-04#6.2
pub fn doc_weapon_set(doc: &BuildDoc) -> u8 {
    if doc.selection.use_second_weapon_set || doc.active_item_set().is_some_and(|s| s.use_second_weapon_set) {
        2
    } else {
        1
    }
}

/// Per-evaluation inputs besides the BuildDoc: weapon set, config overrides, buff mode.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    /// Active weapon set; `None` = the BuildDoc's own (`useSecondWeaponSet`).
    pub weapon_set: Option<u8>,
    /// Per-query config overrides (never written back into the BuildDoc).
    pub overrides: ConfigOverrides,
    pub perform: PerformOptions,
    /// Skip `calcs.buildDefenceEstimations` (Full DPS passes; PoB `fastCalcOptions.skipEHP`).
    pub skip_ehp: bool,
}

/// Every stage of one end-to-end evaluation.
#[derive(Debug)]
pub struct BuildEvaluation {
    pub config: ConfigContext,
    pub tree: EffectiveTree,
    pub tree_input: TreeInput,
    pub equipment: EquipmentState,
    pub result: Phase1Result,
}

impl BuildEvaluation {
    /// Player output value.
    // @spec CAP-08#5
    pub fn output(&self, key: &str) -> Option<f64> {
        self.result.output.get(key)
    }

    /// Diagnostics of every stage: tree, then config / equipment / calculation.
    // @spec CAP-08#5, CAP-04#8
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut out = self.tree.diagnostics.clone();
        out.extend(self.result.diagnostics.iter().cloned());
        out
    }
}

/// One-call end-to-end Phase 1 evaluation of a BuildDoc (CAP-08 §5): config, effective tree,
/// equipment and the player pipeline, with `tree` the parsed context of `doc.tree_version`.
// @spec CAP-08#5, CAP-08#10.1, CAP-10#5, CAP-04#5, CAP-05#5
pub fn evaluate_build_phase1(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, opts: &BuildOptions) -> BuildEvaluation {
    let config = ConfigContext::resolve(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.overrides, doc.character.level);
    let weapon_set = opts.weapon_set.unwrap_or_else(|| doc_weapon_set(doc)).clamp(1, 2);
    let items = TreeItems::from_doc(pack, &tree.ctx.graph, parser, doc);
    let rules = opts.perform.rules.unwrap_or_else(|| game.default_rules());
    let radius_scale = (rules.is_1_0() && !game.default_rules().is_1_0()).then_some(0.7);
    let tree_opts = TreeOptions { weapon_set, ignore_jewel_limits: config.flag("ignoreJewelLimits"), radius_scale };
    let effective = EffectiveTree::build(&tree.ctx, parser, pob2_tree::Allocation::from_doc(doc), &items, tree_opts);
    let tree_input = tree_input(&effective, Arc::clone(&tree.catalog));
    let equipment = equipment_state(game, parser, doc, &tree_input, &config, &EquipmentOptions { weapon_set, quality_cap: rules.is_1_0().then_some(50.0), ..Default::default() });
    let result = evaluate_phase1(game, doc, &tree_input, &config, &equipment, &opts.perform);
    BuildEvaluation { config, tree: effective, tree_input, equipment, result }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#4, CAP-04#4.1
    #[test]
    fn node_kinds_map_tree_types() {
        assert_eq!(node_kind(NodeType::Notable), NodeKind::Notable);
        assert_eq!(node_kind(NodeType::Keystone), NodeKind::Keystone);
        assert_eq!(node_kind(NodeType::Socket), NodeKind::JewelSocket);
        assert_eq!(node_kind(NodeType::Normal), NodeKind::Normal);
        assert_eq!(node_kind(NodeType::ClassStart), NodeKind::Other);
        assert_eq!(node_kind(NodeType::AscendClassStart), NodeKind::Other);
    }
}
