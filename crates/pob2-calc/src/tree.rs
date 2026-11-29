//! Self-contained passive-tree input for the engine (CAP-04 → CAP-08 boundary).
//!
//! The engine never reads tree internals: an adapter fills [`TreeInput`] with the allocated
//! nodes (id, name, kind, Weapon Set allocation mode, parsed mods after radius-jewel effects),
//! extra jewel-produced mods, socketed-jewel effect per socket node and a catalog of notables /
//! keystones used to resolve item-granted passives (`Allocates X`) and item-granted keystones.
//! Weapon-set conditions are applied here exactly like `calcs.buildModListForNode`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_mods::{Mod, ModDB, ModKind, ModValue, QueryConfig, Tag, TagKind};

/// Node type as the calculation needs it (`node.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeKind {
    #[default]
    Normal,
    Notable,
    Keystone,
    Mastery,
    JewelSocket,
    Other,
}

impl NodeKind {
    /// Parse PoB's `node.type` string.
    // @spec CAP-08#4
    pub fn parse(s: &str) -> NodeKind {
        match s {
            "Normal" => NodeKind::Normal,
            "Notable" => NodeKind::Notable,
            "Keystone" => NodeKind::Keystone,
            "Mastery" => NodeKind::Mastery,
            "Socket" | "JewelSocket" => NodeKind::JewelSocket,
            _ => NodeKind::Other,
        }
    }
}

/// One allocated (or catalogued) passive node.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodeInput {
    pub id: u32,
    pub name: String,
    pub kind: NodeKind,
    /// 0 = both weapon sets, 1 / 2 = Weapon Set I / II.
    pub alloc_mode: u8,
    pub is_attribute: bool,
    pub ascendancy: Option<String>,
    /// The node's mod list (`node.modList`, attribute choice and radius jewels applied).
    pub mods: Vec<Mod>,
    /// Item-granted passive (`env.grantedPassives`): active, but not part of the passive spec,
    /// so it is excluded from `Multiplier:AllocatedNotable` (`spec.allocatedNotableCount`).
    pub granted: bool,
}

/// Everything the engine needs from the passive tree.
#[derive(Debug, Clone, Default)]
pub struct TreeInput {
    pub tree_version: String,
    /// Allocated nodes, including tree-granted ones.
    pub nodes: Vec<NodeInput>,
    /// Extra mods produced by radius / threshold jewels that are not part of a node list.
    pub jewel_mods: Vec<Mod>,
    /// `containJewelSocket` nodes: socket node id → `SocketedJewelEffect` INC on that node.
    pub socketed_jewel_effect: BTreeMap<u32, f64>,
    /// Lower-case notable / keystone name → node, for `GrantedPassive` and `Keystone` lookups.
    pub passive_catalog: Arc<BTreeMap<String, NodeInput>>,
}

/// Port of the Weapon Set tagging in `calcs.buildModListForNode`: an existing
/// `Condition: WeaponSetN` tag is retargeted to the node's set (or removed for set-agnostic
/// nodes); set-bound nodes without one gain `Condition: WeaponSet<allocMode>`.
// @spec CAP-08#6.1, CAP-04#1
pub fn apply_weapon_set_tags(alloc_mode: u8, mods: &mut [Mod]) {
    let static_var = match alloc_mode {
        0 => "",
        1 => "WeaponSet1",
        2 => "WeaponSet2",
        _ => "",
    };
    let dynamic_var = if alloc_mode > 2 { Some(format!("WeaponSet{alloc_mode}")) } else { None };
    let var = dynamic_var.as_deref().unwrap_or(static_var);
    for m in mods.iter_mut() {
        let mut added = false;
        let mut j = m.tags.len();
        while j > 0 {
            j -= 1;
            let t = &m.tags[j];
            if t.kind == Some(TagKind::Condition) && t.str("var").is_some_and(|v| v.starts_with("WeaponSet")) {
                added = true;
                if alloc_mode != 0 {
                    m.tags[j] = t.clone().with("var", var);
                } else {
                    m.tags.remove(j);
                }
            }
        }
        if !added && alloc_mode != 0 {
            m.tags.push(Tag::condition(var));
        }
    }
}

/// A mod a query over `names` can observe: one of the queried stats, or a `Condition:` /
/// `Multiplier:` mod read back by `GetCondition` / `GetMultiplier` during tag evaluation.
// @spec CAP-05#6.1.1, CAP-03#4.2
pub fn query_relevant(m: &Mod, names: &[&str]) -> bool {
    names.contains(&m.name.as_str()) || m.name.starts_with("Condition:") || m.name.starts_with("Multiplier:")
}

impl TreeInput {
    /// `env.allocNodes[id]` membership.
    // @spec CAP-05#6.1
    pub fn is_allocated(&self, id: u32) -> bool {
        self.nodes.iter().any(|n| n.id == id)
    }

    /// Allocated node ids.
    // @spec CAP-05#6.1
    pub fn allocated_ids(&self) -> BTreeSet<u32> {
        self.nodes.iter().map(|n| n.id).collect()
    }

    /// Mods of one node with Weapon Set tags applied; keystones contribute their mods only when
    /// `include_keystone_mods`, otherwise a `Keystone` LIST marker merged later (`mergeKeystones`).
    // @spec CAP-08#6.1
    pub fn node_mods(node: &NodeInput, include_keystone_mods: bool) -> Vec<Mod> {
        let mut mods = if node.kind == NodeKind::Keystone && !include_keystone_mods {
            let mut m = Mod::new("Keystone", ModKind::List, ModValue::Str(node.name.clone()));
            m.source_label = Some(format!("Tree:{}", node.id));
            vec![m]
        } else {
            node.mods.clone()
        };
        apply_weapon_set_tags(node.alloc_mode, &mut mods);
        mods
    }

    /// `calcs.buildModListForNodeList(env, allocNodes, true, includeKeystoneMods)` for the
    /// allocated nodes plus jewel mods.
    // @spec CAP-08#6.1
    pub fn mod_list(&self, include_keystone_mods: bool) -> Vec<Mod> {
        let cap: usize = self.nodes.iter().map(|n| if n.kind == NodeKind::Keystone && !include_keystone_mods { 1 } else { n.mods.len() }).sum::<usize>() + self.jewel_mods.len();
        let mut out = Vec::with_capacity(cap);
        for n in &self.nodes {
            if n.kind == NodeKind::Keystone && !include_keystone_mods {
                let mut m = Mod::new("Keystone", ModKind::List, ModValue::Str(n.name.clone()));
                m.source_label = Some(format!("Tree:{}", n.id));
                let mut one = [m];
                apply_weapon_set_tags(n.alloc_mode, &mut one);
                out.push(one.into_iter().next().unwrap());
            } else {
                let start = out.len();
                out.extend(n.mods.iter().cloned());
                apply_weapon_set_tags(n.alloc_mode, &mut out[start..]);
            }
        }
        out.extend(self.jewel_mods.iter().cloned());
        out
    }

    /// `nodesModsList` (keystone mods included): the list the item setup reads tree flags from.
    /// Traced (CAP-09 §6.2): it holds what-if-variable tree mods.
    // @spec CAP-05#6.1.1
    pub fn flag_db(&self) -> ModDB<'static> {
        let mut db = ModDB::new();
        db.set_traced(true);
        db.add_list(self.mod_list(true));
        db
    }

    /// [`Self::flag_db`] restricted to the stats a caller queries: only mods named in `names`
    /// plus every `Condition:` / `Multiplier:` mod (the names tag evaluation reads back from the
    /// DB) are cloned, so `Flag` / `Sum` / `More` over `names` equal the full DB's answers.
    // @spec CAP-05#6.1.1
    pub fn flag_db_for(&self, names: &[&str]) -> ModDB<'static> {
        let mut db = ModDB::new();
        db.set_traced(true);
        for n in &self.nodes {
            if n.mods.iter().any(|m| query_relevant(m, names)) {
                let mut mods: Vec<Mod> = n.mods.iter().filter(|m| query_relevant(m, names)).cloned().collect();
                apply_weapon_set_tags(n.alloc_mode, &mut mods);
                db.add_list(mods);
            }
        }
        db.add_list(self.jewel_mods.iter().filter(|m| query_relevant(m, names)).cloned());
        db
    }

    /// `nodesModsList:Flag(nil, name)`.
    // @spec CAP-05#6.1.1
    pub fn flag(&self, db: &ModDB<'_>, name: &str) -> bool {
        db.flag(&QueryConfig::new(), &[name])
    }

    /// Number of allocated notables (`Multiplier:AllocatedNotable`); item-granted notables are
    /// not in the passive spec and do not count.
    // @spec CAP-08#6.1
    pub fn allocated_notable_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.kind == NodeKind::Notable && !n.granted).count()
    }

    /// Resolve a granted passive / keystone by name (`notableMap` / `keystoneMap`, lower-case).
    // @spec CAP-05#6.4
    pub fn lookup_passive(&self, name: &str) -> Option<&NodeInput> {
        let key = name.trim().to_lowercase();
        self.passive_catalog.get(&key).or_else(|| self.nodes.iter().find(|n| n.name.to_lowercase() == key))
    }

    /// Mods of a keystone by name: an allocated keystone node first, then the catalog.
    // @spec CAP-08#6.1
    pub fn keystone_mods(&self, name: &str) -> Option<Vec<Mod>> {
        let key = name.to_lowercase();
        self.nodes
            .iter()
            .find(|n| n.kind == NodeKind::Keystone && n.name.to_lowercase() == key)
            .or_else(|| self.passive_catalog.get(&key).filter(|n| n.kind == NodeKind::Keystone))
            .map(|n| n.mods.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.1, CAP-04#1
    #[test]
    fn weapon_set_tags_follow_alloc_mode() {
        let mut mods = vec![
            Mod::num("Life", ModKind::Base, 10.0),
            Mod::num("Mana", ModKind::Base, 5.0).tag(Tag::condition("WeaponSet1")),
        ];
        apply_weapon_set_tags(2, &mut mods);
        assert_eq!(mods[0].tags[0].str("var"), Some("WeaponSet2"));
        assert_eq!(mods[1].tags.len(), 1);
        assert_eq!(mods[1].tags[0].str("var"), Some("WeaponSet2"));
        let mut both = vec![Mod::num("Mana", ModKind::Base, 5.0).tag(Tag::condition("WeaponSet1"))];
        apply_weapon_set_tags(0, &mut both);
        assert!(both[0].tags.is_empty());
        assert_eq!(NodeKind::parse("Keystone"), NodeKind::Keystone);
        assert_eq!(NodeKind::parse("Socket"), NodeKind::JewelSocket);
        assert_eq!(NodeKind::parse("?"), NodeKind::Other);
    }

    // @spec CAP-08#6.1, CAP-05#6.1.1, CAP-05#6.4
    #[test]
    fn tree_input_lists_flags_and_lookups() {
        let ks = NodeInput { id: 7, name: "Chaos Inoculation".into(), kind: NodeKind::Keystone, mods: vec![Mod::flag("ChaosInoculation")], ..Default::default() };
        let n = NodeInput { id: 9, name: "Heavy Buffer".into(), kind: NodeKind::Notable, alloc_mode: 1, mods: vec![Mod::flag("CanUseBonded")], ..Default::default() };
        let mut cat = BTreeMap::new();
        cat.insert("warding fetish".to_string(), NodeInput { id: 11, name: "Warding Fetish".into(), kind: NodeKind::Notable, ..Default::default() });
        let t = TreeInput { nodes: vec![ks, n], passive_catalog: Arc::new(cat), ..Default::default() };
        assert!(t.is_allocated(7) && !t.is_allocated(8));
        assert_eq!(t.allocated_ids().len(), 2);
        assert_eq!(t.allocated_notable_count(), 1);
        let without = t.mod_list(false);
        assert_eq!(without[0].name, "Keystone");
        assert_eq!(without[1].tags[0].str("var"), Some("WeaponSet1"));
        let db = t.flag_db();
        assert!(t.flag(&db, "ChaosInoculation"));
        // weapon-set bound flags need the WeaponSet condition
        assert!(!t.flag(&db, "CanUseBonded"));
        let narrow = t.flag_db_for(&["ChaosInoculation", "CanUseBonded"]);
        assert_eq!(narrow.len(), 2);
        assert!(t.flag(&narrow, "ChaosInoculation"));
        assert!(!t.flag(&narrow, "CanUseBonded"));
        assert!(query_relevant(&Mod::flag("Condition:X"), &[]) && query_relevant(&Mod::flag("Multiplier:Y"), &[]) && !query_relevant(&Mod::flag("Z"), &["Q"]));
        assert_eq!(t.lookup_passive("Warding Fetish").map(|n| n.id), Some(11));
        assert_eq!(t.lookup_passive("heavy buffer").map(|n| n.id), Some(9));
        assert!(t.keystone_mods("chaos inoculation").is_some());
        assert!(t.keystone_mods("Warding Fetish").is_none());
    }
}
