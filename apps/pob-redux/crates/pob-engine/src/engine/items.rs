//! Equipped items, item sets, crafting and runes.

use super::*;

impl Engine {
    fn equipped_map(&self) -> HashMap<u32, String> {
        let mut out = HashMap::new();
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id != 0 {
                    out.insert(sl.item_id, sl.name.clone());
                }
            }
        }
        for (&nid, &iid) in &self.doc.passives.jewel_sockets {
            out.insert(iid, format!("Jewel {nid}"));
        }
        out
    }

    pub(super) fn m_list_slots(&self) -> Value {
        let active_set = self.doc.active_item_set();
        let use_second = self.doc.selection.use_second_weapon_set;
        let mut slots = Vec::new();
        for &(slot_name, label, ws) in POE2_SLOT_ORDER {
            let item_id = active_set.and_then(|s| s.slot(slot_name)).unwrap_or(0);
            let item = (item_id != 0).then(|| self.doc.items.get(&item_id)).flatten();
            let inactive = match ws {
                Some(1) => use_second,
                Some(2) => !use_second,
                _ => false,
            };
            let is_active_slot = slot_name.starts_with("Flask") || slot_name.starts_with("Charm");
            let slot_active = active_set
                .and_then(|s| s.slots.iter().find(|sl| sl.name == slot_name))
                .and_then(|sl| sl.xml_extra.get("active"))
                .map(|v| v == "true")
                .unwrap_or(false);
            slots.push(json!({
                "slot": slot_name,
                "label": label,
                "itemId": item_id,
                "itemName": item.map(|i| i.display_name()),
                "itemRarity": item.map(|i| i.rarity.as_str()),
                "nodeId": Value::Null,
                "weaponSet": ws,
                "shown": true,
                "inactive": inactive,
                "active": if is_active_slot { Value::Bool(slot_active) } else { Value::Null },
            }));
        }
        // Emit ALL allocated jewel sockets (both occupied and empty) so users can socket jewels in ItemsView,
        // including ascendancy notables containing a jewel socket (e.g. Lich's Crystalline Phylactery).
        let mut jewel_nodes: Vec<u32> = self.doc.passives.jewel_sockets.keys().copied().collect();
        let active_tree = self.active_tree();
        if let Some(tree) = active_tree {
            for &nid in self.doc.passives.nodes.keys() {
                if tree
                    .node(nid)
                    .is_some_and(|n| n.kind == NodeKind::JewelSocket || n.has(node_flags::CONTAIN_JEWEL_SOCKET))
                    && !jewel_nodes.contains(&nid)
                {
                    jewel_nodes.push(nid);
                }
            }
        }
        jewel_nodes.sort_unstable();
        for nid in jewel_nodes {
            let iid = self.doc.passives.jewel_sockets.get(&nid).copied().unwrap_or(0);
            let item = (iid != 0).then(|| self.doc.items.get(&iid)).flatten();
            let label = active_tree
                .and_then(|t| t.node(nid))
                .filter(|n| n.has(node_flags::CONTAIN_JEWEL_SOCKET))
                .map(|n| format!("Jewel ({})", self.pack.str(n.name)))
                .unwrap_or_else(|| format!("Jewel Socket ({nid})"));
            slots.push(json!({
                "slot": format!("Jewel {nid}"),
                "label": label,
                "itemId": iid,
                "itemName": item.map(|i| i.display_name()),
                "itemRarity": item.map(|i| i.rarity.as_str()),
                "nodeId": nid,
                "weaponSet": Value::Null,
                "shown": true,
                "inactive": false,
                "active": Value::Null,
            }));
        }
        json!({
            "slots": slots,
            "activeItemSet": self.doc.selection.active_item_set,
            "useSecondWeaponSet": use_second,
        })
    }

    fn compatible_slots_for_item(&self, item: &pob2_model::Item, equipped_slot: Option<&str>) -> Vec<String> {
        let ty = self
            .pack
            .base(&item.base_name)
            .map(|b| self.pack.str(b.item_type).to_ascii_lowercase())
            .unwrap_or_default();
        let mut out: Vec<String> = match ty.as_str() {
            "helmet" => vec!["Helmet".into()],
            "body armour" => vec!["Body Armour".into()],
            "gloves" => vec!["Gloves".into()],
            "boots" => vec!["Boots".into()],
            "amulet" => vec!["Amulet".into()],
            "ring" => vec!["Ring 1".into(), "Ring 2".into()],
            "belt" => vec!["Belt".into()],
            "shield" | "tower shield" | "targe" | "crest shield" | "focus" | "buckler" | "quiver" => {
                vec!["Weapon 2".into(), "Weapon 2 Swap".into()]
            }
            "flask" => {
                if item.base_name.to_ascii_lowercase().contains("mana") {
                    vec!["Flask 2".into(), "Flask 1".into()]
                } else {
                    vec!["Flask 1".into(), "Flask 2".into()]
                }
            }
            "charm" => vec!["Charm 1".into(), "Charm 2".into(), "Charm 3".into()],
            "jewel" => {
                let mut js: Vec<u32> = self.doc.passives.jewel_sockets.keys().copied().collect();
                if let Some(tree) = self.active_tree() {
                    for &nid in self.doc.passives.nodes.keys() {
                        if tree
                            .node(nid)
                            .is_some_and(|n| n.kind == NodeKind::JewelSocket || n.has(node_flags::CONTAIN_JEWEL_SOCKET))
                            && !js.contains(&nid)
                        {
                            js.push(nid);
                        }
                    }
                }
                js.sort_unstable();
                js.into_iter().map(|nid| format!("Jewel {nid}")).collect()
            }
            "" => Vec::new(),
            _ => {
                // Weapons: 2H -> Weapon 1 / Weapon 1 Swap; 1H -> Weapon 1 / Weapon 2 / Swaps
                let is_two_handed = self
                    .pack
                    .base(&item.base_name)
                    .is_some_and(|b| b.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("two_hand_weapon")));
                if is_two_handed {
                    vec!["Weapon 1".into(), "Weapon 1 Swap".into()]
                } else {
                    vec!["Weapon 1".into(), "Weapon 2".into(), "Weapon 1 Swap".into(), "Weapon 2 Swap".into()]
                }
            }
        };
        if let Some(eq) = equipped_slot {
            if !out.iter().any(|s| s == eq) {
                out.insert(0, eq.to_string());
            }
        }
        out
    }

    pub(super) fn m_get_items(&self) -> Value {
        let eq = self.equipped_map();
        let items: Vec<Value> = self
            .doc
            .items
            .values()
            .map(|item| {
                let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
                let item_type = self.pack.base(&item.base_name).map(|b| self.pack.str(b.item_type).to_string());
                let equipped_slot = eq.get(&item.id).cloned();
                let compat = self.compatible_slots_for_item(item, equipped_slot.as_deref());
                let primary_slot = equipped_slot.clone().or_else(|| compat.first().cloned());
                let mut runes: Vec<String> = item.runes.iter().map(|r| r.name.clone()).collect();
                while runes.len() < item.rune_sockets as usize {
                    runes.push("None".into());
                }
                json!({
                    "id": item.id,
                    "name": item.display_name(),
                    "title": item.title,
                    "baseName": item.base_name,
                    "type": item_type,
                    "rarity": item.rarity.as_str(),
                    "raw": raw,
                    "corrupted": item.flags.corrupted,
                    "quality": item.quality,
                    "itemLevel": item.item_level,
                    "primarySlot": primary_slot,
                    "compatibleSlots": compat,
                    "equippedSlot": equipped_slot,
                    "runes": runes,
                })
            })
            .collect();
        json!({ "items": items })
    }

    pub(super) fn m_list_item_sets(&self) -> Value {
        let sets: Vec<Value> = self
            .doc
            .item_sets
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": s.title.clone().unwrap_or_else(|| "Default".into()),
                    "active": s.id == self.doc.selection.active_item_set,
                })
            })
            .collect();
        json!({ "itemSets": sets, "activeItemSet": self.doc.selection.active_item_set })
    }

    pub(super) fn m_set_slot_active(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?.to_string();
        let active = params.get("active").and_then(Value::as_bool).unwrap_or(false);
        self.push_undo()?;
        if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
            if let Some(sl) = iset.slots.iter_mut().find(|s| s.name == slot) {
                sl.xml_extra
                    .insert("active".into(), if active { "true".into() } else { "false".into() });
            } else {
                let mut xml_extra = BTreeMap::new();
                xml_extra.insert("active".into(), if active { "true".into() } else { "false".into() });
                iset.slots.push(pob2_model::ItemSlot { name: slot, item_id: 0, xml_extra });
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_list_slots())
    }

    pub(super) fn m_select_item_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.item_sets.iter().any(|s| s.id == id) && self.doc.selection.active_item_set != id {
            self.push_undo()?;
            self.doc.selection.active_item_set = id;
            if let Some(iset) = self.doc.item_sets.iter().find(|s| s.id == id) {
                self.doc.selection.use_second_weapon_set = iset.use_second_weapon_set;
            }
            self.sync_doc_to_core()?;
        }
        Ok(self.m_list_item_sets())
    }

    pub(super) fn m_create_item_set(&mut self, params: &Value) -> Result<Value> {
        self.push_undo()?;
        let next_id = self.doc.item_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Item Set {next_id}"));
        self.doc.item_sets.push(pob2_model::ItemSet {
            id: next_id,
            title: Some(title),
            use_second_weapon_set: false,
            slots: Vec::new(),
            rune_slots: Vec::new(),
            xml_extra: Default::default(),
        });
        self.doc.selection.active_item_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_list_item_sets())
    }

    pub(super) fn m_copy_item_set(&mut self, params: &Value) -> Result<Value> {
        let src_id = params
            .get("id")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or(self.doc.selection.active_item_set);
        let Some(src) = self.doc.item_sets.iter().find(|s| s.id == src_id).cloned() else {
            return Ok(self.m_list_item_sets());
        };
        self.push_undo()?;
        let next_id = self.doc.item_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let base_title = src.title.clone().unwrap_or_else(|| "Default".into());
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{base_title} (Copy)"));
        let mut copy = src;
        copy.id = next_id;
        copy.title = Some(title);
        self.doc.item_sets.push(copy);
        self.doc.selection.active_item_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_list_item_sets())
    }

    pub(super) fn m_rename_item_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == id) {
                iset.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_list_item_sets())
    }

    pub(super) fn m_delete_item_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.item_sets.len() > 1 {
            if let Some(pos) = self.doc.item_sets.iter().position(|s| s.id == id) {
                self.push_undo()?;
                self.doc.item_sets.remove(pos);
                if self.doc.selection.active_item_set == id {
                    self.doc.selection.active_item_set = self.doc.item_sets[0].id;
                }
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_list_item_sets())
    }

    pub(super) fn m_item_raw(&self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let item = self.doc.items.get(&id).ok_or_else(|| Error::Other(format!("item {id} not found")))?;
        let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
        Ok(json!({ "raw": raw }))
    }

    pub(super) fn m_item_tooltip(&mut self, params: &Value) -> Result<Value> {
        let mut is_already_equipped_in_slot = false;
        let (title, base_line, rarity, raw, detected_slot) = if let Some(id) = params.get("itemId").and_then(Value::as_u64) {
            let item = self.doc.items.get(&(id as u32)).ok_or_else(|| Error::Other(format!("item {id} not found")))?;
            let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
            let eq_slot = self.equipped_map().get(&(id as u32)).cloned();
            let sl = eq_slot.clone().or_else(|| detect_poe2_slot(&raw, &self.pack));
            if let Some(ref es) = eq_slot {
                let req_slot = params.get("slotName").and_then(Value::as_str);
                if req_slot.is_none() || req_slot == Some(es.as_str()) {
                    is_already_equipped_in_slot = true;
                }
            }
            let (t, base_sub) = match item.title.as_deref().filter(|t| !t.is_empty() && *t != item.base_name) {
                Some(t) => (t.to_string(), Some(item.base_name.clone())),
                None => (item.base_name.clone(), None),
            };
            (t, base_sub, item.rarity.as_str().to_string(), raw, sl)
        } else if let Some(craft) = params.get("craft").and_then(Value::as_object) {
            let base_name = craft.get("baseName").and_then(Value::as_str).unwrap_or("");
            let rarity = craft.get("rarity").and_then(Value::as_str).unwrap_or("RARE").to_ascii_uppercase();
            let ctitle = craft.get("title").and_then(Value::as_str).unwrap_or("New Item");
            let raw = if rarity == "RARE" || rarity == "UNIQUE" {
                format!("Rarity: {rarity}\n{ctitle}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
            } else {
                format!("Rarity: {rarity}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
            };
            let sl = detect_poe2_slot(&raw, &self.pack);
            let (t, b) = if rarity == "RARE" || rarity == "UNIQUE" {
                (ctitle.to_string(), Some(base_name.to_string()))
            } else {
                (base_name.to_string(), None)
            };
            (t, b, rarity, raw, sl)
        } else if let Some(name) = params.get("name").and_then(Value::as_str) {
            if let Some(u) = self.pack.items().uniques.iter().find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name)) {
                let raw = format_unique_text(u, &self.pack);
                let sl = detect_poe2_slot(&raw, &self.pack);
                (self.pack.str(u.name).to_string(), Some(self.pack.str(u.base).to_string()), "UNIQUE".into(), raw, sl)
            } else {
                (name.to_string(), None, "UNIQUE".into(), String::new(), None)
            }
        } else {
            let raw_in = params.get("raw").and_then(Value::as_str).unwrap_or("");
            let raw = pob2_model::clipboard::to_pob(raw_in);
            let parsed = pob2_model::itemtext::parse(0, &raw);
            let sl = detect_poe2_slot(raw_in, &self.pack).or_else(|| detect_poe2_slot(&raw, &self.pack));
            let (t, base_sub) = match parsed.title.as_deref().filter(|t| !t.is_empty() && *t != parsed.base_name) {
                Some(t) => (t.to_string(), Some(parsed.base_name.clone())),
                None => (parsed.base_name.clone(), None),
            };
            (t, base_sub, parsed.rarity.as_str().to_string(), raw, sl)
        };

        let title_color = match rarity.as_str() {
            "UNIQUE" => "^xAF6025",
            "RARE" => "^xFFFF77",
            "MAGIC" => "^x8888FF",
            _ => "^xC8C8C8",
        };
        let mut lines = vec![json!({
            "size": 20,
            "text": format!("{title_color}{title}"),
            "center": true,
            "sep": false,
            "font": "FONTIN SC",
        })];
        if let Some(ref b) = base_line {
            lines.push(json!({
                "size": 16,
                "text": format!("{title_color}{b}"),
                "center": true,
                "sep": false,
                "font": "FONTIN SC",
            }));
        }
        // Standalone separator after header block (ItemFrame splits title vs body at the first sep: true!)
        lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));

        let mut skipped_title = false;
        let mut skipped_base = false;
        for l in raw.lines() {
            let t = l.trim();
            if t.is_empty()
                || t.starts_with("Rarity:")
                || t.starts_with("Implicits:")
                || t.starts_with("Unique ID:")
                || t.starts_with("Selected Variant:")
            {
                continue;
            }
            if !skipped_title && t == title {
                skipped_title = true;
                continue;
            }
            if !skipped_base && base_line.as_deref() == Some(t) {
                skipped_base = true;
                continue;
            }
            let text_line = if t == "Corrupted" {
                "^xDD0022Corrupted".to_string()
            } else if t == "Sanctified" || t == "Mirrored" {
                format!("^xD4AF37{t}")
            } else if t.starts_with("Item Level:")
                || t.starts_with("Quality:")
                || t.starts_with("Sockets:")
                || t.starts_with("LevelReq:")
                || t.starts_with("Armour:")
                || t.starts_with("Energy Shield:")
                || t.starts_with("Evasion:")
                || t.starts_with("Spirit:")
                || t.starts_with("Physical Damage:")
                || t.starts_with("Critical Strike Chance:")
                || t.starts_with("Attacks per Second:")
            {
                format!("^8{t}")
            } else if t.starts_with("Rune:") {
                format!("^x7EC8E3{t}")
            } else {
                // Strip leading PoB mod tags ({rune}, {crafted}, {fractured}, {desecrated}, {enchant}, {variant:...}, {range:...})
                let mut rest = t;
                let mut colour = "^x8888FF";
                while rest.starts_with('{') {
                    let Some(end) = rest.find('}') else { break };
                    let tag = &rest[1..end];
                    let tag_low = tag.to_ascii_lowercase();
                    if tag_low == "rune" {
                        colour = "^x7EC8E3";
                    } else if tag_low == "crafted" || tag_low == "enchant" {
                        colour = "^xB4B4FF";
                    } else if tag_low == "fractured" {
                        colour = "^xA29162";
                    } else if tag_low == "desecrated" || tag_low == "mutated" || tag_low == "scourge" {
                        colour = "^xB57EDC";
                    }
                    rest = rest[end + 1..].trim_start();
                }
                if rest.is_empty() {
                    continue;
                }
                format!("{colour}{rest}")
            };
            lines.push(json!({ "size": 15, "text": text_line, "center": true, "sep": false, "font": "FONTIN" }));
        }

        // Append real what-if diff + 5-Dimension Scorecard + Red Flags.
        let compare_slot = match params.get("slotName") {
            Some(Value::Bool(false)) => None,
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => detected_slot,
        };
        if self.show_stat_diffs {
            if let Some(slot) = compare_slot {
                if !raw.trim().is_empty() && !slot.starts_with("Jewel ") {
                    let (edit, heading) = if is_already_equipped_in_slot {
                        // A blank zero-stat normal base (Gold Ring with Implicits: 0) accurately models unequipping the slot.
                        (
                            json!({ "kind": "replace_item", "slot": slot, "item": "Rarity: NORMAL\nGold Ring\nImplicits: 0\n" }),
                            format!("^8Removing from {slot}:"),
                        )
                    } else {
                        (
                            json!({ "kind": "replace_item", "slot": slot, "item": raw }),
                            format!("^8Equipping in {slot}:"),
                        )
                    };
                    let fulldps_groups = self.default_fulldps_param();
                    let mut wreq = json!({
                        "build": self.build_id,
                        "edits": [edit],
                        "stats": ["FullDPS", "AllDPS", "Life", "EnergyShield", "TotalEHP", "Armour", "Evasion", "Spirit", "Ward"],
                        "fulldps": true,
                        "scorecard": true,
                    });
                    if let Some(fd) = fulldps_groups {
                        wreq["fulldps_groups"] = fd;
                    }
                    if let Ok(res) = self.core.call("whatif", wreq) {
                        let mut diff_lines = Vec::new();
                        let mut changes = 0usize;
                        append_whatif_lines(&res, &mut diff_lines, &mut changes);
                        if !diff_lines.is_empty() {
                            lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));
                            lines.push(json!({ "size": 13, "text": heading, "center": false, "sep": false, "font": Value::Null }));
                            lines.extend(diff_lines);
                        }
                    }
                }
            }
        }
        Ok(json!({ "lines": lines, "header": rarity, "rarity": rarity, "runic": false, "uniqueGem": false }))
    }

    pub(super) fn m_item_prepare_preview(&self, params: &Value) -> Result<Value> {
        let raw = req_str(params, "raw")?;
        let norm = pob2_model::clipboard::to_pob(raw);
        Ok(json!({ "raw": norm }))
    }

    pub(super) fn m_item_preview(&mut self, params: &Value) -> Result<Value> {
        let raw_in = req_str(params, "raw")?;
        let gen = params.get("generation").and_then(Value::as_u64).unwrap_or(self.generation);
        let norm = pob2_model::clipboard::to_pob(raw_in);
        let detected = detect_poe2_slot(raw_in, &self.pack).or_else(|| detect_poe2_slot(&norm, &self.pack));
        let mut slots = Vec::new();
        if let Some(ref s) = detected {
            slots.push(json!({ "slot": s, "label": s }));
            if s == "Ring 1" {
                slots.push(json!({ "slot": "Ring 2", "label": "Ring 2" }));
            } else if s == "Weapon 1" {
                slots.push(json!({ "slot": "Weapon 1 Swap", "label": "Weapon 1 (Set II)" }));
            } else if s == "Weapon 2" {
                slots.push(json!({ "slot": "Weapon 2 Swap", "label": "Weapon 2 (Set II)" }));
            }
        }
        for &(slot_name, label, _) in POE2_SLOT_ORDER {
            if !slots.iter().any(|x| x["slot"].as_str() == Some(slot_name)) {
                slots.push(json!({ "slot": slot_name, "label": label }));
            }
        }
        let tooltip = self.m_item_tooltip(&json!({ "raw": norm, "slotName": detected }))?;
        Ok(json!({ "tooltip": tooltip, "slots": slots, "generation": gen, "rev": self.rev }))
    }

    pub(super) fn m_item_edit(&mut self, params: &Value) -> Result<Value> {
        let text = req_str(params, "text")?;
        let norm = pob2_model::clipboard::to_pob(text);
        let id = params
            .get("itemId")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or_else(|| self.doc.items.keys().copied().max().unwrap_or(0) + 1);
        let item = pob2_model::itemtext::parse(id, &norm);
        let name = item.display_name();
        self.push_undo()?;
        self.doc.items.insert(id, item);
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "itemId": id, "name": name }))
    }

    pub(super) fn m_equip_item(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?.to_string();
        let item_id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        if let Some(nid_str) = slot.strip_prefix("Jewel ") {
            if let Ok(nid) = nid_str.trim().parse::<u32>() {
                if item_id == 0 {
                    self.doc.passives.jewel_sockets.remove(&nid);
                } else {
                    self.doc.passives.jewel_sockets.insert(nid, item_id);
                }
                self.sync_active_spec_from_doc();
            }
        } else if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
            if let Some(sl) = iset.slots.iter_mut().find(|s| s.name == slot) {
                sl.item_id = item_id;
            } else {
                iset.slots.push(pob2_model::ItemSlot { name: slot, item_id, xml_extra: BTreeMap::new() });
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_list_slots())
    }

    pub(super) fn m_unequip_item(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?;
        self.m_equip_item(&json!({ "slot": slot, "itemId": 0 }))
    }

    pub(crate) fn m_equip_item_raw(&mut self, params: &Value) -> Result<Value> {
        let text = req_str(params, "text")?;
        let norm = pob2_model::clipboard::to_pob(text);
        let slot = params
            .get("slot")
            .or_else(|| params.get("slotName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| detect_poe2_slot(text, &self.pack))
            .or_else(|| detect_poe2_slot(&norm, &self.pack))
            .unwrap_or_else(|| "Body Armour".into());
        let new_id = self.doc.items.keys().copied().max().unwrap_or(0) + 1;
        let item = pob2_model::itemtext::parse(new_id, &norm);
        let item_name = item.display_name();
        self.push_undo()?;
        self.doc.items.insert(new_id, item);
        if let Some(nid_str) = slot.strip_prefix("Jewel ") {
            if let Ok(nid) = nid_str.trim().parse::<u32>() {
                self.doc.passives.jewel_sockets.insert(nid, new_id);
                self.sync_active_spec_from_doc();
            }
        } else if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
            if let Some(sl) = iset.slots.iter_mut().find(|s| s.name == slot) {
                sl.item_id = new_id;
            } else {
                iset.slots.push(pob2_model::ItemSlot { name: slot.clone(), item_id: new_id, xml_extra: BTreeMap::new() });
            }
        }
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "itemId": new_id, "slot": slot, "itemName": item_name }))
    }

    pub(super) fn m_item_db_raw(&self, params: &Value) -> Result<Value> {
        let name = req_str(params, "name")?;
        let u = self
            .pack
            .items()
            .uniques
            .iter()
            .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::Other(format!("unique '{name}' not found")))?;
        Ok(json!({ "raw": format_unique_text(u, &self.pack) }))
    }

    pub(super) fn m_item_db_equip(&mut self, params: &Value) -> Result<Value> {
        let name = req_str(params, "name")?;
        let u = self
            .pack
            .items()
            .uniques
            .iter()
            .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::Other(format!("unique '{name}' not found")))?;
        let raw = format_unique_text(u, &self.pack);
        let mods: Vec<String> = u.lines.iter().map(|&s| self.pack.str(s).to_string()).collect();
        let slot_opt = params.get("slotName").and_then(Value::as_str);
        let eq = self.m_equip_item_raw(&json!({ "text": raw, "slot": slot_opt }))?;
        Ok(json!({
            "ok": true,
            "itemId": eq["itemId"],
            "slot": eq["slot"],
            "itemName": eq["itemName"],
            "variants": [],
            "mods": mods,
        }))
    }

    pub(super) fn m_craft_item(&mut self, params: &Value) -> Result<Value> {
        let base_name = req_str(params, "baseName")?;
        let rarity = params.get("rarity").and_then(Value::as_str).unwrap_or("RARE").to_ascii_uppercase();
        let title = params.get("title").and_then(Value::as_str).unwrap_or("Crafted Item");
        let raw = if rarity == "RARE" || rarity == "UNIQUE" {
            format!("Rarity: {rarity}\n{title}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
        } else {
            format!("Rarity: {rarity}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
        };
        let equip = params.get("equip").and_then(Value::as_bool).unwrap_or(false);
        let slot_opt = params.get("slotName").and_then(Value::as_str);
        if equip {
            let eq = self.m_equip_item_raw(&json!({ "text": raw, "slot": slot_opt }))?;
            Ok(json!({ "ok": true, "itemId": eq["itemId"], "name": eq["itemName"], "crafted": true }))
        } else {
            let ed = self.m_item_edit(&json!({ "text": raw }))?;
            Ok(json!({ "ok": true, "itemId": ed["itemId"], "name": ed["name"], "crafted": true }))
        }
    }

    pub(crate) fn m_set_item_rune(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            let pos = idx.saturating_sub(1);
            if name.is_empty() {
                if pos < item.runes.len() {
                    item.runes.remove(pos);
                }
            } else {
                let rune = pob2_model::RuneRef { name, res: pob2_model::Res::from_bool(true) };
                if pos < item.runes.len() {
                    item.runes[pos] = rune;
                } else {
                    item.runes.push(rune);
                }
            }
            item.raw = Some(pob2_model::itemtext::build(item));
        }
        self.sync_doc_to_core()?;
        Ok(self.m_item_runes(params))
    }

    pub(crate) fn m_set_item_props(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            if let Some(q) = params.get("quality").and_then(Value::as_u64) {
                item.quality = Some(q as u32);
            }
            if let Some(ilvl) = params.get("itemLevel").and_then(Value::as_u64) {
                item.item_level = Some(ilvl as u32);
            }
            if let Some(corr) = params.get("corrupted").and_then(Value::as_bool) {
                item.flags.corrupted = corr;
            }
            item.raw = Some(pob2_model::itemtext::build(item));
        }
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true }))
    }

    pub(crate) fn m_item_anoints(&self, params: &Value) -> Value {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let with_nodes = params.get("withNodes").and_then(Value::as_bool).unwrap_or(false);
        let item_opt = self.doc.items.get(&id);
        let is_amulet = item_opt
            .and_then(|it| self.pack.base(&it.base_name))
            .is_some_and(|b| self.pack.str(b.item_type).eq_ignore_ascii_case("Amulet"));
        let current: Vec<String> = item_opt
            .map(|item| item.anoints.iter().map(|a| a.name.clone()).collect())
            .unwrap_or_default();
        let nodes: Vec<Value> = if with_nodes {
            self.active_tree()
                .map(|t| {
                    t.nodes
                        .iter()
                        .filter(|n| n.kind == NodeKind::Notable && n.ascendancy.is_none() && !n.recipe.is_empty())
                        .map(|n| {
                            let stats: Vec<&str> = n.stats.iter().map(|&s| self.pack.str(s)).collect();
                            let recipe: Vec<&str> = n.recipe.iter().map(|&s| self.pack.str(s)).collect();
                            let allocated = self.doc.passives.nodes.contains_key(&n.hash);
                            json!({
                                "id": n.hash,
                                "name": self.pack.str(n.name),
                                "stats": stats,
                                "recipe": recipe,
                                "allocated": allocated,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        json!({
            "anointable": is_amulet,
            "slots": if is_amulet { 1 } else { 0 },
            "current": current,
            "nodes": nodes,
        })
    }

    pub(crate) fn m_set_item_anoint(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let node_id = params.get("nodeId").and_then(Value::as_u64).map(|x| x as u32);
        let notable_name_param = params
            .get("notables")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .or_else(|| params.get("name").and_then(Value::as_str))
            .map(str::to_string);
        let resolved: Option<(u32, String)> = if let Some(nid) = node_id {
            self.active_tree()
                .and_then(|t| t.node(nid))
                .map(|n| (n.hash, self.pack.str(n.name).to_string()))
        } else if let Some(ref nm) = notable_name_param {
            self.active_tree().and_then(|t| {
                t.nodes
                    .iter()
                    .find(|n| n.kind == NodeKind::Notable && self.pack.str(n.name).eq_ignore_ascii_case(nm))
                    .map(|n| (n.hash, self.pack.str(n.name).to_string()))
            })
        } else {
            None
        };
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            item.anoints.clear();
            if let Some((hash, name)) = resolved {
                item.anoints.push(pob2_model::NodeRef {
                    name,
                    hash: Some(hash),
                    res: pob2_model::Res::from_bool(true),
                });
            }
            item.raw = Some(pob2_model::itemtext::build(item));
        }
        self.sync_doc_to_core()?;
        Ok(self.m_item_anoints(params))
    }

    pub(super) fn m_delete_item(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        self.doc.items.remove(&id);
        for iset in &mut self.doc.item_sets {
            for sl in &mut iset.slots {
                if sl.item_id == id {
                    sl.item_id = 0;
                }
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_items())
    }

    pub(super) fn m_craft_bases(&self, params: &Value) -> Value {
        let filter_slot = params
            .get("slot")
            .or_else(|| params.get("slotName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut by_type: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for b in &self.pack.items().bases {
            let ty = self.pack.str(b.item_type);
            if let Some(slot) = filter_slot {
                let target = detect_poe2_slot_for_type(ty);
                let ok = if slot.starts_with("Ring") {
                    target == "Ring 1"
                } else if slot.starts_with("Flask") {
                    target == "Flask 1"
                } else if slot.starts_with("Charm") {
                    target == "Charm 1"
                } else if slot.starts_with("Jewel") {
                    target == "Jewel 1"
                } else if slot.starts_with("Weapon 2") {
                    target == "Weapon 2"
                        || (target == "Weapon 1"
                            && !b.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("two_hand_weapon")))
                } else if slot.starts_with("Weapon 1") {
                    target == "Weapon 1"
                } else {
                    target.eq_ignore_ascii_case(slot)
                };
                if !ok {
                    continue;
                }
            }
            let name = self.pack.str(b.name).to_string();
            by_type.entry(ty.to_string()).or_default().push(json!({
                "name": name,
                "label": Value::Null,
                "subType": self.pack.opt_str(b.sub_type),
            }));
        }
        let types: Vec<String> = by_type.keys().cloned().collect();
        json!({ "types": types, "bases": by_type, "noRare": ["Flask", "Charm"] })
    }

    pub(crate) fn m_item_runes(&self, params: &Value) -> Value {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let item_opt = self.doc.items.get(&id);
        let (count, mut runes) = item_opt
            .map(|i| (i.rune_sockets, i.runes.iter().map(|r| r.name.clone()).collect::<Vec<_>>()))
            .unwrap_or((0, Vec::new()));
        // Pad runes list to socketCount with "None" so every empty socket renders a selector in ItemCustomizationControls!
        while runes.len() < count as usize {
            runes.push("None".into());
        }
        let item_slot_cat = item_opt
            .and_then(|i| self.pack.base(&i.base_name))
            .map(|b| self.pack.str(b.item_type).to_ascii_lowercase())
            .unwrap_or_default();
        let wanted_slots: &[&str] = match item_slot_cat.as_str() {
            "helmet" => &["helmet", "armour"],
            "body armour" => &["body armour", "armour"],
            "gloves" => &["gloves", "armour"],
            "boots" => &["boots", "armour"],
            "shield" | "buckler" => &["shield", "armour"],
            "focus" => &["focus", "caster"],
            "wand" | "staff" => &["caster", "weapon"],
            "sceptre" => &["sceptre", "caster", "weapon"],
            "bow" | "crossbow" | "one handed mace" | "two handed mace" | "quarterstaff" | "spear" | "flail"
            | "one handed sword" | "two handed sword" | "one handed axe" | "two handed axe" | "dagger" | "claw" => {
                &["weapon", "martial weapon"]
            }
            _ => &[],
        };

        let mut options: Vec<Value> = vec![json!({
            "name": "None",
            "label": Value::Null,
            "lines": [],
            "req": Value::Null,
            "type": Value::Null,
            "limit": Value::Null,
        })];
        let mut seen = std::collections::HashSet::<String>::new();
        for r in &self.pack.items().runes {
            let slot_str = self.pack.str(r.slot).to_ascii_lowercase();
            if !wanted_slots.is_empty() && !wanted_slots.iter().any(|w| slot_str == *w || slot_str.contains(w)) {
                continue;
            }
            let rname = self.pack.str(r.name);
            if !seen.insert(rname.to_string()) {
                continue;
            }
            let mod_lines: Vec<&str> = r.lines.iter().map(|&s| self.pack.str(s)).collect();
            let lbl = if mod_lines.is_empty() {
                Value::Null
            } else {
                Value::String(mod_lines.join("; "))
            };
            options.push(json!({
                "name": rname,
                "label": lbl,
                "lines": mod_lines,
                "req": if r.level_req > 0.0 { json!(r.level_req.round() as u32) } else { Value::Null },
                "type": self.pack.str(r.kind),
                "limit": r.limit.map(|v| v.round() as u32),
            }));
        }
        // Fallback if slot filter matched nothing: include all distinct runes
        if options.len() == 1 {
            for r in &self.pack.items().runes {
                let rname = self.pack.str(r.name);
                if !seen.insert(rname.to_string()) {
                    continue;
                }
                let mod_lines: Vec<&str> = r.lines.iter().map(|&s| self.pack.str(s)).collect();
                let lbl = if mod_lines.is_empty() {
                    Value::Null
                } else {
                    Value::String(mod_lines.join("; "))
                };
                options.push(json!({
                    "name": rname,
                    "label": lbl,
                    "lines": mod_lines,
                    "req": if r.level_req > 0.0 { json!(r.level_req.round() as u32) } else { Value::Null },
                    "type": self.pack.str(r.kind),
                    "limit": r.limit.map(|v| v.round() as u32),
                }));
            }
        }
        json!({ "socketCount": count, "runes": runes, "options": options })
    }
}
