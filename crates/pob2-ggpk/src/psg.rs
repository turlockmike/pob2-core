//! Pure-Rust version-3 binary parser for `metadata/passiveskillgraph.psg`.

use crate::bundle::{read_u32, read_u64};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize)]
pub struct PsgConnection {
    pub id: u32,
    pub radius: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct PsgNode {
    pub id: u32,
    pub radius: u32,
    pub position: u32,
    pub connections: Vec<PsgConnection>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PsgGroup {
    pub index: u32,
    pub x: f32,
    pub y: f32,
    pub flags: i32,
    pub unk1: i32,
    pub unk2: u8,
    pub nodes: Vec<PsgNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PsgGraph {
    pub version: u16,
    pub root_passives: Vec<u64>,
    pub groups: Vec<PsgGroup>,
}

impl PsgGraph {
    /// Parse `metadata/passiveskillgraph.psg` (version 3 binary format).
    pub fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 17 {
            return Err(format!("psg too small: {} bytes", b.len()));
        }
        let version = u16::from(b[0]);
        if version != 3 {
            return Err(format!("unsupported psg version {version} (expected 3)"));
        }
        let mut pos = 13usize;
        let root_count = read_u32(b, pos) as usize;
        pos += 4;
        let mut root_passives = Vec::with_capacity(root_count);
        for _ in 0..root_count {
            if pos + 8 > b.len() {
                return Err("truncated psg root_passives".into());
            }
            root_passives.push(read_u64(b, pos));
            pos += 8;
        }
        if pos + 4 > b.len() {
            return Err("truncated psg group_count".into());
        }
        let group_count = read_u32(b, pos) as usize;
        pos += 4;
        let mut groups = Vec::with_capacity(group_count);
        for gi in 0..group_count {
            if pos + 21 > b.len() {
                return Err(format!("truncated psg group {gi}"));
            }
            let x = f32::from_le_bytes(b[pos..pos + 4].try_into().expect("f32"));
            let y = f32::from_le_bytes(b[pos + 4..pos + 8].try_into().expect("f32"));
            let flags = i32::from_le_bytes(b[pos + 8..pos + 12].try_into().expect("i32"));
            let unk1 = i32::from_le_bytes(b[pos + 12..pos + 16].try_into().expect("i32"));
            let unk2 = b[pos + 16];
            let node_count = read_u32(b, pos + 17) as usize;
            pos += 21;
            let mut nodes = Vec::with_capacity(node_count);
            for _ in 0..node_count {
                if pos + 16 > b.len() {
                    return Err(format!("truncated psg node in group {gi}"));
                }
                let id = read_u32(b, pos);
                let radius = read_u32(b, pos + 4);
                let position = read_u32(b, pos + 8);
                let conn_count = read_u32(b, pos + 12) as usize;
                pos += 16;
                let mut connections = Vec::with_capacity(conn_count);
                for _ in 0..conn_count {
                    if pos + 8 > b.len() {
                        return Err(format!("truncated psg connection in group {gi}"));
                    }
                    let cid = read_u32(b, pos);
                    let crad = i32::from_le_bytes(b[pos + 4..pos + 8].try_into().expect("i32"));
                    pos += 8;
                    connections.push(PsgConnection { id: cid, radius: crad });
                }
                nodes.push(PsgNode { id, radius, position, connections });
            }
            groups.push(PsgGroup { index: (gi + 1) as u32, x, y, flags, unk1, unk2, nodes });
        }
        Ok(PsgGraph { version, root_passives, groups })
    }

    pub fn node_ids(&self) -> BTreeSet<u32> {
        let mut s = BTreeSet::new();
        for g in &self.groups {
            for n in &g.nodes {
                s.insert(n.id);
            }
        }
        s
    }

    pub fn undirected_edges(&self) -> BTreeSet<(u32, u32)> {
        let mut s = BTreeSet::new();
        for g in &self.groups {
            for n in &g.nodes {
                for c in &n.connections {
                    let pair = if n.id <= c.id { (n.id, c.id) } else { (c.id, n.id) };
                    s.insert(pair);
                }
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_psg_v3() {
        let mut b = Vec::new();
        b.extend_from_slice(&3u16.to_le_bytes()); // version 3
        b.extend_from_slice(&[0u8; 11]); // header meta
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 root passive
        b.extend_from_slice(&42u64.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 group
        b.extend_from_slice(&10.0f32.to_le_bytes());
        b.extend_from_slice(&(-5.0f32).to_le_bytes());
        b.extend_from_slice(&0i32.to_le_bytes());
        b.extend_from_slice(&0i32.to_le_bytes());
        b.push(0u8);
        b.extend_from_slice(&2u32.to_le_bytes()); // 2 nodes
        // Node 100 -> connected to 200
        b.extend_from_slice(&100u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&200u32.to_le_bytes());
        b.extend_from_slice(&0i32.to_le_bytes());
        // Node 200 -> 0 connections
        b.extend_from_slice(&200u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());

        let g = PsgGraph::parse(&b).expect("parse psg");
        assert_eq!(g.version, 3);
        assert_eq!(g.root_passives, vec![42]);
        assert_eq!(g.node_ids().len(), 2);
        assert!(g.undirected_edges().contains(&(100, 200)));
    }

    #[test]
    fn parses_atlas_psg_v3_with_flag_byte() {
        let mut b = Vec::new();
        b.extend_from_slice(&[3u8, 1u8]); // version 3 + atlas flag byte 1
        b.extend_from_slice(&[0u8; 11]);
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&5477u64.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes()); // 0 groups
        let g = PsgGraph::parse(&b).expect("parse atlas psg");
        assert_eq!(g.version, 3);
        assert_eq!(g.root_passives, vec![5477]);
    }
}
