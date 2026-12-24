//! Passive tree, classes and tree specs.

use super::*;

impl Engine {
    pub(super) fn m_list_classes(&self) -> Value {
        let Some(tree) = self.active_tree() else {
            return json!({ "classes": [], "secondaryAscendancies": [] });
        };
        let classes: Vec<Value> = tree
            .classes
            .iter()
            .map(|c| {
                let asc: Vec<Value> = c
                    .ascendancies
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.index,
                            "name": self.pack.str(a.name),
                            "internalId": self.pack.opt_str(a.internal_id),
                        })
                    })
                    .collect();
                json!({
                    "id": c.integer_id,
                    "name": self.pack.str(c.name),
                    "ascendancies": asc,
                    "str": c.base_str,
                    "dex": c.base_dex,
                    "int": c.base_int,
                })
            })
            .collect();
        json!({ "classes": classes, "secondaryAscendancies": [] })
    }

    pub(super) fn m_select_class(&mut self, params: &Value) -> Result<Value> {
        let Some(tree) = self.active_tree().cloned() else {
            return self.m_get_build();
        };
        self.push_undo()?;
        if let Some(cid) = params.get("classId").and_then(Value::as_u64) {
            if let Some(c) = tree.classes.iter().find(|c| c.integer_id == cid as u32) {
                self.doc.character.class = self.pack.str(c.name).to_string();
                self.doc.passives.class_id = Some(c.integer_id);
                self.doc.character.ascendancy = None;
                self.doc.passives.ascend_class_id = Some(0);
            }
        }
        if let Some(aid) = params.get("ascendClassId").and_then(Value::as_u64) {
            let cid = self.class_and_asc_ids().0;
            if aid == 0 {
                self.doc.character.ascendancy = None;
                self.doc.passives.ascend_class_id = Some(0);
            } else if let Some(c) = tree.classes.iter().find(|c| c.integer_id == cid) {
                if let Some(a) = c.ascendancies.iter().find(|a| a.index == aid as u32) {
                    self.doc.character.ascendancy = Some(self.pack.str(a.name).to_string());
                    self.doc.passives.ascend_class_id = Some(a.index);
                    self.doc.passives.ascendancy_internal_id = self.pack.opt_str(a.internal_id).map(str::to_string);
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_build()
    }

    pub(super) fn sync_active_spec_from_doc(&mut self) {
        if self.specs.is_empty() {
            self.specs.push(self.doc.passives.clone());
            self.active_spec = 0;
        } else {
            let idx = self.active_spec.min(self.specs.len() - 1);
            self.active_spec = idx;
            self.specs[idx] = self.doc.passives.clone();
        }
    }

    pub(super) fn m_list_specs(&self) -> Value {
        let specs: Vec<Value> = if self.specs.is_empty() {
            let pts = self.compute_point_counts();
            vec![json!({
                "index": 1,
                "title": self.doc.passives.title.clone().unwrap_or_else(|| "Default".into()),
                "className": self.doc.character.class,
                "ascendClassName": self.doc.character.ascendancy,
                "allocatedNodeCount": pts.used,
                "treeVersion": self.doc.tree_version,
                "active": true,
            })]
        } else {
            self.specs
                .iter()
                .enumerate()
                .map(|(i, sp)| {
                    let is_active = i == self.active_spec;
                    let nodes_src = if is_active { &self.doc.passives } else { sp };
                    json!({
                        "index": i + 1,
                        "title": nodes_src.title.clone().unwrap_or_else(|| if i == 0 { "Default".into() } else { format!("Tree {}", i + 1) }),
                        "className": self.doc.character.class,
                        "ascendClassName": self.doc.character.ascendancy,
                        "allocatedNodeCount": nodes_src.nodes.len(),
                        "treeVersion": self.doc.tree_version,
                        "active": is_active,
                    })
                })
                .collect()
        };
        json!({
            "specs": specs,
            "activeSpec": self.active_spec + 1,
        })
    }

    pub(super) fn m_spec_alloc(&self, params: &Value) -> Value {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or((self.active_spec + 1) as u64) as usize;
        let sp = if idx >= 1 && idx <= self.specs.len() {
            if idx - 1 == self.active_spec { &self.doc.passives } else { &self.specs[idx - 1] }
        } else {
            &self.doc.passives
        };
        let mut nodes: Vec<u32> = sp.nodes.keys().copied().collect();
        nodes.sort_unstable();
        json!({ "index": idx, "allocatedNodes": nodes, "masteries": [] })
    }

    pub(super) fn m_select_spec(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.sync_active_spec_from_doc();
        if idx >= 1 && idx <= self.specs.len() && idx - 1 != self.active_spec {
            self.push_undo()?;
            self.active_spec = idx - 1;
            self.doc.passives = self.specs[self.active_spec].clone();
            self.doc.selection.active_spec = idx as u32;
            self.sync_doc_to_core()?;
        }
        Ok(self.m_list_specs())
    }

    pub(super) fn m_create_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        self.push_undo()?;
        let mut fresh = pob2_model::Passives::default();
        let next_n = self.specs.len() + 1;
        fresh.title = Some(
            params
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Tree {next_n}")),
        );
        fresh.class_id = self.doc.passives.class_id;
        fresh.ascend_class_id = self.doc.passives.ascend_class_id;
        fresh.ascendancy_internal_id = self.doc.passives.ascendancy_internal_id.clone();
        self.specs.push(fresh.clone());
        self.active_spec = self.specs.len() - 1;
        self.doc.passives = fresh;
        self.doc.selection.active_spec = (self.active_spec + 1) as u32;
        self.sync_doc_to_core()?;
        Ok(self.m_list_specs())
    }

    pub(super) fn m_copy_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        let src_idx = params
            .get("index")
            .and_then(Value::as_u64)
            .map(|i| (i as usize).saturating_sub(1))
            .unwrap_or(self.active_spec)
            .min(self.specs.len().saturating_sub(1));
        self.push_undo()?;
        let mut copy = self.specs[src_idx].clone();
        let base_title = copy.title.clone().unwrap_or_else(|| "Default".into());
        copy.title = Some(
            params
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{base_title} (Copy)")),
        );
        self.specs.push(copy.clone());
        self.active_spec = self.specs.len() - 1;
        self.doc.passives = copy;
        self.doc.selection.active_spec = (self.active_spec + 1) as u32;
        self.sync_doc_to_core()?;
        Ok(self.m_list_specs())
    }

    pub(super) fn m_rename_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or((self.active_spec + 1) as u64) as usize;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if idx >= 1 && idx <= self.specs.len() && !title.is_empty() {
            self.specs[idx - 1].title = Some(title.clone());
            if idx - 1 == self.active_spec {
                self.doc.passives.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_list_specs())
    }

    pub(super) fn m_delete_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if self.specs.len() > 1 && idx >= 1 && idx <= self.specs.len() {
            self.push_undo()?;
            self.specs.remove(idx - 1);
            if self.active_spec >= self.specs.len() {
                self.active_spec = self.specs.len() - 1;
            }
            self.doc.passives = self.specs[self.active_spec].clone();
            self.doc.selection.active_spec = (self.active_spec + 1) as u32;
            self.sync_doc_to_core()?;
        }
        Ok(self.m_list_specs())
    }

    fn jewel_distance_mult(&self) -> f64 {
        let syms = self.pack.symbols();
        self.pack
            .constants()
            .ok()
            .and_then(|c| c.get(syms, "misc_data"))
            .and_then(|m| m.get(syms, "gameConstants"))
            .and_then(|g| g.get(syms, "PassiveTreeJewelDistanceMultiplier"))
            .and_then(pob2_data::Value::as_f64)
            .unwrap_or(1.0)
    }

    pub(super) fn m_socket_nodes(&self, params: &Value) -> Value {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let radius_index = params.get("radiusIndex").and_then(Value::as_u64).map(|x| x as usize);
        let mult = self.jewel_distance_mult();
        let mut nodes: Vec<u32> = Vec::new();
        if let (Some(tree), Some(ri)) = (self.active_tree(), radius_index.filter(|&i| i >= 1)) {
            if let (Some(socket), Some(rad)) = (tree.node(id), tree.radii.get(ri - 1)) {
                // Collect centers: if a keystone-radius jewel (e.g. From Nothing) is socketed here,
                // measure from the named keystone(s); otherwise measure from the socket itself.
                let mut centers: Vec<(f64, f64)> = Vec::new();
                if let Some(item) = self.doc.passives.jewel_sockets.get(&id).and_then(|iid| self.doc.items.get(iid)) {
                    for ks in extract_radius_keystones(item) {
                        if let Some(kn) = tree.nodes.iter().find(|n| {
                            n.kind == NodeKind::Keystone && self.pack.str(n.name).eq_ignore_ascii_case(&ks)
                        }) {
                            centers.push((kn.x, kn.y));
                        }
                    }
                }
                if centers.is_empty() {
                    centers.push((socket.x, socket.y));
                }
                let r_in = rad.inner * mult;
                let r_out = rad.outer * mult;
                let r_in2 = r_in * r_in;
                let r_out2 = r_out * r_out;
                for n in &tree.nodes {
                    if n.hash == id
                        || n.ascendancy.is_some()
                        || matches!(n.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                    {
                        continue;
                    }
                    let in_rad = centers.iter().any(|&(cx, cy)| {
                        let dx = n.x - cx;
                        let dy = n.y - cy;
                        let d2 = dx * dx + dy * dy;
                        d2 >= r_in2 && d2 <= r_out2
                    });
                    if in_rad {
                        nodes.push(n.hash);
                    }
                }
            }
        }
        json!({
            "id": id,
            "radiusIndex": radius_index,
            "nodes": nodes,
        })
    }

    pub(super) fn m_jewel_radii(&self) -> Value {
        const RADIUS_COLORS: &[&str] = &[
            "^xD08040", // Small
            "^x4EA1FF", // Medium
            "^xB060FF", // Large
            "^x50C878", // Very Large
            "^xE05050", // Massive
        ];
        let mult = self.jewel_distance_mult();
        let radii: Vec<Value> = self
            .active_tree()
            .map(|t| {
                t.radii
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let color = RADIUS_COLORS.get(i).copied().unwrap_or("^x4EA1FF");
                        json!({
                            "inner": r.inner * mult,
                            "outer": r.outer * mult,
                            "color": color,
                            "label": self.pack.str(r.label),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({ "radii": radii })
    }

    pub(super) fn m_get_tree_state(&mut self) -> Result<Value> {
        let (class_id, asc_id) = self.class_and_asc_ids();
        let pts = self.compute_point_counts();
        let mut allocated: Vec<u32> = self.doc.passives.nodes.keys().copied().collect();
        allocated.sort_unstable();
        let ws1: Vec<u32> = self
            .doc
            .passives
            .nodes
            .iter()
            .filter(|(_, a)| a.weapon_set == 1)
            .map(|(&id, _)| id)
            .collect();
        let ws2: Vec<u32> = self
            .doc
            .passives
            .nodes
            .iter()
            .filter(|(_, a)| a.weapon_set == 2)
            .map(|(&id, _)| id)
            .collect();

        // Granted nodes (anoints on equipped items)
        let mut granted: Vec<Value> = Vec::new();
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id == 0 {
                    continue;
                }
                if let Some(item) = self.doc.items.get(&sl.item_id) {
                    for an in &item.anoints {
                        if let Some(hash) = an.hash {
                            granted.push(json!({
                                "id": hash,
                                "source": item.display_name(),
                                "rarity": item.rarity.as_str(),
                                "slot": sl.name,
                            }));
                        }
                    }
                }
            }
        }

        // Class-switchable and attribute node overrides
        let active_tree = self.active_tree();
        let mut overrides = Map::new();
        if let Some(tree) = active_tree {
            let class_name = self.doc.character.class.as_str();
            let asc_name = self
                .doc
                .character
                .ascendancy
                .as_deref()
                .filter(|a| !a.is_empty() && *a != "None");
            for n in &tree.nodes {
                if !n.has(node_flags::SWITCHABLE) || n.options.is_empty() {
                    continue;
                }
                let picked = n
                    .options
                    .iter()
                    .find(|o| self.pack.opt_str(o.class_name) == Some(class_name))
                    .or_else(|| {
                        asc_name.and_then(|a| {
                            n.options
                                .iter()
                                .find(|o| self.pack.opt_str(o.class_name) == Some(a))
                        })
                    });
                if let Some(opt) = picked {
                    let stats: Vec<&str> = opt.stats.iter().map(|&s| self.pack.str(s)).collect();
                    let icon_val = self
                        .pack
                        .opt_str(opt.icon)
                        .filter(|s| !s.is_empty())
                        .map(|s| json!(crate::poe2_features::normalize_tree_icon(s).as_ref()))
                        .unwrap_or(Value::Null);
                    overrides.insert(
                        n.hash.to_string(),
                        json!({
                            "name": self.pack.str(opt.name),
                            "icon": icon_val,
                            "effect": Value::Null,
                            "stats": stats,
                            "overlay": Value::Null,
                        }),
                    );
                }
            }
        }
        for (&nid, &attr) in &self.doc.passives.attribute_choices {
            let label = attr.name();
            let attr_opt = active_tree
                .and_then(|t| t.node(nid))
                .and_then(|n| {
                    n.options
                        .iter()
                        .find(|o| o.class_name.is_none() && self.pack.str(o.name) == label)
                });
            let icon_val = attr_opt
                .and_then(|o| self.pack.opt_str(o.icon))
                .filter(|s| !s.is_empty())
                .map(|s| json!(crate::poe2_features::normalize_tree_icon(s).as_ref()))
                .unwrap_or(Value::Null);
            let stats: Vec<String> = attr_opt
                .map(|o| o.stats.iter().map(|&s| self.pack.str(s).to_string()).collect::<Vec<_>>())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec![format!("+5 to {label}")]);
            overrides.insert(
                nid.to_string(),
                json!({
                    "name": label,
                    "icon": icon_val,
                    "effect": Value::Null,
                    "stats": stats,
                    "overlay": Value::Null,
                }),
            );
        }

        // Socketed jewels (with resolved 1-based radiusIndex & keystone-radius centers)
        let sockets: Vec<Value> = self
            .doc
            .passives
            .jewel_sockets
            .iter()
            .filter_map(|(&node_id, &item_id)| {
                let item = self.doc.items.get(&item_id)?;
                let keystones = extract_radius_keystones(item);
                let keystone_ids: Vec<u32> = keystones
                    .iter()
                    .filter_map(|ks| {
                        active_tree.and_then(|t| {
                            t.nodes
                                .iter()
                                .find(|n| n.kind == NodeKind::Keystone && self.pack.str(n.name).eq_ignore_ascii_case(ks))
                                .map(|n| n.hash)
                        })
                    })
                    .collect();
                let radius_label = item.radius.clone().or_else(|| {
                    if !keystones.is_empty() {
                        Some("Small".into())
                    } else {
                        None
                    }
                });
                let radius_index = radius_label.as_deref().and_then(|lbl| {
                    active_tree.and_then(|t| {
                        t.radii
                            .iter()
                            .position(|r| self.pack.str(r.label).eq_ignore_ascii_case(lbl))
                            .map(|i| i + 1)
                    })
                });
                Some(json!({
                    "nodeId": node_id,
                    "itemId": item_id,
                    "name": item.display_name(),
                    "title": item.title,
                    "baseName": item.base_name,
                    "rarity": item.rarity.as_str(),
                    "radiusIndex": radius_index,
                    "radiusLabel": radius_label,
                    "conqueror": Value::Null,
                    "radiusKeystones": if keystone_ids.is_empty() { Value::Null } else { json!(keystone_ids) },
                }))
            })
            .collect();

        Ok(json!({
            "treeVersion": self.doc.tree_version,
            "classId": class_id,
            "className": self.doc.character.class,
            "ascendClassId": asc_id,
            "ascendClassName": self.doc.character.ascendancy,
            "allocatedNodes": allocated,
            "allocatedNodeCount": allocated.len(),
            "grantedNodes": granted,
            "weaponSet1Nodes": ws1,
            "weaponSet2Nodes": ws2,
            "pointsUsed": pts.used,
            "passivePointsSpent": pts.spent,
            "mainTreePointsUsed": pts.main_used,
            "ascendancyPointsUsed": pts.asc_used,
            "secondaryAscendancyPointsUsed": 0,
            "jewelSocketsUsed": pts.sockets_used,
            "weaponSet1PointsUsed": pts.ws1_used,
            "weaponSet2PointsUsed": pts.ws2_used,
            "weaponSetPointsAvailablePerSet": 24,
            "characterLevel": self.doc.character.level,
            "pointsFromLevels": pts.lvl_pts,
            "questPointsMin": 0,
            "questPointsMax": 24,
            "extraPoints": 0,
            "pointsAvailableMin": pts.lvl_pts,
            "pointsAvailableMax": pts.max_pts,
            "ascendancyPointsAvailable": 8,
            "overrides": overrides,
            "sockets": sockets,
            "dynamicNodes": [],
            "dynamicGroups": [],
            "rev": self.rev,
        }))
    }

    pub(super) fn m_node_info(&self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let node = self.active_tree().and_then(|t| t.node(id));
        let (name, stats) = match node {
            Some(n) => (
                Value::String(self.pack.str(n.name).to_string()),
                n.stats.iter().map(|&s| Value::String(self.pack.str(s).to_string())).collect(),
            ),
            None => (Value::Null, Vec::new()),
        };
        Ok(json!({
            "id": id,
            "name": name,
            "stats": stats,
            "masteryEffects": [],
            "masterySelected": Value::Null,
        }))
    }

    fn default_class_attribute(&self) -> pob2_model::Attribute {
        match self.doc.character.class.as_str() {
            "Warrior" | "Marauder" | "Duelist" | "Mercenary" => pob2_model::Attribute::Str,
            "Ranger" | "Huntress" | "Monk" | "Shadow" => pob2_model::Attribute::Dex,
            _ => pob2_model::Attribute::Int,
        }
    }

    fn unlock_block_reason(&self, id: u32) -> Option<String> {
        let tree = self.active_tree()?;
        let n = tree.node(id)?;
        let syms = self.pack.symbols();
        let req_nodes = n
            .extra
            .get(syms, "unlockConstraint")
            .and_then(|u| u.get(syms, "nodes"))?;
        let missing: Vec<String> = req_nodes
            .as_arr()
            .iter()
            .filter_map(|v| v.as_f64().map(|x| x as u32))
            .filter(|h| !self.doc.passives.nodes.contains_key(h))
            .map(|h| {
                if let Some(rn) = tree.node(h) {
                    let rname = self.pack.str(rn.name);
                    if let Some(asc) = self.pack.opt_str(rn.ascendancy).filter(|s| !s.is_empty()) {
                        format!("{asc}: {rname}")
                    } else {
                        rname.to_string()
                    }
                } else {
                    format!("#{h}")
                }
            })
            .collect();
        if missing.is_empty() {
            None
        } else {
            Some(format!("Requires {}", missing.join(", ")))
        }
    }

    pub(super) fn m_node_hover(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if let Some(reason) = self.unlock_block_reason(id) {
            return Ok(json!({
                "id": id,
                "allocated": false,
                "path": [],
                "depends": [],
                "cost": Value::Null,
                "blocked": reason,
            }));
        }
        let res = match self.core.call(
            "hover_delta",
            json!({ "build": self.build_id, "node": id, "mode": ws, "fulldps": false, "stats": ["Life"] }),
        ) {
            Ok(v) => v,
            Err(_) => {
                return Ok(json!({
                    "id": id,
                    "allocated": false,
                    "path": [],
                    "depends": [],
                    "cost": Value::Null,
                    "blocked": "Unreachable",
                }));
            }
        };
        let action = res["action"].as_str().unwrap_or("");
        let allocated = action == "remove";
        let unreachable = action == "unreachable";
        let path = res.get("path").cloned().unwrap_or_else(|| json!([]));
        let depends = res.get("orphans").cloned().unwrap_or_else(|| json!([]));
        let cost = if unreachable {
            Value::Null
        } else {
            json!(path.as_array().map(|a| a.len()).unwrap_or(0))
        };
        Ok(json!({
            "id": id,
            "allocated": allocated,
            "path": path,
            "depends": depends,
            "cost": cost,
            "blocked": if unreachable { Value::String("Unreachable".into()) } else { Value::Null },
        }))
    }

    pub(super) fn m_node_path(&mut self, params: &Value) -> Result<Value> {
        let hover = self.m_node_hover(params)?;
        Ok(json!({
            "id": hover["id"],
            "path": hover["path"],
            "cost": hover["cost"],
            "allocated": hover["allocated"],
        }))
    }

    pub(super) fn m_node_compare(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        let mut req = json!({
            "build": self.build_id,
            "node": id,
            "mode": ws,
            "fulldps": true,
            "scorecard": true,
            "stats": ["AllDPS", "FullDPS", "Life", "EnergyShield", "TotalEHP", "Armour", "Evasion", "Spirit", "Ward"],
        });
        if let Some(fd) = self.default_fulldps_param() {
            req["fulldps_groups"] = fd;
        }
        let Ok(res) = self.core.call("hover_delta", req) else {
            return Ok(json!({
                "id": id,
                "allocated": self.doc.passives.nodes.contains_key(&id),
                "granted": false,
                "pathCount": 0,
                "changes": 0,
                "lines": [],
                "scorecard": Value::Null,
                "redFlags": [],
                "rev": self.rev,
            }));
        };
        let allocated = res["action"].as_str() == Some("remove");
        let path_count = res.get("path").and_then(Value::as_array).map(|a| a.len()).unwrap_or(1);
        let mut lines = Vec::new();
        let mut changes = 0usize;
        append_whatif_lines(&res, &mut lines, &mut changes);
        Ok(json!({
            "id": id,
            "allocated": allocated,
            "granted": false,
            "pathCount": path_count,
            "changes": changes,
            "lines": lines,
            "scorecard": res.get("scorecard").cloned().unwrap_or(Value::Null),
            "redFlags": res.get("red_flags").cloned().unwrap_or_else(|| json!([])),
            "rev": self.rev,
        }))
    }

    pub(super) fn m_search_tree(&self, params: &Value) -> Result<Value> {
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        let res = self
            .core
            .call("search", json!({ "build": self.build_id, "query": query, "in": "nodes", "limit": 200 }))
            .map_err(|e| Error::Other(format!("search failed: {e:?}")))?;
        let ids: Vec<u64> = res["results"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        r["id"].as_u64().or_else(|| {
                            r["id"]
                                .as_str()
                                .and_then(|s| s.rsplit(':').next()?.parse::<u64>().ok())
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({ "ids": ids, "count": ids.len() }))
    }

    fn fill_default_attribute_choices(&mut self, ids: &[u32]) -> bool {
        let default_attr = self.default_class_attribute();
        let to_fill: Vec<u32> = {
            let Some(tree) = self.active_tree() else {
                return false;
            };
            ids.iter()
                .copied()
                .filter(|&nid| {
                    tree.node(nid).is_some_and(|n| n.has(node_flags::ATTRIBUTE))
                        && !self.doc.passives.attribute_choices.contains_key(&nid)
                })
                .collect()
        };
        if to_fill.is_empty() {
            return false;
        }
        for nid in to_fill {
            self.doc.passives.attribute_choices.insert(nid, default_attr);
        }
        true
    }

    pub(super) fn m_alloc_node(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if let Some(reason) = self.unlock_block_reason(id) {
            return Ok(json!({ "blocked": reason }));
        }
        let path_ids: Vec<u32> = match self.core.call(
            "hover_delta",
            json!({ "build": self.build_id, "node": id, "mode": ws, "fulldps": false, "stats": ["Life"] }),
        ) {
            Ok(v) if v["action"].as_str() == Some("unreachable") => {
                return Ok(json!({ "blocked": "Unreachable" }));
            }
            Ok(v) => {
                let pts: Vec<u32> = v
                    .get("path")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect())
                    .unwrap_or_default();
                if pts.is_empty() { vec![id] } else { pts }
            }
            Err(_) => vec![id],
        };
        self.push_undo()?;
        let _ = self
            .core
            .call("allocate", json!({ "build": self.build_id, "ids": path_ids, "mode": ws }))
            .map_err(|e| Error::Other(format!("allocate failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        if let Some(attr_idx) = params.get("attribute").and_then(Value::as_u64) {
            let attr = match attr_idx {
                1 => pob2_model::Attribute::Str,
                2 => pob2_model::Attribute::Dex,
                _ => pob2_model::Attribute::Int,
            };
            self.doc.passives.attribute_choices.insert(id, attr);
            self.fill_default_attribute_choices(&path_ids);
            self.sync_doc_to_core()?;
        } else if self.fill_default_attribute_choices(&path_ids) {
            self.sync_doc_to_core()?;
        }
        self.m_get_tree_state()
    }

    pub(super) fn m_dealloc_node(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let remove_ids: Vec<u32> = match self.core.call(
            "hover_delta",
            json!({ "build": self.build_id, "node": id, "mode": 0, "fulldps": false, "stats": ["Life"] }),
        ) {
            Ok(v) => {
                let orphans: Vec<u32> = v
                    .get("orphans")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect())
                    .unwrap_or_default();
                if orphans.is_empty() { vec![id] } else { orphans }
            }
            Err(_) => vec![id],
        };
        self.push_undo()?;
        let _ = self
            .core
            .call("deallocate", json!({ "build": self.build_id, "ids": remove_ids }))
            .map_err(|e| Error::Other(format!("deallocate failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        self.m_get_tree_state()
    }

    pub(super) fn m_tree_click(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.passives.nodes.contains_key(&id) {
            if let Some(attr) = params.get("attribute").and_then(Value::as_u64) {
                return self.m_switch_attribute(&json!({ "id": id, "attribute": attr }));
            }
            return self.m_dealloc_node(&json!({ "id": id }));
        }
        if let Some(reason) = self.unlock_block_reason(id) {
            return Ok(json!({ "blocked": reason }));
        }
        if params.get("attribute").is_none()
            && self
                .active_tree()
                .and_then(|t| t.node(id))
                .is_some_and(|n| n.has(node_flags::ATTRIBUTE))
        {
            return Ok(json!({ "needsAttribute": true }));
        }
        self.m_alloc_node(params)
    }

    pub(super) fn m_alloc_trace(&mut self, params: &Value) -> Result<Value> {
        let ids: Vec<u32> = params
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as u32)).collect())
            .unwrap_or_default();
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if !ids.is_empty() {
            self.push_undo()?;
            let _ = self
                .core
                .call("allocate", json!({ "build": self.build_id, "ids": ids, "mode": ws }))
                .map_err(|e| Error::Other(format!("alloc_trace failed: {e:?}")))?;
            self.refresh_doc_from_core()?;
            if self.fill_default_attribute_choices(&ids) {
                self.sync_doc_to_core()?;
            }
        }
        self.m_get_tree_state()
    }

    pub(super) fn m_switch_attribute(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let attr_idx = params.get("attribute").and_then(Value::as_u64).unwrap_or(1);
        let attr = match attr_idx {
            1 => pob2_model::Attribute::Str,
            2 => pob2_model::Attribute::Dex,
            _ => pob2_model::Attribute::Int,
        };
        self.push_undo()?;
        self.doc.passives.attribute_choices.insert(id, attr);
        self.sync_doc_to_core()?;
        self.m_get_tree_state()
    }

    pub(super) fn m_tree_undo(&mut self) -> Result<Value> {
        if let Some(prev_xml) = self.undo_stack.pop() {
            let cur_xml = pob2_model::export_xml(&self.doc);
            self.redo_stack.push(cur_xml);
            self.doc = pob2_model::import(&prev_xml, Some(&self.pack), &ImportOptions::default())
                .map_err(|e| Error::Other(format!("undo import failed: {e}")))?;
            self.sync_doc_to_core()?;
        }
        self.m_get_tree_state()
    }

    pub(super) fn m_tree_redo(&mut self) -> Result<Value> {
        if let Some(next_xml) = self.redo_stack.pop() {
            let cur_xml = pob2_model::export_xml(&self.doc);
            self.undo_stack.push(cur_xml);
            self.doc = pob2_model::import(&next_xml, Some(&self.pack), &ImportOptions::default())
                .map_err(|e| Error::Other(format!("redo import failed: {e}")))?;
            self.sync_doc_to_core()?;
        }
        self.m_get_tree_state()
    }

    pub(super) fn m_reset_tree(&mut self) -> Result<Value> {
        self.push_undo()?;
        self.doc.passives.nodes.clear();
        self.doc.passives.attribute_choices.clear();
        self.sync_doc_to_core()?;
        self.m_get_tree_state()
    }

    pub(super) fn refresh_doc_from_core(&mut self) -> Result<()> {
        let xml = self.export_current_xml()?;
        self.doc = pob2_model::import(&xml, Some(&self.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("re-parse after mutation failed: {e}")))?;
        self.unsaved = true;
        self.invalidate_calc();
        Ok(())
    }
}

/// Extract keystone names from PoE2 keystone-radius jewels (e.g. `From Nothing, Diamond`:
/// `"Passives in radius of <Keystone> can be Allocated without being connected to your tree"`).
fn extract_radius_keystones(item: &pob2_model::Item) -> Vec<String> {
    let mut out = Vec::new();
    const PREFIX: &str = "passives in radius of ";
    const SUFFIX: &str = " can be allocated";
    for m in &item.mods {
        let line = m.text.trim();
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find(PREFIX) {
            let start = pos + PREFIX.len();
            let rest_lower = &lower[start..];
            let end = rest_lower.find(SUFFIX).map(|i| start + i).unwrap_or(line.len());
            let ks = line[start..end].trim();
            if !ks.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(ks)) {
                out.push(ks.to_string());
            }
        }
    }
    out
}
