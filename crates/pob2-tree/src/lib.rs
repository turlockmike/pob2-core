//! pob2-tree — passive tree graph, Weapon Set I/II allocation, attribute choices, pathing and
//! radius/timeless jewels (docs/specs/CAP-04). Registered in the workspace in Phase 1 so the
//! Stage 2 worker can implement it without touching the workspace manifest. [`view`] holds the
//! CAP-11 §5.3 UI views (`tree_layout`, `tree_state`, `node_detail`).
//!
//! Dependencies are already wired: the Data Pack (`pob2-data`), the BuildDoc (`pob2-model`) and
//! the modifier system (`pob2-mods`), which CAP-04 feeds with tree mods and `JewelFunc` records.

#![forbid(unsafe_code)]

pub use pob2_data as data;
pub use pob2_model as model;
pub use pob2_mods as mods;

pub mod effective;
pub mod graph;
pub mod jewel;
pub mod modlist;
pub mod node;
pub mod paths;
pub mod view;

pub use effective::{Allocation, EffectiveTree, NodeSource, Points, SocketedJewel, TreeContext, TreeItems, TreeOptions};
pub use graph::{NodeType, TreeGraph};
pub use node::{NodeCatalog, NodeStats, ResolvedNode};
pub use paths::{NodePath, PathIndex, PathState, UNREACHABLE};
pub use view::{
    node_detail, node_type_str, parse_status_str, tree_layout, tree_state, ArcView, BoundsView, LayoutAscendancy, LayoutClass, LayoutEdge, LayoutGroup, LayoutNode, NodeDetailView,
    NodeStatLine, PointView, TreeJewelView, TreeLayoutView, TreePointsView, TreeStateNode, TreeStateView,
};
