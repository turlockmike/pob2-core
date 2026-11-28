//! CAP-11 §5.3 UI-ready views of the passive tree: `tree_layout` (static geometry from the Data
//! Pack), `tree_state` (one build's EffectiveTree for an alloc mode) and `node_detail` (one node's
//! text, parse status, path and orphans). Field names match `sdk/ts/src/index.d.ts`.
//!
//! Every node id in these views is the tree `skill` hash, the id `tree_layout`, `inspect` and
//! `breakdown_tree` share. Every list is ordered by id (edges by `(min(a,b), max(a,b))`), so the
//! JSON is byte-stable for a given pack, version and allocation (CAP-04 §6.7).

use std::collections::BTreeMap;

use pob2_data::model::{EdgeKind, Node};
use pob2_data::{Diagnostic, Pack};
use pob2_model::Attribute;
use pob2_mods::{Mod, ParseStatus};
use serde::Serialize;
use serde_json::Value as Json;

use crate::effective::{EffectiveTree, NodeSource};
use crate::graph::{NodeType, CAP};
use crate::node::NodeStats;

// ---------------------------------------------------------------------------
// tree_layout
// ---------------------------------------------------------------------------

/// `{min_x, min_y, max_x, max_y}` in pack units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct BoundsView {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

/// `{x, y}` in pack units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PointView {
    pub x: f64,
    pub y: f64,
}

/// One `tree_layout.nodes[]` entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutNode {
    pub id: u32,
    pub name: String,
    /// Open enum: `normal`, `notable`, `keystone`, `jewel_socket`, `class_start`,
    /// `ascendancy_start`, `only_image`. Attribute nodes are `normal` with `is_attribute`.
    #[serde(rename = "type")]
    pub node_type: &'static str,
    pub x: f64,
    pub y: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub orbit: u32,
    pub orbit_index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    /// Class names whose start this is, `/`-joined (`Witch/Sorceress`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
    pub is_jewel_socket: bool,
    pub is_attribute: bool,
}

/// `edges[].arc`: circle centre, radius and the swept angles (radians).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ArcView {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub from_angle: f64,
    pub to_angle: f64,
}

/// One drawn link; `kind` is `line` or `arc`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutEdge {
    pub a: u32,
    pub b: u32,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arc: Option<ArcView>,
}

/// One node group (orbit centre).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutGroup {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub orbits: Vec<u32>,
}

/// One ascendancy cluster: its start node position and the bounding box of its nodes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutAscendancy {
    pub name: String,
    pub origin_offset: PointView,
    pub bounds: BoundsView,
}

/// One class and its start node.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LayoutClass {
    pub name: String,
    pub start_node: u32,
}

/// CAP-11 §5.3 `tree_layout` result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeLayoutView {
    pub tree_version: String,
    pub layout_hash: String,
    pub bounds: BoundsView,
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
    pub groups: Vec<LayoutGroup>,
    pub ascendancies: Vec<LayoutAscendancy>,
    pub classes: Vec<LayoutClass>,
}

/// View type string of a node type (attribute nodes stay `normal`; `is_attribute` marks them).
// @spec CAP-11#5.3, CAP-04#4.1
pub fn node_type_str(t: NodeType) -> &'static str {
    match t {
        NodeType::ClassStart => "class_start",
        NodeType::AscendClassStart => "ascendancy_start",
        NodeType::OnlyImage => "only_image",
        NodeType::Socket => "jewel_socket",
        NodeType::Keystone => "keystone",
        NodeType::Notable => "notable",
        NodeType::Normal => "normal",
    }
}

/// Layout entry of one pack node.
// @spec CAP-11#5.3, CAP-04#4.1
fn layout_node(pack: &Pack, n: &Node) -> LayoutNode {
    let ntype = NodeType::of(n);
    let starts: Vec<&str> = n.classes_start.iter().map(|s| pack.str(*s)).collect();
    LayoutNode {
        id: n.hash,
        name: pack.str(n.name).to_string(),
        node_type: node_type_str(ntype),
        x: n.x,
        y: n.y,
        group: n.group,
        orbit: n.orbit,
        orbit_index: n.orbit_index,
        ascendancy: pack.opt_str(n.ascendancy).map(str::to_string),
        class_start: (!starts.is_empty()).then(|| starts.join("/")),
        icon_key: pack.opt_str(n.icon).map(str::to_string),
        is_jewel_socket: ntype == NodeType::Socket,
        is_attribute: n.has(pob2_data::model::node_flags::ATTRIBUTE),
    }
}

/// Ascendancy clusters, by name: bounds of the ascendancy's nodes, origin at its start node
/// (the bounds' top-left corner when it has none).
// @spec CAP-11#5.3, CAP-04#4.1
fn layout_ascendancies(pack: &Pack, nodes: &[Node]) -> Vec<LayoutAscendancy> {
    let mut by_name: BTreeMap<&str, (BoundsView, Option<PointView>)> = BTreeMap::new();
    for n in nodes {
        let Some(asc) = pack.opt_str(n.ascendancy) else { continue };
        let e = by_name.entry(asc).or_insert((BoundsView { min_x: n.x, min_y: n.y, max_x: n.x, max_y: n.y }, None));
        e.0.min_x = e.0.min_x.min(n.x);
        e.0.min_y = e.0.min_y.min(n.y);
        e.0.max_x = e.0.max_x.max(n.x);
        e.0.max_y = e.0.max_y.max(n.y);
        if e.1.is_none() && NodeType::of(n) == NodeType::AscendClassStart {
            e.1 = Some(PointView { x: n.x, y: n.y });
        }
    }
    by_name
        .into_iter()
        .map(|(name, (bounds, origin))| LayoutAscendancy {
            name: name.to_string(),
            origin_offset: origin.unwrap_or(PointView { x: bounds.min_x, y: bounds.min_y }),
            bounds,
        })
        .collect()
}

/// `tree_layout(tree_version)`: the static geometry of one tree version in pack units, with
/// `layout_hash` = [`Pack::layout_hash`]. Links PoB does not draw (`Hidden`) are omitted.
/// `tree.unknown_version` when the pack has no such tree.
// @spec CAP-11#5.3, CAP-04#4.1, CAP-04#8
#[allow(clippy::result_large_err)]
pub fn tree_layout(pack: &Pack, tree_version: &str) -> Result<TreeLayoutView, Diagnostic> {
    let tree = pack
        .tree(tree_version)
        .ok_or_else(|| Diagnostic::error("tree.unknown_version", CAP, tree_version, format!("tree version {tree_version} is not in the Data Pack")))?;
    let mut nodes: Vec<LayoutNode> = tree.nodes.iter().map(|n| layout_node(pack, n)).collect();
    nodes.sort_by_key(|n| n.id);
    let mut edges: Vec<LayoutEdge> = tree
        .edges
        .iter()
        .filter(|e| e.kind != EdgeKind::Hidden)
        .map(|e| LayoutEdge {
            a: e.a,
            b: e.b,
            kind: e.kind.as_str(),
            arc: if e.kind == EdgeKind::Arc { e.arc.as_ref().map(|a| ArcView { cx: a.cx, cy: a.cy, r: a.r, from_angle: a.from_angle, to_angle: a.to_angle }) } else { None },
        })
        .collect();
    edges.sort_by_key(|e| (e.a.min(e.b), e.a.max(e.b)));
    let mut groups: Vec<LayoutGroup> = tree.groups.iter().map(|g| LayoutGroup { id: g.id, x: g.x, y: g.y, orbits: g.orbits.clone() }).collect();
    groups.sort_by_key(|g| g.id);
    let classes = tree.classes.iter().filter_map(|c| c.start_node.map(|s| LayoutClass { name: pack.str(c.name).to_string(), start_node: s })).collect();
    let b = tree.bounds;
    Ok(TreeLayoutView {
        tree_version: tree_version.to_string(),
        layout_hash: pack.layout_hash(tree_version),
        bounds: BoundsView { min_x: b.min_x, min_y: b.min_y, max_x: b.max_x, max_y: b.max_y },
        nodes,
        edges,
        groups,
        ascendancies: layout_ascendancies(pack, &tree.nodes),
        classes,
    })
}

// ---------------------------------------------------------------------------
// tree_state
// ---------------------------------------------------------------------------

/// One `tree_state.nodes[]` entry. `allocated` is "active in the effective tree" (allocated,
/// class start, granted passive or granted socket); `source` says which.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeStateNode {
    pub id: u32,
    pub allocated: bool,
    pub weapon_set: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute_choice: Option<&'static str>,
    pub reachable: bool,
    /// PoB `pathDist` (0 for active nodes); `null` when `mode` has no path.
    pub dist: Option<u32>,
    /// Points `path_to(node, mode)` costs (0 for active nodes); `null` when unreachable.
    pub path_cost: Option<u32>,
}

/// `points`: spent per pool plus the normal points left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TreePointsView {
    pub normal: u32,
    pub ascendancy: u32,
    pub secondary: u32,
    pub ws1: u32,
    pub ws2: u32,
    /// Normal points left: `normal_available − normal`.
    pub available: u32,
    pub normal_available: u32,
    pub weapon_set_available: u32,
}

/// One socketed jewel: `item` is the display name, `item_id` the BuildDoc item id.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeJewelView {
    pub socket: u32,
    pub item: String,
    pub item_id: u32,
    pub active: bool,
}

/// CAP-11 §5.3 `tree_state` result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeStateView {
    pub tree_version: String,
    pub mode: u8,
    pub nodes: Vec<TreeStateNode>,
    pub points: TreePointsView,
    pub jewels: Vec<TreeJewelView>,
    pub diagnostics: Vec<Diagnostic>,
}

/// `Str` / `Dex` / `Int`.
// @spec CAP-11#5.3, CAP-04#6.3
fn attribute_str(a: Attribute) -> &'static str {
    match a {
        Attribute::Str => "Str",
        Attribute::Dex => "Dex",
        Attribute::Int => "Int",
    }
}

/// Alloc mode clamped to 0 / 1 / 2.
// @spec CAP-11#5.3, CAP-04#6.2
fn clamp_mode(mode: u8) -> u8 {
    mode.min(2)
}

/// `tree_state(build, mode)`: every tree node in id order with its active state, weapon set,
/// source, attribute choice and the `dist` / `path_cost` of alloc mode `mode` (0, 1 or 2).
// @spec CAP-11#5.3, CAP-04#4.3, CAP-04#5, CAP-04#6.2
pub fn tree_state(t: &EffectiveTree, mode: u8) -> TreeStateView {
    let g = &t.ctx.graph;
    let mode = clamp_mode(mode);
    let nodes = (0..g.len() as u32)
        .map(|i| {
            let hash = g.hash(i);
            let attribute_choice = if g.node(i).is_attribute { t.alloc.attribute_choices.get(&hash).copied().map(attribute_str) } else { None };
            match t.active.get(&i) {
                Some(src) => TreeStateNode {
                    id: hash,
                    allocated: true,
                    weapon_set: t.mode.get(&i).copied().unwrap_or(0),
                    source: Some(src.as_str()),
                    attribute_choice,
                    reachable: true,
                    dist: Some(0),
                    path_cost: Some(0),
                },
                None => {
                    let cost = t.path_to(i, mode).map(|p| p.cost);
                    TreeStateNode {
                        id: hash,
                        allocated: false,
                        weapon_set: 0,
                        source: None,
                        attribute_choice,
                        reachable: cost.is_some(),
                        dist: cost.map(|c| t.path_dist(i).map_or(c, u32::from)),
                        path_cost: cost,
                    }
                }
            }
        })
        .collect();
    let p = &t.points;
    let points = TreePointsView {
        normal: p.normal,
        ascendancy: p.ascendancy,
        secondary: p.secondary,
        ws1: p.ws1,
        ws2: p.ws2,
        available: p.normal_available.saturating_sub(p.normal),
        normal_available: p.normal_available,
        weapon_set_available: p.weapon_set_available,
    };
    let jewels = t
        .jewels
        .iter()
        .map(|j| TreeJewelView {
            socket: g.hash(j.socket),
            item: j.facts.title.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| j.facts.base_name.clone()),
            item_id: j.facts.item_id,
            active: j.active,
        })
        .collect();
    TreeStateView { tree_version: g.version.clone(), mode, nodes, points, jewels, diagnostics: t.diagnostics.clone() }
}

// ---------------------------------------------------------------------------
// node_detail
// ---------------------------------------------------------------------------

/// One stat line with its CAP-03 parse status and the mods it produced (PoB mod tables).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeStatLine {
    pub line: String,
    pub parse_status: &'static str,
    pub mods: Vec<Json>,
}

/// CAP-11 §5.3 `node_detail` result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeDetailView {
    pub id: u32,
    /// Effective name (after switchable / attribute / timeless replacement).
    pub name: String,
    #[serde(rename = "type")]
    pub node_type: &'static str,
    pub allocated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
    /// The pack's normalised stat text with parse status.
    pub stats: Vec<NodeStatLine>,
    /// Stat text after node replacement (switchable variant, attribute choice, timeless jewels).
    pub effective_stats: Vec<String>,
    /// The node's final mod list after radius-jewel transforms (`node.finalModList`), for nodes
    /// in the jewel environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_mods: Option<Vec<Json>>,
    /// Nodes `path_to(node, mode)` allocates, root side first and the node last; empty for active
    /// or unreachable nodes.
    pub path: Vec<u32>,
    pub path_cost: Option<u32>,
    /// Allocated nodes that lose their connection when this node is removed (itself excluded).
    pub orphans_if_removed: Vec<u32>,
}

/// SDK parse status string: `parsed`, `partial` or `unparsed` (every unparsed class).
// @spec CAP-11#5.3, CAP-04#6.3
pub fn parse_status_str(s: &ParseStatus) -> &'static str {
    match s {
        ParseStatus::Parsed => "parsed",
        ParseStatus::Partial => "partial",
        _ => "unparsed",
    }
}

/// PoB mod table of a mod as JSON.
// @spec CAP-11#5.3, CAP-04#10.2
fn mod_json(m: &Mod) -> Json {
    m.to_lit().to_json()
}

/// Stat lines of a `ProcessStats` block.
// @spec CAP-11#5.3, CAP-04#6.3
fn stat_lines(s: &NodeStats) -> Vec<NodeStatLine> {
    s.parse.iter().map(|p| NodeStatLine { line: p.line.clone(), parse_status: parse_status_str(&p.status), mods: p.mods.iter().map(mod_json).collect() }).collect()
}

/// `node_detail(build, node, mode)` for a node hash (`None` when the tree has no such node).
// @spec CAP-11#5.3, CAP-04#4.3, CAP-04#5, CAP-04#6.3
pub fn node_detail(t: &EffectiveTree, node_id: u32, mode: u8) -> Option<NodeDetailView> {
    let g = &t.ctx.graph;
    let i = g.index(node_id)?;
    let mode = clamp_mode(mode);
    let src: Option<NodeSource> = t.active.get(&i).copied();
    let (path, path_cost) = if src.is_some() {
        (Vec::new(), Some(0))
    } else {
        match t.path_to(i, mode) {
            Some(p) => (p.nodes.iter().rev().map(|&n| g.hash(n)).collect(), Some(p.cost)),
            None => (Vec::new(), None),
        }
    };
    Some(NodeDetailView {
        id: node_id,
        name: t.name(i).to_string(),
        node_type: node_type_str(g.node(i).ntype),
        allocated: src.is_some(),
        source: src.map(NodeSource::as_str),
        stats: stat_lines(t.ctx.catalog.base(i)),
        effective_stats: t.stats(i).lines.clone(),
        effective_mods: t.effective_mods(i).map(|ms| ms.iter().map(mod_json).collect()),
        path,
        path_cost,
        orphans_if_removed: t.orphans_if_removed(i).iter().filter(|&&d| d != i).map(|&d| g.hash(d)).collect(),
    })
}
