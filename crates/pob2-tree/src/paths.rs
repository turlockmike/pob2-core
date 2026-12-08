//! Connectivity, dependency (orphan) sets and shortest paths (CAP-04 §6.1, §6.4, §6.7).
//!
//! A line-for-line port of PoB2 `PassiveSpec:BuildAllDependsAndPaths`, `FindStartFromNode`,
//! `BuildNodePathsToRootNodes` (multi-source 0-1 BFS) and `GetAllocationPath`, with every
//! iteration in ascending hash order so the result is deterministic (C2). The index is an
//! immutable value; per-mode path tables are filled lazily on first `path_to` use.

use std::collections::{BTreeMap, VecDeque};
use std::sync::OnceLock;

use crate::graph::{NodeType, TreeGraph};

/// `pathDist` of an unreachable node (PoB's sentinel).
pub const UNREACHABLE: u16 = 1000;
const NONE: u32 = u32::MAX;

/// A jewel with intuitive-leap-like behaviour (From Nothing, Intuitive Leap) in a socket.
#[derive(Debug, Clone, PartialEq)]
pub struct LeapJewel {
    /// Socket node index.
    pub socket: u32,
    /// 0-based radius ring.
    pub radius: usize,
    /// `jewelData.intuitiveLeapLike`: nodes in the socket's own radius.
    pub intuitive: bool,
    /// `fromNothingKeystones`: keystone node indices whose radius is used instead.
    pub keystones: Vec<u32>,
    /// Socket allocated, jewel valid and not over its `Limited to` (PoB `limitDisabled`).
    pub active: bool,
}

/// `AllocateFromNodeRadius` record from an allocated ascendancy node.
#[derive(Debug, Clone, PartialEq)]
pub struct LeapMap {
    pub from: NodeType,
    pub radius: usize,
    pub to: Vec<NodeType>,
}

/// Allocation as seen by the path engine (node-index arrays).
#[derive(Debug, Clone, PartialEq)]
pub struct PathState {
    pub alloc: Vec<bool>,
    /// Weapon set per node (0 for unallocated nodes).
    pub mode: Vec<u8>,
    /// `isFreeAllocate` (granted sockets, free tree nodes): connected by definition.
    pub free: Vec<bool>,
    /// Alternate class start nodes granted by jewels.
    pub alt_start: Vec<u32>,
    pub leap_jewels: Vec<LeapJewel>,
    pub leap_maps: Vec<LeapMap>,
    pub radius_scale: Option<f64>,
}

impl PathState {
    /// Empty state for a graph.
    // @spec CAP-04#6.7
    pub fn new(g: &TreeGraph) -> PathState {
        PathState {
            alloc: vec![false; g.len()],
            mode: vec![0; g.len()],
            free: vec![false; g.len()],
            alt_start: Vec::new(),
            leap_jewels: Vec::new(),
            leap_maps: Vec::new(),
            radius_scale: None,
        }
    }
}

/// Path returned by [`PathIndex::path_to`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePath {
    /// Nodes to allocate in PoB `node.path` order: the target first, the allocated root excluded.
    pub nodes: Vec<u32>,
    /// Allocated node the path starts from (`path.root`).
    pub root: Option<u32>,
    /// Passive points the path costs.
    pub cost: u32,
}

/// `CanPathThroughAllocMode`: mode 0 uses only mode-0 nodes; a weapon set also uses its own.
// @spec CAP-04#6.2
#[inline]
pub fn can_path(mode: u8, other_mode: u8) -> bool {
    other_mode == 0 || (mode > 0 && other_mode == mode)
}

/// Immutable path / dependency index for one allocation.
#[derive(Debug)]
pub struct PathIndex {
    /// Allocation after pruning disconnected nodes.
    pub alloc: Vec<bool>,
    pub mode: Vec<u8>,
    /// `connectedToStart` per node.
    pub connected: Vec<bool>,
    /// Intuitive-leap providers per affected node.
    pub leap: BTreeMap<u32, Vec<u32>>,
    /// Nodes pruned as disconnected (PoB `DeallocSingleNode` in the rebuild).
    pub pruned: Vec<u32>,
    /// PoB `pathDist` (0 for roots, [`UNREACHABLE`] when no path exists).
    pub dist: Vec<u16>,
    slot: Vec<u32>,
    deps: Vec<Vec<u32>>,
    mode_dist: [OnceLock<Vec<u16>>; 3],
}

impl Clone for PathIndex {
    // @spec CAP-04#6.7
    fn clone(&self) -> Self {
        PathIndex {
            alloc: self.alloc.clone(),
            mode: self.mode.clone(),
            connected: self.connected.clone(),
            leap: self.leap.clone(),
            pruned: self.pruned.clone(),
            dist: self.dist.clone(),
            slot: self.slot.clone(),
            deps: self.deps.clone(),
            mode_dist: Default::default(),
        }
    }
}

/// [`LNode::flags`]: `alloc[o] or alternateClassStartNodes[o]` (cleared when a node is pruned).
const L_LIVE: u8 = 1;
/// Class or ascendancy start.
const L_START: u8 = 1 << 1;
/// `AscendClassStart`.
const L_ASC_START: u8 = 1 << 2;
/// Visited by the running `FindStartFromNode`.
const L_VISITED: u8 = 1 << 3;
/// Intuitive-leap affected (`intuitiveLeapLikesAffecting` non-empty).
const L_LEAP: u8 = 1 << 4;
/// Holds a leap jewel socket.
const L_SOCKET: u8 = 1 << 5;

/// Every per-node fact the dependency searches test, packed so one 4-byte load answers a
/// neighbour step (CAP-04 §10.6).
#[derive(Debug, Clone, Copy)]
struct LNode {
    asc: u16,
    mode: u8,
    flags: u8,
}

impl LNode {
    /// Live and passable in weapon-set `mode` (`CanPathThroughAllocMode`).
    // @spec CAP-04#6.1, CAP-04#6.2
    #[inline]
    fn pass(self, mode: u8) -> bool {
        self.flags & L_LIVE != 0 && can_path(mode, self.mode)
    }

    // @spec CAP-04#6.1
    #[inline]
    fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// The allocated (and alternate-start) nodes as a compact local graph: `FindStartFromNode` only
/// ever steps onto these, so the dependency pass runs on ~130 nodes instead of the whole tree.
/// Local ids follow global index order, so neighbour iteration stays in ascending hash order.
struct Local {
    /// Local → global index.
    global: Vec<u32>,
    adj_off: Vec<u32>,
    adj: Vec<u32>,
    node: Vec<LNode>,
    list: Vec<u32>,
}

impl Local {
    // @spec CAP-04#6.7
    #[inline]
    fn neighbours(&self, l: u32) -> std::ops::Range<usize> {
        self.adj_off[l as usize] as usize..self.adj_off[l as usize + 1] as usize
    }
}

/// `PassiveSpec:FindStartFromNode`: depth-first search for a class/ascendancy start through
/// allocated nodes passable in `mode`. Paths leaving an ascendancy for the main tree do not count.
// @spec CAP-04#6.1, CAP-04#6.7
fn find_start(lg: &mut Local, node: u32, no_ascend: bool, mode: u8) -> bool {
    lg.node[node as usize].flags |= L_VISITED;
    lg.list.push(node);
    let nasc = lg.node[node as usize].asc;
    for k in lg.neighbours(node) {
        let o = lg.adj[k];
        let on = lg.node[o as usize];
        let start_index = lg.list.len();
        if !on.pass(mode) {
            continue;
        }
        if on.has(L_START) || (!on.has(L_VISITED) && find_start(lg, o, no_ascend, mode)) {
            if nasc != 0 && on.asc == 0 {
                // Pathing out of an ascendancy: un-visit the outside nodes and keep looking.
                for i in start_index..lg.list.len() {
                    let v = lg.list[i];
                    lg.node[v as usize].flags &= !L_VISITED;
                }
                lg.list.truncate(start_index);
            } else if !no_ascend || !on.has(L_ASC_START) {
                return true;
            }
        }
    }
    false
}

/// Tarjan low-link tables of the local graph restricted to nodes passable in one mode and to
/// same-ascendancy edges, rooted at a virtual node joined to every passable start. A path in this
/// graph never takes a step `FindStartFromNode` rejects (ascendancy → main tree), so a neighbour
/// that still reaches the root with `x` removed is one the search would connect (CAP-04 §10.6).
struct Cut {
    /// DFS discovery time (1 = the virtual root, 0 = not reached).
    disc: Vec<u32>,
    low: Vec<u32>,
    parent: Vec<u32>,
    /// Largest discovery time inside the node's DFS subtree.
    last: Vec<u32>,
    /// Discovery time → local node (a DFS subtree is a contiguous range).
    order: Vec<u32>,
    /// Prefix sums over discovery time of `cross << 16 | socket`: `cross` = a passable neighbour
    /// in another ascendancy (a step outside this graph), `socket` = [`L_SOCKET`].
    pre: Vec<u32>,
}

/// What the [`Cut`] tables say about `FindStartFromNode(o)` with `x` visited.
enum Verdict {
    /// The search would find a start (and leave no trace).
    Holds,
    /// The search would fail after visiting exactly the DFS subtree of this child of `x`.
    Fails(u32),
    /// Not decided by the tables: run the real search.
    Unknown,
}

impl Cut {
    /// Iterative DFS over the passable same-ascendancy local graph from the virtual root.
    // @spec CAP-04#6.1, CAP-04#10.6
    fn new(lg: &Local, mode: u8) -> Cut {
        let ln = lg.global.len();
        let root = ln as u32;
        let pass = |v: usize| lg.node[v].pass(mode);
        let starts: Vec<u32> = (0..ln).filter(|&v| lg.node[v].has(L_START) && pass(v)).map(|v| v as u32).collect();
        let mut cut = Cut {
            disc: vec![0; ln + 1],
            low: vec![0; ln + 1],
            parent: vec![NONE; ln + 1],
            last: vec![0; ln + 1],
            order: vec![root, root],
            pre: Vec::new(),
        };
        let mut time = 1;
        cut.disc[ln] = 1;
        cut.low[ln] = 1;
        // Frames: (node, cursor). The root's cursor walks `starts`; a node's walks its adjacency
        // and then, for a start, one extra step back to the root.
        let mut stack: Vec<(u32, usize)> = Vec::with_capacity(ln + 1);
        stack.push((root, 0));
        while let Some(&mut (v, ref mut cur)) = stack.last_mut() {
            let vi = v as usize;
            let next = if v == root {
                starts.get(*cur).copied()
            } else {
                let r = lg.neighbours(v);
                let len = r.end - r.start;
                if *cur < len {
                    Some(lg.adj[r.start + *cur])
                } else if *cur == len && lg.node[vi].has(L_START) {
                    Some(root)
                } else {
                    None
                }
            };
            *cur += 1;
            match next {
                Some(w) => {
                    let wi = w as usize;
                    if v != root && w != root && (!pass(wi) || lg.node[wi].asc != lg.node[vi].asc) {
                        continue;
                    }
                    if cut.disc[wi] == 0 {
                        time += 1;
                        cut.disc[wi] = time;
                        cut.low[wi] = time;
                        cut.parent[wi] = v;
                        cut.order.push(w);
                        stack.push((w, 0));
                    } else {
                        cut.low[vi] = cut.low[vi].min(cut.disc[wi]);
                    }
                }
                None => {
                    stack.pop();
                    cut.last[vi] = time;
                    let p = cut.parent[vi];
                    if p != NONE {
                        cut.low[p as usize] = cut.low[p as usize].min(cut.low[vi]);
                    }
                }
            }
        }
        cut.pre = Vec::with_capacity(cut.order.len() + 1);
        cut.pre.extend([0, 0, 0]);
        let mut sum = 0;
        for &v in &cut.order[2..] {
            let vn = lg.node[v as usize];
            let cross = lg.neighbours(v).any(|k| {
                let w = lg.node[lg.adj[k] as usize];
                w.pass(mode) && w.asc != vn.asc
            });
            sum += u32::from(cross) << 16 | u32::from(vn.has(L_SOCKET));
            cut.pre.push(sum);
        }
        cut
    }

    /// `FindStartFromNode(o)` (`o` a passable neighbour of the non-start node `x`, `x` visited):
    /// [`Verdict::Holds`] when `o` still reaches the root with `x` removed (it lies outside `x`'s
    /// subtree, or in a child subtree with a back edge above `x`); [`Verdict::Fails`] when `x`
    /// cuts `o`'s child subtree off from every start, so the search visits exactly that subtree
    /// (the caller checks it never steps outside this graph); otherwise [`Verdict::Unknown`].
    // @spec CAP-04#6.1, CAP-04#10.6
    fn classify(&self, lg: &Local, x: u32, o: u32) -> Verdict {
        let (dx, d) = (self.disc[x as usize], self.disc[o as usize]);
        if dx == 0 || d == 0 {
            return Verdict::Unknown;
        }
        if d < dx || d > self.last[x as usize] {
            return Verdict::Holds;
        }
        for k in lg.neighbours(x) {
            let c = lg.adj[k];
            let ci = c as usize;
            if self.parent[ci] == x && self.disc[ci] <= d && d <= self.last[ci] {
                return if self.low[ci] < dx { Verdict::Holds } else { Verdict::Fails(c) };
            }
        }
        Verdict::Unknown
    }

    /// The DFS subtree of `c` as discovery times, with its `pre` weight.
    // @spec CAP-04#6.1, CAP-04#10.6
    fn subtree(&self, c: u32) -> (std::ops::Range<usize>, u32) {
        let (a, b) = (self.disc[c as usize] as usize, self.last[c as usize] as usize + 1);
        (a..b, self.pre[b] - self.pre[a])
    }
}

/// [`Cut::classify`] for `FindStartFromNode(o, mode)` with `x` visited, building the low-link
/// tables of `mode` on first use. A start `x` is decided directly: `o` steps onto it unless that
/// step leaves an ascendancy for the main tree.
// @spec CAP-04#6.1, CAP-04#10.6
fn classify<'c>(lg: &Local, cuts: &'c mut Vec<(u8, Cut)>, x: u32, o: u32, mode: u8) -> (Verdict, Option<&'c Cut>) {
    let (xn, on) = (lg.node[x as usize], lg.node[o as usize]);
    if xn.has(L_START) {
        let holds = !(on.asc != 0 && xn.asc == 0);
        return (if holds { Verdict::Holds } else { Verdict::Unknown }, None);
    }
    let k = match cuts.iter().position(|(m, _)| *m == mode) {
        Some(k) => k,
        None => {
            cuts.push((mode, Cut::new(lg, mode)));
            cuts.len() - 1
        }
    };
    let cut = &cuts[k].1;
    (cut.classify(lg, x, o), Some(cut))
}

/// `true` when all `unlockConstraint` nodes are allocated.
// @spec CAP-04#6.1
#[inline]
fn unlocked(g: &TreeGraph, alloc: &[bool], idx: u32) -> bool {
    !g.meta(idx).locked || g.unlock_nodes(idx).iter().all(|&c| alloc[c as usize])
}

/// Intuitive-leap providers per node (`intuitiveLeapLikesAffecting`): active leap jewels whose
/// radius (own, or a From Nothing keystone's) holds the node, and allocated keystones named by an
/// ascendancy `AllocateFromNodeRadius` record. Class starts, sockets and ascendancy nodes are never
/// affected.
// @spec CAP-04#6.4, CAP-04#6.5
pub fn leap_providers(g: &TreeGraph, st: &PathState) -> BTreeMap<u32, Vec<u32>> {
    leap_providers_in(g, st, &st.alloc)
}

/// [`leap_providers`] against the allocation `alloc` (the pruned state of a rebuild round).
// @spec CAP-04#6.4, CAP-04#6.5
fn leap_providers_in(g: &TreeGraph, st: &PathState, alloc: &[bool]) -> BTreeMap<u32, Vec<u32>> {
    let mut out: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let eligible = |i: u32| {
        let m = g.meta(i);
        m.ntype != NodeType::ClassStart && m.ntype != NodeType::Socket && m.asc == 0
    };
    for j in st.leap_jewels.iter().filter(|j| j.active) {
        if j.intuitive {
            for &i in g.in_radius_scaled(j.socket, j.radius, st.radius_scale).iter() {
                if eligible(i) {
                    out.entry(i).or_default().push(j.socket);
                }
            }
        }
        for &k in &j.keystones {
            for &i in g.in_radius_scaled(k, j.radius, st.radius_scale).iter() {
                if eligible(i) {
                    out.entry(i).or_default().push(j.socket);
                }
            }
        }
    }
    for m in &st.leap_maps {
        if m.from != NodeType::Keystone {
            continue;
        }
        for &k in g.keystone_by_name.values() {
            if !alloc[k as usize] {
                continue;
            }
            for &i in g.in_radius_scaled(k, m.radius, st.radius_scale).iter() {
                if eligible(i) && m.to.contains(&g.meta(i).ntype) {
                    out.entry(i).or_default().push(k);
                }
            }
        }
    }
    out
}

impl PathIndex {
    /// Full rebuild: connectivity, pruning, dependency sets and `pathDist` (CAP-04 §10.6 budget).
    /// Pruning repeats until stable, which is the state PoB reaches after its next rebuild.
    // @spec CAP-04#6.1, CAP-04#6.7, CAP-04#7
    pub fn build(g: &TreeGraph, st: &PathState) -> PathIndex {
        Self::build_with(g, st, true)
    }

    /// [`PathIndex::build`] without the articulation-point fast path and with the plain deque 0-1
    /// BFS: the line-for-line PoB port the fast rebuild is differential-tested against.
    // @spec CAP-04#6.1, CAP-04#6.7, CAP-04#10.6
    #[doc(hidden)]
    pub fn build_reference(g: &TreeGraph, st: &PathState) -> PathIndex {
        Self::build_with(g, st, false)
    }

    /// Rebuild until no node is pruned (`fast` selects the §10.6 fast paths).
    // @spec CAP-04#6.1, CAP-04#6.7
    fn build_with(g: &TreeGraph, st: &PathState, fast: bool) -> PathIndex {
        let mut idx = Self::build_once(g, st, &st.alloc, &st.mode, fast);
        let mut all_pruned = Vec::new();
        while !idx.pruned.is_empty() {
            all_pruned.extend_from_slice(&idx.pruned);
            idx = Self::build_once(g, st, &idx.alloc, &idx.mode, fast);
        }
        all_pruned.sort_unstable();
        idx.pruned = all_pruned;
        idx
    }

    /// One `BuildAllDependsAndPaths` pass over the allocation `alloc` / `mode` (the jewels,
    /// free nodes and alternate starts of `st`).
    // @spec CAP-04#6.1, CAP-04#6.4, CAP-04#6.7
    fn build_once(g: &TreeGraph, st: &PathState, alloc: &[bool], mode: &[u8], fast: bool) -> PathIndex {
        let n = g.len();
        let mut mode: Vec<u8> = alloc.iter().zip(mode).map(|(&a, &m)| if a { m } else { 0 }).collect();
        let mut alloc = alloc.to_vec();
        let mut alt = vec![false; n];
        for &a in &st.alt_start {
            alt[a as usize] = true;
        }
        let leap = leap_providers_in(g, st, &alloc);

        let alloc_list: Vec<u32> = (0..n as u32).filter(|&i| alloc[i as usize]).collect();
        let mut slot = vec![NONE; n];
        let mut deps: Vec<Vec<u32>> = Vec::with_capacity(alloc_list.len());
        for &i in &alloc_list {
            slot[i as usize] = deps.len() as u32;
            deps.push(vec![i]);
        }
        // unlockConstraint: constrained nodes depend on their constraint nodes.
        for &i in g.locked_nodes() {
            for &c in g.unlock_nodes(i) {
                if slot[c as usize] != NONE {
                    deps[slot[c as usize] as usize].push(i);
                }
            }
        }

        // Local subgraph of the nodes FindStartFromNode can step onto.
        let mut lid = vec![NONE; n];
        let mut global: Vec<u32> = Vec::with_capacity(alloc_list.len() + st.alt_start.len());
        for i in 0..n {
            if alloc[i] || alt[i] {
                lid[i] = global.len() as u32;
                global.push(i as u32);
            }
        }
        let ln = global.len();
        let mut lg = Local {
            adj_off: Vec::with_capacity(ln + 1),
            adj: Vec::with_capacity(ln * 3),
            node: global
                .iter()
                .map(|&i| {
                    let m = g.meta(i);
                    let flags = L_LIVE | if m.start { L_START } else { 0 } | if m.ntype == NodeType::AscendClassStart { L_ASC_START } else { 0 };
                    LNode { asc: m.asc, mode: mode[i as usize], flags }
                })
                .collect(),
            list: Vec::new(),
            global,
        };
        lg.adj_off.push(0);
        for l in 0..ln {
            for &o in g.neighbours(lg.global[l]) {
                if lid[o as usize] != NONE {
                    lg.adj.push(lid[o as usize]);
                }
            }
            lg.adj_off.push(lg.adj.len() as u32);
        }
        // Per local node: intuitive-leap affected / holds a leap jewel.
        for &i in leap.keys() {
            if lid[i as usize] != NONE {
                lg.node[lid[i as usize] as usize].flags |= L_LEAP;
            }
        }
        for j in &st.leap_jewels {
            if lid[j.socket as usize] != NONE {
                lg.node[lid[j.socket as usize] as usize].flags |= L_SOCKET;
            }
        }
        // dep_mark[l] == x + 1: local node l is in deps[x] (replaces `deps[xs].contains`).
        let mut dep_mark = vec![NONE; ln];
        let mut connected = vec![false; n];
        let mut potential: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut ileaps: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut pruned = Vec::new();
        // Low-link tables per weapon-set mode, dropped whenever pruning changes the local graph.
        let mut cuts: Vec<(u8, Cut)> = Vec::new();
        // A failing search's visit order only matters through `ileaps` pushes: settling it from the
        // Cut tables (unordered) is exact when no leap map pushes per visited node and the visited
        // set holds at most one leap socket.
        let settle_ok = st.leap_maps.is_empty();

        for &x in &alloc_list {
            let xi = x as usize;
            if !alloc[xi] {
                continue;
            }
            let xl = lid[xi];
            let xs = slot[xi] as usize;
            let stamp = xl;
            for &d in &deps[xs] {
                if lid[d as usize] != NONE {
                    dep_mark[lid[d as usize] as usize] = stamp;
                }
            }
            let base = deps[xs].len();
            let mut settled = false;
            lg.node[xl as usize].flags |= L_VISITED;
            let xt = g.meta(x).ntype;
            let mut any = xt.is_start() || st.free[xi];
            if st.free[xi] {
                connected[xi] = true;
            }
            let xmode = mode[xi];
            for k in lg.neighbours(xl) {
                let ol = lg.adj[k];
                let oli = ol as usize;
                let on = lg.node[oli];
                if !on.pass(xmode) || dep_mark[oli] == stamp {
                    continue;
                }
                if on.has(L_START) {
                    any = true;
                    connected[xi] = true;
                    continue;
                }
                let failed = if fast {
                    match classify(&lg, &mut cuts, xl, ol, xmode) {
                        // FindStartFromNode would succeed (and leave no trace): skip the search.
                        (Verdict::Holds, _) => false,
                        // FindStartFromNode would fail after visiting exactly the cut-off subtree.
                        (Verdict::Fails(c), Some(cut)) if settle_ok && cut.subtree(c).1 <= 1 => {
                            let (range, _) = cut.subtree(c);
                            lg.list.extend_from_slice(&cut.order[range]);
                            settled = true;
                            true
                        }
                        _ => !find_start(&mut lg, ol, false, xmode),
                    }
                } else {
                    !find_start(&mut lg, ol, false, xmode)
                };
                if !failed {
                    any = true;
                    connected[xi] = true;
                    for i in 0..lg.list.len() {
                        let v = lg.list[i];
                        lg.node[v as usize].flags &= !L_VISITED;
                    }
                    lg.list.clear();
                } else {
                    // Everything reached without finding a start depends on x.
                    let visited = std::mem::take(&mut lg.list);
                    deps[xs].reserve(visited.len());
                    for &vl in &visited {
                        let v = lg.global[vl as usize];
                        let vn = &mut lg.node[vl as usize];
                        vn.flags &= !L_VISITED;
                        let vn = *vn;
                        if vn.has(L_LEAP) {
                            potential.entry(v).or_default().push(x);
                        } else {
                            deps[xs].push(v);
                            dep_mark[vl as usize] = stamp;
                        }
                        if !st.leap_maps.is_empty() {
                            let vt = g.meta(v).ntype;
                            for m in &st.leap_maps {
                                if m.to.contains(&xt) && m.from == vt {
                                    for &a in g.in_radius_scaled(v, m.radius, st.radius_scale).iter() {
                                        if alloc[a as usize] {
                                            ileaps.entry(x).or_default().push(a);
                                        }
                                    }
                                }
                            }
                        }
                        if vn.has(L_SOCKET) {
                            let inr = nodes_in_leap_radius(g, st, &alloc, v);
                            ileaps.entry(x).or_default().extend(inr);
                        }
                    }
                    lg.list = visited;
                    lg.list.clear();
                }
            }
            if !any && settled && st.leap_jewels.iter().any(|j| alloc[j.socket as usize]) {
                // The orphan pass below pushes `ileaps` in `deps[x]` order, so redo x's (all
                // failing) searches for FindStartFromNode's exact visit order.
                for &v in &deps[xs][base..] {
                    dep_mark[lid[v as usize] as usize] = NONE;
                }
                deps[xs].truncate(base);
                for &d in &deps[xs] {
                    if lid[d as usize] != NONE {
                        dep_mark[lid[d as usize] as usize] = stamp;
                    }
                }
                for k in lg.neighbours(xl) {
                    let ol = lg.adj[k];
                    if !lg.node[ol as usize].pass(xmode) || dep_mark[ol as usize] == stamp {
                        continue;
                    }
                    let found = find_start(&mut lg, ol, false, xmode);
                    debug_assert!(!found, "an orphan's searches all fail");
                    for i in 0..lg.list.len() {
                        let vl = lg.list[i] as usize;
                        lg.node[vl].flags &= !L_VISITED;
                        if !lg.node[vl].has(L_LEAP) {
                            deps[xs].push(lg.global[vl]);
                            dep_mark[vl] = stamp;
                        }
                    }
                    lg.list.clear();
                }
            }
            lg.node[xl as usize].flags &= !L_VISITED;
            if !any {
                // Orphans: prune unless an intuitive-leap-like source can hold them.
                for d in deps[xs].clone() {
                    let mut prune = true;
                    for j in &st.leap_jewels {
                        if !alloc[j.socket as usize] {
                            continue;
                        }
                        if (j.intuitive && g.is_in_radius_scaled(j.socket, j.radius, d, st.radius_scale)) || j.keystones.iter().any(|&k| g.is_in_radius_scaled(k, j.radius, d, st.radius_scale)) {
                            prune = false;
                            ileaps.entry(j.socket).or_default().push(d);
                            break;
                        }
                    }
                    for m in &st.leap_maps {
                        if m.from == NodeType::Keystone && m.to.contains(&g.meta(d).ntype) {
                            for &k in g.keystone_by_name.values() {
                                if g.is_in_radius_scaled(k, m.radius, d, st.radius_scale) {
                                    prune = false;
                                    ileaps.entry(k).or_default().push(d);
                                }
                            }
                        }
                    }
                    if prune && alloc[d as usize] {
                        alloc[d as usize] = false;
                        mode[d as usize] = 0;
                        let dl = lid[d as usize];
                        if dl != NONE && !alt[d as usize] {
                            lg.node[dl as usize].flags &= !L_LIVE;
                        }
                        if dl != NONE {
                            lg.node[dl as usize].mode = 0;
                            cuts.clear();
                        }
                        pruned.push(d);
                    }
                }
            }
        }

        // Leap-affected nodes depend on x only when x also carries all of their providers.
        if fast {
            leap_follow_up(n, &leap, &potential, &ileaps, &slot, &connected, &mut deps);
        } else {
            leap_follow_up_reference(&leap, &potential, &ileaps, &slot, &connected, &mut deps);
        }
        if fast {
            sort_deps(&mut deps, &lid, &lg.global);
        } else {
            for d in &mut deps {
                d.sort_unstable();
                d.dedup();
            }
        }

        // pathDist: multi-source 0-1 BFS from allocated (non-leap or connected) nodes, then from the
        // alternate starts.
        let mut dist = vec![UNREACHABLE; n];
        // Allocated nodes are local (alloc only shrinks), so `leap_flag` answers `leap[i]`.
        let has_leap = |i: u32| lg.node[lid[i as usize] as usize].has(L_LEAP);
        let seeds = alloc_list.iter().copied().filter(|&i| alloc[i as usize] && (!has_leap(i) || connected[i as usize]));
        if fast {
            level_dist(g, &alloc, &mode, &mut dist, seeds, &st.alt_start);
        } else {
            let mut dq: VecDeque<u32> = VecDeque::with_capacity(n);
            for i in seeds {
                dist[i as usize] = 0;
                dq.push_back(i);
            }
            zero_one_bfs(g, &alloc, &mode, &mut dist, &mut dq);
            if !st.alt_start.is_empty() {
                for &a in &st.alt_start {
                    dist[a as usize] = 0;
                    dq.push_back(a);
                }
                zero_one_bfs(g, &alloc, &mode, &mut dist, &mut dq);
            }
        }

        PathIndex { alloc, mode, connected, leap, pruned, dist, slot, deps, mode_dist: Default::default() }
    }

    /// Dependency set of an allocated node (itself included), sorted by hash order.
    // @spec CAP-04#5, CAP-04#6.7
    pub fn depends(&self, idx: u32) -> &[u32] {
        match self.slot.get(idx as usize) {
            Some(&s) if s != NONE && self.alloc[idx as usize] => &self.deps[s as usize],
            _ => &[],
        }
    }

    /// `path_to(target, mode)`: the path PoB's `AllocNode` allocates (`GetEffectiveAllocationPath`).
    /// A node held by an intuitive-leap-like source is allocated alone; otherwise the 0-1 BFS
    /// path (`node.path`, cost = `pathDist`) is used, recomputed with `GetAllocationPath` when a
    /// weapon-set allocation would start from the other set's branch, and extended by the
    /// promoted weapon-set branch when a normal allocation starts from one. Ties resolve to the
    /// lowest-hash predecessor at every step.
    // @spec CAP-04#5, CAP-04#6.2, CAP-04#6.7, CAP-04#6.4
    pub fn path_to(&self, g: &TreeGraph, target: u32, mode: u8) -> Option<NodePath> {
        let ti = target as usize;
        if self.alloc[ti] {
            if can_path(mode, self.mode[ti]) {
                return Some(NodePath { nodes: Vec::new(), root: Some(target), cost: 0 });
            }
            return self.allocation_path(g, target, mode);
        }
        if self.leap.contains_key(&target) {
            return Some(NodePath { nodes: vec![target], root: None, cost: 1 });
        }
        let (mut nodes, mut root) = self.dist_path(g, target)?;
        let root_mode = root.map_or(0, |r| self.mode[r as usize]);
        if mode > 0 && root_mode != 0 && root_mode != mode {
            return self.allocation_path(g, target, mode);
        }
        if mode == 0 && root_mode != 0 {
            if let Some(r) = root {
                let (branch, broot) = self.branch_to(g, r, root_mode).unwrap_or((vec![r], None));
                root = broot;
                for b in branch {
                    if !nodes.contains(&b) {
                        nodes.push(b);
                    }
                }
            }
        }
        let cost = nodes.iter().filter(|&&n| !self.alloc[n as usize]).count() as u32;
        Some(NodePath { nodes, root, cost })
    }

    /// Edge `u → v` of the 0-1 BFS (`BuildNodePathsToRootNodes`).
    // @spec CAP-04#6.7
    fn dist_edge(&self, g: &TreeGraph, u: u32, v: u32) -> bool {
        let (un, vn) = (g.node(u), g.node(v));
        let vi = v as usize;
        !vn.ntype.is_start()
            && (!self.alloc[vi] || can_path(self.mode[u as usize], self.mode[vi]))
            && (un.asc == vn.asc || (self.dist[u as usize] == 0 && vn.asc == 0))
            && unlocked(g, &self.alloc, u)
            && unlocked(g, &self.alloc, v)
    }

    /// `node.path` of the 0-1 BFS, walked back from `target` along `pathDist`: the unallocated
    /// nodes to allocate (target first) and the root reached.
    // @spec CAP-04#6.7
    fn dist_path(&self, g: &TreeGraph, target: u32) -> Option<(Vec<u32>, Option<u32>)> {
        if self.dist[target as usize] >= UNREACHABLE {
            return None;
        }
        let mut nodes = Vec::new();
        let mut seen = vec![target];
        let mut cur = target;
        loop {
            let ci = cur as usize;
            if self.dist[ci] == 0 && (self.alloc[ci] || cur != target) {
                return Some((nodes, Some(cur)));
            }
            if !self.alloc[ci] {
                nodes.push(cur);
            }
            let want = self.dist[ci] - u16::from(!self.alloc[ci]);
            let p = g.neighbours(cur).iter().copied().find(|&p| self.dist[p as usize] == want && !seen.contains(&p) && self.dist_edge(g, p, cur))?;
            seen.push(p);
            cur = p;
        }
    }

    /// `GetAllocationPath(root, rootMode, allocatedOnly = true, skipRoot = root)`: the allocated
    /// weapon-set branch from a normal node to `root`, promoted to normal by a normal allocation.
    // @spec CAP-04#6.2
    fn branch_to(&self, g: &TreeGraph, root: u32, root_mode: u8) -> Option<(Vec<u32>, Option<u32>)> {
        let n = g.len();
        let mut prev = vec![NONE; n];
        let mut seen = vec![false; n];
        let mut q: VecDeque<u32> = VecDeque::new();
        for (i, s) in seen.iter_mut().enumerate() {
            if i as u32 != root && self.alloc[i] && self.mode[i] == 0 {
                *s = true;
                q.push_back(i as u32);
            }
        }
        while let Some(u) = q.pop_front() {
            if u == root {
                let mut path = Vec::new();
                let mut cur = u;
                while prev[cur as usize] != NONE {
                    path.push(cur);
                    cur = prev[cur as usize];
                }
                return Some((path, Some(cur)));
            }
            if !unlocked(g, &self.alloc, u) {
                continue;
            }
            let un = g.node(u);
            for &v in g.neighbours(u) {
                let (vi, vn) = (v as usize, g.node(v));
                let visit = self.alloc[vi] && can_path(root_mode, self.mode[vi]) && (self.mode[vi] > 0 || !vn.ntype.is_start());
                if visit && !seen[vi] && !vn.ntype.is_start() && (un.asc == vn.asc || (prev[u as usize] == NONE && vn.asc == 0)) && unlocked(g, &self.alloc, v) {
                    seen[vi] = true;
                    prev[vi] = u;
                    q.push_back(v);
                }
            }
        }
        None
    }

    /// `GetAllocationPath(target, mode)`: unweighted BFS from every allocated node passable in
    /// `mode`, allocated nodes of the other set blocking.
    // @spec CAP-04#6.2, CAP-04#6.7
    pub fn allocation_path(&self, g: &TreeGraph, target: u32, mode: u8) -> Option<NodePath> {
        let ti = target as usize;
        let m = (mode as usize).min(2);
        let dist = self.mode_dist[m].get_or_init(|| self.mode_bfs(g, m as u8));
        if dist[ti] == u16::MAX {
            return None;
        }
        if dist[ti] == 0 {
            return Some(NodePath { nodes: Vec::new(), root: Some(target), cost: 0 });
        }
        let mut nodes = vec![target];
        let mut cur = target;
        while dist[cur as usize] > 1 {
            let want = dist[cur as usize] - 1;
            let p = g
                .neighbours(cur)
                .iter()
                .copied()
                .find(|&p| dist[p as usize] == want && self.mode_edge(g, p, cur, dist[p as usize] == 0))
                .expect("BFS predecessor exists");
            nodes.push(p);
            cur = p;
        }
        let root = g.neighbours(cur).iter().copied().find(|&p| dist[p as usize] == 0 && self.mode_edge(g, p, cur, true));
        let cost = nodes.len() as u32;
        Some(NodePath { nodes, root, cost })
    }

    /// Edge `u → v` of the per-mode BFS (`u_is_root`: `u` has no predecessor).
    // @spec CAP-04#6.7
    fn mode_edge(&self, g: &TreeGraph, u: u32, v: u32, u_is_root: bool) -> bool {
        let (un, vn) = (g.node(u), g.node(v));
        unlocked(g, &self.alloc, u) && unlocked(g, &self.alloc, v) && !vn.ntype.is_start() && (un.asc == vn.asc || (u_is_root && vn.asc == 0))
    }

    /// BFS of `GetAllocationPath` for one mode (unweighted; allocated nodes of other sets block).
    // @spec CAP-04#6.2, CAP-04#6.7
    fn mode_bfs(&self, g: &TreeGraph, mode: u8) -> Vec<u16> {
        let n = g.len();
        let mut dist = vec![u16::MAX; n];
        let mut q: VecDeque<u32> = VecDeque::with_capacity(n);
        for (i, d) in dist.iter_mut().enumerate() {
            if self.alloc[i] && can_path(mode, self.mode[i]) {
                *d = 0;
                q.push_back(i as u32);
            }
        }
        while let Some(u) = q.pop_front() {
            if !unlocked(g, &self.alloc, u) {
                continue;
            }
            let du = dist[u as usize];
            let uasc = g.node(u).asc;
            for &v in g.neighbours(u) {
                let vi = v as usize;
                if dist[vi] != u16::MAX {
                    continue;
                }
                let vn = g.node(v);
                let can_visit = !self.alloc[vi] || can_path(mode, self.mode[vi]);
                if can_visit && !vn.ntype.is_start() && (uasc == vn.asc || (du == 0 && vn.asc == 0)) && unlocked(g, &self.alloc, v) {
                    dist[vi] = du + 1;
                    q.push_back(v);
                }
            }
        }
        dist
    }
}

/// `NodesInIntuitiveLeapLikeRadius(n)`: allocated nodes held by a leap jewel socketed in `n`.
// @spec CAP-04#6.4
fn nodes_in_leap_radius(g: &TreeGraph, st: &PathState, alloc: &[bool], n: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for j in st.leap_jewels.iter().filter(|j| j.socket == n) {
        if j.intuitive {
            out.extend(g.in_radius_scaled(n, j.radius, st.radius_scale).iter().copied().filter(|&a| alloc[a as usize]));
        }
        for &k in &j.keystones {
            out.extend(g.in_radius_scaled(k, j.radius, st.radius_scale).iter().copied().filter(|&a| alloc[a as usize]));
        }
    }
    out
}

/// The leap follow-up of `BuildAllDependsAndPaths` as PoB writes it (linear `contains` scans):
/// a leap-affected node joins `deps[x]` only when `x` also carries all of its providers, and nodes
/// held by a leap source join the source's set. Reference for [`leap_follow_up`].
// @spec CAP-04#6.4, CAP-04#6.7
fn leap_follow_up_reference(
    leap: &BTreeMap<u32, Vec<u32>>,
    potential: &BTreeMap<u32, Vec<u32>>,
    ileaps: &BTreeMap<u32, Vec<u32>>,
    slot: &[u32],
    connected: &[bool],
    deps: &mut [Vec<u32>],
) {
    for (&p, xs) in potential {
        let providers = &leap[&p];
        let mut seen: Vec<u32> = Vec::new();
        for &x in xs {
            let s = slot[x as usize] as usize;
            if providers.iter().all(|q| deps[s].contains(q)) && !seen.contains(&x) {
                deps[s].push(p);
                seen.push(x);
            }
        }
    }
    for (&id, ds) in ileaps {
        let s = slot[id as usize];
        if s == NONE {
            continue;
        }
        let s = s as usize;
        let mut seen: Vec<u32> = Vec::new();
        for &d in ds {
            if connected[d as usize] {
                continue;
            }
            let all = leap.get(&d).is_none_or(|prov| prov.iter().all(|q| deps[s].contains(q)));
            if all && !seen.contains(&d) {
                deps[s].push(d);
                seen.push(d);
            }
        }
    }
}

/// Membership bitsets of dependency sets, built on first query and kept in step with pushes, so
/// "provider ∈ `deps[s]`" is O(1) (CAP-04 §10.6).
struct DepBits {
    words: usize,
    sets: Vec<Option<Box<[u64]>>>,
}

impl DepBits {
    // @spec CAP-04#10.6
    fn new(n: usize, slots: usize) -> DepBits {
        DepBits { words: n.div_ceil(64), sets: vec![None; slots] }
    }

    /// `deps[s]` contains `q`.
    // @spec CAP-04#6.4, CAP-04#10.6
    fn contains(&mut self, deps: &[Vec<u32>], s: usize, q: u32) -> bool {
        let words = self.words;
        let set = self.sets[s].get_or_insert_with(|| {
            let mut b = vec![0u64; words].into_boxed_slice();
            for &d in &deps[s] {
                b[d as usize / 64] |= 1 << (d % 64);
            }
            b
        });
        set[q as usize / 64] >> (q % 64) & 1 != 0
    }

    /// `deps[s].push(p)`, keeping a built bitset current.
    // @spec CAP-04#6.4, CAP-04#10.6
    fn push(&mut self, deps: &mut [Vec<u32>], s: usize, p: u32) {
        deps[s].push(p);
        if let Some(set) = &mut self.sets[s] {
            set[p as usize / 64] |= 1 << (p % 64);
        }
    }
}

/// [`leap_follow_up_reference`] with bitset membership. Pushing an existing member again leaves
/// every later membership test unchanged and is removed by the final dedup, so the `seen` lists
/// of the reference are not needed.
// @spec CAP-04#6.4, CAP-04#6.7, CAP-04#10.6
fn leap_follow_up(
    n: usize,
    leap: &BTreeMap<u32, Vec<u32>>,
    potential: &BTreeMap<u32, Vec<u32>>,
    ileaps: &BTreeMap<u32, Vec<u32>>,
    slot: &[u32],
    connected: &[bool],
    deps: &mut [Vec<u32>],
) {
    if potential.is_empty() && ileaps.is_empty() {
        return;
    }
    let mut bits = DepBits::new(n, deps.len());
    for (&p, xs) in potential {
        let providers = &leap[&p];
        for &x in xs {
            let s = slot[x as usize] as usize;
            if providers.iter().all(|&q| bits.contains(deps, s, q)) {
                bits.push(deps, s, p);
            }
        }
    }
    for (&id, ds) in ileaps {
        let s = slot[id as usize];
        if s == NONE {
            continue;
        }
        let s = s as usize;
        for &d in ds {
            if connected[d as usize] {
                continue;
            }
            if leap.get(&d).is_none_or(|prov| prov.iter().all(|&q| bits.contains(deps, s, q))) {
                bits.push(deps, s, d);
            }
        }
    }
}

/// Sort and dedup every dependency set (CAP-04 §10.6): members that are local nodes are collected
/// in a bitset over local ids (local order is hash order) and merged with the sorted non-local
/// members (`unlockConstraint` targets), which equals `sort_unstable` + `dedup`.
// @spec CAP-04#6.7, CAP-04#10.6
fn sort_deps(deps: &mut [Vec<u32>], lid: &[u32], global: &[u32]) {
    let mut bits = vec![0u64; global.len().div_ceil(64)];
    let mut extra: Vec<u32> = Vec::new();
    for d in deps.iter_mut() {
        if d.len() < 2 {
            continue;
        }
        for &v in d.iter() {
            let l = lid[v as usize];
            if l == NONE {
                extra.push(v);
            } else {
                bits[l as usize / 64] |= 1 << (l % 64);
            }
        }
        extra.sort_unstable();
        extra.dedup();
        d.clear();
        let mut e = 0;
        for (w, word) in bits.iter_mut().enumerate() {
            let mut b = std::mem::take(word);
            while b != 0 {
                let v = global[w * 64 + b.trailing_zeros() as usize];
                b &= b - 1;
                while e < extra.len() && extra[e] < v {
                    d.push(extra[e]);
                    e += 1;
                }
                d.push(v);
            }
        }
        d.extend_from_slice(&extra[e..]);
        extra.clear();
    }
}

/// Per-node word of the fast `pathDist` pass: the distance in the low bits, then the weapon
/// set, the allocated bit and the blocked bit, so one load answers every relaxation test.
const W_DIST: u16 = 0x03FF;
const W_MODE_SHIFT: u32 = 10;
const W_MODE: u16 = 0b11 << W_MODE_SHIFT;
const W_ALLOC: u16 = 1 << 12;
/// `unlockConstraint` not met: never entered, never expanded.
const W_BLOCKED: u16 = 1 << 13;
const _: () = assert!(UNREACHABLE <= W_DIST);

/// Reusable flat buffers of the fast `pathDist` pass (one set per thread). The level lists are
/// fixed-size with explicit lengths so the relaxation can write its candidate unconditionally.
#[derive(Default)]
struct DistScratch {
    word: Vec<u16>,
    cur: Vec<u16>,
    next: Vec<u16>,
}

thread_local! {
    static DIST_SCRATCH: std::cell::RefCell<DistScratch> = std::cell::RefCell::new(DistScratch::default());
}

/// `BuildNodePathsToRootNodes` as a level-by-level 0-1 BFS over [`TreeGraph::bfs_links`] with
/// one packed word per node (CAP-04 §10.6). Each level list grows in place with weight-0 steps
/// (allocated targets); weight-1 steps go to the next level. Entries whose distance improved
/// after they were queued are skipped. Every shortest distance is unique, so the table equals
/// the deque BFS of [`zero_one_bfs`] (differential-tested through `build_reference`).
// @spec CAP-04#6.7, CAP-04#10.6
fn level_dist(g: &TreeGraph, alloc: &[bool], mode: &[u8], dist: &mut [u16], seeds: impl Iterator<Item = u32>, alt_start: &[u32]) {
    DIST_SCRATCH.with(|cell| {
        let sc = &mut *cell.borrow_mut();
        let (order, rank) = (g.bfs_order(), g.bfs_rank());
        let word = &mut sc.word;
        word.clear();
        word.extend(order.iter().map(|&i| {
            let i = i as usize;
            if alloc[i] {
                W_ALLOC | (u16::from(mode[i] & 3) << W_MODE_SHIFT) | UNREACHABLE
            } else {
                UNREACHABLE
            }
        }));
        for &i in g.locked_nodes() {
            if !unlocked(g, alloc, i) {
                word[rank[i as usize] as usize] |= W_BLOCKED;
            }
        }
        // A node is queued at most once per level pass (its distance only ever improves once per
        // pass, see `level_bfs`), plus duplicate sources and the unconditional candidate slot.
        let cap = word.len() + alt_start.len() + 1;
        sc.cur.resize(cap, 0);
        sc.next.resize(cap, 0);
        let mut len = 0;
        for i in seeds {
            let p = rank[i as usize];
            word[p as usize] &= !W_DIST;
            sc.cur[len] = p;
            len += 1;
        }
        level_bfs(g, word, &mut sc.cur, &mut sc.next, len);
        if !alt_start.is_empty() {
            for (k, &a) in alt_start.iter().enumerate() {
                let p = rank[a as usize];
                word[p as usize] &= !W_DIST;
                sc.cur[k] = p;
            }
            level_bfs(g, word, &mut sc.cur, &mut sc.next, alt_start.len());
        }
        for (d, &p) in dist.iter_mut().zip(rank) {
            *d = word[p as usize] & W_DIST;
        }
    });
}

/// Relax every link `u → v` (`v` in `links`) at level `d` without data-dependent branches: an
/// allocated target joins the current level (`cur[*clen]`), an unallocated one the next level
/// (`next[*nlen]`); both slots are written every time and only the matching length advances.
// @spec CAP-04#6.7, CAP-04#10.6
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn relax(word: &mut [u16], links: &[u16], d: u16, umode: u16, cur: &mut [u16], clen: &mut usize, next: &mut [u16], nlen: &mut usize) {
    for &v in links {
        let v = v as usize;
        let wv = word[v];
        let allocated = wv & W_ALLOC != 0;
        let nd = d + u16::from(!allocated);
        // can_path(umode, vmode) for allocated targets.
        let vmode = wv & W_MODE;
        let mode_bad = allocated & (vmode != 0) & ((umode == 0) | (vmode != umode));
        let ok = (nd < wv & W_DIST) & (wv & W_BLOCKED == 0) & !mode_bad;
        word[v] = if ok { (wv & !W_DIST) | nd } else { wv };
        cur[*clen] = v as u16;
        next[*nlen] = v as u16;
        *clen += usize::from(ok & allocated);
        *nlen += usize::from(ok & !allocated);
    }
}

/// Level loop of [`level_dist`]; `cur[..len]` holds the distance-0 sources. Levels are expanded
/// in order with the weight-0 closure inside each level, so a node's distance improves at most
/// once per pass and every level list fits the buffers.
// @spec CAP-04#6.7, CAP-04#10.6
fn level_bfs(g: &TreeGraph, word: &mut [u16], cur: &mut Vec<u16>, next: &mut Vec<u16>, len: usize) {
    let mut clen = len;
    let mut d: u16 = 0;
    while clen > 0 {
        let mut nlen = 0;
        let mut k = 0;
        while k < clen {
            let u = cur[k];
            k += 1;
            let wu = word[u as usize];
            if wu & (W_DIST | W_BLOCKED) != d {
                continue;
            }
            let umode = wu & W_MODE;
            let (normal, root_only) = g.bfs_links(u);
            relax(word, normal, d, umode, cur, &mut clen, next, &mut nlen);
            if d == 0 {
                relax(word, root_only, d, umode, cur, &mut clen, next, &mut nlen);
            }
        }
        std::mem::swap(cur, next);
        clen = nlen;
        d += 1;
    }
}

/// `BuildNodePathsToRootNodes` relaxation loop (deque: weight-0 pushes to the front).
// @spec CAP-04#6.7
fn zero_one_bfs(g: &TreeGraph, alloc: &[bool], mode: &[u8], dist: &mut [u16], dq: &mut VecDeque<u32>) {
    while let Some(u) = dq.pop_front() {
        if !unlocked(g, alloc, u) {
            continue;
        }
        let du = dist[u as usize];
        let um = g.meta(u);
        let umode = mode[u as usize];
        for &v in g.neighbours(u) {
            let vi = v as usize;
            let w = u16::from(!alloc[vi]);
            let nd = du + w;
            if nd >= dist[vi] {
                continue;
            }
            let vm = g.meta(v);
            if vm.start || (alloc[vi] && !can_path(umode, mode[vi])) || !(um.asc == vm.asc || (du == 0 && vm.asc == 0)) || !unlocked(g, alloc, v) {
                continue;
            }
            dist[vi] = nd;
            if w == 0 {
                dq.push_front(v);
            } else {
                dq.push_back(v);
            }
        }
    }
}
