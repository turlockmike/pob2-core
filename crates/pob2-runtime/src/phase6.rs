//! Phase 6 engine methods (CAP-11 §5.3 / §7.2 / §8, CAP-09 §4 / §5): `whatif`, `hover_delta`,
//! `search`, `subscribe` and the `snapshot_changed` payloads of mutations.
//!
//! Part 2 adds the CAP-09 §7 – §9 sweeps over the same cached snapshot: `nodepower` (Node Power,
//! or the Power Report with `path: true`), `heatmap` (Node Power + the engine's nearest-rank
//! [`HeatmapScale`]) and `upgrade` (anoint / support / item / rune / config). Sweeps poll the
//! request's [`CancelToken`] flag, run on `threads` (default: the server's `--workers`) and, with
//! `stream: true` on a streaming transport, emit `progress {id, done, total}` notifications.
//!
//! What-if queries evaluate a CAP-09 overlay over an immutable [`BaseSnapshot`]. Snapshots are
//! built lazily and cached twice: on the build / session revision itself
//! ([`crate::sessions::SnapCache`] keyed by [`SnapKey`]: Snapshot id, main group, Full DPS
//! selection, config and weapon set) and in a small engine-wide LRU, so repeated `hover_delta`
//! calls on one build never rebuild it. Neither the snapshot nor the BuildDoc is ever mutated.

use crate::calc;
use crate::engine::{BuildRef, Engine, Target};
use crate::server::{CallCtx, CancelToken, Sink};
use crate::sessions::{self, SnapKey};
use pob2_calc::overlay::{self, OverlayEdit, StatSelector, WhatifOptions, DEFAULT_STATS};
use pob2_calc::sweep::{self as csweep, SweepControl};
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::{BuildOptions, FullDpsSelection, Phase2Options};
use pob2_data::Diagnostic;
use pob2_sdk::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

/// Engine-wide snapshot LRU capacity (stateless / one-shot `whatif` and `hover_delta`).
pub const ENGINE_SNAP_CAP: usize = 4;

/// Default selectors that need a Full DPS snapshot (dropped from the defaults without one).
const FULLDPS_STATS: [&str; 2] = ["FullDPS", "IL"];

/// Query members of `whatif` / `hover_delta` that select the base snapshot (TS index-signature
/// members: `main`, `preset`, `config`, `weapon_set`, `fulldps_groups`) plus `scorecard`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BaseQuery {
    #[serde(default)]
    main: Option<Value>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    weapon_set: Option<u8>,
    #[serde(default, rename = "rulesVersion")]
    rules_version: Option<String>,
    /// Full DPS groups of the base snapshot (`[4, 8]` | `"all"` | `"none"`; default the
    /// BuildDoc's flags).
    #[serde(default)]
    fulldps_groups: Option<Value>,
    /// `hover_delta` only (`whatif` has a typed `fulldps`).
    #[serde(default)]
    fulldps: Option<bool>,
    /// Attach the 5-Dimension Scorecard (default `true`).
    #[serde(default)]
    scorecard: Option<bool>,
}

impl BaseQuery {
    fn parse(other: &BTreeMap<String, Value>) -> Result<BaseQuery, ErrorObject> {
        let v = Value::Object(other.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        serde_json::from_value(v).map_err(|e| ErrorObject::bad_args(format!("invalid params: {e}")))
    }

    fn summary_params(&self) -> SummaryParams {
        SummaryParams { main: self.main.clone(), preset: self.preset.clone(), config: self.config.clone(), weapon_set: self.weapon_set, rules_version: self.rules_version.clone(), fulldps: self.fulldps_groups.clone(), ..Default::default() }
    }
}

/// CAP-09 overlay / selector failures as RPC errors (`data.diagnostic` carries the code).
fn overlay_error(d: Diagnostic) -> ErrorObject {
    let code = match d.code.as_str() {
        "sweep.unknown_node" | "overlay.unknown_item" => ErrorCode::NotFound,
        _ => ErrorCode::BadArgs,
    };
    ErrorObject::new(code, d.message.clone()).with_data(json!({ "diagnostic": d }))
}

fn sdk_scorecard(s: &pob2_calc::Scorecard) -> Scorecard {
    Scorecard {
        dimensions: s
            .dimensions
            .iter()
            .map(|e| ScorecardEntry {
                dimension: e.dimension.clone(),
                label: e.label.clone(),
                metrics: e.metrics.iter().map(|m| ScorecardMetric { stat: m.stat.clone(), label: m.label.clone(), before: m.before, after: m.after, delta: m.delta, pct: m.pct, weakest: m.weakest }).collect(),
                verdict: e.verdict.clone(),
            })
            .collect(),
    }
}

fn sdk_red_flag(f: &pob2_calc::RedFlag) -> RedFlag {
    RedFlag { code: f.code.clone(), severity: f.severity, message: f.message.clone(), subject: f.subject.clone(), stat: f.stat.clone(), value: f.value, limit: f.limit }
}

/// The wire node ids of node indices of `eff`.
fn hashes(eff: &pob2_tree::EffectiveTree, idx: &[u32]) -> Vec<u32> {
    idx.iter().map(|&i| eff.ctx.graph.hash(i)).collect()
}

/// One evaluated overlay: the CAP-09 result plus the stat names asked for.
struct Evaluated {
    result: overlay::WhatifResult,
    stats: Vec<String>,
}

impl Engine {
    /// Number of [`BaseSnapshot`]s this engine has built (cache misses).
    pub fn snapshot_builds(&self) -> u64 {
        self.snap_builds.load(Ordering::SeqCst)
    }

    /// The cached (or freshly built) base snapshot of `b` under `q`; `fulldps = false` builds it
    /// without Full DPS.
    fn base_snapshot(&self, b: &BuildRef, q: &BaseQuery, fulldps: bool) -> Result<Arc<BaseSnapshot>, ErrorObject> {
        if let Some(ws) = q.weapon_set.filter(|w| !(1..=2).contains(w)) {
            return Err(ErrorObject::bad_args(format!("weapon_set must be 1 or 2, got {ws}")));
        }
        let sp = q.summary_params();
        let overrides = calc::summary_overrides(&sp)?;
        let rules = calc::summary_rules(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let sel = match fulldps {
            false => FullDpsSelection::None,
            true => calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(FullDpsSelection::Saved),
        };
        let key = SnapKey {
            snapshot_id: b.identity.snapshot_id.clone().unwrap_or_default(),
            main,
            fulldps: format!("{sel:?}"),
            config: serde_json::to_string(&(&sp.preset, &sp.config)).unwrap_or_default(),
            weapon_set: q.weapon_set,
            rules: rules.map_or("auto", |r| r.as_str()).to_owned(),
        };
        if let Some(s) = b.snaps.get(&key) {
            return Ok(s);
        }
        if let Some(s) = self.snap_lru.get(&key) {
            return Ok(b.snaps.insert(key, s));
        }
        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = c.parser_for(&b.doc.tree_version, rules);
        let opts = Phase2Options { build: BuildOptions { weapon_set: q.weapon_set, overrides, perform: pob2_calc::PerformOptions { rules, ..Default::default() }, ..Default::default() }, main_socket_group: Some(main), main_active_skill: None };
        let snap = BaseSnapshot::build(&self.pack, &c.game, parser, &td, &cat, &b.doc, &opts, sel);
        self.snap_builds.fetch_add(1, Ordering::SeqCst);
        let snap = self.snap_lru.insert(key.clone(), snap);
        Ok(b.snaps.insert(key, snap))
    }

    /// Evaluate the overlay `edits` on `b` (cancellable before and after the evaluation).
    #[allow(clippy::too_many_arguments)]
    fn evaluate_overlay(&self, b: &BuildRef, q: &BaseQuery, edits: &[Edit], stats: Option<&Vec<String>>, fulldps: bool, token: &CancelToken, method: &str) -> Result<Evaluated, ErrorObject> {
        let snap = self.base_snapshot(b, q, fulldps)?;
        token.check(method)?;
        let overlay_edits = sessions::overlay_edits(&b.doc, &self.pack, edits)?;
        let c = self.calc()?;
        let rules = calc::summary_rules(&q.summary_params())?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser: c.parser_for(&b.doc.tree_version, rules), tree: &td, cat: &cat };
        let stats: Vec<String> = match stats {
            Some(s) if !s.is_empty() => s.clone(),
            // Without Full DPS the default selectors skip the Full DPS ones (an explicit selector
            // still gets CAP-09's `sweep.stat_needs_fulldps`).
            _ => DEFAULT_STATS.iter().filter(|s| fulldps || !FULLDPS_STATS.contains(*s)).map(|s| (*s).to_owned()).collect(),
        };
        // Full DPS selectors on a snapshot without Full DPS fall through to CAP-09's
        // `sweep.stat_needs_fulldps` error.
        let opts = WhatifOptions { stats: stats.clone(), fulldps, ehp: None, scorecard: q.scorecard.unwrap_or(true), debug_verify: false };
        let result = overlay::whatif(&eng, &snap, &overlay_edits, &opts).map_err(overlay_error)?;
        token.check(method)?;
        Ok(Evaluated { result, stats })
    }

    /// CAP-09 DeltaResult of one evaluation.
    fn delta_result(&self, b: &BuildRef, e: Evaluated, edits: Vec<Edit>) -> DeltaResult {
        let r = e.result;
        DeltaResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity: b.identity(),
            stats: Some(e.stats),
            before: Some(r.before),
            after: Some(r.after),
            delta: r.delta,
            pct: r.pct,
            scorecard: r.scorecard.as_ref().map(sdk_scorecard),
            red_flags: Some(r.red_flags.iter().map(sdk_red_flag).collect()),
            edits: Some(edits),
            diagnostics: r.diagnostics,
        }
    }

    /// `whatif`: a CAP-09 Edit overlay (or v0 `add` / `remove`) on the committed build or a
    /// session revision.
    pub fn whatif(&self, p: &WhatifParams, token: &CancelToken) -> Result<DeltaResult, ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let edits: Vec<Edit> = match &p.edits {
            Some(e) => e.clone(),
            None => {
                let mut v = Vec::new();
                if let Some(ids) = p.add.as_ref().filter(|a| !a.is_empty()) {
                    v.push(Edit::AddNodes { ids: ids.clone(), mode: None });
                }
                if let Some(ids) = p.remove.as_ref().filter(|a| !a.is_empty()) {
                    v.push(Edit::RemoveNodes { ids: ids.clone() });
                }
                v
            }
        };
        if edits.is_empty() {
            return Err(ErrorObject::bad_args("whatif needs edits (or add / remove)"));
        }
        let q = BaseQuery::parse(&p.other)?;
        let e = self.evaluate_overlay(&b, &q, &edits, p.stats.as_ref(), p.fulldps.unwrap_or(true), token, "whatif")?;
        Ok(self.delta_result(&b, e, edits))
    }

    /// `hover_delta`: an unallocated node evaluates its shortest path (`add`), an allocated one
    /// itself plus its orphans (`remove`), an Edit list the swap (`edits`).
    pub fn hover_delta(&self, p: &HoverDeltaParams, token: &CancelToken) -> Result<HoverDeltaResult, ErrorObject> {
        let mode = p.mode.unwrap_or(0);
        if mode > 2 {
            return Err(ErrorObject::bad_args(format!("hover_delta: mode must be 0, 1 or 2, got {mode}")));
        }
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let fulldps = q.fulldps.unwrap_or(true);
        let (node, action, path, path_cost, orphans, edits) = match (&p.node, &p.edits) {
            (_, Some(e)) => {
                if e.is_empty() {
                    return Err(ErrorObject::bad_args("hover_delta: edits is empty"));
                }
                (None, "edits", Vec::new(), None, Vec::new(), e.clone())
            }
            (Some(n), None) => {
                let (hash, _) = sessions::node_of(&self.pack, &b.doc, n, true)?;
                let snap = self.base_snapshot(&b, &q, fulldps)?;
                let eff = &snap.sets[usize::from(snap.weapon_set.clamp(1, 2) - 1)].effective;
                let idx = eff.ctx.graph.index(hash).ok_or_else(|| ErrorObject::not_found(format!("node {hash} is not in tree {}", b.doc.tree_version)))?;
                if eff.is_allocated(idx) {
                    let orphans: Vec<u32> = hashes(eff, eff.orphans_if_removed(idx)).into_iter().filter(|h| *h != hash).collect();
                    let ids = std::iter::once(hash).chain(orphans.iter().copied()).map(NodeRef::Id).collect();
                    (Some(hash), "remove", vec![hash], Some(1 + orphans.len() as u32), orphans, vec![Edit::RemoveNodes { ids }])
                } else if eff.is_active(idx) {
                    let msg = format!("node {hash} is granted or a class start, not user-allocated");
                    return Err(ErrorObject::bad_args(msg.clone()).with_data(json!({ "diagnostic": Diagnostic::error("tree.not_removable", "CAP-04", hash.to_string(), msg) })));
                } else {
                    let np = eff.path_to(idx, mode).filter(|np| !np.nodes.is_empty()).ok_or_else(|| {
                        let msg = format!("node {hash} is unreachable");
                        ErrorObject::bad_args(msg.clone()).with_data(json!({ "node": hash, "diagnostic": Diagnostic::error("tree.unreachable", "CAP-04", hash.to_string(), msg) }))
                    })?;
                    let path = hashes(eff, &np.nodes);
                    let ids = path.iter().copied().map(NodeRef::Id).collect();
                    (Some(hash), "add", path.clone(), Some(path.len() as u32), Vec::new(), vec![Edit::AddNodes { ids, mode: Some(mode) }])
                }
            }
            (None, None) => return Err(ErrorObject::bad_args("hover_delta needs node or edits")),
        };
        let e = self.evaluate_overlay(&b, &q, &edits, p.stats.as_ref(), fulldps, token, "hover_delta")?;
        Ok(HoverDeltaResult { node, action: Some(action.to_owned()), path, path_cost, orphans: Some(orphans), delta: self.delta_result(&b, e, edits) })
    }

    /// `search` over the pack (CAP-11 §8); node hits carry `alloc` / `dist` when `build` (or
    /// `session`) names a build.
    pub fn search(&self, p: &SearchParams) -> Result<SearchResult, ErrorObject> {
        let query = p.query.clone().unwrap_or_default();
        if query.trim().is_empty() {
            return Err(ErrorObject::bad_args("search needs query"));
        }
        let domains = crate::search::domains(p.domain.as_deref())?;
        let limit = p.limit.unwrap_or(crate::search::DEFAULT_LIMIT) as usize;
        let t: Target = serde_json::from_value(Value::Object(p.other.iter().map(|(k, v)| (k.clone(), v.clone())).collect())).unwrap_or_default();
        let annotated = p.build.is_some() || t.session.is_some();
        let tree = if annotated && domains.contains(&"nodes") {
            let b = self.target(p.build.as_deref(), &t)?;
            Some((self.effective_tree(&b)?, b.doc.tree_version.clone()))
        } else {
            None
        };
        let annot = |hash: u32| -> Option<(bool, Option<u32>)> {
            let (eff, _) = tree.as_ref()?;
            let i = eff.ctx.graph.index(hash)?;
            Some((eff.is_allocated(i), eff.path_dist(i).map(u32::from)))
        };
        let version = tree.as_ref().map(|(_, v)| v.as_str());
        let results = crate::search::search(&self.pack, &query, &domains, version, limit, tree.as_ref().map(|_| &annot as crate::search::NodeAnnot<'_>));
        let enc = pob2_encyclopedia::Encyclopedia::builtin();
        let exact_lookup = enc.lookup(&query).is_some();
        let poe1_traps: Vec<pob2_encyclopedia::TrapWarning> = enc
            .check_poe1_traps(&query)
            .into_iter()
            .filter(|w| {
                w.status == pob2_encyclopedia::Status::PoE1Only
                    || w.matched == pob2_encyclopedia::TrapMatch::Claim
                    || exact_lookup
            })
            .collect();
        let warning = if !poe1_traps.is_empty()
            && (results.is_empty() || poe1_traps.iter().any(|w| w.status == pob2_encyclopedia::Status::PoE1Only))
        {
            Some(poe1_traps.iter().map(|w| w.message.as_str()).collect::<Vec<_>>().join(" | "))
        } else {
            None
        };
        Ok(SearchResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            query,
            domain: Some(p.domain.clone().unwrap_or_else(|| "nodes".to_owned())),
            results,
            poe1_traps,
            warning,
            diagnostics: Vec::new(),
        })
    }

    /// `subscribe`: register this streaming connection for `snapshot_changed` of a build, a
    /// session or everything (`"*"` / no target); `unsupported` without a streaming transport.
    pub fn subscribe(&self, p: &SubscribeParams, ctx: &CallCtx) -> Result<SubscribeResult, ErrorObject> {
        let (Some(conn), Some(sink)) = (ctx.conn, ctx.sink.clone()) else {
            return Err(ErrorObject::new(ErrorCode::Unsupported, "subscribe needs a streaming transport (WebSocket)").with_data(json!({ "method": "subscribe" })));
        };
        if let Some(b) = p.build.as_deref().filter(|b| *b != "*") {
            self.build_ref(Some(b))?;
        }
        if let Some(s) = p.session.as_deref().filter(|s| *s != "*") {
            self.state.read().unwrap_or_else(|e| e.into_inner()).sessions.get(s)?;
        }
        if let Some(bad) = p.events.iter().flatten().find(|e| *e != "snapshot_changed") {
            return Err(ErrorObject::bad_args(format!("subscribe: unknown event {bad:?} (supported: snapshot_changed)")));
        }
        self.hub.subscribe(conn, p.build.clone(), p.session.clone(), sink);
        Ok(SubscribeResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            subscribed: Some(true),
            build_id: p.build.clone(),
            session: p.session.clone(),
            events: Some(vec!["snapshot_changed".to_owned()]),
            diagnostics: Vec::new(),
        })
    }

    /// Queue `snapshot_changed {build_id, snapshot_id, cause, session?, revision?, build_hash}`
    /// on `ctx` when anyone listens (`build_hash` = SHA-1 of the revision's PoB2 XML export).
    pub(crate) fn announce(&self, ctx: &CallCtx, cause: &str, build_id: &str, session: Option<&str>) {
        if !self.hub.has_subscribers(build_id, session) {
            return;
        }
        let Ok(b) = self.target(Some(build_id), &Target { session: session.map(str::to_owned), revision: None }) else { return };
        use sha1::{Digest, Sha1};
        let hash: String = Sha1::digest(pob2_model::export_xml(&b.doc).as_bytes()).iter().map(|x| format!("{x:02x}")).collect();
        let mut v = json!({ "build_id": build_id, "snapshot_id": b.identity.snapshot_id, "cause": cause, "build_hash": hash });
        if let Some(s) = session {
            v["session"] = json!(s);
            v["revision"] = json!(b.identity.revision);
        }
        ctx.notify(v);
    }
}


// ---- Sweeps (CAP-09 §7 – §9) ------------------------------------------------------------------

/// Number of `progress` notifications a sweep emits at most (plus the final `done = total`).
const PROGRESS_STEPS: usize = 64;

/// Extra sweep members of `nodepower` / `heatmap` / `upgrade` carried on the TS index signature:
/// `threads` (worker count, default the server's `--workers`) and the base-snapshot selectors of
/// [`BaseQuery`].
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SweepExtra {
    #[serde(default)]
    threads: Option<u32>,
    /// `upgrade`: anoint ids (default: the whole instill pool).
    #[serde(default)]
    ids: Option<Vec<NodeRef>>,
    /// `upgrade kind: anoint`: evenly spaced sample of the pool.
    #[serde(default)]
    sample: Option<u32>,
    /// `upgrade kind: config`: the config var (default `enemyIsBoss`) and its values.
    #[serde(default)]
    var: Option<String>,
    #[serde(default)]
    values: Option<Vec<Value>>,
    /// `upgrade kind: rune` with text candidates: 1-based socket index (default 1).
    #[serde(default)]
    index: Option<u32>,
    /// `upgrade`: Full DPS base (default: only when a selector needs it).
    #[serde(default)]
    fulldps: Option<bool>,
}

impl SweepExtra {
    fn parse(other: &BTreeMap<String, Value>) -> Result<SweepExtra, ErrorObject> {
        let v = Value::Object(other.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        serde_json::from_value(v).map_err(|e| ErrorObject::bad_args(format!("invalid params: {e}")))
    }
}

/// The throttled `progress {id, done, total}` emitter of one streaming sweep: monotonic, at most
/// [`PROGRESS_STEPS`] + 1 notifications, the last one always `done = total`.
struct Progress {
    sink: Sink,
    id: Value,
    last: Mutex<usize>,
}

impl Progress {
    /// An emitter when the request asked for `stream` on a streaming transport.
    fn new(ctx: &CallCtx, id: Option<&Value>, stream: Option<bool>) -> Option<Progress> {
        if stream != Some(true) {
            return None;
        }
        let sink = ctx.sink.clone()?;
        Some(Progress { sink, id: id.cloned().unwrap_or(Value::Null), last: Mutex::new(0) })
    }

    /// Worker-thread callback (`completed`, `total` evaluations).
    fn tick(&self, done: usize, total: usize) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let step = (total / PROGRESS_STEPS).max(1);
        if done <= *last || (done < total && done < *last + step) {
            return;
        }
        *last = done;
        (self.sink)(&json!({ "jsonrpc": "2.0", "method": "progress", "params": { "id": self.id, "done": done, "total": total } }));
    }
}

/// CAP-09 sweep errors as RPC errors.
fn sweep_error(d: Diagnostic) -> ErrorObject {
    overlay_error(d)
}

fn sdk_filters(f: Option<&NodePowerFilters>) -> Result<csweep::NodePowerFilters, ErrorObject> {
    let Some(f) = f else { return Ok(csweep::NodePowerFilters::default()) };
    if let Some(m) = f.mode.filter(|m| !(1..=2).contains(m)) {
        return Err(ErrorObject::bad_args(format!("filters.mode must be 1 or 2, got {m}")));
    }
    Ok(csweep::NodePowerFilters {
        node_type: f.node_type.clone(),
        ascendancy: f.ascendancy.map(|a| match a {
            AscendancyFilter::Only => csweep::AscendancyFilter::Only,
            AscendancyFilter::Exclude => csweep::AscendancyFilter::Exclude,
        }),
        keyword: f.keyword.clone(),
        mode: f.mode,
    })
}

fn sdk_step(s: &csweep::PowerReportPathStep) -> PowerReportPathStep {
    PowerReportPathStep { id: s.id, name: s.name.clone(), value: s.value, cumulative: s.cumulative, dist: s.dist }
}

/// One engine sweep row in wire shape (1:1).
fn sdk_row(r: &csweep::SweepRow) -> SweepRow {
    SweepRow {
        id: r.id,
        name: r.name.clone(),
        node_type: r.node_type.clone(),
        alloc: r.alloc,
        dist: r.dist,
        asc: r.asc.as_ref().map(|a| {
            a.as_ref().map(|x| match x {
                csweep::AscRef::Flag(b) => AscRef::Flag(*b),
                csweep::AscRef::Name(n) => AscRef::Name(n.clone()),
            })
        }),
        value: r.value,
        per_point: r.per_point,
        path_value: r.path_value,
        offence: r.offence,
        defence: r.defence,
        rank: r.rank,
        path: r.path.clone(),
        path_steps: r.path_steps.as_ref().map(|v| v.iter().map(sdk_step).collect()),
        variant: r.variant.clone(),
    }
}

/// An engine overlay edit as the wire `Edit` it came from (node ids by hash, 1-based rune index).
pub(crate) fn sdk_edit(e: &OverlayEdit) -> Edit {
    let ids = |v: &[u32]| v.iter().copied().map(NodeRef::Id).collect();
    match e {
        OverlayEdit::AddNodes { ids: v, mode } => Edit::AddNodes { ids: ids(v), mode: Some(*mode) },
        OverlayEdit::RemoveNodes { ids: v } => Edit::RemoveNodes { ids: ids(v) },
        OverlayEdit::SetAttributeChoice { node, attr } => Edit::SetAttributeChoice {
            node: NodeRef::Id(*node),
            attr: match attr {
                pob2_model::Attribute::Str => "Str",
                pob2_model::Attribute::Dex => "Dex",
                pob2_model::Attribute::Int => "Int",
            }
            .to_owned(),
        },
        OverlayEdit::GrantPassive { node } => Edit::GrantPassive { notable: NodeRef::Id(*node) },
        OverlayEdit::ReplaceItem { slot, raw } => Edit::ReplaceItem { slot: slot.clone(), item: raw.clone() },
        OverlayEdit::RemoveItem { slot } => Edit::ReplaceItem { slot: slot.clone(), item: String::new() },
        OverlayEdit::ReplaceRune { slot, socket, rune } => Edit::ReplaceRune { slot: slot.clone(), index: *socket as u32 + 1, rune: rune.clone() },
        OverlayEdit::ToggleFlask { slot } => Edit::ToggleFlask { slot: slot.clone() },
        OverlayEdit::ToggleCharm { slot } => Edit::ToggleCharm { slot: slot.clone() },
        OverlayEdit::SetGem { group, index, gem, level, quality, enabled } => Edit::SetGem { group: *group, index: *index, gem: gem.clone(), level: *level, quality: *quality, enabled: *enabled },
        OverlayEdit::AddSupport { group, gem, .. } => Edit::AddSupport { group: *group, gem: gem.clone() },
        OverlayEdit::SetMain { group } => Edit::SetMain { group: GroupRef::Index(u64::from(*group)) },
        OverlayEdit::SetFullDps { groups } => Edit::SetFullDps { groups: FullDpsGroups::Indices(groups.clone()) },
        OverlayEdit::SetConfig { var, value } => {
            let v = match value {
                None => Value::Null,
                Some(pob2_model::ConfigValue::Bool(b)) => json!(b),
                Some(pob2_model::ConfigValue::Number(n)) => json!(n),
                Some(pob2_model::ConfigValue::String(s)) => json!(s),
            };
            Edit::SetConfig { config: BTreeMap::from([(var.clone(), v)]) }
        }
        OverlayEdit::AddCustomMod { line } => Edit::AddCustomMod { line: line.clone() },
    }
}

/// One engine upgrade row in wire shape (Scorecard + Red Flags 1:1).
fn sdk_upgrade_row(r: &csweep::UpgradeRow, identity: &Identity) -> UpgradeRow {
    UpgradeRow {
        id: r.id.clone(),
        label: r.label.clone(),
        value: r.value,
        rank: r.rank,
        identity: identity.clone(),
        stats: r.stats.clone(),
        before: r.before.clone(),
        after: r.after.clone(),
        delta: r.delta.clone(),
        pct: r.pct.clone(),
        scorecard: r.scorecard.as_ref().map(sdk_scorecard),
        red_flags: r.red_flags.as_ref().map(|v| v.iter().map(sdk_red_flag).collect()),
        edits: r.edits.iter().map(sdk_edit).collect(),
        recipe: r.recipe.clone(),
        requirements_failed: r.requirements_failed.clone(),
    }
}

/// The label of a PoB item text: its name line (the line after `Rarity:`), else the first line.
fn item_label(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    match lines.as_slice() {
        [first, second, ..] if first.starts_with("Rarity:") => (*second).to_owned(),
        [first, ..] => (*first).to_owned(),
        [] => String::new(),
    }
}

/// `cancelled` once the request's token tripped, with the rows completed so far as
/// `data.partial` (CAP-11 §9 `CancelledData`).
fn cancelled_with<T: serde::Serialize>(token: &CancelToken, method: &str, rows: &[T]) -> Result<(), ErrorObject> {
    token.check(method).map_err(|mut e| {
        if let Some(m) = e.data.as_mut().and_then(Value::as_object_mut) {
            m.insert("partial".into(), serde_json::to_value(rows).unwrap_or(Value::Null));
        }
        e
    })
}

impl Engine {
    /// Sweep worker count: `threads`, else the server's `--workers`.
    fn sweep_threads(&self, threads: Option<u32>) -> usize {
        if self.is_wasm_mode() || cfg!(target_arch = "wasm32") {
            return 1;
        }
        threads.filter(|t| *t > 0).unwrap_or(self.workers().max(1)) as usize
    }

    /// The Node Power / Power Report sweep shared by `nodepower` and `heatmap`.
    fn run_sweep(&self, p: &NodePowerParams, ctx: &CallCtx, id: Option<&Value>, method: &str) -> Result<(BuildRef, csweep::SweepResult), ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let extra = SweepExtra::parse(&p.other)?;
        let stat = p.stat.clone().filter(|s| !s.trim().is_empty());
        if p.limit == Some(0) {
            return Err(ErrorObject::bad_args(format!("{method}: limit must be >= 1")));
        }
        let shard = match p.shard {
            Some([i, n]) if n == 0 || i >= n => return Err(ErrorObject::bad_args(format!("{method}: shard [{i}, {n}] needs 0 <= index < count"))),
            Some([i, n]) => Some((i, n)),
            None => None,
        };
        let fulldps = p.fulldps.unwrap_or_else(|| stat.as_deref().is_some_and(|s| StatSelector::parse(s).needs_fulldps()));
        let filters = sdk_filters(p.filters.as_ref())?;
        let snap = self.base_snapshot(&b, &q, fulldps)?;
        ctx.token.check(method)?;
        let progress = Progress::new(ctx, id, p.stream);
        let tick = |d: usize, t: usize| {
            if let Some(pr) = &progress {
                pr.tick(d, t);
            }
        };
        let path = p.path == Some(true);
        let spec = csweep::SweepSpec {
            stat,
            max_depth: p.max_depth,
            per_point: p.per_point == Some(true),
            allocated: p.allocated == Some(true),
            limit: p.limit.map(|l| l as usize),
            path,
            path_steps: path,
            filters,
            ids: p.ids.clone(),
            shard,
            fulldps,
            threads: self.sweep_threads(extra.threads),
            control: SweepControl { cancel: Some(ctx.token.flag()), deadline: None, progress: Some(&tick) },
        };
        let c = self.calc()?;
        let rules = calc::summary_rules(&q.summary_params())?;
        let parser = c.parser_for(&b.doc.tree_version, rules);
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let r = if path { csweep::power_report(&self.pack, &c.game, parser, &td, &cat, &snap, &spec) } else { csweep::node_power(&self.pack, &c.game, parser, &td, &cat, &snap, &spec) }.map_err(sweep_error)?;
        cancelled_with(&ctx.token, method, &r.rows.iter().map(sdk_row).collect::<Vec<_>>())?;
        Ok((b, r))
    }

    /// CAP-09 SweepResult in wire shape.
    fn sdk_sweep(&self, b: &BuildRef, r: &csweep::SweepResult) -> SweepResult {
        SweepResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity: b.identity(),
            stat: r.stat.clone(),
            rows: r.rows.iter().map(sdk_row).collect(),
            candidates: r.candidates,
            evals: r.evals,
            unique_keys: r.unique_keys,
            ms: r.ms,
            threads: r.threads,
            partial: r.partial,
            diagnostics: r.diagnostics.clone(),
        }
    }

    /// `nodepower`: CAP-09 §7 Node Power over the cached base snapshot, or the §7.4 Power Report
    /// (`pathValue`, `path`, `path_steps`) with `path: true`.
    pub fn nodepower(&self, p: &NodePowerParams, ctx: &CallCtx, id: Option<&Value>) -> Result<SweepResult, ErrorObject> {
        let (b, r) = self.run_sweep(p, ctx, id, "nodepower")?;
        Ok(self.sdk_sweep(&b, &r))
    }

    /// `heatmap`: the Node Power sweep plus the engine's nearest-rank scale over the returned rows
    /// (`value`, or `perPoint` with `per_point: true`).
    pub fn heatmap(&self, p: &HeatmapParams, ctx: &CallCtx, id: Option<&Value>) -> Result<HeatmapResult, ErrorObject> {
        let (b, r) = self.run_sweep(p, ctx, id, "heatmap")?;
        let s = csweep::compute_heatmap_scale(&r.rows, p.per_point == Some(true));
        Ok(HeatmapResult { sweep: self.sdk_sweep(&b, &r), scale: HeatmapScale { min: s.min, max: s.max, p50: s.p50, p95: s.p95, field: s.field } })
    }

    /// `upgrade`: CAP-09 §9 ranking of anoint / support / item / rune / config candidates, each
    /// row with the 5-Dimension Scorecard and Red Flags (`scorecard: false` drops both).
    pub fn upgrade(&self, p: &UpgradeParams, ctx: &CallCtx, id: Option<&Value>) -> Result<UpgradeResult, ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let extra = SweepExtra::parse(&p.other)?;
        let kind = p.kind.unwrap_or(if p.candidates.is_some() { UpgradeKind::Item } else { UpgradeKind::Anoint });
        if p.limit == Some(0) {
            return Err(ErrorObject::bad_args("upgrade: limit must be >= 1"));
        }
        let rank_stat = p.stat.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "AllDPS".to_owned());
        let needs = |s: &str| StatSelector::parse(s).needs_fulldps();
        let fulldps = extra.fulldps.unwrap_or_else(|| needs(&rank_stat) || p.stats.iter().flatten().any(|s| needs(s)));
        let stats: Vec<String> = match &p.stats {
            Some(s) if !s.is_empty() => s.clone(),
            _ => DEFAULT_STATS.iter().filter(|s| fulldps || !FULLDPS_STATS.contains(*s)).map(|s| (*s).to_owned()).collect(),
        };
        let snap = self.base_snapshot(&b, &q, fulldps)?;
        ctx.token.check("upgrade")?;
        let progress = Progress::new(ctx, id, p.stream);
        let tick = |d: usize, t: usize| {
            if let Some(pr) = &progress {
                pr.tick(d, t);
            }
        };
        let spec = csweep::UpgradeSpec {
            stats,
            rank_stat,
            scorecard: q.scorecard.unwrap_or(true),
            fulldps,
            limit: p.limit.map(|l| l as usize),
            threads: self.sweep_threads(extra.threads),
            control: SweepControl { cancel: Some(ctx.token.flag()), deadline: None, progress: Some(&tick) },
        };
        let c = self.calc()?;
        let rules = calc::summary_rules(&q.summary_params())?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser: c.parser_for(&b.doc.tree_version, rules), tree: &td, cat: &cat };
        let slot = || p.slot.clone().filter(|s| !s.is_empty()).ok_or_else(|| ErrorObject::bad_args(format!("upgrade kind {} with text candidates needs slot", kind_name(kind))));
        let r = match (&p.candidates, kind) {
            (Some(list), _) if list.is_empty() => return Err(ErrorObject::bad_args("upgrade: candidates is empty")),
            (Some(list), UpgradeKind::Item) if list.iter().all(|c| matches!(c, UpgradeCandidateSpec::Text(_))) => {
                let slot = slot()?;
                let items: Vec<csweep::ItemCandidate> = list.iter().filter_map(|c| if let UpgradeCandidateSpec::Text(t) = c { Some(csweep::ItemCandidate { label: item_label(t), slot: slot.clone(), raw: t.clone() }) } else { None }).collect();
                csweep::item_sweep(&eng, &snap, &items, &spec)
            }
            (Some(list), UpgradeKind::Rune) if list.iter().all(|c| matches!(c, UpgradeCandidateSpec::Text(_))) => {
                let slot = slot()?;
                let socket = p.index.or(extra.index).unwrap_or(1).checked_sub(1).ok_or_else(|| ErrorObject::bad_args("upgrade: rune index is 1-based"))? as usize;
                let runes: Vec<(String, usize, String)> = list.iter().filter_map(|c| if let UpgradeCandidateSpec::Text(t) = c { Some((slot.clone(), socket, t.trim().to_owned())) } else { None }).collect();
                csweep::rune_sweep(&eng, &snap, &runes, &spec)
            }
            (Some(list), _) => {
                let mut cands = Vec::new();
                for (i, c) in list.iter().enumerate() {
                    let (cid, label, edits) = match c {
                        UpgradeCandidateSpec::Overlay(o) => {
                            if o.edits.is_empty() {
                                return Err(ErrorObject::bad_args(format!("upgrade: candidate {i} has no edits")));
                            }
                            let cid = o.id.clone().unwrap_or_else(|| format!("c{}", i + 1));
                            (cid.clone(), o.label.clone().unwrap_or(cid), sessions::overlay_edits(&b.doc, &self.pack, &o.edits)?)
                        }
                        UpgradeCandidateSpec::Text(t) => match kind {
                            UpgradeKind::Item => (format!("{i:04}"), item_label(t), vec![OverlayEdit::ReplaceItem { slot: slot()?, raw: t.clone() }]),
                            UpgradeKind::Rune => {
                                let socket = p.index.or(extra.index).unwrap_or(1).checked_sub(1).ok_or_else(|| ErrorObject::bad_args("upgrade: rune index is 1-based"))? as usize;
                                (format!("c{}", i + 1), t.trim().to_owned(), vec![OverlayEdit::ReplaceRune { slot: slot()?, socket, rune: t.trim().to_owned() }])
                            }
                            k => return Err(ErrorObject::bad_args(format!("upgrade kind {} takes overlay candidates ({{label?, edits}}), not text", kind_name(k)))),
                        },
                    };
                    cands.push(csweep::UpgradeCandidate { id: cid, label, edits, recipe: None });
                }
                csweep::upgrade_sweep(&eng, &snap, engine_kind(kind), &cands, &spec)
            }
            (None, UpgradeKind::Anoint) => {
                let ids = match &extra.ids {
                    Some(refs) => Some(refs.iter().map(|r| sessions::node_of(&self.pack, &b.doc, r, true).map(|(h, _)| h)).collect::<Result<Vec<u32>, _>>()?),
                    None => None,
                };
                csweep::anoint_sweep(&eng, &snap, ids.as_deref(), extra.sample.map(|n| n as usize), &spec)
            }
            (None, UpgradeKind::Support) => {
                let group = match p.group {
                    Some(g) => g,
                    None => calc::summary_main(&b.doc, &q.summary_params())?,
                };
                csweep::support_sweep(&eng, &snap, group, &spec)
            }
            (None, UpgradeKind::Config) => {
                let values = match &extra.values {
                    Some(v) => Some(v.iter().map(|x| calc::json_config(x).map_err(|e| ErrorObject::bad_args(format!("upgrade values: {e}")))).collect::<Result<Vec<_>, _>>()?),
                    None => None,
                };
                csweep::config_sweep(&eng, &snap, extra.var.as_deref(), values.as_deref(), &spec)
            }
            (None, k) => return Err(ErrorObject::bad_args(format!("upgrade kind {} needs candidates", kind_name(k)))),
        }
        .map_err(sweep_error)?;
        let identity = b.identity();
        let rows: Vec<UpgradeRow> = r.rows.iter().map(|x| sdk_upgrade_row(x, &identity)).collect();
        cancelled_with(&ctx.token, "upgrade", &rows)?;
        Ok(UpgradeResult {
            schema: SCHEMA.to_owned(),
            pack_hash: Some(self.pack.pack_hash().to_owned()),
            identity,
            kind: r.kind,
            stat: r.stat,
            rows,
            candidates: r.candidates,
            evals: r.evals,
            skipped: r.skipped,
            partial: r.partial,
            diagnostics: r.diagnostics,
        })
    }
}

fn engine_kind(k: UpgradeKind) -> csweep::UpgradeKind {
    match k {
        UpgradeKind::Anoint => csweep::UpgradeKind::Anoint,
        UpgradeKind::Support => csweep::UpgradeKind::Support,
        UpgradeKind::Item => csweep::UpgradeKind::Item,
        UpgradeKind::Rune => csweep::UpgradeKind::Rune,
        UpgradeKind::Config => csweep::UpgradeKind::Config,
    }
}

fn kind_name(k: UpgradeKind) -> &'static str {
    engine_kind(k).as_str()
}

// ---- Phase 10: combo / optimize (CAP-08 §6.10, CAP-09 §14) ------------------------------------

/// Engine combo options from `combo` params (DSL text is parsed here; `combo.apl_parse` → bad_args).
pub(crate) fn combo_options(p: &ComboParams, threads: usize) -> Result<pob2_calc::ComboOptions, ErrorObject> {
    let apl = match &p.apl {
        None => None,
        Some(AplSpec::Text(t)) => Some(pob2_calc::parse_apl(t).map_err(overlay_error)?),
        Some(AplSpec::Rules(r)) => Some(serde_json::from_value(serde_json::to_value(r).unwrap_or_default()).map_err(|e| ErrorObject::bad_args(format!("combo: invalid apl rule: {e}")))?),
    };
    let d = pob2_calc::ComboOptions::default();
    Ok(pob2_calc::ComboOptions { window: p.window.unwrap_or(d.window), burst_window: p.burst_window.unwrap_or(d.burst_window), apl, prebuff: p.prebuff.unwrap_or(false), ammo_switch: p.ammo_switch.unwrap_or(false), threads })
}

/// The engine combo result as the wire report (same serde shape; `timeline: false` drops events).
pub(crate) fn combo_report(r: &pob2_calc::ComboResult, timeline: bool) -> ComboReport {
    let mut rep: ComboReport = serde_json::from_value(serde_json::to_value(r).unwrap_or_default()).unwrap_or_default();
    if !timeline {
        rep.timeline.clear();
    }
    rep
}

/// Links-solver result as the wire `OptimizeResult` body.
pub(crate) fn links_result(r: pob2_calc::LinkResult, edit: impl Fn(&OverlayEdit) -> Edit, flag: impl Fn(&pob2_calc::RedFlag) -> RedFlag) -> OptimizeResult {
    OptimizeResult {
        schema: SCHEMA.to_owned(),
        kind: "links".into(),
        stat: r.stat.clone(),
        before: r.before,
        after: r.after,
        delta: r.delta,
        improved: r.improved,
        edits: r.edits.iter().map(edit).collect(),
        red_flags: r.red_flags.iter().map(flag).collect(),
        evaluated: r.evaluated,
        links: Some(LinksReport {
            group: r.group,
            skill: r.skill,
            slots: r.slots,
            original: r.original,
            best: r.best,
            candidates: r.candidates.into_iter().map(|c| LinkCandidate { name: c.name, gain: c.gain, current: c.current, lineage: c.lineage }).collect(),
            lineage_elsewhere: r.lineage_elsewhere,
        }),
        diagnostics: r.diagnostics,
        ..Default::default()
    }
}

/// Respec-solver result as the wire `OptimizeResult` body.
pub(crate) fn respec_result(r: pob2_calc::RespecResult, edit: impl Fn(&OverlayEdit) -> Edit, flag: impl Fn(&pob2_calc::RedFlag) -> RedFlag) -> OptimizeResult {
    let node = |n: pob2_calc::RespecNode| RespecNode { id: n.id, name: n.name, step: n.step };
    OptimizeResult {
        schema: SCHEMA.to_owned(),
        kind: "respec".into(),
        stat: r.stat.clone(),
        before: r.before,
        after: r.after,
        delta: r.delta,
        improved: r.improved,
        edits: r.edits.iter().map(edit).collect(),
        red_flags: r.red_flags.iter().map(flag).collect(),
        evaluated: r.evaluated,
        respec: Some(RespecReport { points: r.points, removed: r.removed.into_iter().map(node).collect(), added: r.added.into_iter().map(node).collect(), points_before: r.points_before, points_after: r.points_after, connected: r.connected }),
        diagnostics: r.diagnostics,
        ..Default::default()
    }
}

impl Engine {
    /// `combo`: Auto-Combo graph + default / custom APL timeline (combo-aware what-if with `edits`).
    pub fn combo(&self, p: &ComboParams, token: &CancelToken) -> Result<ComboResult, ErrorObject> {
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let opts = combo_options(p, self.sweep_threads(None))?;
        let snap = self.base_snapshot(&b, &q, true)?;
        token.check("combo")?;
        let c = self.calc()?;
        let rules = calc::summary_rules(&q.summary_params())?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser: c.parser_for(&b.doc.tree_version, rules), tree: &td, cat: &cat };
        let timeline = p.timeline.unwrap_or(true);
        let (report, whatif) = match p.edits.as_ref().filter(|e| !e.is_empty()) {
            None => (combo_report(&pob2_calc::evaluate_combo(&eng, &snap, &opts).map_err(overlay_error)?, timeline), None),
            Some(edits) => {
                let oe = sessions::overlay_edits(&b.doc, &self.pack, edits)?;
                let w = pob2_calc::combo_whatif(&eng, &snap, &oe, &opts).map_err(overlay_error)?;
                let cw = ComboWhatif { edits: edits.clone(), after: combo_report(&w.after, timeline), delta_sustained: w.delta_sustained, delta_burst: w.delta_burst, delta_static: w.delta_static };
                (combo_report(&w.before, timeline), Some(cw))
            }
        };
        Ok(ComboResult { schema: SCHEMA.to_owned(), pack_hash: Some(self.pack.pack_hash().to_owned()), identity: b.identity.clone(), report, whatif })
    }

    /// `optimize`: support-gem links (`kind: "links"`) or K-point respec (`kind: "respec"`).
    pub fn optimize(&self, p: &OptimizeParams, token: &CancelToken) -> Result<OptimizeResult, ErrorObject> {
        if !OPTIMIZE_KINDS.contains(&p.kind.as_str()) {
            return Err(ErrorObject::bad_args(format!("optimize: kind must be links or respec, got {:?}", p.kind)));
        }
        let b = self.target(p.build.as_deref(), &Target { session: p.session.clone(), revision: p.revision })?;
        let q = BaseQuery::parse(&p.other)?;
        let stat = p.stat.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "FullDPS".to_owned());
        let snap = self.base_snapshot(&b, &q, true)?;
        let c = self.calc()?;
        let rules = calc::summary_rules(&q.summary_params())?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let eng = pob2_calc::Engine { pack: &self.pack, game: &c.game, parser: c.parser_for(&b.doc.tree_version, rules), tree: &td, cat: &cat };
        let ctl = SweepControl { cancel: Some(token.flag()), deadline: None, progress: None };
        let threads = self.sweep_threads(None);
        let gate = p.gate.unwrap_or(true);
        let mut r = if p.kind == "links" {
            let group = match p.group {
                Some(g) => g,
                None => calc::summary_main(&b.doc, &q.summary_params())?,
            };
            let d = pob2_calc::LinkOptions::default();
            let o = pob2_calc::LinkOptions {
                group,
                stat,
                beam: p.beam.map_or(d.beam, |v| v as usize),
                top: p.top.map_or(d.top, |v| v as usize),
                gate,
                no_lineage: p.no_lineage.unwrap_or(false),
                exclude: p.exclude.clone().unwrap_or_default(),
                threads,
            };
            links_result(pob2_calc::optimize_links(&eng, &snap, &o, &ctl).map_err(overlay_error)?, sdk_edit, sdk_red_flag)
        } else {
            let o = pob2_calc::RespecOptions {
                points: p.points.unwrap_or(2),
                stat,
                gate,
                protect_qol: p.protect_qol.unwrap_or(false),
                threads,
            };
            respec_result(pob2_calc::optimize_respec(&eng, &snap, &o, &ctl).map_err(overlay_error)?, sdk_edit, sdk_red_flag)
        };
        token.check("optimize")?;
        r.pack_hash = Some(self.pack.pack_hash().to_owned());
        r.identity = b.identity.clone();
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineOptions};
    use std::path::Path;
    use std::sync::Arc;

    fn test_engine() -> Option<Engine> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        if !pack_path.is_file() {
            return None;
        }
        let pack = Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        Some(Engine::new(
            pack,
            EngineOptions {
                rules_dir: Some(root.join("packs")),
                ..Default::default()
            },
        ))
    }

    #[test]
    fn search_auto_injects_poe1_traps_without_false_positives() {
        let Some(eng) = test_engine() else { return };

        // PoE1-only queries emit poe1_traps + top-level warning when hits are empty
        for (query, expected_id) in [
            ("Spell Suppression", "spell-suppression"),
            ("Orb of Alteration", "poe1-removed-currencies"),
            ("Recombinator", "recombinator"),
            ("Enlighten", "poe1-removed-supports"),
            ("Quicksilver", "utility-flasks"),
            ("Cluster Jewel", "cluster-jewels"),
            ("Crafting Bench", "crafting-bench"),
        ] {
            let res = eng
                .search(&SearchParams {
                    query: Some(query.into()),
                    domain: Some("all".into()),
                    limit: Some(5),
                    ..Default::default()
                })
                .unwrap();
            assert!(
                res.poe1_traps.iter().any(|w| w.id == expected_id),
                "query {query:?}: expected trap `{expected_id}`, got {:?}",
                res.poe1_traps
            );
            if res.results.is_empty() {
                assert!(res.warning.as_deref().is_some_and(|w| !w.is_empty()), "query {query:?} expected warning");
            }
            // Wire JSON preserves existing keys (`results`, `query`, `in`) and adds `poe1_traps`
            let v = serde_json::to_value(&res).unwrap();
            assert!(v.get("results").is_some());
            assert!(v.get("poe1_traps").and_then(Value::as_array).is_some_and(|a| !a.is_empty()));
        }

        // Valid PoE2 queries do NOT emit false-positive poe1_traps
        for clean_query in ["Skeletal", "Chaos Inoculation", "Vaal Guard", "fire"] {
            let res = eng
                .search(&SearchParams {
                    query: Some(clean_query.into()),
                    domain: Some("all".into()),
                    limit: Some(5),
                    ..Default::default()
                })
                .unwrap();
            assert!(
                res.poe1_traps.is_empty(),
                "false positive poe1_traps on {clean_query:?}: {:?}",
                res.poe1_traps
            );
            assert!(res.warning.is_none(), "unexpected warning on {clean_query:?}");
            let v = serde_json::to_value(&res).unwrap();
            assert!(v.get("poe1_traps").is_none(), "empty poe1_traps must be omitted from JSON");
            assert!(v.get("warning").is_none(), "None warning must be omitted from JSON");
        }
    }
}
