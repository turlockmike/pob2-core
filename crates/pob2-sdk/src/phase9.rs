//! Phase 9 wire types and the transport-free handler of the `encyclopedia` method (CAP-11 §7.2;
//! docs/specs/README.md Phase 9): offline, patch-stamped PoE2 mechanics lookup over the embedded
//! [`pob2_encyclopedia`] catalog. No pack, no build, no I/O.
//!
//! The native server (`pob2-cli`), the one-shot `pob2 encyclopedia` command and the WASM engine
//! all answer through [`encyclopedia`], so their results are byte-identical by construction (only
//! the envelope's `ms` differs).
//!
//! Modes (exactly one of `query`, `topic`, `check_trap`; `status` / `category` alone list every
//! matching entry):
//! - `query`: ranked search (exact name > prefix > keyword > text, ties by id), `results`;
//! - `topic`: one entry by id, title or alias, `entry`; unknown topics are `not_found` with up
//!   to 5 `suggestions` in `error.data`;
//! - `check_trap`: anti-hallucination check of a term or statement, `traps` (empty = no PoE1
//!   rule, outdated claim or PoE1-only mechanic detected) and `ok`.

use crate::protocol::ErrorObject;
use crate::results::schema_tag;
use pob2_data::Diagnostic;
use pob2_encyclopedia::{Encyclopedia, EncyclopediaEntry, MatchKind, Status, TrapWarning};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Methods a Phase 9 server adds. Ungated (no feature) and pack-free.
pub const PHASE9_METHODS: [&str; 1] = ["encyclopedia"];

/// Default `limit` of a search.
pub const ENCYCLOPEDIA_DEFAULT_LIMIT: u32 = 20;

/// `encyclopedia` params (TS `EncyclopediaParams`). Unknown members are rejected (`bad_args`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EncyclopediaParams {
    /// Ranked search text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// One entry by id, title or alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// A term or free-text statement to check for PoE1 rules and known false claims.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_trap: Option<String>,
    /// Search filter: `live`, `redesigned`, `1.0` (`coming`), `poe1-only` (`poe1`), `unconfirmed`;
    /// case-insensitive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Search filter by category (case-insensitive), e.g. `Defence`, `Ailments`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Max search results (default 20, 0 = all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One ranked search result (TS `EncyclopediaHit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EncyclopediaHit {
    pub id: String,
    pub title: String,
    pub category: String,
    pub status: Status,
    pub patch: String,
    pub match_kind: MatchKind,
    pub summary: String,
    pub engine_stats: Vec<String>,
}

/// `encyclopedia` result (TS `EncyclopediaResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EncyclopediaResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    /// `search`, `topic` or `check_trap`.
    pub mode: String,
    /// Catalog patch (every answer is stamped with it).
    pub patch: String,
    /// Date the catalog was last verified (YYYY-MM-DD).
    pub verified: String,
    /// The search text / topic / checked text.
    pub query: String,
    /// `search`: ranked hits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<Vec<EncyclopediaHit>>,
    /// `search`: hits before `limit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u32>,
    /// `topic`: the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<EncyclopediaEntry>,
    /// `check_trap`: warnings, claim matches first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traps: Option<Vec<TrapWarning>>,
    /// `check_trap`: true when no trap was found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// Answer one `encyclopedia` request against the embedded catalog (deterministic, offline).
// @spec CAP-11#7.2, CAP-11#5
pub fn encyclopedia(p: &EncyclopediaParams) -> Result<EncyclopediaResult, ErrorObject> {
    let enc = Encyclopedia::builtin();
    let modes = [p.query.is_some(), p.topic.is_some(), p.check_trap.is_some()].iter().filter(|x| **x).count();
    if modes > 1 {
        return Err(ErrorObject::bad_args("encyclopedia takes one of query, topic or check_trap"));
    }
    let base = |mode: &str, query: &str| EncyclopediaResult {
        schema: schema_tag(),
        mode: mode.to_owned(),
        patch: enc.patch().to_owned(),
        verified: enc.verified().to_owned(),
        query: query.to_owned(),
        results: None,
        total: None,
        entry: None,
        traps: None,
        ok: None,
        diagnostics: Vec::new(),
    };
    if let Some(topic) = &p.topic {
        return match enc.lookup(topic) {
            Some(e) => Ok(EncyclopediaResult { entry: Some(e.clone()), ..base("topic", topic) }),
            None => {
                let suggestions: Vec<&str> = enc.search(topic, None, None, 5).iter().map(|h| h.id).collect();
                Err(ErrorObject::not_found(format!("no encyclopedia topic named {topic:?}")).with_data(json!({ "topic": topic, "suggestions": suggestions })))
            }
        };
    }
    if let Some(text) = &p.check_trap {
        if text.trim().is_empty() {
            return Err(ErrorObject::bad_args("check_trap needs a non-empty term or statement"));
        }
        let traps = enc.check_poe1_traps(text);
        return Ok(EncyclopediaResult { ok: Some(traps.is_empty()), traps: Some(traps), ..base("check_trap", text) });
    }
    let status = match p.status.as_deref() {
        Some(s) => Some(s.parse::<Status>().map_err(|e| ErrorObject::bad_args(e).with_data(json!({ "status": s })))?),
        None => None,
    };
    let query = p.query.clone().unwrap_or_default();
    if query.trim().is_empty() && status.is_none() && p.category.is_none() {
        return Err(ErrorObject::bad_args("encyclopedia needs query, topic, check_trap, status or category"));
    }
    let all = enc.search(&query, p.category.as_deref(), status, 0);
    let total = all.len() as u32;
    let limit = p.limit.unwrap_or(ENCYCLOPEDIA_DEFAULT_LIMIT) as usize;
    let results = all
        .into_iter()
        .take(if limit == 0 { usize::MAX } else { limit })
        .filter_map(|h| {
            let e = enc.lookup(h.id)?;
            Some(EncyclopediaHit {
                id: e.id.clone(),
                title: e.title.clone(),
                category: e.category.clone(),
                status: e.status,
                patch: e.patch.clone(),
                match_kind: h.match_kind,
                summary: e.summary.clone(),
                engine_stats: e.engine_stats.clone(),
            })
        })
        .collect();
    Ok(EncyclopediaResult { results: Some(results), total: Some(total), ..base("search", &query) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    // @spec CAP-11#7.2
    #[test]
    fn modes_and_errors() {
        let q = |v: serde_json::Value| encyclopedia(&serde_json::from_value(v).unwrap());
        let r = q(json!({ "query": "block", "limit": 2 })).unwrap();
        assert_eq!((r.mode.as_str(), r.patch.as_str()), ("search", "0.5.5"));
        let hits = r.results.unwrap();
        assert_eq!((hits.len(), hits[0].id.as_str(), hits[0].match_kind), (2, "block", MatchKind::Exact));
        assert!(r.total.unwrap() >= 2);

        let t = q(json!({ "topic": "Runic Ward" })).unwrap();
        assert_eq!(t.entry.unwrap().id, "runic-ward");
        let nf = q(json!({ "topic": "defle" })).unwrap_err();
        assert_eq!(nf.code, ErrorCode::NotFound);
        assert_eq!(nf.data.unwrap()["suggestions"][0], "deflect");

        let c = q(json!({ "check_trap": "Chaos bypasses ES" })).unwrap();
        assert_eq!(c.ok, Some(false));
        assert_eq!(c.traps.unwrap()[0].id, "chaos-vs-es");
        assert_eq!(q(json!({ "check_trap": "Deflect is live" })).unwrap().ok, Some(true));

        let poe1 = q(json!({ "status": "poe1-only", "limit": 0 })).unwrap();
        assert!(poe1.results.unwrap().iter().all(|h| h.status == Status::PoE1Only));
        assert_eq!(q(json!({ "status": "1.0" })).unwrap().results.unwrap().len(), 3);

        for bad in [json!({}), json!({ "query": "a", "topic": "b" }), json!({ "check_trap": " " }), json!({ "status": "nope" })] {
            assert_eq!(q(bad.clone()).unwrap_err().code, ErrorCode::BadArgs, "{bad}");
        }
        assert!(serde_json::from_value::<EncyclopediaParams>(json!({ "querry": "x" })).is_err(), "unknown members rejected");
    }
}
