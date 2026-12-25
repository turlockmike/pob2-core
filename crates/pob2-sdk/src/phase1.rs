//! Phase 1 wire types (CAP-11 §5.3 UI-ready primitives, §6.4 summary, §6.2 inspect growth):
//! `summary`, `tree_layout`, `tree_state`, `node_detail` params and results, and the enriched
//! `inspect` item facts. Field names match `sdk/ts/src/index.d.ts` (`TreeLayout`, `TreeState`,
//! `NodeDetail`, `Summary`, `ItemLine`, `InspectItem`) and the `pob2_tree` views they convert from.

use std::collections::BTreeMap;

use crate::results::{schema_tag, BuildSummaryRef, Identity};
use pob2_data::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------
// Params
// ---------------------------------------------------------------------------

/// `summary` (and `evaluate`): the build plus per-query flags. `config` / `preset` override the
/// BuildDoc config for this query only (CAP-10 §6.7); nothing is written back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Main socket group (1-based index or gem / label substring); accepted, used from Phase 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<Value>,
    /// Full DPS groups (`[4, 8]`, `"all"`, `"none"`); accepted, used from Phase 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fulldps: Option<Value>,
    /// Config var → value (bool, number or string; v0 coercion).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<BTreeMap<String, Value>>,
    /// Context preset: `mapping`, `boss`, `pinnacle` or `uber` (CAP-10 §6.7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Restrict `player` to these keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    /// Active weapon set (1 or 2); default: the build's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    /// PoE2 engine ruleset version (`"0.5"` or `"1.0"`); default: inferred from pack or `POB2_RULES`.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rulesVersion")]
    pub rules_version: Option<String>,
}

/// `tree_layout`: one tree version (default: the pack's latest).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeLayoutParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_version: Option<String>,
}

/// `tree_state`: build, alloc mode (0 = both weapon sets, 1, 2; default 0).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeStateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// A node reference: the tree `skill` hash as a number or a decimal string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum NodeRef {
    Id(u32),
    Text(String),
}

impl NodeRef {
    /// The node hash; `None` for a non-numeric string.
    pub fn id(&self) -> Option<u32> {
        match self {
            NodeRef::Id(n) => Some(*n),
            NodeRef::Text(s) => s.trim().parse().ok(),
        }
    }
}

/// `node_detail`: build, node and alloc mode (default 0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeDetailParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub node: NodeRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// `bad_args` unless an alloc mode is 0, 1 or 2 (TS `checkMode`).
pub fn check_mode(mode: Option<u8>, method: &str) -> Result<u8, crate::ErrorObject> {
    match mode {
        None => Ok(0),
        Some(m @ 0..=2) => Ok(m),
        Some(m) => Err(crate::ErrorObject::bad_args(format!("{method}: mode must be 0, 1 or 2, got {m}")).with_data(serde_json::json!({ "mode": m }))),
    }
}

// ---------------------------------------------------------------------------
// summary (CAP-11 §6.4)
// ---------------------------------------------------------------------------

/// v0 `player` keys of a summary (CAP-11 §6.4), in v0 order.
pub const SUMMARY_PLAYER_KEYS: [&str; 38] = [
    "TotalEHP",
    "Life",
    "LifeUnreserved",
    "Mana",
    "ManaUnreserved",
    "EnergyShield",
    "Armour",
    "Evasion",
    "Spirit",
    "PhysicalDamageReduction",
    "PhysicalMaximumHitTaken",
    "FireMaximumHitTaken",
    "ColdMaximumHitTaken",
    "LightningMaximumHitTaken",
    "ChaosMaximumHitTaken",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "BlockChance",
    "SpellBlockChance",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "ManaRegenRecovery",
    "EffectiveMovementSpeedMod",
    "AverageHit",
    "Speed",
    "CritChance",
    "CritMultiplier",
    "HitChance",
    "TotalDPS",
    "TotalDotDPS",
    "CombinedDPS",
    "FullDPS",
    "FullDotDPS",
    "Str",
    "Dex",
    "Int",
];

/// `summary.config`: the context the numbers were computed in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Hex `ConfigContext` hash (CAP-10 §5): equal hashes ⇒ identical config inputs.
    pub context_hash: String,
    /// The per-query overrides applied (var → value).
    #[serde(default)]
    pub overrides: BTreeMap<String, Value>,
}

/// One damage-dealing socket group reported when the selected main skill returns 0 DPS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DamageDealer {
    pub group: u32,
    pub name: String,
    pub dps: f64,
    pub is_minion: bool,
}

/// Pre-flight warning when the selected main skill returns 0 DPS, listing the top actual damage dealers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ZeroDamageCheck {
    pub main_group: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_skill: Option<String>,
    pub dealers: Vec<DamageDealer>,
}

/// One ticked `<Config>` flag whose buff/charge/condition has no apparent generator in enabled skills, gear, or passives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PaddingFlag {
    pub var: String,
    pub value: Value,
    pub reason: String,
}

/// One unparsed modifier line on an equipped item, active passive node, or active gem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnreadLine {
    pub source: String,
    pub line: String,
}

/// Pre-flight build honesty checks attached to [`SummaryResult`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryChecks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_damage: Option<ZeroDamageCheck>,
    #[serde(default)]
    pub padding_flags: Vec<PaddingFlag>,
    #[serde(default)]
    pub unread_lines: Vec<UnreadLine>,
}

/// `summary` (CAP-11 §6.4, v0 shape plus Rust additions). Phase 1 fills `player` with the keys
/// the engine computes (pools, attributes, defences, resistances, movement); Phase 4 fills
/// `minion` ([`crate::SUMMARY_MINION_KEYS`]) and `infernalLegionIgniteDPS` (never part of
/// `minion.CombinedDPS`); `fullDPS` arrives with the Phase 5 Full DPS roll-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SummaryResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub build: BuildSummaryRef,
    /// Output key → value; `null` for a non-finite value (`output.non_finite`).
    pub player: BTreeMap<String, Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minion: Option<BTreeMap<String, Value>>,
    #[serde(rename = "fullDPS", default, skip_serializing_if = "Option::is_none")]
    pub full_dps: Option<Vec<Value>>,
    #[serde(rename = "infernalLegionIgniteDPS", default, skip_serializing_if = "Option::is_none")]
    pub infernal_legion_ignite_dps: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reservations: Vec<Value>,
    /// Item and active-node stat lines that are not fully parsed.
    pub unparsed_count: u32,
    /// `calc.unsupported_hook` diagnostics of this evaluation.
    #[serde(default)]
    pub unsupported_hooks: Vec<Diagnostic>,
    /// Pre-flight build honesty checks (zero-damage fallback dealers, PoB-warrior padding flags, unread lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<SummaryChecks>,
    pub config: SummaryConfig,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---------------------------------------------------------------------------
// tree_layout / tree_state / node_detail (CAP-11 §5.3)
// ---------------------------------------------------------------------------

/// `{min_x, min_y, max_x, max_y}` in pack units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeBounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

/// `{x, y}` in pack units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreePoint {
    pub x: f64,
    pub y: f64,
}

/// One `tree_layout.nodes[]` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeLayoutNode {
    pub id: u32,
    pub name: String,
    /// Open enum: `normal`, `notable`, `keystone`, `jewel_socket`, `class_start`,
    /// `ascendancy_start`, `only_image`.
    #[serde(rename = "type")]
    pub node_type: String,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub orbit: u32,
    pub orbit_index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    /// Class names whose start this is, `/`-joined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
    pub is_jewel_socket: bool,
    pub is_attribute: bool,
}

/// `edges[].arc`: circle centre, radius and swept angles (radians).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeArc {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub from_angle: f64,
    pub to_angle: f64,
}

/// One drawn link; `kind` is `line` or `arc`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeEdge {
    pub a: u32,
    pub b: u32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arc: Option<TreeArc>,
}

/// One node group (orbit centre).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeGroup {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub orbits: Vec<u32>,
}

/// One ascendancy cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeAscendancy {
    pub name: String,
    pub origin_offset: TreePoint,
    pub bounds: TreeBounds,
}

/// One class and its start node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeClass {
    pub name: String,
    pub start_node: u32,
}

/// `tree_layout` (CAP-11 §5.3): static geometry, content-addressed by `layout_hash`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeLayoutResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub tree_version: String,
    pub layout_hash: String,
    pub bounds: TreeBounds,
    pub nodes: Vec<TreeLayoutNode>,
    pub edges: Vec<TreeEdge>,
    pub groups: Vec<TreeGroup>,
    pub ascendancies: Vec<TreeAscendancy>,
    pub classes: Vec<TreeClass>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// One `tree_state.nodes[]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeStateNode {
    pub id: u32,
    pub allocated: bool,
    pub weapon_set: u8,
    /// `allocated`, `granted`, `jewel`, `class_start` (open enum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribute_choice: Option<String>,
    #[serde(default)]
    pub reachable: bool,
    pub dist: Option<u32>,
    pub path_cost: Option<u32>,
}

/// `tree_state.points`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreePoints {
    pub normal: u32,
    pub ascendancy: u32,
    pub secondary: u32,
    pub ws1: u32,
    pub ws2: u32,
    /// Normal points left.
    pub available: u32,
    #[serde(default)]
    pub normal_available: u32,
    #[serde(default)]
    pub weapon_set_available: u32,
}

/// `tree_state.jewels[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeJewel {
    pub socket: u32,
    /// Display name of the socketed item.
    pub item: String,
    #[serde(default)]
    pub item_id: u32,
    #[serde(default)]
    pub active: bool,
}

/// `tree_state` (CAP-11 §5.3): the build's EffectiveTree for one alloc mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TreeStateResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default)]
    pub tree_version: String,
    /// Alloc mode `dist` / `path_cost` were computed for (0, 1, 2).
    #[serde(default)]
    pub mode: u8,
    pub nodes: Vec<TreeStateNode>,
    pub points: TreePoints,
    pub jewels: Vec<TreeJewel>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// One node stat line with its CAP-03 parse status and the mods it produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeStatLine {
    pub line: String,
    /// `parsed`, `partial` or `unparsed`.
    pub parse_status: String,
    #[serde(default)]
    pub mods: Vec<Value>,
}

/// `node_detail` (CAP-11 §5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeDetailResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub id: u32,
    pub name: String,
    #[serde(rename = "type", default)]
    pub node_type: String,
    /// Active in the effective tree (allocated, class start, granted).
    #[serde(default)]
    pub allocated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub stats: Vec<NodeStatLine>,
    #[serde(default)]
    pub effective_stats: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_mods: Option<Vec<Value>>,
    pub path: Vec<u32>,
    pub path_cost: Option<u32>,
    pub orphans_if_removed: Vec<u32>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

// ---------------------------------------------------------------------------
// inspect growth (CAP-11 §6.2, CAP-13 M1)
// ---------------------------------------------------------------------------

/// One item modifier line with scope, section and CAP-03 parse status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemLineInfo {
    pub text: String,
    /// `local` lines modify the item itself; `global` lines feed the actor's ModDB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// `implicit`, `explicit`, `rune`, `enchant`, `buff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_status: Option<String>,
}

/// One socketed augment of an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectItemRune {
    pub index: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<crate::ResolutionStatus>,
    /// The augment's own lines, when reported per augment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<ItemLineInfo>>,
}

// ---------------------------------------------------------------------------
// Conversions from the pob2-tree views
// ---------------------------------------------------------------------------

impl From<pob2_tree::BoundsView> for TreeBounds {
    fn from(b: pob2_tree::BoundsView) -> TreeBounds {
        TreeBounds { min_x: b.min_x, min_y: b.min_y, max_x: b.max_x, max_y: b.max_y }
    }
}

impl TreeLayoutResult {
    /// `tree_layout` result of a layout view.
    pub fn from_view(v: pob2_tree::TreeLayoutView, pack_hash: Option<&str>) -> TreeLayoutResult {
        TreeLayoutResult {
            schema: schema_tag(),
            pack_hash: pack_hash.map(str::to_owned),
            tree_version: v.tree_version,
            layout_hash: v.layout_hash,
            bounds: v.bounds.into(),
            nodes: v
                .nodes
                .into_iter()
                .map(|n| TreeLayoutNode {
                    id: n.id,
                    name: n.name,
                    node_type: n.node_type.to_owned(),
                    x: n.x,
                    y: n.y,
                    group: n.group,
                    orbit: n.orbit,
                    orbit_index: n.orbit_index,
                    ascendancy: n.ascendancy,
                    class_start: n.class_start,
                    icon_key: n.icon_key,
                    is_jewel_socket: n.is_jewel_socket,
                    is_attribute: n.is_attribute,
                })
                .collect(),
            edges: v
                .edges
                .into_iter()
                .map(|e| TreeEdge {
                    a: e.a,
                    b: e.b,
                    kind: e.kind.to_owned(),
                    arc: e.arc.map(|a| TreeArc { cx: a.cx, cy: a.cy, r: a.r, from_angle: a.from_angle, to_angle: a.to_angle }),
                })
                .collect(),
            groups: v.groups.into_iter().map(|g| TreeGroup { id: g.id, x: g.x, y: g.y, orbits: g.orbits }).collect(),
            ascendancies: v
                .ascendancies
                .into_iter()
                .map(|a| TreeAscendancy { name: a.name, origin_offset: TreePoint { x: a.origin_offset.x, y: a.origin_offset.y }, bounds: a.bounds.into() })
                .collect(),
            classes: v.classes.into_iter().map(|c| TreeClass { name: c.name, start_node: c.start_node }).collect(),
            diagnostics: Vec::new(),
        }
    }
}

impl TreeStateResult {
    /// `tree_state` result of a state view.
    pub fn from_view(v: pob2_tree::TreeStateView, identity: Identity, pack_hash: Option<&str>) -> TreeStateResult {
        let p = v.points;
        TreeStateResult {
            schema: schema_tag(),
            pack_hash: pack_hash.map(str::to_owned),
            identity,
            tree_version: v.tree_version,
            mode: v.mode,
            nodes: v
                .nodes
                .into_iter()
                .map(|n| TreeStateNode {
                    id: n.id,
                    allocated: n.allocated,
                    weapon_set: n.weapon_set,
                    source: n.source.map(str::to_owned),
                    attribute_choice: n.attribute_choice.map(str::to_owned),
                    reachable: n.reachable,
                    dist: n.dist,
                    path_cost: n.path_cost,
                })
                .collect(),
            points: TreePoints {
                normal: p.normal,
                ascendancy: p.ascendancy,
                secondary: p.secondary,
                ws1: p.ws1,
                ws2: p.ws2,
                available: p.available,
                normal_available: p.normal_available,
                weapon_set_available: p.weapon_set_available,
            },
            jewels: v.jewels.into_iter().map(|j| TreeJewel { socket: j.socket, item: j.item, item_id: j.item_id, active: j.active }).collect(),
            diagnostics: v.diagnostics,
        }
    }
}

impl NodeDetailResult {
    /// `node_detail` result of a detail view.
    pub fn from_view(v: pob2_tree::NodeDetailView, identity: Identity, pack_hash: Option<&str>) -> NodeDetailResult {
        NodeDetailResult {
            schema: schema_tag(),
            pack_hash: pack_hash.map(str::to_owned),
            identity,
            id: v.id,
            name: v.name,
            node_type: v.node_type.to_owned(),
            allocated: v.allocated,
            source: v.source.map(str::to_owned),
            stats: v.stats.into_iter().map(|s| NodeStatLine { line: s.line, parse_status: s.parse_status.to_owned(), mods: s.mods }).collect(),
            effective_stats: v.effective_stats,
            effective_mods: v.effective_mods,
            path: v.path,
            path_cost: v.path_cost,
            orphans_if_removed: v.orphans_if_removed,
            diagnostics: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_refs_and_modes() {
        assert_eq!(NodeRef::Id(7).id(), Some(7));
        assert_eq!(NodeRef::Text(" 42 ".into()).id(), Some(42));
        assert_eq!(NodeRef::Text("Heavy Buffer".into()).id(), None);
        let p: NodeDetailParams = serde_json::from_value(serde_json::json!({ "node": "123", "mode": 2 })).unwrap();
        assert_eq!((p.node.id(), p.mode), (Some(123), Some(2)));
        assert_eq!(check_mode(None, "tree_state").unwrap(), 0);
        assert_eq!(check_mode(Some(2), "tree_state").unwrap(), 2);
        assert_eq!(check_mode(Some(3), "tree_state").unwrap_err().code, crate::ErrorCode::BadArgs);
        assert_eq!(SUMMARY_PLAYER_KEYS.iter().collect::<std::collections::BTreeSet<_>>().len(), SUMMARY_PLAYER_KEYS.len());
    }
}
