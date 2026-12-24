//! Socket groups, gems and gem search.

use super::*;

impl Engine {
    fn gem_pob_color(&self, pack_gem: Option<&pob2_data::model::Gem>, pack_skill: Option<&pob2_data::model::Skill>) -> (&'static str, &'static str) {
        let color_num = pack_skill
            .and_then(|sk| sk.color.map(|c| c.round() as u32))
            .or_else(|| {
                pack_gem.map(|pg| {
                    if pg.req_str >= pg.req_dex && pg.req_str >= pg.req_int && pg.req_str > 0.0 {
                        1
                    } else if pg.req_dex >= pg.req_str && pg.req_dex >= pg.req_int && pg.req_dex > 0.0 {
                        2
                    } else if pg.req_int > 0.0 {
                        3
                    } else {
                        4
                    }
                })
            })
            .unwrap_or(4);
        match color_num {
            1 => ("^xE05050", "R"),
            2 => ("^x46B846", "G"),
            3 => ("^x5A96E8", "B"),
            _ => ("^7", "W"),
        }
    }

    pub(crate) fn m_get_skills(&self) -> Result<Value> {
        let mut socket_groups = Vec::new();
        for (gi, g) in self.doc.groups().iter().enumerate() {
            let group_index = (gi + 1) as u32;
            let mut gems = Vec::new();
            let mut skills = Vec::new();
            for (mi, gem) in g.gems.iter().enumerate() {
                let pack_gem = gem.resolved_gem.as_deref().and_then(|id| self.pack.gem(id));
                let pack_skill = pack_gem
                    .and_then(|pg| self.pack.skill(self.pack.str(pg.granted_effect_id)))
                    .or_else(|| gem.skill_id.as_deref().and_then(|sid| self.pack.skill(sid)));
                let (pob_color, socket_colour) = self.gem_pob_color(pack_gem, pack_skill);
                let max_level = pack_gem
                    .map(|pg| pg.natural_max_level.round().max(1.0) as u32)
                    .unwrap_or(if gem.support { 1 } else { 20 });
                gems.push(json!({
                    "index": mi + 1,
                    "nameSpec": gem.name_spec,
                    "name": gem.name_spec,
                    "gemId": gem.gem_id.clone().or_else(|| gem.resolved_gem.clone()),
                    "skillId": gem.skill_id,
                    "level": gem.level,
                    "maxLevel": max_level,
                    "quality": gem.quality,
                    "enabled": gem.enabled,
                    "support": gem.support,
                    "color": pob_color,
                    "socketColour": socket_colour,
                    "count": gem.count,
                    "countable": !gem.support,
                    "corrupted": gem.corrupted,
                    "corruptLevel": gem.corrupt_level.unwrap_or(0),
                    "corruptible": !gem.support,
                    "errMsg": Value::Null,
                    "granted": if matches!(g.origin, pob2_model::GroupOrigin::Item { .. }) { Some("Item") } else { None },
                }));
                if !gem.support {
                    let name_low = gem.name_spec.to_ascii_lowercase();
                    let is_spectre = name_low.contains("spectre")
                        || pack_skill.is_some_and(|sk| self.pack.str(sk.id).to_ascii_lowercase().contains("spectre"));
                    let is_beast = name_low.contains("tame beast") || name_low.contains("companion");
                    let minion_library: Option<&str> = if is_spectre {
                        Some("spectre")
                    } else if is_beast {
                        Some("beast")
                    } else {
                        None
                    };
                    let mut minions_list: Vec<Value> = Vec::new();
                    if is_spectre {
                        for sid in &self.doc.spectres {
                            let label = self
                                .pack
                                .monsters()
                                .spectres
                                .iter()
                                .find(|m| self.pack.str(m.id) == sid)
                                .map(|m| self.pack.str(m.name).to_string())
                                .unwrap_or_else(|| sid.rsplit('/').next().unwrap_or(sid).to_string());
                            minions_list.push(json!({ "id": sid, "name": label }));
                        }
                        if let Some(cur) = &gem.skill_minion {
                            if !self.doc.spectres.iter().any(|s| s == cur) {
                                let label = self
                                    .pack
                                    .monsters()
                                    .spectres
                                    .iter()
                                    .find(|m| self.pack.str(m.id) == cur)
                                    .map(|m| self.pack.str(m.name).to_string())
                                    .unwrap_or_else(|| cur.rsplit('/').next().unwrap_or(cur).to_string());
                                minions_list.push(json!({ "id": cur, "name": label }));
                            }
                        }
                    } else if let Some(sk) = pack_skill {
                        for &mid in &sk.minion_list {
                            let mid_str = self.pack.str(mid);
                            let label = self
                                .pack
                                .monsters()
                                .minions
                                .iter()
                                .find(|m| self.pack.str(m.id) == mid_str)
                                .map(|m| self.pack.str(m.name).to_string())
                                .unwrap_or_else(|| mid_str.to_string());
                            minions_list.push(json!({ "id": mid_str, "name": label }));
                        }
                    }
                    let mut sk_entry = json!({
                        "index": skills.len() + 1,
                        "name": gem.name_spec,
                        "minion": gem.skill_minion,
                    });
                    if let Some(lib) = minion_library {
                        sk_entry["minionLibrary"] = json!(lib);
                    }
                    if !minions_list.is_empty() {
                        sk_entry["minions"] = json!(minions_list);
                    }
                    skills.push(sk_entry);
                }
            }
            let display_label = if !g.label.is_empty() {
                g.label.clone()
            } else {
                g.gems
                    .iter()
                    .find(|x| !x.support)
                    .or_else(|| g.gems.first())
                    .map(|x| x.name_spec.clone())
                    .unwrap_or_else(|| format!("Group {group_index}"))
            };
            let granted_by = match &g.origin {
                pob2_model::GroupOrigin::Item { slot } => json!({
                    "kind": "item",
                    "item": g.source,
                    "node": Value::Null,
                    "slot": slot,
                    "source": g.source.clone().unwrap_or_else(|| slot.clone()),
                }),
                pob2_model::GroupOrigin::Gem => Value::Null,
            };
            socket_groups.push(json!({
                "index": group_index,
                "label": if g.label.is_empty() { Value::Null } else { Value::String(g.label.clone()) },
                "displayLabel": display_label,
                "enabled": g.enabled,
                "includeInFullDPS": g.include_in_full_dps,
                "slot": g.slot,
                "slotEnabled": true,
                "itemSockets": Value::Null,
                "imbued": Value::Null,
                "source": g.source,
                "groupCount": g.group_count,
                "grantedBy": granted_by,
                "mainActiveSkill": g.main_active_skill,
                "gems": gems,
                "skills": skills,
                "isMainSkill": group_index == self.doc.selection.main_socket_group,
            }));
        }

        let skill_sets: Vec<Value> = self
            .doc
            .skill_sets
            .iter()
            .map(|ss| {
                json!({
                    "id": ss.id,
                    "title": ss.title.clone().unwrap_or_else(|| "Default".into()),
                    "active": ss.id == self.doc.selection.active_skill_set,
                })
            })
            .collect();

        Ok(json!({
            "socketGroups": socket_groups,
            "mainSocketGroup": self.doc.selection.main_socket_group,
            "skillSets": skill_sets,
            "activeSkillSet": self.doc.selection.active_skill_set,
            "socketSlots": Value::Null,
        }))
    }

    pub(super) fn m_select_skill_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.skill_sets.iter().any(|s| s.id == id) && self.doc.selection.active_skill_set != id {
            self.push_undo()?;
            self.doc.selection.active_skill_set = id;
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    pub(super) fn m_create_skill_set(&mut self, params: &Value) -> Result<Value> {
        self.push_undo()?;
        let next_id = self.doc.skill_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Skill Set {next_id}"));
        self.doc.skill_sets.push(pob2_model::SkillSet {
            id: next_id,
            title: Some(title),
            groups: Vec::new(),
            xml_extra: Default::default(),
        });
        self.doc.selection.active_skill_set = next_id;
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_copy_skill_set(&mut self, params: &Value) -> Result<Value> {
        let src_id = params
            .get("id")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or(self.doc.selection.active_skill_set);
        let Some(src) = self.doc.skill_sets.iter().find(|s| s.id == src_id).cloned() else {
            return self.m_get_skills();
        };
        self.push_undo()?;
        let next_id = self.doc.skill_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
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
        self.doc.skill_sets.push(copy);
        self.doc.selection.active_skill_set = next_id;
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_rename_skill_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == id) {
                ss.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        self.m_get_skills()
    }

    pub(super) fn m_delete_skill_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.skill_sets.len() > 1 {
            if let Some(pos) = self.doc.skill_sets.iter().position(|s| s.id == id) {
                self.push_undo()?;
                self.doc.skill_sets.remove(pos);
                if self.doc.selection.active_skill_set == id {
                    self.doc.selection.active_skill_set = self.doc.skill_sets[0].id;
                }
                self.sync_doc_to_core()?;
            }
        }
        self.m_get_skills()
    }

    pub(super) fn m_set_main_skill(&mut self, params: &Value) -> Result<Value> {
        let idx = if let Some(i) = params.get("index").and_then(Value::as_u64) {
            i as u32
        } else if let Some(name) = params.get("skill").and_then(Value::as_str) {
            let needle = name.to_ascii_lowercase();
            self.doc
                .groups()
                .iter()
                .position(|g| {
                    g.label.to_ascii_lowercase().contains(&needle)
                        || g.gems.iter().any(|x| x.name_spec.to_ascii_lowercase().contains(&needle))
                })
                .map(|i| (i + 1) as u32)
                .unwrap_or(1)
        } else {
            1
        };
        self.doc.selection.main_socket_group = idx;
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_set_main_skill_options(&mut self, params: &Value) -> Result<Value> {
        let gidx = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(g) = ss.groups.get_mut(gidx.saturating_sub(1)) {
                if let Some(m) = params.get("mainActiveSkill").and_then(Value::as_u64) {
                    g.main_active_skill = m as u32;
                }
                if let Some(minion) = params.get("minionId").and_then(Value::as_str) {
                    if let Some(gem) = g.gems.iter_mut().find(|x| !x.support) {
                        gem.skill_minion = Some(minion.to_string());
                    }
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_set_socket_group(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.push_undo()?;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(g) = ss.groups.get_mut(idx.saturating_sub(1)) {
                if let Some(v) = params.get("enabled").and_then(Value::as_bool) {
                    g.enabled = v;
                }
                if let Some(v) = params.get("includeInFullDPS").and_then(Value::as_bool) {
                    g.include_in_full_dps = v;
                }
                if let Some(v) = params.get("label").and_then(Value::as_str) {
                    g.label = v.to_string();
                }
                if let Some(v) = params.get("mainActiveSkill").and_then(Value::as_u64) {
                    g.main_active_skill = v as u32;
                }
                if let Some(v) = params.get("groupCount").and_then(Value::as_u64) {
                    g.group_count = Some(v.max(1) as u32);
                }
                if let Some(v) = params.get("slot").and_then(Value::as_str) {
                    g.slot = if v.is_empty() { None } else { Some(v.to_string()) };
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_set_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mi = params.get("gemIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.push_undo()?;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(gem) = ss.groups.get_mut(gi.saturating_sub(1)).and_then(|g| g.gems.get_mut(mi.saturating_sub(1))) {
                if let Some(v) = params.get("level").and_then(Value::as_u64) {
                    gem.level = v as u32;
                }
                if let Some(v) = params.get("quality").and_then(Value::as_u64) {
                    gem.quality = v as u32;
                }
                if let Some(v) = params.get("enabled").and_then(Value::as_bool) {
                    gem.enabled = v;
                }
                if let Some(v) = params.get("count").and_then(Value::as_u64) {
                    gem.count = v.max(1) as u32;
                }
                if let Some(v) = params.get("corrupted").and_then(Value::as_bool) {
                    gem.corrupted = v;
                }
                if let Some(v) = params.get("corruptLevel").and_then(Value::as_i64) {
                    gem.corrupt_level = Some(v as i32);
                }
                if let Some(v) = params.get("enableGlobal1").and_then(Value::as_bool) {
                    gem.enable_global1 = v;
                }
                if let Some(v) = params.get("enableGlobal2").and_then(Value::as_bool) {
                    gem.enable_global2 = v;
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_move_socket_group(&mut self, params: &Value) -> Result<Value> {
        let from = params.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
        let to = params.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
        if from >= 1 && to >= 1 && from != to {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if from <= ss.groups.len() && to <= ss.groups.len() {
                    let item = ss.groups.remove(from - 1);
                    ss.groups.insert(to - 1, item);
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    pub(super) fn m_move_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let from = params.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
        let to = params.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
        if from >= 1 && to >= 1 && from != to {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if let Some(g) = ss.groups.get_mut(gi.saturating_sub(1)) {
                    if from <= g.gems.len() && to <= g.gems.len() {
                        let item = g.gems.remove(from - 1);
                        g.gems.insert(to - 1, item);
                    }
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    /// Map a UI Skills sort/optimize field (`FullDPS`, `CombinedDPS`, `TotalDot`, `TotalEHP`, …)
    /// to the exact `pob2-calc` `StatSelector` string for `group_index`.
    pub(super) fn skill_stat_selector(&self, field: &str, group_index: u32) -> String {
        let is_minion_group = self
            .doc
            .groups()
            .get(group_index.saturating_sub(1) as usize)
            .is_some_and(|g| {
                g.gems.iter().any(|x| {
                    if x.support {
                        return false;
                    }
                    let nl = x.name_spec.to_ascii_lowercase();
                    if nl.contains("spectre") || nl.contains("skeleton") || nl.contains("zombie") || nl.contains("minion") {
                        return true;
                    }
                    x.resolved_gem
                        .as_deref()
                        .and_then(|id| self.pack.gem(id))
                        .and_then(|pg| self.pack.skill(self.pack.str(pg.granted_effect_id)))
                        .is_some_and(|sk| !sk.minion_list.is_empty())
                })
            });
        match field {
            "FullDPS" => "FullDPS".into(),
            "CombinedDPS" | "AllDPS" => "AllDPS".into(),
            "TotalDot" | "TotalDotDPS" => {
                if is_minion_group {
                    "FullDotDPS".into()
                } else {
                    "TotalDotDPS".into()
                }
            }
            "TotalEHP" | "Life" | "EnergyShield" | "IL" | "FullDotDPS" => field.into(),
            "TotalDPS" | "AverageDamage" | "AverageHit" | "IgniteDPS" | "BleedDPS" | "TotalPoisonDPS" => {
                let key = if field == "AverageDamage" { "AverageHit" } else { field };
                if is_minion_group {
                    format!("Minion.{key}")
                } else {
                    key.into()
                }
            }
            other => other.into(),
        }
    }

    fn current_skills_sort_field(&self) -> String {
        self.skills_options
            .get("sortGemsByDPSField")
            .and_then(Value::as_str)
            .unwrap_or("FullDPS")
            .to_string()
    }

    fn ensure_support_dps(&mut self, group_index: u32, field: &str) -> Result<SupportDpsCache> {
        let cache_key = (self.rev, group_index, field.to_string());
        if let Some(cached) = self.support_dps_cache.get(&cache_key) {
            return Ok(cached.clone());
        }
        let selector = self.skill_stat_selector(field, group_index);
        let mut req = json!({
            "build": self.build_id,
            "kind": "support",
            "group": group_index,
            "main": group_index,
            "stat": selector,
            "stats": [selector],
            "limit": 2000,
            "scorecard": false,
            "fulldps": true,
        });
        if let Some(fd) = self.default_fulldps_param() {
            req["fulldps_groups"] = fd;
        }
        let res = self.core.call("upgrade", req);
        let mut base_dps = 0.0_f64;
        let mut scores = HashMap::new();
        let mut valid_names = std::collections::HashSet::new();
        // Already-socketed supports in this group are valid too
        if let Some(g) = self.doc.groups().get(group_index.saturating_sub(1) as usize) {
            for gem in &g.gems {
                if gem.support {
                    valid_names.insert(gem.name_spec.to_ascii_lowercase());
                }
            }
        }
        if let Ok(r) = res {
            if let Some(rows) = r.get("rows").and_then(Value::as_array) {
                for row in rows {
                    let name = row
                        .get("label")
                        .and_then(Value::as_str)
                        .or_else(|| row.get("id").and_then(Value::as_str))
                        .unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let low = name.to_ascii_lowercase();
                    valid_names.insert(low.clone());
                    if base_dps == 0.0 {
                        if let Some(b) = row.get("before").and_then(|o| o.get(&selector)).and_then(Value::as_f64) {
                            base_dps = b;
                        }
                    }
                    let delta = row
                        .get("delta")
                        .and_then(|o| o.get(&selector))
                        .and_then(Value::as_f64)
                        .or_else(|| row.get("value").and_then(Value::as_f64))
                        .unwrap_or(0.0);
                    let after = row
                        .get("after")
                        .and_then(|o| o.get(&selector))
                        .and_then(Value::as_f64)
                        .unwrap_or(base_dps + delta);
                    scores.insert(low, (after, delta));
                }
            }
        }
        let entry = SupportDpsCache { base_dps, scores, valid_names };
        self.support_dps_cache.insert(cache_key, entry.clone());
        Ok(entry)
    }

    pub(super) fn m_gem_dps_candidates(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as u32;
        let field = self.current_skills_sort_field();
        let cache = self.ensure_support_dps(gi, &field)?;
        let gem_ids: Vec<&str> = self
            .pack
            .skills()
            .gems
            .iter()
            .filter(|g| g.support && cache.valid_names.contains(&self.pack.str(g.name).to_ascii_lowercase()))
            .map(|g| self.pack.str(g.id))
            .collect();
        Ok(json!({
            "cached": true,
            "field": field,
            "baseDps": cache.base_dps,
            "scored": cache.scores.len(),
            "gemIds": gem_ids,
        }))
    }

    pub(super) fn m_gem_toggle_dps(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as u32;
        let field = self.current_skills_sort_field();
        let selector = self.skill_stat_selector(&field, gi);
        let fulldps_groups = self.default_fulldps_param();
        let summary = self.ensure_summary()?;
        let group_opt = self.doc.groups().get(gi.saturating_sub(1) as usize);
        let gem_count = group_opt.map(|g| g.gems.len()).unwrap_or(0);

        let mut query_stats = vec![
            selector.clone(),
            "FullDPS".to_string(),
            "FullDotDPS".to_string(),
            "AllDPS".to_string(),
            "IL".to_string(),
            "TotalEHP".to_string(),
        ];
        query_stats.sort();
        query_stats.dedup();

        let base = if selector == "FullDPS" {
            summary["player"].get("FullDPS").and_then(Value::as_f64).unwrap_or(0.0)
        } else if let Some(mk) = selector.strip_prefix("Minion.") {
            summary["minion"].get(mk).and_then(Value::as_f64).unwrap_or(0.0)
        } else {
            let p = summary["player"].get(&selector).and_then(Value::as_f64).unwrap_or(0.0);
            let m = summary["minion"].get(&selector).and_then(Value::as_f64).unwrap_or(0.0);
            if p > 0.0 { p } else { m }
        };

        let mut gems = Vec::new();
        for idx in 1..=gem_count {
            let enabled = self
                .doc
                .groups()
                .get(gi.saturating_sub(1) as usize)
                .and_then(|g| g.gems.get(idx - 1))
                .map(|g| g.enabled)
                .unwrap_or(false);
            let toggled = !enabled;
            let edit = json!({ "kind": "set_gem", "group": gi, "index": idx, "enabled": toggled });
            let mut wreq = json!({
                "build": self.build_id,
                "main": gi,
                "edits": [edit],
                "stats": query_stats,
                "fulldps": true,
                "scorecard": false,
            });
            if let Some(ref fd) = fulldps_groups {
                wreq["fulldps_groups"] = fd.clone();
            }
            let worth = self
                .core
                .call("whatif", wreq)
                .ok()
                .and_then(|r| {
                    let delta = r.get("delta")?;
                    let pick = |k: &str| delta.get(k).and_then(Value::as_f64).filter(|v| v.abs() > 1e-6);
                    let d = pick(&selector).or_else(|| {
                        if field == "CombinedDPS" {
                            let sum = delta.get("AllDPS").and_then(Value::as_f64).unwrap_or(0.0)
                                + delta.get("IL").and_then(Value::as_f64).unwrap_or(0.0);
                            (sum.abs() > 1e-6).then_some(sum)
                        } else if field == "TotalDot" || field == "TotalDotDPS" {
                            pick("FullDotDPS").or_else(|| pick("IL"))
                        } else {
                            None
                        }
                    });
                    d.map(|v| if enabled { -v } else { v })
                })
                .unwrap_or(0.0);
            gems.push(json!({ "index": idx, "worth": worth }));
        }
        Ok(json!({ "field": field, "base": base, "gems": gems, "rev": self.rev }))
    }

    pub(super) fn m_copy_socket_group(&self, params: &Value) -> Result<Value> {
        let gi = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mut lines = Vec::new();
        if let Some(g) = self.doc.groups().get(gi.saturating_sub(1)) {
            if !g.label.is_empty() {
                lines.push(format!("# {}", g.label));
            }
            for gem in &g.gems {
                lines.push(format!("{} {}/{}", gem.name_spec, gem.level, gem.quality));
            }
        }
        Ok(json!({ "text": lines.join("\n") }))
    }

    pub(super) fn m_paste_socket_group(&mut self, params: &Value) -> Result<Value> {
        let text = req_str(params, "text")?;
        let mut label = String::new();
        let mut gems = Vec::new();
        for raw_line in text.lines() {
            let l = raw_line.trim();
            if l.is_empty() {
                continue;
            }
            if let Some(lbl) = l.strip_prefix('#') {
                label = lbl.trim().to_string();
                continue;
            }
            let (name_part, level, quality) = if let Some((n, lq)) = l.rsplit_once(' ') {
                if let Some((lv, q)) = lq.split_once('/') {
                    if let (Ok(lv), Ok(q)) = (lv.parse::<u32>(), q.parse::<u32>()) {
                        (n.trim(), lv, q)
                    } else {
                        (l, 20, 0)
                    }
                } else {
                    (l, 20, 0)
                }
            } else {
                (l, 20, 0)
            };
            let pack_gem = self.pack.skills().gems.iter().find(|g| self.pack.str(g.name).eq_ignore_ascii_case(name_part));
            let support = pack_gem.map(|g| g.support).unwrap_or(false);
            gems.push(pob2_model::GemInstance {
                name_spec: pack_gem.map(|g| self.pack.str(g.name).to_string()).unwrap_or_else(|| name_part.to_string()),
                gem_id: pack_gem.map(|g| self.pack.str(g.id).to_string()),
                variant_id: pack_gem.map(|g| self.pack.str(g.variant_id).to_string()),
                skill_id: pack_gem.map(|g| self.pack.str(g.granted_effect_id).to_string()),
                resolved_gem: pack_gem.map(|g| self.pack.str(g.id).to_string()),
                res: pob2_model::Res::from_bool(pack_gem.is_some()),
                support,
                level: if support { 1 } else { level },
                quality,
                enabled: true,
                enable_global1: true,
                enable_global2: true,
                count: 1,
                corrupted: false,
                corrupt_level: None,
                skill_minion: None,
                minion_res: pob2_model::Res::Unchecked,
                reservation: None,
                xml_extra: BTreeMap::new(),
            });
        }
        if !gems.is_empty() {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                ss.groups.push(pob2_model::SocketGroup {
                    label,
                    enabled: true,
                    include_in_full_dps: false,
                    group_count: None,
                    slot: None,
                    source: None,
                    origin: pob2_model::GroupOrigin::Gem,
                    innate_slot: None,
                    set1: true,
                    set2: true,
                    main_active_skill: 1,
                    main_active_skill_calcs: 1,
                    gems,
                    xml_extra: BTreeMap::new(),
                });
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    pub(super) fn m_add_socket_group(&mut self, params: &Value) -> Result<Value> {
        let label = params.get("label").and_then(Value::as_str).unwrap_or("").to_string();
        self.push_undo()?;
        let new_idx = if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            ss.groups.push(pob2_model::SocketGroup {
                label,
                enabled: true,
                include_in_full_dps: false,
                group_count: None,
                slot: None,
                source: None,
                origin: pob2_model::GroupOrigin::Gem,
                innate_slot: None,
                set1: true,
                set2: true,
                main_active_skill: 1,
                main_active_skill_calcs: 1,
                gems: Vec::new(),
                xml_extra: BTreeMap::new(),
            });
            ss.groups.len()
        } else {
            1
        };
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "groupIndex": new_idx }))
    }

    pub(super) fn m_remove_socket_group(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if idx >= 1 {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if idx <= ss.groups.len() {
                    ss.groups.remove(idx - 1);
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    pub(super) fn m_add_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let gem_id = req_str(params, "gemId")?;
        let pack = self.pack.clone();
        let pack_gem = pack.gem(gem_id);
        let name_spec = pack_gem.map(|g| pack.str(g.name).to_string()).unwrap_or_else(|| gem_id.to_string());
        let support = pack_gem.map(|g| g.support).unwrap_or(false);
        let level = params.get("level").and_then(Value::as_u64).unwrap_or(if support { 1 } else { 20 }) as u32;
        let quality = params.get("quality").and_then(Value::as_u64).unwrap_or(0) as u32;
        let variant_id = pack_gem.map(|x| pack.str(x.variant_id).to_string());
        let skill_id = pack_gem.map(|x| pack.str(x.granted_effect_id).to_string());
        let resolved_gem = pack_gem.map(|x| pack.str(x.id).to_string());
        let found = pack_gem.is_some();
        self.push_undo()?;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(g) = ss.groups.get_mut(gi.saturating_sub(1)) {
                g.gems.push(pob2_model::GemInstance {
                    name_spec,
                    gem_id: Some(gem_id.to_string()),
                    variant_id,
                    skill_id,
                    resolved_gem,
                    res: pob2_model::Res::from_bool(found),
                    support,
                    level,
                    quality,
                    enabled: true,
                    enable_global1: true,
                    enable_global2: true,
                    count: 1,
                    corrupted: false,
                    corrupt_level: None,
                    skill_minion: None,
                    minion_res: pob2_model::Res::Unchecked,
                    reservation: None,
                    xml_extra: BTreeMap::new(),
                });
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(super) fn m_remove_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mi = params.get("gemIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
        if mi >= 1 {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if let Some(g) = ss.groups.get_mut(gi.saturating_sub(1)) {
                    if mi <= g.gems.len() {
                        g.gems.remove(mi - 1);
                    }
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    pub(super) fn m_gem_search(&mut self, params: &Value) -> Result<Value> {
        let q = params.get("query").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let group_index = params.get("groupIndex").and_then(Value::as_u64).map(|x| x as u32);
        let only_supports = params.get("onlySupports").and_then(Value::as_bool).unwrap_or(false);
        let sort_by_dps = params.get("sortByDps").and_then(Value::as_bool).unwrap_or(false);
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(80) as usize;

        let show_support_types = self
            .skills_options
            .get("showSupportGemTypes")
            .and_then(Value::as_str)
            .unwrap_or("ALL")
            .to_string();
        let show_legacy = self
            .skills_options
            .get("showLegacyGems")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sort_field = self.current_skills_sort_field();

        // Check if the target group already has an active skill (so support eligibility & DPS scoring apply).
        let group_has_active = group_index.is_some_and(|gi| {
            self.doc
                .groups()
                .get(gi.saturating_sub(1) as usize)
                .is_some_and(|g| g.gems.iter().any(|x| !x.support))
        });

        let dps_cache = if let Some(gi) = group_index {
            if group_has_active && (sort_by_dps || only_supports) {
                self.ensure_support_dps(gi, &sort_field).ok()
            } else {
                self.support_dps_cache
                    .get(&(self.rev, gi, sort_field.clone()))
                    .cloned()
            }
        } else {
            None
        };

        // Already-socketed gem names in this group so we don't suggest duplicates at the top.
        let already_socketed: std::collections::HashSet<String> = group_index
            .and_then(|gi| self.doc.groups().get(gi.saturating_sub(1) as usize))
            .map(|g| g.gems.iter().map(|x| x.name_spec.to_ascii_lowercase()).collect())
            .unwrap_or_default();

        let mut scored_rows: Vec<(u8, f64, String, Value)> = Vec::new();
        for g in &self.pack.skills().gems {
            if only_supports && !g.support {
                continue;
            }
            let name = self.pack.str(g.name);
            let pack_skill = self.pack.skill(self.pack.str(g.granted_effect_id));
            let legacy = pack_skill.is_some_and(|sk| sk.hidden)
                || g.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("legacy"));
            if legacy && !show_legacy {
                continue;
            }
            let gem_type = self.pack.opt_str(g.gem_type);
            let tags_str = self.pack.opt_str(g.tag_string).map(str::to_string).or_else(|| {
                if g.tags.is_empty() {
                    None
                } else {
                    Some(g.tags.iter().map(|&t| self.pack.str(t)).collect::<Vec<_>>().join(", "))
                }
            });
            let family = if g.gem_family.is_empty() {
                None
            } else {
                Some(g.gem_family.iter().map(|&f| self.pack.str(f)).collect::<Vec<_>>().join(", "))
            };
            let is_lineage = g.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("lineage"))
                || tags_str.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains("lineage"))
                || gem_type.is_some_and(|s| s.to_ascii_lowercase().contains("lineage"));
            if g.support {
                match show_support_types.as_str() {
                    "LINEAGE" if !is_lineage => continue,
                    "NORMAL" if is_lineage => continue,
                    _ => {}
                }
            }
            if !q.is_empty() {
                let hay_name = name.to_ascii_lowercase();
                let hay_tags = tags_str.as_deref().unwrap_or("").to_ascii_lowercase();
                let hay_fam = family.as_deref().unwrap_or("").to_ascii_lowercase();
                let hay_type = gem_type.unwrap_or("").to_ascii_lowercase();
                if !hay_name.contains(&q)
                    && !hay_tags.contains(&q)
                    && !hay_fam.contains(&q)
                    && !hay_type.contains(&q)
                {
                    continue;
                }
            }

            let name_low = name.to_ascii_lowercase();
            let valid = if g.support {
                if let Some(ref cache) = dps_cache {
                    cache.valid_names.contains(&name_low)
                } else {
                    true
                }
            } else {
                true
            };
            let (dps, dps_diff) = if g.support {
                dps_cache
                    .as_ref()
                    .and_then(|c| c.scores.get(&name_low).copied())
                    .map(|(after, delta)| (Some(after), Some(delta)))
                    .unwrap_or((None, None))
            } else {
                (None, None)
            };

            let (pob_color, _) = self.gem_pob_color(Some(g), pack_skill);
            let max_level = g.natural_max_level.round().max(1.0) as u32;
            let tier = (g.tier > 0.0).then_some(g.tier.round() as u32);
            let mut row = json!({
                "gemId": self.pack.str(g.id),
                "name": name,
                "support": g.support,
                "valid": valid,
                "color": pob_color,
                "tags": tags_str,
                "family": family,
                "gemType": gem_type,
                "maxLevel": max_level,
                "tier": tier,
                "legacy": legacy,
            });
            if let Some(d) = dps {
                row["dps"] = json!(d);
            }
            if let Some(dd) = dps_diff {
                row["dpsDiff"] = json!(dd);
            }

            // Sort bucket:
            // 0 = valid unsocketed support with DPS score (when sort_by_dps & group has active skill)
            // 1 = valid support / active gem
            // 2 = already socketed in group
            // 3 = incompatible support
            let bucket = if sort_by_dps && group_has_active {
                if !valid {
                    3
                } else if already_socketed.contains(&name_low) {
                    2
                } else if g.support && dps_diff.is_some() {
                    0
                } else {
                    1
                }
            } else if !valid {
                3
            } else if group_has_active && !g.support && q.is_empty() {
                // When adding to a group that already has an active skill, show supports first
                2
            } else {
                1
            };
            let sort_score = dps_diff.unwrap_or(f64::NEG_INFINITY);
            scored_rows.push((bucket, sort_score, name.to_string(), row));
        }

        scored_rows.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| {
                    if a.0 == 0 {
                        b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.2.cmp(&b.2))
        });

        let total = scored_rows.len();
        let truncated = total > limit;
        let rows: Vec<Value> = scored_rows.into_iter().take(limit).map(|(_, _, _, r)| r).collect();
        let base_dps = dps_cache.map(|c| json!(c.base_dps)).unwrap_or(Value::Null);
        Ok(json!({
            "gems": rows,
            "total": total,
            "truncated": truncated,
            "baseDps": base_dps,
            "field": sort_field,
        }))
    }

    pub(super) fn m_gem_names(&self) -> Value {
        let gems: Vec<Value> = self
            .pack
            .skills()
            .gems
            .iter()
            .map(|g| {
                json!({
                    "name": self.pack.str(g.name),
                    "gemId": self.pack.str(g.id),
                    "kind": if g.support { "support" } else { "skill" },
                })
            })
            .collect();
        json!({ "gems": gems })
    }

    pub(super) fn m_gem_tooltip(&mut self, params: &Value) -> Result<Value> {
        let group_index = params.get("groupIndex").and_then(Value::as_u64).map(|x| x as u32);
        let gem_index = params.get("gemIndex").and_then(Value::as_u64).map(|x| x as usize);
        let compare = params.get("compare").and_then(Value::as_bool).unwrap_or(false);

        let (name, gem_id_opt, skill_id_opt, level, quality, enabled_opt, is_socketed) =
            if let Some(gid) = params.get("gemId").and_then(Value::as_str) {
                let pg = self.pack.gem(gid);
                let nm = pg.map(|g| self.pack.str(g.name).to_string()).unwrap_or_else(|| gid.to_string());
                let sup = pg.map(|g| g.support).unwrap_or(false);
                let lvl = params
                    .get("level")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .unwrap_or(if sup { 1 } else { 20 });
                let qual = self
                    .skills_options
                    .get("defaultGemQuality")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                (
                    nm,
                    Some(gid.to_string()),
                    pg.map(|g| self.pack.str(g.granted_effect_id).to_string()),
                    lvl,
                    qual,
                    None,
                    false,
                )
            } else {
                let gi = group_index.unwrap_or(1) as usize;
                let mi = gem_index.unwrap_or(1);
                if let Some(gem) = self
                    .doc
                    .groups()
                    .get(gi.saturating_sub(1))
                    .and_then(|g| g.gems.get(mi.saturating_sub(1)))
                {
                    (
                        gem.name_spec.clone(),
                        gem.resolved_gem.clone().or_else(|| gem.gem_id.clone()),
                        gem.skill_id.clone(),
                        gem.level,
                        gem.quality,
                        Some(gem.enabled),
                        true,
                    )
                } else {
                    ("Gem".into(), None, None, 1, 0, None, false)
                }
            };

        let pack_gem = gem_id_opt.as_deref().and_then(|id| self.pack.gem(id));
        let pack_skill = pack_gem
            .and_then(|pg| self.pack.skill(self.pack.str(pg.granted_effect_id)))
            .or_else(|| skill_id_opt.as_deref().and_then(|sid| self.pack.skill(sid)));
        let (pob_color, _) = self.gem_pob_color(pack_gem, pack_skill);

        let mut lines: Vec<Value> = Vec::new();
        // Title block (before first sep: true)
        lines.push(json!({
            "size": 20,
            "text": format!("{pob_color}{name}"),
            "center": true,
            "sep": false,
            "font": "FONTIN SC",
        }));
        lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));

        // Tags & Kind
        if let Some(pg) = pack_gem {
            if let Some(ts) = self.pack.opt_str(pg.tag_string) {
                lines.push(json!({ "size": 14, "text": format!("^8{ts}"), "center": true, "sep": false, "font": "FONTIN" }));
            }
            let max_lvl = pg.natural_max_level.round().max(1.0) as u32;
            let tier_txt = if pg.tier > 0.0 { format!("  ·  Tier {}", pg.tier.round() as u32) } else { String::new() };
            lines.push(json!({
                "size": 14,
                "text": format!("^8Level: ^7{level} (Max {max_lvl})  ·  ^8Quality: ^7+{quality}%{tier_txt}"),
                "center": true,
                "sep": false,
                "font": "FONTIN",
            }));
            // Requirements
            let mut reqs = Vec::new();
            if pg.req_str > 0.0 {
                reqs.push(format!("^xE05050Str {:.0}", pg.req_str));
            }
            if pg.req_dex > 0.0 {
                reqs.push(format!("^x46B846Dex {:.0}", pg.req_dex));
            }
            if pg.req_int > 0.0 {
                reqs.push(format!("^x5A96E8Int {:.0}", pg.req_int));
            }
            if !reqs.is_empty() {
                lines.push(json!({
                    "size": 14,
                    "text": format!("^8Requirements: {}", reqs.join("^8, ")),
                    "center": true,
                    "sep": false,
                    "font": "FONTIN",
                }));
            }
        } else {
            lines.push(json!({
                "size": 14,
                "text": format!("^8Level: ^7{level}  ·  ^8Quality: ^7+{quality}%"),
                "center": true,
                "sep": false,
                "font": "FONTIN",
            }));
        }

        // Skill detail info (cast time, multipliers, description)
        if let Some(sk) = pack_skill {
            let sid = self.pack.str(sk.id);
            if let Some(ct) = sk.cast_time.filter(|&c| c > 0.0) {
                lines.push(json!({
                    "size": 14,
                    "text": format!("^8Cast Time: ^7{ct:.2} sec"),
                    "center": true,
                    "sep": false,
                    "font": "FONTIN",
                }));
            }
            if let Ok(Some(det)) = self.pack.skill_detail(sid) {
                let syms = self.pack.symbols();
                let det_json = det.to_json(syms);
                // Cost / Reservation / Mana multiplier from level row (levels can be an Array or Object in the pack)
                let lvl_row = match det_json.get("levels") {
                    Some(Value::Object(lvls)) => lvls.get(&level.to_string()).or_else(|| lvls.get("1")),
                    Some(Value::Array(arr)) => arr.get(level.saturating_sub(1) as usize).or_else(|| arr.first()),
                    _ => None,
                };
                if let Some(r) = lvl_row.and_then(Value::as_object) {
                    if let Some(mm) = r.get("manaMultiplier").and_then(Value::as_f64).filter(|&v| v.abs() > 1e-6) {
                        let pct = 100.0 + mm;
                        lines.push(json!({
                            "size": 14,
                            "text": format!("^8Cost & Reservation Multiplier: ^7{pct:.0}%"),
                            "center": true,
                            "sep": false,
                            "font": "FONTIN",
                        }));
                    }
                    if let Some(sp) = r.get("spiritReservationFlat").and_then(Value::as_f64).filter(|&v| v > 0.0) {
                        lines.push(json!({
                            "size": 14,
                            "text": format!("^8Spirit Reservation: ^xF5D076{sp:.0}"),
                            "center": true,
                            "sep": false,
                            "font": "FONTIN",
                        }));
                    }
                    if let Some(cd) = r.get("cooldown").and_then(Value::as_f64).filter(|&v| v > 0.0) {
                        lines.push(json!({
                            "size": 14,
                            "text": format!("^8Cooldown Time: ^7{cd:.2} sec"),
                            "center": true,
                            "sep": false,
                            "font": "FONTIN",
                        }));
                    }
                }
                if let Some(desc) = det_json.get("description").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));
                    lines.push(json!({
                        "size": 14,
                        "text": format!("^x1AA29B{desc}"),
                        "center": true,
                        "sep": false,
                        "font": "FONTIN",
                    }));
                }
                if let Some(stats) = det_json
                    .get("statSets")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(|ss| ss.get("statDescriptionScope").or_else(|| ss.get("label")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && *s != name)
                {
                    lines.push(json!({
                        "size": 13,
                        "text": format!("^8{stats}"),
                        "center": true,
                        "sep": false,
                        "font": Value::Null,
                    }));
                }
            }
        }

        // Live stat diff when hovering a socketed gem (`compare: true`) OR a candidate support gem in the picker
        if compare {
            if let Some(gi) = group_index {
                let fulldps_groups = self.default_fulldps_param();
                let edit_and_label: Option<(Value, String)> = if is_socketed {
                    let mi = gem_index.unwrap_or(1);
                    let enabled = enabled_opt.unwrap_or(true);
                    let lbl = if enabled { "Disabling this gem:" } else { "Enabling this gem:" };
                    Some((
                        json!({ "kind": "set_gem", "group": gi, "index": mi, "enabled": !enabled }),
                        lbl.to_string(),
                    ))
                } else if pack_gem.is_some_and(|pg| pg.support) {
                    Some((
                        json!({ "kind": "add_support", "group": gi, "gem": name }),
                        "Adding this support:".to_string(),
                    ))
                } else {
                    None
                };
                if let Some((edit, header_lbl)) = edit_and_label {
                    let mut wreq = json!({
                        "build": self.build_id,
                        "main": gi,
                        "edits": [edit],
                        "stats": ["FullDPS", "FullDotDPS", "AllDPS", "IL", "TotalEHP", "SpiritUnreserved", "ManaCost"],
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
                            lines.push(json!({
                                "size": 13,
                                "text": format!("^8{header_lbl}"),
                                "center": false,
                                "sep": false,
                                "font": Value::Null,
                            }));
                            lines.extend(diff_lines);
                        }
                    }
                }
            }
        }

        Ok(json!({
            "lines": lines,
            "header": "GEM",
            "runic": false,
            "uniqueGem": false,
        }))
    }
}
