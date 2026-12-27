//! Passive tree links as PoB2's `PassiveTree.lua` builds them, for every pack builder.

use crate::model::{Arc, Edge, EdgeKind, Node, NodeKind};
use std::collections::{BTreeMap, BTreeSet};

/// The links of `nodes` (ascending by hash), and the connection targets that do not exist with the
/// nodes naming them.
///
/// Decorative images and self links are no links. A link across ascendancies or one that touches a
/// class start belongs to the graph but is not drawn ([`EdgeKind::Hidden`]).
pub fn tree_edges(nodes: &[Node], orbit_radii: &[f64]) -> (Vec<Edge>, BTreeMap<u32, Vec<u32>>) {
    let mut edges: Vec<Edge> = Vec::new();
    let mut seen: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut missing: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for n in nodes {
        for c in &n.connections {
            let Ok(oi) = nodes.binary_search_by_key(&c.id, |n| n.hash) else {
                missing.entry(c.id).or_default().push(n.hash);
                continue;
            };
            let o = &nodes[oi];
            if n.kind == NodeKind::OnlyImage || o.kind == NodeKind::OnlyImage || n.hash == o.hash {
                continue;
            }
            if !seen.insert((n.hash.min(o.hash), n.hash.max(o.hash))) {
                continue;
            }
            let hidden = n.ascendancy != o.ascendancy || !n.classes_start.is_empty() || !o.classes_start.is_empty();
            let arc = match orbit_radii.get(c.orbit.unsigned_abs() as usize) {
                Some(&r) if !hidden && c.orbit != 0 => arc_between(n, o, r, c.orbit),
                _ => None,
            };
            let kind = match (&arc, hidden) {
                (_, true) => EdgeKind::Hidden,
                (Some(_), _) => EdgeKind::Arc,
                (None, _) => EdgeKind::Line,
            };
            edges.push(Edge { a: n.hash, b: o.hash, orbit: c.orbit, kind, arc });
        }
    }
    edges.sort_by_key(|e| (e.a.min(e.b), e.a.max(e.b)));
    (edges, missing)
}

/// Arc geometry exactly as PassiveTree.lua `BuildConnector` computes it.
fn arc_between(n1: &Node, n2: &Node, r: f64, orbit: i32) -> Option<Arc> {
    let (dx, dy) = (n2.x - n1.x, n2.y - n1.y);
    let dist = libm::sqrt(dx * dx + dy * dy);
    // `partial_cmp` keeps the NaN semantics of `!(dist < 2r)`: a NaN distance yields no arc.
    if dist.partial_cmp(&(r * 2.0)) != Some(std::cmp::Ordering::Less) || dist == 0.0 {
        return None;
    }
    let sign = if orbit > 0 { 1.0 } else { -1.0 };
    let perp = libm::sqrt(r * r - (dist * dist) / 4.0) * sign;
    let cx = n1.x + dx / 2.0 + perp * (dy / dist);
    let cy = n1.y + dy / 2.0 - perp * (dx / dist);
    let mut a1 = libm::atan2(n1.y - cy, n1.x - cx);
    let mut a2 = libm::atan2(n2.y - cy, n2.x - cx);
    if a1 > a2 {
        std::mem::swap(&mut a1, &mut a2);
    }
    if a2 - a1 >= std::f64::consts::PI {
        std::mem::swap(&mut a1, &mut a2);
    }
    Some(Arc { cx, cy, r, from_angle: a1, to_angle: a2 })
}
