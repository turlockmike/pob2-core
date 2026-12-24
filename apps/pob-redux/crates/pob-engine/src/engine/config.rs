//! Configuration options, loadouts, custom mods and the minion library.

use super::*;

impl Engine {
    pub(super) fn m_list_config_options(&self) -> Result<Value> {
        // Request ALL options (no `build` filter) so unchecking "Relevant only" shows every PoE2 config option!
        let res = self
            .core
            .call("config_schema", json!({}))
            .map_err(|e| Error::Other(format!("config_schema failed: {e:?}")))?;
        let options: Vec<Value> = res["options"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|o| {
                        let ty = o
                            .get("type")
                            .or_else(|| o.get("kind"))
                            .and_then(Value::as_str)
                            .unwrap_or("check");
                        let list = o.get("list").and_then(Value::as_array).map(|items| {
                            items
                                .iter()
                                .map(|it| {
                                    let val = it.get("val").cloned().unwrap_or(Value::Null);
                                    let label = it
                                        .get("label")
                                        .and_then(Value::as_str)
                                        .map(str::to_string)
                                        .unwrap_or_else(|| match &val {
                                            Value::String(s) => s.clone(),
                                            Value::Number(n) => n.to_string(),
                                            Value::Bool(b) => b.to_string(),
                                            _ => String::new(),
                                        });
                                    json!({ "val": val, "label": label })
                                })
                                .collect::<Vec<Value>>()
                        });
                        let mut obj = json!({
                            "var": o["var"],
                            "label": o.get("label").cloned().unwrap_or_else(|| o["var"].clone()),
                            "type": ty,
                            "section": o.get("section").cloned().unwrap_or_else(|| json!("General")),
                            "group": Value::Null,
                            "tooltip": o.get("tooltip").cloned().unwrap_or(Value::Null),
                            "defaultState": o.get("default").cloned().unwrap_or(Value::Null),
                            "defaultPlaceholderState": o.get("placeholder").cloned().unwrap_or(Value::Null),
                            "ifSkill": Value::Null,
                            "ifFlag": Value::Null,
                            "ifCond": Value::Null,
                            "ifMod": Value::Null,
                        });
                        if let Some(l) = list {
                            obj["list"] = json!(l);
                        }
                        obj
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({ "options": options }))
    }

    pub(super) fn m_config_visibility(&self) -> Result<Value> {
        // Call `config_schema` WITH `build` so `pob2-runtime` filters out options whose `ifSkill`
        // gate is inactive for the current build, and mark every active/ungated option visible!
        let res = self
            .core
            .call("config_schema", json!({ "build": self.build_id }))
            .map_err(|e| Error::Other(format!("config_schema visibility failed: {e:?}")))?;
        let mut vis = Map::new();
        if let Some(arr) = res["options"].as_array() {
            for o in arr {
                if let Some(var) = o.get("var").and_then(Value::as_str) {
                    vis.insert(var.to_string(), Value::Bool(true));
                }
            }
        }
        Ok(json!({ "visibility": Value::Object(vis), "rev": self.rev }))
    }

    pub(super) fn m_get_config(&self) -> Value {
        let mut cfg = Map::new();
        let mut ph = Map::new();
        if let Some(cset) = self.doc.active_config_set() {
            for (k, v) in &cset.inputs {
                cfg.insert(k.clone(), config_val_to_json(v));
            }
            for (k, v) in &cset.placeholders {
                ph.insert(k.clone(), config_val_to_json(v));
            }
        }
        let sets: Vec<Value> = self
            .doc
            .config
            .sets
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": s.title.clone().unwrap_or_else(|| "Default".into()),
                    "active": s.id == self.doc.selection.active_config_set,
                })
            })
            .collect();
        json!({
            "config": cfg,
            "placeholder": ph,
            "activeConfigSet": self.doc.selection.active_config_set,
            "sets": sets,
        })
    }

    pub(super) fn m_set_config(&mut self, params: &Value) -> Result<Value> {
        let var = req_str(params, "var")?.to_string();
        let val = params.get("value").cloned().unwrap_or(Value::Null);
        self.push_undo()?;
        if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
            match val {
                Value::Null => {
                    cset.inputs.remove(&var);
                }
                Value::Bool(b) => {
                    cset.inputs.insert(var, ConfigValue::Bool(b));
                }
                Value::Number(n) => {
                    if let Some(f) = n.as_f64() {
                        cset.inputs.insert(var, ConfigValue::Number(f));
                    }
                }
                Value::String(s) => {
                    cset.inputs.insert(var, ConfigValue::String(s));
                }
                _ => {}
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_config())
    }

    pub(super) fn m_select_config_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.config.sets.iter().any(|s| s.id == id) && self.doc.selection.active_config_set != id {
            self.push_undo()?;
            self.doc.selection.active_config_set = id;
            self.sync_doc_to_core()?;
        }
        Ok(self.m_get_config())
    }

    pub(super) fn m_create_config_set(&mut self, params: &Value) -> Result<Value> {
        self.push_undo()?;
        let next_id = self.doc.config.sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Config Set {next_id}"));
        self.doc.config.sets.push(pob2_model::ConfigSet {
            id: next_id,
            title: Some(title),
            inputs: Default::default(),
            placeholders: Default::default(),
            custom_mods: Vec::new(),
            unresolved_vars: Vec::new(),
            xml_extra: Default::default(),
        });
        self.doc.selection.active_config_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_get_config())
    }

    pub(super) fn m_copy_config_set(&mut self, params: &Value) -> Result<Value> {
        let src_id = params
            .get("id")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or(self.doc.selection.active_config_set);
        let Some(src) = self.doc.config.sets.iter().find(|s| s.id == src_id).cloned() else {
            return Ok(self.m_get_config());
        };
        self.push_undo()?;
        let next_id = self.doc.config.sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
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
        self.doc.config.sets.push(copy);
        self.doc.selection.active_config_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_get_config())
    }

    pub(super) fn m_rename_config_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == id) {
                cset.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_get_config())
    }

    pub(super) fn m_delete_config_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.config.sets.len() > 1 {
            if let Some(pos) = self.doc.config.sets.iter().position(|s| s.id == id) {
                self.push_undo()?;
                self.doc.config.sets.remove(pos);
                if self.doc.selection.active_config_set == id {
                    self.doc.selection.active_config_set = self.doc.config.sets[0].id;
                }
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_get_config())
    }

    fn sync_active_loadout_refs(&mut self) {
        if let Some(lo) = self.loadouts.iter_mut().find(|l| l.name == self.active_loadout) {
            lo.spec_idx = self.active_spec;
            lo.skill_set_id = self.doc.selection.active_skill_set;
            lo.item_set_id = self.doc.selection.active_item_set;
            lo.config_set_id = self.doc.selection.active_config_set;
        }
    }

    pub(super) fn m_get_loadouts(&self) -> Value {
        let names: Vec<String> = self.loadouts.iter().map(|l| l.name.clone()).collect();
        json!({ "loadouts": names, "active": self.active_loadout })
    }

    pub(super) fn m_select_loadout(&mut self, params: &Value) -> Result<Value> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        self.sync_active_spec_from_doc();
        self.sync_active_loadout_refs();
        if let Some(target) = self.loadouts.iter().find(|l| l.name == name).cloned() {
            if self.active_loadout != target.name {
                self.push_undo()?;
                let sp_idx = target.spec_idx.min(self.specs.len().saturating_sub(1));
                self.active_spec = sp_idx;
                if let Some(sp) = self.specs.get(sp_idx).cloned() {
                    self.doc.passives = sp;
                }
                self.doc.selection.active_spec = (sp_idx + 1) as u32;
                if self.doc.skill_sets.iter().any(|s| s.id == target.skill_set_id) {
                    self.doc.selection.active_skill_set = target.skill_set_id;
                }
                if self.doc.item_sets.iter().any(|s| s.id == target.item_set_id) {
                    self.doc.selection.active_item_set = target.item_set_id;
                }
                if self.doc.config.sets.iter().any(|s| s.id == target.config_set_id) {
                    self.doc.selection.active_config_set = target.config_set_id;
                }
                self.active_loadout = target.name;
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_get_loadouts())
    }

    pub(super) fn m_new_loadout(&mut self, params: &Value) -> Result<Value> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Loadout")
            .to_string();
        if self.loadouts.iter().any(|l| l.name == name) {
            return self.m_select_loadout(&json!({ "name": name }));
        }
        self.sync_active_spec_from_doc();
        self.sync_active_loadout_refs();
        let _ = self.m_create_spec(&json!({ "title": name }))?;
        let _ = self.m_create_skill_set(&json!({ "title": name }))?;
        let _ = self.m_create_item_set(&json!({ "title": name }))?;
        let _ = self.m_create_config_set(&json!({ "title": name }))?;
        self.loadouts.push(LoadoutEntry {
            name: name.clone(),
            spec_idx: self.active_spec,
            skill_set_id: self.doc.selection.active_skill_set,
            item_set_id: self.doc.selection.active_item_set,
            config_set_id: self.doc.selection.active_config_set,
        });
        self.active_loadout = name;
        Ok(self.m_get_loadouts())
    }

    pub(super) fn m_copy_loadout(&mut self, params: &Value) -> Result<Value> {
        let source = params.get("source").and_then(Value::as_str).unwrap_or(&self.active_loadout).to_string();
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{source} (Copy)"));
        self.sync_active_spec_from_doc();
        self.sync_active_loadout_refs();
        let src = self
            .loadouts
            .iter()
            .find(|l| l.name == source)
            .cloned()
            .unwrap_or(LoadoutEntry {
                name: source,
                spec_idx: self.active_spec,
                skill_set_id: self.doc.selection.active_skill_set,
                item_set_id: self.doc.selection.active_item_set,
                config_set_id: self.doc.selection.active_config_set,
            });
        let _ = self.m_copy_spec(&json!({ "index": src.spec_idx + 1, "title": name }))?;
        let _ = self.m_copy_skill_set(&json!({ "id": src.skill_set_id, "title": name }))?;
        let _ = self.m_copy_item_set(&json!({ "id": src.item_set_id, "title": name }))?;
        let _ = self.m_copy_config_set(&json!({ "id": src.config_set_id, "title": name }))?;
        self.loadouts.push(LoadoutEntry {
            name: name.clone(),
            spec_idx: self.active_spec,
            skill_set_id: self.doc.selection.active_skill_set,
            item_set_id: self.doc.selection.active_item_set,
            config_set_id: self.doc.selection.active_config_set,
        });
        self.active_loadout = name;
        Ok(self.m_get_loadouts())
    }

    pub(super) fn m_rename_loadout(&mut self, params: &Value) -> Value {
        let old = params.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let new = params.get("newName").and_then(Value::as_str).unwrap_or("").trim();
        if !old.is_empty() && !new.is_empty() {
            if let Some(lo) = self.loadouts.iter_mut().find(|l| l.name == old) {
                lo.name = new.to_string();
                if self.active_loadout == old {
                    self.active_loadout = new.to_string();
                }
            }
        }
        self.m_get_loadouts()
    }

    pub(super) fn m_delete_loadout(&mut self, params: &Value) -> Result<Value> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if self.loadouts.len() > 1 {
            if let Some(pos) = self.loadouts.iter().position(|l| l.name == name) {
                self.loadouts.remove(pos);
                if self.active_loadout == name {
                    let next = self.loadouts[0].name.clone();
                    return self.m_select_loadout(&json!({ "name": next }));
                }
            }
        }
        Ok(self.m_get_loadouts())
    }

    pub(super) fn m_get_custom_mods(&self) -> Value {
        let blocks: Vec<Value> = self
            .doc
            .active_config_set()
            .map(|cset| {
                cset.custom_mods
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        let lines: Vec<Value> = b
                            .text
                            .lines()
                            .map(|l| {
                                let status = if l.trim().is_empty() { "empty" } else { "ok" };
                                json!({ "text": l, "status": status })
                            })
                            .collect();
                        json!({
                            "index": i + 1,
                            "title": b.title,
                            "enabled": b.enabled,
                            "text": b.text,
                            "lines": lines,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({ "blocks": blocks })
    }

    pub(super) fn m_set_custom_mod_block(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.push_undo()?;
        if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
            if let Some(b) = cset.custom_mods.get_mut(idx.saturating_sub(1)) {
                if let Some(t) = params.get("title").and_then(Value::as_str) {
                    b.title = Some(t.to_string());
                }
                if let Some(en) = params.get("enabled").and_then(Value::as_bool) {
                    b.enabled = en;
                }
                if let Some(tx) = params.get("text").and_then(Value::as_str) {
                    b.text = tx.to_string();
                }
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_custom_mods())
    }

    pub(super) fn m_add_custom_mod_block(&mut self, params: &Value) -> Result<Value> {
        let title = params.get("title").and_then(Value::as_str).map(str::to_string);
        self.push_undo()?;
        if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
            cset.custom_mods.push(pob2_model::CustomModBlock { title, enabled: true, text: String::new() });
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_custom_mods())
    }

    pub(super) fn m_delete_custom_mod_block(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if idx >= 1 {
            self.push_undo()?;
            if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
                if idx <= cset.custom_mods.len() {
                    cset.custom_mods.remove(idx - 1);
                }
            }
            self.sync_doc_to_core()?;
        }
        Ok(self.m_get_custom_mods())
    }

    pub(super) fn m_minion_library(&self, params: &Value) -> Value {
        let kind = params.get("kind").and_then(Value::as_str).unwrap_or("spectre");
        let name_for = |id: &str| -> String {
            self.pack
                .monsters()
                .spectres
                .iter()
                .find(|m| self.pack.str(m.id) == id)
                .map(|m| self.pack.str(m.name).to_string())
                .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_string())
        };
        let owned: Vec<Value> = self
            .doc
            .spectres
            .iter()
            .map(|id| json!({ "id": id, "name": name_for(id), "category": "Spectre", "recommended": false }))
            .collect();
        let available: Vec<Value> = self
            .pack
            .monsters()
            .spectres
            .iter()
            .map(|m| {
                json!({
                    "id": self.pack.str(m.id),
                    "name": self.pack.str(m.name),
                    "category": "Spectre",
                    "recommended": false,
                })
            })
            .collect();
        json!({ "kind": kind, "owned": owned, "available": available, "categories": ["Spectre"], "hasBeasts": false })
    }

    pub(super) fn m_set_minion_library(&mut self, params: &Value) -> Result<Value> {
        let ids: Vec<String> = params
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        self.push_undo()?;
        self.doc.spectres = ids;
        self.sync_doc_to_core()?;
        Ok(self.m_minion_library(params))
    }
}

fn config_val_to_json(v: &ConfigValue) -> Value {
    match v {
        ConfigValue::Bool(b) => Value::Bool(*b),
        ConfigValue::Number(n) => json!(n),
        ConfigValue::String(s) => Value::String(s.clone()),
    }
}
