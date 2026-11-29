//! Phase 6 wire contract: the Rust method / feature tables match the TS mock's M3 set, every
//! Phase 6 param and result round-trips through serde and validates against the generated schema
//! with the shapes the M3 mock (`sdk/ts/test/mock-server.js`, `m3: true`) answers through the real
//! TS SDK (captured in `tests/data/m3_mock_shapes.json` by `tests/data/capture_m3.mjs`), and the
//! JSON member set of every Phase 6 type equals its `sdk/ts/src/index.d.ts` interface.

mod common;

use std::collections::BTreeSet;

use common::*;
use pob2_sdk::*;
use serde_json::{json, Value};

/// A repo text file with CRLF line endings normalized to LF, so the `"\n}"` / `";\n\n"` /
/// `"}\n"` declaration anchors hold on a Windows (`core.autocrlf`) checkout too.
// @spec CAP-11#15.4
fn read_lf(rel: &str) -> String {
    read(rel).replace("\r\n", "\n")
}

/// Quoted strings between `start` and the next `end` in `text`.
// @spec CAP-11#15.4
fn quoted_between(text: &str, start: &str, end: &str) -> Vec<String> {
    let from = text.find(start).unwrap_or_else(|| panic!("{start} not found")) + start.len();
    let body = &text[from..from + text[from..].find(end).unwrap()];
    body.split('\'').skip(1).step_by(2).map(str::to_owned).collect()
}

/// Body of `export interface NAME …{ … }` (or `export type NAME = …;`) in index.d.ts.
// @spec CAP-11#15.4
fn dts_decl(dts: &str, head: &str, end: &str) -> String {
    let from = dts.find(head).unwrap_or_else(|| panic!("{head} not in index.d.ts"));
    dts[from..from + dts[from..].find(end).unwrap()].to_owned()
}

/// Top-level members of `export interface NAME` as `(name, optional, type text)`, comments and
/// nested `{…}` member types collapsed, index signatures skipped.
// @spec CAP-11#15.4
fn dts_members(dts: &str, name: &str) -> Vec<(String, bool, String)> {
    let head = format!("export interface {name} ");
    let from = dts.find(&head).unwrap_or_else(|| panic!("{head} not in index.d.ts"));
    let open = from + dts[from..].find('{').unwrap();
    let (mut depth, mut body, mut close) = (0usize, String::new(), open);
    let mut chars = dts[open..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '/' && chars.peek().map(|p| p.1) == Some('*') {
            for (_, d) in chars.by_ref() {
                if d == '/' && body.ends_with('*') {
                    break;
                }
                body.push(if d == '*' { '*' } else { ' ' });
            }
            body.truncate(body.trim_end_matches('*').len());
            continue;
        }
        match c {
            '{' => {
                depth += 1;
                if depth > 1 {
                    body.push_str("{}");
                }
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = open + i;
                    break;
                }
            }
            _ if depth == 1 => body.push(c),
            _ => {}
        }
    }
    assert!(close > open, "unterminated {name}");
    body.split([';', '\n'])
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.starts_with('['))
        .filter_map(|m| {
            let m = m.strip_prefix("readonly ").unwrap_or(m);
            let (lhs, ty) = m.split_once(':')?;
            let (n, opt) = lhs.strip_suffix('?').map_or((lhs, false), |n| (n, true));
            n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_').then(|| (n.to_owned(), opt, ty.trim().to_owned()))
        })
        .collect()
}

/// Member names of TS interface `name` plus its parents (by name, with `Omit` keys removed).
// @spec CAP-11#15.4
fn ts_member_set(dts: &str, name: &str, parents: &[&str], omit: &[&str]) -> BTreeSet<String> {
    let mut all: BTreeSet<String> = dts_members(dts, name).into_iter().map(|m| m.0).collect();
    for p in parents {
        all.extend(dts_members(dts, p).into_iter().map(|m| m.0));
    }
    all.retain(|m| !omit.contains(&m.as_str()));
    all
}

/// `properties` / `required` of `$defs/<def>` in the full schema.
// @spec CAP-11#5.1, CAP-11#15.4
fn rust_members(def: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let s = &full_schema()["$defs"][def];
    let props = s["properties"].as_object().unwrap_or_else(|| panic!("$defs/{def} has no properties")).keys().cloned().collect();
    let req = s["required"].as_array().into_iter().flatten().map(|v| v.as_str().unwrap().to_owned()).collect();
    (props, req)
}

/// `true` when every member of `want` survives in `got` (numbers compare by value).
// @spec CAP-11#15.4
fn preserves(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => w.iter().all(|(k, wv)| g.get(k).is_some_and(|gv| preserves(gv, wv))),
        (Value::Array(g), Value::Array(w)) => g.len() == w.len() && g.iter().zip(w).all(|(a, b)| preserves(a, b)),
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (a, b) => a == b,
    }
}

/// Validate `v` against `$defs/<def>`, deserialize as `T`, re-serialize, and require every member
/// of `v` to survive unchanged and the output to validate too.
// @spec CAP-11#5.1, CAP-11#15.4
fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(def: &str, v: &Value) -> T {
    assert_valid(def, v);
    let typed: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{def}: deserialize {v}: {e}"));
    let back = serde_json::to_value(&typed).unwrap();
    assert!(preserves(&back, v), "{def}: round trip changed {v}\n -> {back}");
    assert_valid(def, &back);
    typed
}

/// The captured M3 mock shapes.
// @spec CAP-11#15.4
fn shapes() -> Value {
    read_json("crates/pob2-sdk/tests/data/m3_mock_shapes.json")
}

/// Captured params of every call to `method`.
// @spec CAP-11#15.4
fn sent(shapes: &Value, method: &str) -> Vec<Value> {
    shapes["params"].as_array().unwrap().iter().filter(|c| c["method"] == method).map(|c| c["params"].clone()).collect()
}

// @spec CAP-11#5.2, CAP-11#7.2, CAP-11#15.4
#[test]
fn phase6_tables_match_the_ts_mock() {
    let mock = read_lf("sdk/ts/test/mock-server.js");
    assert_eq!(quoted_between(&mock, "export const M3_METHODS = [", "];"), PHASE6_METHODS);
    assert!(mock.contains("export const M3_FEATURES = [...M2_FULL_FEATURES, "), "M3_FEATURES extends the M2-complete set");
    assert_eq!(quoted_between(&mock, "export const M3_FEATURES = [", "];"), PHASE6_FEATURES);
    assert!(mock.contains("`cancel` is already a Phase 0 method"));
    assert!(PHASE0_METHODS.contains(&"cancel"));
    let full = full_schema();
    let results = [
        ("whatif", "WhatifParams", "DeltaResult"),
        ("hover_delta", "HoverDeltaParams", "HoverDeltaResult"),
        ("nodepower", "NodePowerParams", "SweepResult"),
        ("heatmap", "NodePowerParams", "HeatmapResult"),
        ("upgrade", "UpgradeParams", "UpgradeResult"),
        ("search", "SearchParams", "SearchResult"),
        ("subscribe", "SubscribeParams", "SubscribeResult"),
    ];
    assert_eq!(results.map(|r| r.0), PHASE6_METHODS);
    for (m, p, r) in results {
        let doc = generate_schema(Some(m));
        assert_eq!(doc["x-pob2-method"], m);
        assert_eq!(doc["x-pob2-feature"], json!(method_feature(m)), "{m} feature");
        let entry = &full["x-pob2-methods"][m];
        assert_eq!(entry["params"]["$ref"], format!("#/$defs/{p}"), "{m} params");
        assert_eq!(entry["result"]["$ref"], format!("#/$defs/{r}"), "{m} result");
        assert_eq!(entry["mutation"], false, "{m} is read-only");
        assert_eq!(entry["feature"], json!(method_feature(m)), "{m} feature");
        assert!(schema_names().contains(&m), "{m} in schema_names");
    }
    assert_eq!(full["x-pob2-methods"]["cancel"]["result"]["$ref"], "#/$defs/CancelResult");
    for f in PHASE6_FEATURES {
        assert!(KNOWN_FEATURES.contains(&f), "{f}");
    }
}

// @spec CAP-09#5, CAP-09#9, CAP-11#15.4
#[test]
fn scorecard_red_flag_and_upgrade_tables_match_ts() {
    let dts = read_lf("sdk/ts/src/index.d.ts");
    let mock = read_lf("sdk/ts/test/mock-server.js");
    let js = read_lf("sdk/ts/src/index.js");
    let dim = dts_decl(&dts, "export type ScorecardDimension =", ";\n");
    let card = dts_decl(&mock, "export const M3_SCORECARD = [", "];");
    let mut at = 0;
    for d in SCORECARD_DIMENSIONS {
        assert!(dim.contains(&format!("'{d}'")), "ScorecardDimension lacks {d}");
        let pos = card.find(&format!("['{d}', ")).unwrap_or_else(|| panic!("M3_SCORECARD lacks {d}"));
        assert!(pos >= at, "M3_SCORECARD order at {d}");
        at = pos;
    }
    let entry = dts_decl(&dts, "export interface ScorecardEntry", "\n}");
    for v in SCORECARD_VERDICTS {
        assert!(entry.contains(&format!("'{v}'")), "ScorecardEntry.verdict lacks {v}");
        assert!(mock.contains(&format!("'{v}'")), "mock verdict {v}");
    }
    let codes = dts_decl(&dts, "export type RedFlagCode =", ";\n");
    for c in RED_FLAG_CODES {
        assert!(codes.contains(&format!("'{c}'")), "RedFlagCode lacks {c}");
        assert!(mock.contains(&format!("code: '{c}'")), "mock never raises {c}");
    }
    assert_eq!(quoted_between(&js, "export const UPGRADE_KINDS = Object.freeze([", "]);"), UPGRADE_KINDS);
    assert_eq!(quoted_between(&dts, "export declare const UPGRADE_KINDS: readonly [", "];"), UPGRADE_KINDS);
    for k in UPGRADE_KINDS {
        let kind: UpgradeKind = serde_json::from_value(json!(k)).unwrap();
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(k));
    }
    assert!(serde_json::from_value::<UpgradeKind>(json!("gem")).is_err());
    let filters = dts_decl(&dts, "  filters?: {", "};");
    assert!(filters.contains("type?: string[]; ascendancy?: 'only' | 'exclude'; keyword?: string; mode?: AllocMode"), "{filters}");
    for a in ["only", "exclude"] {
        let f: AscendancyFilter = serde_json::from_value(json!(a)).unwrap();
        assert_eq!(serde_json::to_value(f).unwrap(), json!(a));
    }
    assert_eq!(rust_members("NodePowerFilters").0, ["type", "ascendancy", "keyword", "mode"].map(String::from).into());
}

// @spec CAP-11#5.3, CAP-09#4, CAP-09#5, CAP-09#9, CAP-11#8, CAP-11#15.4
#[test]
fn member_sets_equal_index_dts() {
    let dts = read_lf("sdk/ts/src/index.d.ts");
    const RB: &[&str] = &["ResultBase"];
    const RBI: &[&str] = &["ResultBase", "BuildIdentity"];
    const RT: &[&str] = &["ReadTarget"];
    // (TS interface, TS parents, omitted keys, Rust $defs name). `SubscribeResult.unsubscribe` is client-side only;
    // TS `ScorecardMetric extends StatDelta` is the M3 `{before, after, delta, pct}` shape (Rust `StatDelta` is the
    // Phase 5 `session_diff` `{from, to, …}` wire), so its parent members are listed by name.
    let table: &[(&str, &[&str], &[&str], &str)] = &[
        ("WhatifParams", RT, &[], "WhatifParams"),
        ("ScorecardMetric", &["StatDelta"], &[], "ScorecardMetric"),
        ("ScorecardEntry", &[], &[], "ScorecardEntry"),
        ("Scorecard", &[], &[], "Scorecard"),
        ("RedFlag", &[], &[], "RedFlag"),
        ("DeltaResult", RBI, &[], "DeltaResult"),
        ("HoverDeltaParams", RT, &[], "HoverDeltaParams"),
        ("HoverDeltaResult", &["DeltaResult", "ResultBase", "BuildIdentity"], &[], "HoverDeltaResult"),
        ("NodePowerParams", RT, &[], "NodePowerParams"),
        ("PowerReportPathStep", &[], &[], "PowerReportPathStep"),
        ("SweepRow", &[], &[], "SweepRow"),
        ("SweepResult", RBI, &[], "SweepResult"),
        ("HeatmapScale", &[], &[], "HeatmapScale"),
        ("HeatmapResult", &["SweepResult", "ResultBase", "BuildIdentity"], &[], "HeatmapResult"),
        ("UpgradeCandidate", &[], &[], "UpgradeCandidate"),
        ("UpgradeParams", RT, &[], "UpgradeParams"),
        ("UpgradeRow", &["DeltaResult", "BuildIdentity"], &["schema", "pack_hash", "diagnostics"], "UpgradeRow"),
        ("UpgradeResult", RBI, &[], "UpgradeResult"),
        ("SearchParams", &[], &[], "SearchParams"),
        ("MatchSpan", &[], &[], "MatchSpan"),
        ("SearchHit", &[], &[], "SearchHit"),
        ("SearchResult", RB, &[], "SearchResult"),
        ("SubscribeResult", RB, &["unsubscribe"], "SubscribeResult"),
        ("CancelledData", &[], &[], "CancelledData"),
    ];
    for (ts, parents, omit, def) in table {
        let want = ts_member_set(&dts, ts, parents, omit);
        let (got, required) = rust_members(def);
        assert_eq!(got, want, "{def} members vs index.d.ts {ts}");
        // A Rust-required member is required (non-`?`) in TS, and a TS-required non-nullable member is required in Rust.
        let mut ts_members: Vec<_> = dts_members(&dts, ts);
        for p in *parents {
            ts_members.extend(dts_members(&dts, p));
        }
        for r in &required {
            assert!(ts_members.iter().any(|(n, opt, _)| n == r && !opt), "{def}.{r} required in Rust but optional in TS");
        }
        for (n, opt, ty) in &ts_members {
            if !opt && !ty.contains("null") && !omit.contains(&n.as_str()) {
                assert!(required.contains(n), "{def}.{n} required in TS ({ty}) but optional in Rust");
            }
        }
    }
    let sub = dts_decl(&dts, "export type SubscribeTarget =", ";\n");
    assert!(sub.contains("{ build?: string; session?: string; events?: string[] }"));
    assert_eq!(rust_members("SubscribeParams").0, ["build", "session", "events"].map(String::from).into());
    let js = read_lf("sdk/ts/src/index.js");
    for shape in ["params = { build: target }", "params = { events: [...target] }"] {
        assert!(js.contains(shape), "subscribe sends {shape}");
    }
}

// @spec CAP-11#7.2, CAP-09#4, CAP-09#5
#[test]
fn whatif_round_trips_with_the_m3_shapes() {
    let s = shapes();
    for p in sent(&s, "whatif") {
        round_trip::<WhatifParams>("WhatifParams", &p);
    }
    let v1: WhatifParams = round_trip(
        "WhatifParams",
        &json!({ "build": "b1", "add": [13, "14"], "remove": [12], "stats": ["IL"], "fulldps": true, "fast": false,
            "preset": "boss", "config": { "usePowerCharges": true } }),
    );
    assert_eq!(v1.other["preset"], "boss", "index-signature members kept");
    let r: DeltaResult = round_trip("DeltaResult", &s["results"]["whatif"]);
    assert_eq!(r.identity.build_id.as_deref(), Some("b1"));
    assert_eq!(r.delta["CombinedDPS"], Some(120.5));
    let sc = r.scorecard.as_ref().unwrap();
    assert_eq!(sc.dimensions.iter().map(|d| d.dimension.as_str()).collect::<Vec<_>>(), SCORECARD_DIMENSIONS);
    let ehp = &sc.dimensions[1];
    assert_eq!(ehp.verdict.as_deref(), Some("mixed"));
    let weakest: Vec<_> = ehp.metrics.iter().filter(|m| m.weakest == Some(true)).map(|m| m.stat.as_str()).collect();
    assert_eq!(weakest, ["ChaosMaximumHitTaken"]);
    let mana = sc.dimensions[3].metrics.iter().find(|m| m.stat == "ManaUnreserved").unwrap();
    assert_eq!((mana.before, mana.delta), (Some(1011.0), Some(0.0)));
    let null_metric = json!({ "stat": "Minion.CombinedDPS", "before": null, "after": null, "delta": null, "pct": null });
    let m: ScorecardMetric = round_trip("ScorecardMetric", &null_metric);
    assert_eq!(serde_json::to_value(&m).unwrap(), null_metric, "non-finite metrics travel as null");
    assert_eq!(r.edits.as_ref().unwrap()[0].kind(), "add_nodes");
    let item: DeltaResult = round_trip("DeltaResult", &s["results"]["whatif_item"]);
    let flag = &item.red_flags.as_ref().unwrap()[0];
    assert_eq!((flag.code.as_str(), flag.severity, flag.subject.as_deref()), ("attribute_unmet", Severity::Error, Some("Str")));
    assert_eq!((flag.value, flag.limit), (Some(Some(127.0)), Some(Some(150.0))));
    assert_eq!(item.stats.as_deref(), Some(&["Life".to_owned(), "CombinedDPS".to_owned()][..]));
    assert!(serde_json::from_value::<DeltaResult>(json!({ "delta": {} })).is_err(), "pct required");
}

// @spec CAP-11#5.3, CAP-09#5
#[test]
fn hover_delta_round_trips_with_the_m3_shapes() {
    let s = shapes();
    let ps = sent(&s, "hover_delta");
    assert_eq!(ps.len(), 3);
    for p in &ps {
        round_trip::<HoverDeltaParams>("HoverDeltaParams", p);
    }
    let p: HoverDeltaParams = serde_json::from_value(ps[0].clone()).unwrap();
    assert_eq!((p.node, p.coalesce.as_deref()), (Some(NodeRef::Id(14)), Some("hover")));
    let add: HoverDeltaResult = round_trip("HoverDeltaResult", &s["results"]["hover_add"]);
    assert_eq!((add.node, add.action.as_deref(), add.path.as_slice(), add.path_cost), (Some(14), Some("add"), &[13, 14][..], Some(2)));
    assert_eq!(add.delta.delta["CombinedDPS"], Some(120.5));
    let rm: HoverDeltaResult = round_trip("HoverDeltaResult", &s["results"]["hover_remove"]);
    assert_eq!((rm.action.as_deref(), rm.path_cost, rm.orphans.as_deref()), (Some("remove"), Some(0), Some(&[][..])));
    let swap: HoverDeltaResult = round_trip("HoverDeltaResult", &s["results"]["hover_edits"]);
    assert_eq!((swap.node, swap.action.as_deref(), swap.path_cost), (None, Some("edits"), None));
    assert_eq!(serde_json::to_value(&swap).unwrap()["path_cost"], Value::Null, "path_cost null travels");
    assert_eq!(swap.delta.red_flags.as_ref().unwrap()[0].code, "resist_uncapped");
}

// @spec CAP-09#5, CAP-09#7.1, CAP-11#5.3
#[test]
fn nodepower_and_heatmap_round_trip_with_the_m3_shapes() {
    let s = shapes();
    for m in ["nodepower", "heatmap"] {
        for p in sent(&s, m) {
            round_trip::<NodePowerParams>("NodePowerParams", &p);
        }
    }
    let spec: HeatmapParams = round_trip(
        "NodePowerParams",
        &json!({ "build": "b1", "session": "x1", "revision": 2, "stat": "offence/defence", "max_depth": 4, "per_point": true,
            "allocated": false, "limit": 20, "path": true, "ids": [13, 14], "shard": [0, 4], "fulldps": true, "stream": true,
            "filters": { "type": ["notable", "keystone"], "ascendancy": "exclude", "keyword": "battery", "mode": 1, "extra": 1 },
            "threads": 8, "path_steps": true }),
    );
    assert_eq!(spec.shard, Some([0, 4]));
    assert_eq!(spec.filters.as_ref().unwrap().ascendancy, Some(AscendancyFilter::Exclude));
    assert_eq!(spec.other["threads"], 8, "index-signature members kept");
    assert!(serde_json::from_value::<NodePowerParams>(json!({ "shard": [1, 2, 3] })).is_err(), "shard is a pair");
    let np: NodePowerResult = round_trip("SweepResult", &s["results"]["nodepower"]);
    assert_eq!((np.stat.as_str(), np.candidates, np.unique_keys), ("FullDPS", 12, Some(12)));
    let top = &np.rows[0];
    assert_eq!((top.id, top.node_type.as_deref(), top.rank, top.asc.clone()), (14, Some("keystone"), Some(1), Some(None)));
    assert_eq!((top.per_point, top.path_value), (Some(120.375), Some(Some(240.75))));
    let steps = top.path_steps.as_ref().unwrap();
    assert_eq!(steps.iter().map(|x| (x.id, x.dist, x.cumulative)).collect::<Vec<_>>(), [(13, Some(1), Some(0.0)), (14, Some(2), Some(240.75))]);
    let alloc = np.rows.iter().find(|r| r.alloc && r.id == 15).unwrap();
    assert!(alloc.path_steps.as_ref().unwrap().iter().any(|x| x.value.is_none()), "null step value travels");
    let hm: HeatmapResult = round_trip("HeatmapResult", &s["results"]["heatmap"]);
    assert_eq!(hm.sweep.rows.len(), 2, "keyword filter + limit 3");
    assert_eq!(hm.scale.field.as_deref(), Some("perPoint"));
    assert!(hm.scale.p50.is_some() && hm.scale.p95.is_some());
    round_trip::<HeatmapScale>("HeatmapScale", &json!({ "min": null, "max": null, "p50": null, "p95": null }));
    for step in s["progress"].as_array().unwrap() {
        let p: ProgressParams = serde_json::from_value(step.clone()).unwrap();
        for row in p.partial_rows.unwrap() {
            round_trip::<SweepRow>("SweepRow", &row);
        }
    }
    let row = json!({ "id": 7, "name": "Ascendant", "alloc": false, "dist": 1, "asc": "Infernalist", "value": null, "perPoint": null,
        "offence": null, "defence": 1.5, "variant": "ws2" });
    let r: SweepRow = round_trip("SweepRow", &row);
    assert_eq!((r.asc, r.offence, r.variant.as_deref()), (Some(Some(AscRef::Name("Infernalist".into()))), Some(None), Some("ws2")));
    assert_eq!(serde_json::to_value(round_trip::<SweepRow>("SweepRow", &json!({ "id": 1, "name": "x", "alloc": true, "dist": 0,
        "asc": true, "value": 1, "perPoint": 1 }))).unwrap()["asc"], true);
}

// @spec CAP-09#9
#[test]
fn upgrade_round_trips_with_the_m3_shapes() {
    let s = shapes();
    let ps = sent(&s, "upgrade");
    for p in &ps {
        round_trip::<UpgradeParams>("UpgradeParams", p);
    }
    let item: UpgradeParams = serde_json::from_value(ps[0].clone()).unwrap();
    assert_eq!(item.kind, Some(UpgradeKind::Item));
    assert!(item.candidates.unwrap().iter().all(|c| matches!(c, UpgradeCandidateSpec::Text(_))));
    let overlay: UpgradeParams = round_trip(
        "UpgradeParams",
        &json!({ "kind": "config", "stat": "TotalEHP", "stats": ["Life"], "limit": 3, "stream": true, "group": 8, "slot": "Helmet",
            "candidates": [{ "id": "k1", "label": "Boss", "edits": [{ "kind": "set_config", "config": { "enemyIsBoss": "Pinnacle" } }], "note": 1 },
                           "Greater Storm Rune"] }),
    );
    match &overlay.candidates.as_ref().unwrap()[0] {
        UpgradeCandidateSpec::Overlay(c) => assert_eq!((c.id.as_deref(), c.edits.len(), &c.other["note"]), (Some("k1"), 1, &json!(1))),
        other => panic!("overlay expected, got {other:?}"),
    }
    assert!(serde_json::from_value::<UpgradeParams>(json!({ "kind": "gem" })).is_err());
    let r: UpgradeResult = round_trip("UpgradeResult", &s["results"]["upgrade_item"]);
    assert_eq!((r.kind.as_str(), r.stat.as_str(), r.candidates, r.skipped), ("item", "CombinedDPS", 3, Some(0)));
    assert_eq!(r.rows.iter().map(|x| x.rank).collect::<Vec<_>>(), [Some(1), Some(2), Some(3)]);
    let failed: Vec<_> = r.rows.iter().filter_map(|x| x.requirements_failed.clone()).collect();
    assert_eq!(failed, [vec!["Str".to_owned()]]);
    assert_eq!(r.rows[0].edits[0].kind(), "replace_item");
    assert!(r.rows[0].scorecard.is_some() && r.rows[0].red_flags.is_some());
    let sup: UpgradeResult = round_trip("UpgradeResult", &s["results"]["upgrade_support"]);
    assert_eq!(sup.skipped, Some(1), "ineligible minion support skipped, never zero-evaluated");
    let an: UpgradeResult = round_trip("UpgradeResult", &s["results"]["upgrade_anoint"]);
    assert_eq!((an.stat.as_str(), an.rows.len()), ("IL", 2));
    round_trip::<UpgradeRow>(
        "UpgradeRow",
        &json!({ "label": "x", "value": null, "delta": { "Life": null }, "pct": { "Life": null }, "edits": [], "recipe": ["a", "b"] }),
    );
    assert!(serde_json::from_value::<UpgradeRow>(json!({ "label": "x", "value": 1, "delta": {}, "pct": {} })).is_err(), "edits required");
}

// @spec CAP-11#8, CAP-11#5.3, CAP-11#9
#[test]
fn search_subscribe_and_cancel_round_trip_with_the_m3_shapes() {
    let s = shapes();
    for p in sent(&s, "search") {
        round_trip::<SearchParams>("SearchParams", &p);
    }
    let sp: SearchParams = serde_json::from_value(sent(&s, "search")[1].clone()).unwrap();
    assert_eq!(sp.domain.as_deref(), Some("runes"));
    assert_eq!(serde_json::to_value(&sp).unwrap()["in"], "runes", "wire `in`");
    let nodes: SearchResult = round_trip("SearchResult", &s["results"]["search"]);
    let hit = &nodes.results[0];
    assert_eq!((hit.id.id(), hit.node_type.as_deref(), hit.alloc, hit.dist), (Some(12), Some("notable"), Some(true), Some(Some(0))));
    assert_eq!(hit.match_spans.as_ref().unwrap()[0], MatchSpan { field: "name".into(), start: 7, end: 12 });
    let runes: SearchResult = round_trip("SearchResult", &s["results"]["search_runes"]);
    assert_eq!(runes.domain.as_deref(), Some("runes"));
    assert!(runes.results.iter().all(|h| matches!(h.id, NodeRef::Text(_))));
    let null_dist: SearchHit = round_trip("SearchHit", &json!({ "id": 13, "name": "Energy Shield", "dist": null, "extra": "kept" }));
    assert_eq!((null_dist.dist, &null_dist.other["extra"]), (Some(None), &json!("kept")));
    for p in sent(&s, "subscribe") {
        round_trip::<SubscribeParams>("SubscribeParams", &p);
    }
    round_trip::<SubscribeParams>("SubscribeParams", &json!({ "events": ["snapshot_changed"] }));
    let sub: SubscribeResult = round_trip("SubscribeResult", &s["results"]["subscribe"]);
    assert_eq!((sub.subscribed, sub.build_id.as_deref()), (Some(true), Some("b1")));
    assert_eq!(sub.events.as_deref(), Some(&["snapshot_changed".to_owned()][..]));
    for p in sent(&s, "cancel") {
        round_trip::<CancelParams>("CancelParams", &p);
    }
    let c: CancelResult = round_trip("CancelResult", &s["results"]["cancel"]);
    assert!(c.ok);
    let cd: CancelledData = round_trip("CancelledData", &s["results"]["cancelled_data"]);
    assert_eq!(cd.reason.as_deref(), Some("aborted"));
    let partial: CancelledData = round_trip("CancelledData", &json!({ "reason": "coalesced", "partial": [{ "id": 14 }] }));
    assert_eq!(partial.partial.unwrap().len(), 1);
}

// @spec CAP-11#5.1
#[test]
fn phase6_schemas_are_exported_by_name() {
    for t in [
        "WhatifParams", "DeltaResult", "HoverDeltaParams", "HoverDeltaResult", "NodePowerParams", "NodePowerFilters", "AscendancyFilter",
        "SweepResult", "SweepRow", "AscRef", "PowerReportPathStep", "HeatmapResult", "HeatmapScale", "UpgradeKind", "UpgradeCandidate",
        "UpgradeCandidateSpec", "UpgradeParams", "UpgradeRow", "UpgradeResult", "SearchParams", "MatchSpan", "SearchHit", "SearchResult",
        "SubscribeParams", "SubscribeResult", "CancelParams", "CancelResult", "CancelledData", "Scorecard", "ScorecardEntry",
        "ScorecardMetric", "RedFlag",
    ] {
        assert!(schema_names().contains(&t), "{t} in schema_names");
        assert!(full_schema()["$defs"].get(t).is_some(), "$defs/{t}");
        assert_eq!(generate_schema(Some(t))["title"], t);
    }
    assert_eq!(generate_schema(None), generate_schema(None), "deterministic");
}
