//! Full DPS comparisons, combos, optimisation and the encyclopedia.

use super::*;

impl Engine {
    /// Returns `None` when the build already has `includeInFullDPS` flags (so `pob2-runtime`
    /// selects `FullDpsSelection::Saved` automatically), or `Some("all")` when no group is
    /// flagged so FullDPS still aggregates all enabled skills.
    pub(crate) fn default_fulldps_param(&self) -> Option<Value> {
        if self.doc.groups().iter().any(|g| g.enabled && g.include_in_full_dps) {
            None
        } else {
            Some(json!("all"))
        }
    }

    pub(super) fn m_pob2_realism(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        self.core
            .call("realism", Value::Object(req))
            .map_err(|e| Error::Other(format!("realism failed: {e:?}")))
    }

    pub(super) fn m_pob2_combo(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        if !req.contains_key("fulldps_groups") {
            if let Some(fd) = self.default_fulldps_param() {
                req.insert("fulldps_groups".into(), fd);
            }
        }
        self.core
            .call("combo", Value::Object(req))
            .map_err(|e| Error::Other(format!("combo failed: {e:?}")))
    }

    pub(super) fn m_pob2_optimize(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        let kind = req.get("kind").and_then(Value::as_str).unwrap_or("links").to_string();
        if kind == "links" {
            let group = req
                .get("group")
                .and_then(Value::as_u64)
                .map(|g| g as u32)
                .unwrap_or(self.doc.selection.main_socket_group);
            if let Some(raw_stat) = req.get("stat").and_then(Value::as_str).map(str::to_string) {
                let norm = self.skill_stat_selector(&raw_stat, group);
                req.insert("stat".into(), json!(norm));
            }
        }
        if !req.contains_key("fulldps_groups") {
            if let Some(fd) = self.default_fulldps_param() {
                req.insert("fulldps_groups".into(), fd);
            }
        }
        self.core
            .call("optimize", Value::Object(req))
            .map_err(|e| Error::Other(format!("optimize failed: {e:?}")))
    }

    pub(super) fn m_pob2_apply_edits(&mut self, params: &Value) -> Result<Value> {
        let edits = params
            .get("edits")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if edits.is_empty() {
            return self.m_get_build();
        }
        self.push_undo()?;
        let opened = self
            .core
            .call("session_open", json!({ "build": self.build_id }))
            .map_err(|e| Error::Other(format!("session_open failed: {e:?}")))?;
        let session = opened["session"].as_str().unwrap_or("").to_string();
        let rev = opened["revision"].as_u64().unwrap_or(0);
        let _ = self
            .core
            .call("session_apply", json!({ "session": session, "base_revision": rev, "edits": edits }))
            .map_err(|e| Error::Other(format!("session_apply failed: {e:?}")))?;
        let _ = self
            .core
            .call("session_commit", json!({ "session": session }))
            .map_err(|e| Error::Other(format!("session_commit failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        self.m_get_build()
    }

    pub(super) fn m_pob2_encyclopedia(&self, params: &Value) -> Result<Value> {
        let req = params.as_object().cloned().unwrap_or_default();
        let has_filter = ["query", "topic", "check_trap", "status", "category"].iter().any(|k| {
            req.get(*k)
                .and_then(Value::as_str)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        });
        if !has_filter {
            let enc = pob2_encyclopedia::Encyclopedia::builtin();
            let limit = req.get("limit").and_then(Value::as_u64).unwrap_or(40) as usize;
            let entries = enc.entries();
            let total = entries.len();
            let results: Vec<Value> = entries
                .iter()
                .take(limit)
                .filter_map(|e| serde_json::to_value(e).ok())
                .collect();
            return Ok(json!({
                "patch": enc.patch(),
                "total": total,
                "results": results,
            }));
        }
        self.core
            .call("encyclopedia", Value::Object(req))
            .map_err(|e| Error::Other(format!("encyclopedia failed: {e:?}")))
    }
}
