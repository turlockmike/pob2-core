//! Static passive-tree topology for one tree version (CAP-04 §4.1), built once from the Data Pack
//! and shared read-only by every allocation (C2).
//!
//! Node indices are positions in the pack's hash-sorted node list, so iterating neighbours in
//! index order is iterating them in ascending hash order (CAP-04 §6.7). Adjacency is stored as a
//! compressed sparse row array for the microsecond path/orphan budget (CAP-04 §10.6).

use std::collections::BTreeMap;

use pob2_data::model::{node_flags, Node};
use pob2_data::{Diagnostic, Pack, Value};

pub(crate) const CAP: &str = "CAP-04";

/// PoB2 node type (`PassiveTree.lua` type determination order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeType {
    ClassStart,
    AscendClassStart,
    OnlyImage,
    Socket,
    Keystone,
    Notable,
    Normal,
}

impl NodeType {
    /// PoB's type string (`node.type`).
    pub fn as_str(self) -> &'static str {
        match self {
            NodeType::ClassStart => "ClassStart",
            NodeType::AscendClassStart => "AscendClassStart",
            NodeType::OnlyImage => "OnlyImage",
            NodeType::Socket => "Socket",
            NodeType::Keystone => "Keystone",
            NodeType::Notable => "Notable",
            NodeType::Normal => "Normal",
        }
    }

    /// Parse a PoB type string (used by `AllocateFromNodeRadius` records).
    pub fn parse(s: &str) -> Option<NodeType> {
        Some(match s {
            "ClassStart" => NodeType::ClassStart,
            "AscendClassStart" => NodeType::AscendClassStart,
            "OnlyImage" => NodeType::OnlyImage,
            "Socket" => NodeType::Socket,
            "Keystone" => NodeType::Keystone,
            "Notable" => NodeType::Notable,
            "Normal" => NodeType::Normal,
            _ => return None,
        })
    }

    /// Class / ascendancy start node.
    pub fn is_start(self) -> bool {
        matches!(self, NodeType::ClassStart | NodeType::AscendClassStart)
    }

    /// PoB's type from pack flags: classesStart, isAscendancyStart, isOnlyImage, isJewelSocket,
    /// isKeystone, isNotable, otherwise Normal.
    pub(crate) fn of(n: &Node) -> NodeType {
        if n.has(node_flags::CLASS_START) || !n.classes_start.is_empty() {
            NodeType::ClassStart
        } else if n.has(node_flags::ASCENDANCY_START) {
            NodeType::AscendClassStart
        } else if n.has(node_flags::ONLY_IMAGE) {
            NodeType::OnlyImage
        } else if n.has(node_flags::JEWEL_SOCKET) {
            NodeType::Socket
        } else if n.has(node_flags::KEYSTONE) {
            NodeType::Keystone
        } else if n.has(node_flags::NOTABLE) {
            NodeType::Notable
        } else {
            NodeType::Normal
        }
    }
}

/// One `options` entry: an attribute choice (`class_name == None`) or a switchable variant keyed by
/// class / ascendancy name.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeOption {
    pub id: u32,
    pub class_name: Option<String>,
    pub name: String,
    pub stats: Vec<String>,
}

/// One tree node with everything CAP-04 needs.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphNode {
    pub hash: u32,
    pub name: String,
    pub ntype: NodeType,
    /// Pack `node_flags` bits.
    pub flags: u32,
    /// Ascendancy name index into [`TreeGraph::ascendancies`]; 0 = main tree.
    pub asc: u16,
    pub is_attribute: bool,
    pub x: f64,
    pub y: f64,
    pub group: Option<u32>,
    pub orbit: u32,
    pub orbit_index: u32,
    /// Stat lines (markup already normalised by the pack).
    pub stats: Vec<String>,
    pub options: Vec<NodeOption>,
    /// `unlockConstraint.nodes` as node indices.
    pub unlock: Vec<u32>,
    /// Instill recipe (Liquid Emotion names).
    pub recipe: Vec<String>,
    /// `aliasPassiveSocket` (sinister sockets).
    pub alias_socket: Option<String>,
}

impl GraphNode {
    pub fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

/// Class with its start node and ascendancies.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphClass {
    pub name: String,
    pub integer_id: u32,
    pub start: Option<u32>,
    /// `(1-based index, display name, internal id)`.
    pub ascendancies: Vec<(u32, String, Option<String>)>,
}

/// One `data.jewelRadius` entry with PoB's squared bounds (`outer·outer·1.2·1.2`).
#[derive(Debug, Clone, PartialEq)]
pub struct Radius {
    pub label: String,
    pub inner: f64,
    pub outer: f64,
    pub inner_sq: f64,
    pub outer_sq: f64,
}

/// A legion (timeless) replacement node from `tree.legion.nodes`.
#[derive(Debug, Clone, PartialEq)]
pub struct LegionNode {
    pub id: String,
    pub name: String,
    pub stats: Vec<String>,
    pub ntype: NodeType,
}

/// Compact per-node facts for the path engine's hot loops (CAP-04 §10.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    /// Ascendancy index (0 = main tree).
    pub asc: u16,
    /// Class or ascendancy start.
    pub start: bool,
    /// Has `unlockConstraint` nodes.
    pub locked: bool,
    pub ntype: NodeType,
}

/// Immutable tree graph for one version.
#[derive(Debug, Clone)]
pub struct TreeGraph {
    pub version: String,
    pub nodes: Vec<GraphNode>,
    hashes: Vec<u32>,
    meta: Vec<Meta>,
    adj_off: Vec<u32>,
    adj: Vec<u32>,
    /// `pathDist` relaxation links (CSR, offsets `adj_off`-style): see [`TreeGraph::dist_links`].
    /// `u16` so the hot 0-1 BFS tables stay cache-resident (CAP-04 §10.6).
    dist_off: Vec<u16>,
    dist_adj: Vec<u16>,
    /// The same links renumbered into a locality order and pre-split per node (normal links
    /// first, then root-only links, as bare positions): see [`TreeGraph::bfs_links`].
    bfs_order: Vec<u16>,
    bfs_rank: Vec<u16>,
    bfs_span: Vec<u32>,
    bfs_adj: Vec<u16>,
    /// Nodes with `unlockConstraint` nodes, ascending.
    locked: Vec<u32>,
    /// `unlockConstraint.nodes` per node as a flat CSR (no [`GraphNode`] deref in hot loops).
    unlock_off: Vec<u32>,
    unlock_adj: Vec<u32>,
    /// Index 0 is the main tree (`""`).
    pub ascendancies: Vec<String>,
    pub classes: Vec<GraphClass>,
    pub radii: Vec<Radius>,
    /// Per node index: nodes in each radius ring (sockets with a radius and keystones), sorted.
    radius_sets: BTreeMap<u32, Vec<Vec<u32>>>,
    /// Lower-cased name → node index (non-ascendancy notables, PoB `notableMap`).
    pub notable_by_name: BTreeMap<String, u32>,
    /// Lower-cased name → node index (PoB `keystoneMap`).
    pub keystone_by_name: BTreeMap<String, u32>,
    /// Socket nodes (PoB `tree.sockets`: jewel sockets and `containJewelSocket` ascendancy notables).
    pub sockets: Vec<u32>,
    pub legion: Vec<LegionNode>,
    /// Sum of quest `questPoints` (PoB `maxWeaponSets`).
    pub quest_points: f64,
    detached_rewards: Vec<u32>,
    /// Node index → classes whose start node it touches (`Condition:ConnectedTo<Class>Start`).
    pub start_neighbours: BTreeMap<u32, Vec<String>>,
}

/// [`TreeGraph::dist_links`] entry bit: the link leaves an ascendancy for the main tree, so it is
/// only taken from a `pathDist == 0` node.
pub const LINK_ROOT_ONLY: u16 = 1 << 15;
/// Node-index mask of a [`TreeGraph::dist_links`] entry.
pub const LINK_INDEX: u16 = LINK_ROOT_ONLY - 1;

/// String of a pack symbol value.
fn vstr(pack: &Pack, v: &Value) -> Option<String> {
    v.as_sym().map(|s| pack.str(s).to_string())
}

/// Flagged `pathDist` adjacency built from the full CSR (see [`TreeGraph::dist_links`]), or
/// `None` when the tree is too large for the compact `u16` encoding (indices below
/// [`LINK_ROOT_ONLY`], fewer than 65 536 links).
fn dist_links(meta: &[Meta], adj_off: &[u32], adj: &[u32]) -> Option<(Vec<u16>, Vec<u16>)> {
    if meta.len() > LINK_INDEX as usize + 1 {
        return None;
    }
    let mut off = Vec::with_capacity(meta.len() + 1);
    let mut out = Vec::with_capacity(adj.len());
    off.push(0);
    for (u, um) in meta.iter().enumerate() {
        for &v in &adj[adj_off[u] as usize..adj_off[u + 1] as usize] {
            let vm = meta[v as usize];
            if vm.start || (um.asc != vm.asc && vm.asc != 0) {
                continue;
            }
            let mut e = v as u16;
            if um.asc != vm.asc {
                e |= LINK_ROOT_ONLY;
            }
            out.push(e);
        }
        off.push(u16::try_from(out.len()).ok()?);
    }
    Some((off, out))
}

/// Locality order of the level BFS tables (CAP-04 §10.6): Cuthill–McKee, i.e. a breadth-first
/// walk of the full adjacency per component (components and neighbours in index order). Linked
/// nodes land close together, so the hot 0-1 BFS touches few cache lines per level instead of
/// jumping across the hash-sorted index space. Returns `order` (position → node index).
fn bfs_order(adj_off: &[u32], adj: &[u32]) -> Vec<u32> {
    let n = adj_off.len().saturating_sub(1);
    let mut seen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    for s in 0..n {
        if seen[s] {
            continue;
        }
        seen[s] = true;
        let mut k = order.len();
        order.push(s as u32);
        while k < order.len() {
            let u = order[k] as usize;
            k += 1;
            for &v in &adj[adj_off[u] as usize..adj_off[u + 1] as usize] {
                if !seen[v as usize] {
                    seen[v as usize] = true;
                    order.push(v);
                }
            }
        }
    }
    order
}

/// Level BFS tables (see [`TreeGraph::bfs_links`]) from the flagged links, renumbered into the
/// [`bfs_order`] positions: `(order, rank, span, adj)` where `rank` maps node index → position and
/// each node's span word packs its first link (low 16 bits), its normal-link count (next 8) and
/// its root-only count (top 8) over the bare-position array (normal links first). `None` when a
/// count overflows the packing.
#[allow(clippy::type_complexity)]
fn bfs_tables(adj_off: &[u32], adj: &[u32], dist_off: &[u16], dist_adj: &[u16]) -> Option<(Vec<u16>, Vec<u16>, Vec<u32>, Vec<u16>)> {
    let order = bfs_order(adj_off, adj);
    let mut rank = vec![0u16; order.len()];
    for (p, &i) in order.iter().enumerate() {
        rank[i as usize] = u16::try_from(p).ok()?;
    }
    let mut span = Vec::with_capacity(order.len());
    let mut out = Vec::with_capacity(dist_adj.len());
    for &i in &order {
        let links = &dist_adj[dist_off[i as usize] as usize..dist_off[i as usize + 1] as usize];
        let start = u32::from(u16::try_from(out.len()).ok()?);
        out.extend(links.iter().filter(|&&e| e & LINK_ROOT_ONLY == 0).map(|&e| rank[(e & LINK_INDEX) as usize]));
        let normal = out.len() as u32 - start;
        out.extend(links.iter().filter(|&&e| e & LINK_ROOT_ONLY != 0).map(|&e| rank[(e & LINK_INDEX) as usize]));
        let root = out.len() as u32 - start - normal;
        if normal > 0xFF || root > 0xFF {
            return None;
        }
        span.push(start | normal << 16 | root << 24);
    }
    let order = order.iter().map(|&i| i as u16).collect();
    Some((order, rank, span, out))
}

impl TreeGraph {
    /// Build the graph for `version` from the pack (`tree.unknown_version` when absent).
    #[allow(clippy::result_large_err)]
    pub fn new(pack: &Pack, version: &str) -> Result<TreeGraph, Diagnostic> {
        let tree = pack
            .tree(version)
            .ok_or_else(|| Diagnostic::error("tree.unknown_version", CAP, version, format!("tree version {version} is not in the Data Pack")))?;
        let syms = pack.symbols();
        let hashes: Vec<u32> = tree.nodes.iter().map(|n| n.hash).collect();
        let idx_of = |h: u32| hashes.binary_search(&h).ok().map(|i| i as u32);

        let mut ascendancies = vec![String::new()];
        let mut asc_index: BTreeMap<String, u16> = BTreeMap::new();
        let mut nodes = Vec::with_capacity(tree.nodes.len());
        for n in &tree.nodes {
            let asc = match n.ascendancy {
                Some(s) => {
                    let name = pack.str(s).to_string();
                    *asc_index.entry(name.clone()).or_insert_with(|| {
                        ascendancies.push(name);
                        (ascendancies.len() - 1) as u16
                    })
                }
                None => 0,
            };
            let unlock = n
                .extra
                .get(syms, "unlockConstraint")
                .and_then(|u| u.get(syms, "nodes"))
                .map(|ns| ns.as_arr().iter().filter_map(|x| x.as_f64()).filter_map(|h| idx_of(h as u32)).collect())
                .unwrap_or_default();
            let alias_socket = n.extra.get(syms, "aliasPassiveSocket").and_then(|v| vstr(pack, v));
            nodes.push(GraphNode {
                hash: n.hash,
                name: pack.str(n.name).to_string(),
                ntype: NodeType::of(n),
                flags: n.flags,
                asc,
                is_attribute: n.has(node_flags::ATTRIBUTE),
                x: n.x,
                y: n.y,
                group: n.group,
                orbit: n.orbit,
                orbit_index: n.orbit_index,
                stats: n.stats.iter().map(|s| pack.str(*s).to_string()).collect(),
                options: n
                    .options
                    .iter()
                    .map(|o| NodeOption {
                        id: o.id,
                        class_name: pack.opt_str(o.class_name).map(str::to_string),
                        name: pack.str(o.name).to_string(),
                        stats: o.stats.iter().map(|s| pack.str(*s).to_string()).collect(),
                    })
                    .collect(),
                unlock,
                recipe: n.recipe.iter().map(|s| pack.str(*s).to_string()).collect(),
                alias_socket,
            });
        }

        // Adjacency: PassiveTree.lua links every pack edge both ways (missing targets, OnlyImage and
        // self links are already dropped by the pack compiler).
        let mut lists: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
        for e in &tree.edges {
            if let (Some(a), Some(b)) = (idx_of(e.a), idx_of(e.b)) {
                lists[a as usize].push(b);
                lists[b as usize].push(a);
            }
        }
        let mut adj_off = Vec::with_capacity(nodes.len() + 1);
        let mut adj = Vec::new();
        adj_off.push(0);
        for l in &mut lists {
            l.sort_unstable();
            l.dedup();
            adj.extend_from_slice(l);
            adj_off.push(adj.len() as u32);
        }

        let classes: Vec<GraphClass> = tree
            .classes
            .iter()
            .map(|c| GraphClass {
                name: pack.str(c.name).to_string(),
                integer_id: c.integer_id,
                start: c.start_node.and_then(idx_of),
                ascendancies: c.ascendancies.iter().map(|a| (a.index, pack.str(a.name).to_string(), pack.opt_str(a.internal_id).map(str::to_string))).collect(),
            })
            .collect();

        let mult = pack
            .constants()
            .ok()
            .and_then(|c| c.get(syms, "misc_data"))
            .and_then(|m| m.get(syms, "gameConstants"))
            .and_then(|g| g.get(syms, "PassiveTreeJewelDistanceMultiplier"))
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        let mut radii: Vec<Radius> = tree
            .radii
            .iter()
            .map(|r| Radius {
                label: pack.str(r.label).to_string(),
                inner: r.inner,
                outer: r.outer,
                inner_sq: r.inner * r.inner * mult * mult,
                outer_sq: r.outer * r.outer * mult * mult,
            })
            .collect();
        // PoB2 #1804 (Baryanic Leylines): non-unique Time-Lost Jewel +40% radius tiers.
        // Derived dynamically from Small..Very Large base radii so both 0.5.5h (`1400/1610/1820/2100`)
        // and any 1.0 pack with reduced base radii compute accurate +40% rings.
        if radii.len() == 12 {
            let scaled_tiers: Vec<(String, f64, f64)> = [
                ("Increased Small", 0usize),
                ("Increased Medium", 1usize),
                ("Increased Large", 2usize),
                ("Increased Very Large", 3usize),
            ]
            .into_iter()
            .filter_map(|(label, idx)| {
                radii.get(idx).map(|r| (label.to_string(), (r.inner * 1.4).round(), (r.outer * 1.4).round()))
            })
            .collect();
            for (label, inner, outer) in scaled_tiers {
                radii.push(Radius {
                    label,
                    inner,
                    outer,
                    inner_sq: inner * inner * mult * mult,
                    outer_sq: outer * outer * mult * mult,
                });
            }
        }
        let max_radius = radii.iter().map(|r| r.outer * mult).fold(0.0, f64::max);

        let mut notable_by_name = BTreeMap::new();
        let mut keystone_by_name = BTreeMap::new();
        let mut sockets = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            let i = i as u32;
            match n.ntype {
                NodeType::Socket => sockets.push(i),
                NodeType::Keystone => {
                    keystone_by_name.entry(n.name.to_lowercase()).or_insert(i);
                }
                NodeType::Notable if n.asc == 0 => {
                    // Duplicate names: the lowest hash wins (deterministic stand-in for Lua `pairs`).
                    notable_by_name.entry(n.name.to_lowercase()).or_insert(i);
                }
                NodeType::Notable if n.has(node_flags::CONTAIN_JEWEL_SOCKET) => sockets.push(i),
                _ => {}
            }
        }

        // nodesInRadius (PassiveTree.lua): sockets other than charm / containJewelSocket / noRadius
        // sockets, and every keystone. Candidates are all grouped nodes except the centre.
        let mut radius_sets = BTreeMap::new();
        let mut centres: Vec<u32> = sockets
            .iter()
            .copied()
            .filter(|&s| {
                let n = &nodes[s as usize];
                n.name != "Charm Socket" && !n.has(node_flags::CONTAIN_JEWEL_SOCKET) && !n.has(node_flags::NO_RADIUS)
            })
            .collect();
        centres.extend(keystone_by_name.values().copied());
        centres.sort_unstable();
        centres.dedup();
        for c in centres {
            let cn = &nodes[c as usize];
            let mut rings = vec![Vec::new(); radii.len()];
            for (j, n) in nodes.iter().enumerate() {
                if j as u32 == c || n.group.is_none() {
                    continue;
                }
                if n.x < cn.x - max_radius || n.x > cn.x + max_radius || n.y < cn.y - max_radius || n.y > cn.y + max_radius {
                    continue;
                }
                let (vx, vy) = (n.x - cn.x, n.y - cn.y);
                let d2 = vx * vx + vy * vy;
                for (ri, r) in radii.iter().enumerate() {
                    if d2 <= r.outer_sq && r.inner_sq <= d2 {
                        rings[ri].push(j as u32);
                    }
                }
            }
            radius_sets.insert(c, rings);
        }

        let mut start_neighbours: BTreeMap<u32, Vec<String>> = BTreeMap::new();
        for c in &classes {
            if let Some(s) = c.start {
                let (a, b) = (adj_off[s as usize] as usize, adj_off[s as usize + 1] as usize);
                for &o in &adj[a..b] {
                    if nodes[o as usize].ntype == NodeType::Normal {
                        start_neighbours.entry(o).or_default().push(c.name.clone());
                    }
                }
            }
        }

        let mut legion = Vec::new();
        if let Ok(world) = pack.world() {
            if let Some(ns) = world.legion.get(syms, "legion_passives").and_then(|l| l.get(syms, "nodes")) {
                for n in ns.as_arr() {
                    let flag = |k: &str| n.get(syms, k).and_then(Value::as_bool).unwrap_or(false);
                    let ntype = if flag("ks") {
                        NodeType::Keystone
                    } else if flag("not") {
                        NodeType::Notable
                    } else {
                        NodeType::Normal
                    };
                    legion.push(LegionNode {
                        id: n.get(syms, "id").and_then(|v| vstr(pack, v)).unwrap_or_default(),
                        name: n.get(syms, "dn").and_then(|v| vstr(pack, v)).unwrap_or_default(),
                        stats: n.get(syms, "sd").map(|sd| sd.as_arr().iter().filter_map(|s| vstr(pack, s)).collect()).unwrap_or_default(),
                        ntype,
                    });
                }
            }
        }

        // PoE2 1.0 packs may omit `world.legion.legion_passives`; supply the canonical Kalguur
        // (Heroic Tragedy) timeless keystones when absent so conquered keystones resolve natively.
        const KALGUUR_KEYSTONES: [(&str, &str, &[&str]); 3] = [
            (
                "kalguur_keystone_1",
                "Circular Teachings",
                &["Gain no inherent bonus from Strength", "1% increased Energy Shield per 2 Strength"],
            ),
            (
                "kalguur_keystone_2",
                "Black Scythe Training",
                &["Gain no inherent bonus from Dexterity", "1% increased Armour per 2 Dexterity"],
            ),
            (
                "kalguur_keystone_3",
                "Knightly Tenets",
                &["Gain no inherent bonus from Intelligence", "1% increased Evasion Rating per 2 Intelligence"],
            ),
        ];
        for (id, name, stats) in KALGUUR_KEYSTONES {
            if !legion.iter().any(|l| l.id == id) {
                legion.push(LegionNode {
                    id: id.to_string(),
                    name: name.to_string(),
                    stats: stats.iter().map(|s| (*s).to_string()).collect(),
                    ntype: NodeType::Keystone,
                });
            }
        }

        let quest_points = pack.config().quest_rewards.as_arr().iter().filter_map(|q| q.get(syms, "questPoints").and_then(Value::as_f64)).sum();

        let detached_rewards = (0..nodes.len() as u32)
            .filter(|&i| nodes[i as usize].has(pob2_data::model::node_flags::FREE_ALLOCATE) && adj_off[i as usize] == adj_off[i as usize + 1])
            .collect();

        let meta: Vec<Meta> = nodes.iter().map(|n| Meta { asc: n.asc, start: n.ntype.is_start(), locked: !n.unlock.is_empty(), ntype: n.ntype }).collect();
        let (dist_off, dist_adj) = dist_links(&meta, &adj_off, &adj).ok_or_else(|| {
            Diagnostic::error("tree.too_large", CAP, version, format!("tree {version} has {} nodes, more than the compact path tables hold", nodes.len()))
        })?;
        let (bfs_order, bfs_rank, bfs_span, bfs_adj) = bfs_tables(&adj_off, &adj, &dist_off, &dist_adj).ok_or_else(|| {
            Diagnostic::error("tree.too_large", CAP, version, format!("tree {version} has a node with more links than the compact path tables hold"))
        })?;
        let locked = (0..nodes.len() as u32).filter(|&i| meta[i as usize].locked).collect();
        let mut unlock_off = Vec::with_capacity(nodes.len() + 1);
        let mut unlock_adj = Vec::new();
        unlock_off.push(0);
        for n in &nodes {
            unlock_adj.extend_from_slice(&n.unlock);
            unlock_off.push(unlock_adj.len() as u32);
        }
        Ok(TreeGraph {
            version: version.to_string(),
            nodes,
            hashes,
            meta,
            adj_off,
            adj,
            dist_off,
            dist_adj,
            bfs_order,
            bfs_rank,
            bfs_span,
            bfs_adj,
            locked,
            unlock_off,
            unlock_adj,
            ascendancies,
            classes,
            radii,
            radius_sets,
            notable_by_name,
            keystone_by_name,
            sockets,
            legion,
            quest_points,
            detached_rewards,
            start_neighbours,
        })
    }

    /// Campaign quest rewards: free nodes without links, allocated on their own (`pathDist` 1).
    pub fn detached_rewards(&self) -> &[u32] {
        &self.detached_rewards
    }

    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// `true` for an empty tree.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Node index of a hash.
    pub fn index(&self, hash: u32) -> Option<u32> {
        self.hashes.binary_search(&hash).ok().map(|i| i as u32)
    }

    /// Node by index.
    pub fn node(&self, idx: u32) -> &GraphNode {
        &self.nodes[idx as usize]
    }

    /// Node by hash.
    pub fn by_hash(&self, hash: u32) -> Option<&GraphNode> {
        self.index(hash).map(|i| self.node(i))
    }

    /// Compact facts of a node index.
    #[inline]
    pub fn meta(&self, idx: u32) -> Meta {
        self.meta[idx as usize]
    }

    /// Hash of a node index.
    pub fn hash(&self, idx: u32) -> u32 {
        self.hashes[idx as usize]
    }

    /// Linked nodes in ascending hash order.
    #[inline]
    pub fn neighbours(&self, idx: u32) -> &[u32] {
        let (a, b) = (self.adj_off[idx as usize] as usize, self.adj_off[idx as usize + 1] as usize);
        &self.adj[a..b]
    }

    /// `pathDist` relaxation links of `idx` in ascending hash order (CAP-04 §10.6): the
    /// neighbours `BuildNodePathsToRootNodes` may ever step onto. Links into class / ascendancy
    /// starts and into another ascendancy are dropped; [`LINK_ROOT_ONLY`] marks a step from an
    /// ascendancy onto the main tree (index bits: [`LINK_INDEX`]).
    #[inline]
    pub fn dist_links(&self, idx: u32) -> &[u16] {
        let (a, b) = (self.dist_off[idx as usize] as usize, self.dist_off[idx as usize + 1] as usize);
        &self.dist_adj[a..b]
    }

    /// [`TreeGraph::dist_links`] pre-split for the level BFS (CAP-04 §10.6), in BFS-position space
    /// (see [`TreeGraph::bfs_order`]): `(normal, root_only)` positions of the links of the node at
    /// position `pos`. Normal links are taken from any node; root-only links (the
    /// [`LINK_ROOT_ONLY`] entries) only from a `pathDist == 0` node, so the inner loop of every
    /// later level runs without a per-link flag test.
    #[inline]
    pub(crate) fn bfs_links(&self, pos: u16) -> (&[u16], &[u16]) {
        let w = self.bfs_span[pos as usize];
        let start = (w & 0xFFFF) as usize;
        let mid = start + (w >> 16 & 0xFF) as usize;
        let end = mid + (w >> 24) as usize;
        (&self.bfs_adj[start..mid], &self.bfs_adj[mid..end])
    }

    /// Locality order of the level BFS tables: position → node index (a Cuthill–McKee walk, so
    /// linked nodes sit close together).
    #[inline]
    pub(crate) fn bfs_order(&self) -> &[u16] {
        &self.bfs_order
    }

    /// Inverse of [`TreeGraph::bfs_order`]: node index → BFS position.
    #[inline]
    pub(crate) fn bfs_rank(&self) -> &[u16] {
        &self.bfs_rank
    }

    /// Total number of [`TreeGraph::dist_links`] entries.
    pub fn dist_link_count(&self) -> usize {
        self.dist_adj.len()
    }

    /// Nodes with `unlockConstraint` nodes, in ascending hash order.
    pub fn locked_nodes(&self) -> &[u32] {
        &self.locked
    }

    /// `unlockConstraint.nodes` of `idx` as node indices (same as [`GraphNode::unlock`]).
    #[inline]
    pub fn unlock_nodes(&self, idx: u32) -> &[u32] {
        &self.unlock_adj[self.unlock_off[idx as usize] as usize..self.unlock_off[idx as usize + 1] as usize]
    }

    /// Ascendancy name of a node (`None` on the main tree).
    pub fn ascendancy_name(&self, idx: u32) -> Option<&str> {
        match self.node(idx).asc {
            0 => None,
            a => Some(self.ascendancies[a as usize].as_str()),
        }
    }

    /// Ascendancy index of a name (0 when unknown / main tree).
    pub fn ascendancy_index(&self, name: &str) -> u16 {
        self.ascendancies.iter().position(|a| a == name).map(|i| i as u16).unwrap_or(0)
    }

    /// Nodes within radius ring `radius` (0-based `data.jewelRadius` index) of a socket or keystone.
    pub fn in_radius(&self, centre: u32, radius: usize) -> &[u32] {
        self.radius_sets.get(&centre).and_then(|r| r.get(radius)).map(Vec::as_slice).unwrap_or(&[])
    }

    /// `true` when `node` is inside ring `radius` of `centre`.
    pub fn is_in_radius(&self, centre: u32, radius: usize, node: u32) -> bool {
        self.in_radius(centre, radius).binary_search(&node).is_ok()
    }

    /// Nodes within radius ring `radius` scaled by `scale` (`None` or `1.0` = unscaled).
    pub fn in_radius_scaled(&self, centre: u32, radius: usize, scale: Option<f64>) -> std::borrow::Cow<'_, [u32]> {
        let base = self.in_radius(centre, radius);
        let Some(s) = scale.filter(|&s| (s - 1.0).abs() >= 1e-9 && s > 0.0) else {
            return std::borrow::Cow::Borrowed(base);
        };
        let Some(r) = self.radii.get(radius) else {
            return std::borrow::Cow::Borrowed(base);
        };
        let cn = self.node(centre);
        let (in_sq, out_sq) = (r.inner_sq * s * s, r.outer_sq * s * s);
        let filtered: Vec<u32> = if s <= 1.0 {
            base.iter()
                .copied()
                .filter(|&i| {
                    let n = self.node(i);
                    let (vx, vy) = (n.x - cn.x, n.y - cn.y);
                    let d2 = vx * vx + vy * vy;
                    d2 <= out_sq && in_sq <= d2
                })
                .collect()
        } else {
            (0..self.nodes.len() as u32)
                .filter(|&i| {
                    if i == centre || self.node(i).group.is_none() {
                        return false;
                    }
                    let n = self.node(i);
                    let (vx, vy) = (n.x - cn.x, n.y - cn.y);
                    let d2 = vx * vx + vy * vy;
                    d2 <= out_sq && in_sq <= d2
                })
                .collect()
        };
        std::borrow::Cow::Owned(filtered)
    }

    /// `true` when `node` is inside scaled ring `radius` of `centre`.
    pub fn is_in_radius_scaled(&self, centre: u32, radius: usize, node: u32, scale: Option<f64>) -> bool {
        let Some(s) = scale.filter(|&s| (s - 1.0).abs() >= 1e-9 && s > 0.0) else {
            return self.is_in_radius(centre, radius, node);
        };
        let Some(r) = self.radii.get(radius) else {
            return false;
        };
        let cn = self.node(centre);
        let n = self.node(node);
        if node == centre || n.group.is_none() {
            return false;
        }
        let (vx, vy) = (n.x - cn.x, n.y - cn.y);
        let d2 = vx * vx + vy * vy;
        d2 <= r.outer_sq * s * s && r.inner_sq * s * s <= d2
    }

    /// `true` when the socket/keystone has precomputed radius sets.
    pub fn has_radius(&self, centre: u32) -> bool {
        self.radius_sets.contains_key(&centre)
    }

    /// 0-based `data.jewelRadius` index of the first ring with this label (`Item.lua` `Radius:`).
    pub fn radius_index(&self, label: &str) -> Option<usize> {
        self.radii.iter().position(|r| r.label == label)
    }

    /// Class by name.
    pub fn class(&self, name: &str) -> Option<&GraphClass> {
        self.classes.iter().find(|c| c.name == name)
    }

    /// Ascendancy start node of `asc`: the `isAscendancyStart` node of that ascendancy, or a
    /// switchable start whose options name it (`ascendClass.startNodeId`).
    pub fn ascendancy_start(&self, asc: &str) -> Option<u32> {
        self.nodes
            .iter()
            .position(|n| {
                n.ntype == NodeType::AscendClassStart
                    && (self.ascendancies[n.asc as usize] == asc || n.options.iter().any(|o| o.class_name.as_deref() == Some(asc)))
            })
            .map(|i| i as u32)
    }

    /// Legion node by id (`<type>_keystone_<n>`, `abyss_small_tribute`, ...).
    pub fn legion_node(&self, id: &str) -> Option<&LegionNode> {
        self.legion.iter().find(|l| l.id == id)
    }
}

/// 0-based `data.jewelRadius` tier resolver for non-unique Time-Lost Jewels under
/// `"Non-Unique Time-Lost Jewels have X% increased radius"` (PoB2 #1804 / Baryanic Leylines).
///
/// Picks the largest supported upgrade tier at or below `upgrade_pct` (`40%`: Small..Very Large
/// `0..=3` → `12..=15`, outer radii `1400/1610/1820/2100`); returns `base_index` unchanged when
/// no tier applies.
pub fn resolve_time_lost_radius_index(base_index: usize, upgrade_pct: f64) -> usize {
    if upgrade_pct >= 40.0 && base_index <= 3 {
        12 + base_index
    } else {
        base_index
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_time_lost_radius_index;

    #[test]
    fn resolve_time_lost_radius_tiers_match_pob2_1804() {
        assert_eq!(resolve_time_lost_radius_index(0, 40.0), 12);
        assert_eq!(resolve_time_lost_radius_index(1, 40.0), 13);
        assert_eq!(resolve_time_lost_radius_index(2, 40.0), 14);
        assert_eq!(resolve_time_lost_radius_index(3, 40.0), 15);
        assert_eq!(resolve_time_lost_radius_index(0, 0.0), 0);
        assert_eq!(resolve_time_lost_radius_index(0, 39.0), 0);
        assert_eq!(resolve_time_lost_radius_index(4, 40.0), 4);
    }
}
