//! Phase 5 wire contract: the Rust method / feature tables match the TS mock's M2-complete set,
//! every Phase 5 param and result round-trips through serde and validates against the generated
//! schema with the shapes `sdk/ts/test/mock-server.js` (`M2_FULL_HANDLERS`) emits, `Edit`
//! serializes exactly as TS `makeEdit(kind, fields)`, and member names / enum tags match
//! `sdk/ts/src/index.d.ts`.

mod common;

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

// @spec CAP-11#5.2, CAP-11#7.2, CAP-11#15.4
#[test]
fn phase5_tables_match_the_ts_mock() {
    let mock = read_lf("sdk/ts/test/mock-server.js");
    assert_eq!(quoted_between(&mock, "export const M2_FULL_METHODS = [", "];"), PHASE5_METHODS);
    assert_eq!(quoted_between(&mock, "export const M2_FULL_FEATURES = [", "];"), PHASE5_FEATURES);
    let full = full_schema();
    for m in PHASE5_METHODS {
        let doc = generate_schema(Some(m));
        assert_eq!(doc["x-pob2-method"], m);
        assert!(full["x-pob2-methods"][m].is_object(), "{m} registered");
        assert_eq!(full["x-pob2-methods"][m]["feature"], json!(method_feature(m)), "{m} feature");
        assert!(schema_names().contains(&m), "{m} in schema_names");
    }
    for f in PHASE5_FEATURES {
        assert!(KNOWN_FEATURES.contains(&f), "{f}");
    }
    let mutating = ["set_fulldps", "allocate", "deallocate", "session_open", "session_apply", "session_undo", "session_redo", "session_commit"];
    for m in PHASE5_METHODS {
        assert_eq!(full["x-pob2-methods"][m]["mutation"], json!(mutating.contains(&m)), "{m} mutation flag");
    }
    assert_eq!(full["x-pob2-methods"]["allocate"]["result"]["$ref"], "#/$defs/InfoResult");
    assert_eq!(full["x-pob2-methods"]["breakdown_tree"]["result"]["$ref"], "#/$defs/BreakdownTreeResult");
    assert_eq!(full["x-pob2-methods"]["session_undo"]["result"]["$ref"], "#/$defs/SessionRevisionResult");
}

// @spec CAP-11#6.4, CAP-11#15.4
#[test]
fn phase5_keys_match_the_ts_player_summary() {
    let dts = read_lf("sdk/ts/src/index.d.ts");
    let body = dts_decl(&dts, "export interface PlayerSummary {", "\n}");
    // Keys index.d.ts does not declare as named members ride on its `[key: string]: number | null | undefined` index signature.
    let indexed = ["EnemyCritChance", "EnemyCritEffect", "TotalNumberOfHits", "SecondMinimalMaximumHitTaken"];
    assert!(body.contains("[key: string]: number | null | undefined;"));
    for k in SUMMARY_PHASE5_KEYS {
        let typed = body.contains(&format!(" {k}?: number | null"));
        assert_eq!(typed, !indexed.contains(&k), "PlayerSummary member {k}: typed={typed}");
    }
    for k in ["TotalEHP", "FullDPS", "PhysicalMaximumHitTaken"] {
        assert!(!SUMMARY_PHASE3_KEYS.contains(&k) && !SUMMARY_OFFENCE_KEYS.contains(&k), "{k} is a Phase 5 key");
    }
}

// @spec CAP-11#5.3, CAP-08#4, CAP-11#15.4
#[test]
fn breakdown_and_fulldps_names_match_index_dts() {
    let dts = read_lf("sdk/ts/src/index.d.ts");
    let src = dts_decl(&dts, "export interface BreakdownSource {", "\n}");
    for k in ["tree_node", "item", "rune", "gem", "config", "base", "buff", "derived"] {
        assert!(src.contains(&format!("'{k}'")), "BreakdownSource.kind lacks {k}");
        let kind: BreakdownSourceKind = serde_json::from_value(json!(k)).unwrap();
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(k));
    }
    assert!(src.contains("  ref?:") && src.contains("  label?: string;"));
    let buckets = dts_decl(&dts, "export interface BreakdownBuckets {", "\n}");
    for k in ["base?:", "inc?:", "more?:", "override?:", "flags?:"] {
        assert!(buckets.contains(k), "BreakdownBuckets lacks {k}");
    }
    let row = dts_decl(&dts, "export interface BreakdownRow {", "}");
    for k in ["value:", "mod?:", "type?:", "source?:"] {
        assert!(row.contains(k), "BreakdownRow lacks {k}");
    }
    let node = dts_decl(&dts, "export interface BreakdownTreeNode {", "\n}");
    for k in ["node_id:", "label:", "value:", "key?:", "formula?:", "inputs?:", "buckets?:", "rows?:", "source?:", "children?:"] {
        assert!(node.contains(k), "BreakdownTreeNode lacks {k}");
    }
    let tree = dts_decl(&dts, "export interface BreakdownTreeResult", "\n}");
    for k in ["stat:", "actor?:", "value?:", "root: BreakdownTreeNode"] {
        assert!(tree.contains(k), "BreakdownTreeResult lacks {k}");
    }
    let params = dts_decl(&dts, "export interface BreakdownParams", "\n");
    for k in ["actor?:", "build?:", "session?:", "revision?:"] {
        assert!(params.contains(k), "BreakdownParams lacks {k}");
    }
    let fdps = dts_decl(&dts, "export interface FullDpsRow {", "\n}");
    for k in ["name: string", "part?: string", "dps: number | null", "count?: number", "source?: string"] {
        assert!(fdps.contains(k), "FullDpsRow lacks {k}");
    }
    assert!(dts.contains("export type FullDpsGroups = number[] | 'all' | 'none';"));
    let ef = dts_decl(&dts, "export type ExportFormat =", ";");
    for k in ["'xml'", "'code'", "'build'"] {
        assert!(ef.contains(k), "ExportFormat lacks {k}");
    }
    let export = dts_decl(&dts, "export interface ExportParams", "}");
    for k in ["format?: ExportFormat", "build?:", "session?:", "revision?:"] {
        assert!(export.contains(k), "ExportParams lacks {k}");
    }
    let er = dts_decl(&dts, "export interface ExportResult", "}");
    for k in ["format?: ExportFormat", "xml?: string", "code?: string", "build?: string"] {
        assert!(er.contains(k), "ExportResult lacks {k}");
    }
}

// @spec CAP-11#5.3, CAP-09#3, CAP-11#15.4
#[test]
fn edit_kinds_and_session_members_match_index_dts() {
    let dts = read_lf("sdk/ts/src/index.d.ts");
    let edit = dts_decl(&dts, "export type Edit =", ";\n\n");
    // Every kind index.d.ts names, with its members, is an `Edit` variant with the same wire shape.
    let typed = [
        ("add_nodes", json!({ "kind": "add_nodes", "ids": [13, 14], "mode": 0 }), "ids: number[]; mode?: AllocMode"),
        ("remove_nodes", json!({ "kind": "remove_nodes", "ids": [14] }), "ids: number[]"),
        ("set_attribute_choice", json!({ "kind": "set_attribute_choice", "node": 10, "choice": "Dex" }), "node: number; choice: 'Str' | 'Dex' | 'Int'"),
        ("set_main", json!({ "kind": "set_main", "group": 3 }), "group: number | string"),
        ("set_fulldps", json!({ "kind": "set_fulldps", "groups": [1, 4] }), "groups: FullDpsGroups"),
        ("set_config", json!({ "kind": "set_config", "config": { "usePowerCharges": true } }), "config: Record<string, unknown>"),
    ];
    for (kind, v, members) in &typed {
        assert!(edit.contains(&format!("{{ kind: '{kind}'; {members} }}")), "index.d.ts Edit lacks {kind} {{{members}}}");
        let e: Edit = round_trip("Edit", v);
        assert_eq!(e.kind(), *kind);
        assert_eq!(&serde_json::to_value(&e).unwrap(), v, "{kind} serializes as makeEdit");
    }
    for (head, members) in [
        ("export interface SessionOpenResult", &["session: string", "revision: 0", "snapshot_id: string", "build_id?: string"][..]),
        ("export interface SessionApplyResult", &["session?: string", "revision: number", "snapshot_id: string", "summary_delta?:"][..]),
        ("export interface SessionRevisionResult", &["session?: string", "revision: number", "snapshot_id: string"][..]),
        ("export interface SessionDiffResult", &["session?: string", "from?: number", "to?: number", "edits: Edit[]", "build_diff:", "output_deltas:"][..]),
        ("export interface SessionCommitResult", &["build_id: string", "snapshot_id: string", "session?: string", "revision?: number"][..]),
    ] {
        let body = dts_decl(&dts, head, "}\n");
        for m in members {
            assert!(body.contains(m), "{head} lacks {m}");
        }
    }
    let js = read_lf("sdk/ts/src/index.js");
    assert!(js.contains("return this.call('session_apply', { session, base_revision: base, edits: [...edits] }, opts);"));
    assert!(js.contains("return this.call('session_diff', { session, from, to }, opts);"));
    assert!(js.contains("return { kind, ...(fields ?? {}) };"), "makeEdit shape");
}

// @spec CAP-11#5.3, CAP-09#3
#[test]
fn every_edit_kind_round_trips_as_make_edit() {
    let all = [
        json!({ "kind": "add_nodes", "ids": [13, "14"] }),
        json!({ "kind": "remove_nodes", "ids": [14] }),
        json!({ "kind": "set_attribute_choice", "node": 10, "choice": "Int" }),
        json!({ "kind": "set_main", "group": "Frost Bomb" }),
        json!({ "kind": "set_fulldps", "groups": "none" }),
        json!({ "kind": "set_config", "config": { "enemyIsBoss": "Pinnacle", "x": null } }),
        json!({ "kind": "add_custom_mod", "line": "+10 to maximum Life" }),
        json!({ "kind": "grant_passive", "notable": 26196 }),
        json!({ "kind": "replace_item", "slot": "Helmet", "item": "Rarity: RARE\nDoom Crown\nIron Hat" }),
        json!({ "kind": "replace_rune", "slot": "Body Armour", "index": 1, "rune": "Desert Rune" }),
        json!({ "kind": "toggle_flask", "slot": "Flask 1" }),
        json!({ "kind": "toggle_charm", "slot": "Charm 2" }),
        json!({ "kind": "set_gem", "group": 2, "index": 1, "gem": "Fireball", "level": 20, "quality": 20, "enabled": true }),
        json!({ "kind": "add_support", "group": 2, "gem": "Fire Penetration" }),
    ];
    assert_eq!(all.len(), EDIT_KINDS.len());
    for (v, kind) in all.iter().zip(EDIT_KINDS) {
        let e: Edit = round_trip("Edit", v);
        assert_eq!(e.kind(), kind);
        assert_eq!(v["kind"], kind);
        assert_eq!(&serde_json::to_value(&e).unwrap(), v);
    }
    assert!(serde_json::from_value::<Edit>(json!({ "kind": "set_full_dps", "groups": "all" })).is_err(), "only the TS spelling");
    assert!(serde_json::from_value::<Edit>(json!({ "kind": "warp_drive" })).is_err());
    assert!(!validate_def(full_schema(), "Edit", &json!({ "kind": "warp_drive" })).is_empty());
}

// @spec CAP-11#7.2, CAP-11#6.4
#[test]
fn fulldps_and_allocation_round_trip() {
    for g in [json!([1, 4]), json!("all"), json!("none")] {
        round_trip::<SetFullDpsParams>("SetFullDpsParams", &json!({ "groups": g, "build": "b1" }));
    }
    assert!(serde_json::from_value::<SetFullDpsParams>(json!({ "groups": "some" })).is_err());
    let r: SetFullDpsResult = round_trip(
        "SetFullDpsResult",
        &json!({ "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s3",
            "groups": [{ "index": 1, "label": "Raise Spectre", "slot": "", "enabled": true, "includeInFullDPS": true, "gems": ["Raise Spectre"], "main": false }],
            "diagnostics": [] }),
    );
    assert_eq!(r.identity.snapshot_id.as_deref(), Some("s3"));
    // Mock rows (`m2FullDpsRows`) plus the Rust-only members.
    for row in [
        json!({ "name": "Frost Bomb", "part": "", "dps": 12345.5, "count": 1, "source": "Frost Bomb" }),
        json!({ "name": "Ignite", "part": "", "dps": 812.05, "count": 1, "source": "Raise Spectre (Infernal Legion)" }),
        json!({ "group": 8, "name": "Comet", "dps": null, "count": 2, "source": "Comet", "part": "Explosion", "is_minion": false, "is_derived": true }),
    ] {
        round_trip::<FullDpsRow>("FullDpsRow", &row);
    }
    let a: AllocateParams = round_trip("AllocateParams", &json!({ "build": "b1", "ids": [13, "14"], "mode": 2 }));
    assert_eq!(a.ids.iter().map(NodeRef::id).collect::<Vec<_>>(), [Some(13), Some(14)]);
    round_trip::<DeallocateParams>("DeallocateParams", &json!({ "ids": [14] }));
    assert!(serde_json::from_value::<AllocateParams>(json!({ "build": "b1" })).is_err(), "ids required");
}

// @spec CAP-11#5.3, CAP-08#4
#[test]
fn breakdown_round_trips_with_the_mock_shapes() {
    round_trip::<BreakdownParams>(
        "BreakdownParams",
        &json!({ "build": "b1", "stat": "Life", "actor": "player", "session": "x1", "revision": 2, "preset": "boss", "config": { "usePowerCharges": true } }),
    );
    assert!(serde_json::from_value::<BreakdownParams>(json!({ "actor": "player" })).is_err(), "stat required");
    // `m2BreakdownTree('Life', 'player', …)` as the mock emits it.
    let root = json!({
        "node_id": "player.Life", "label": "Life", "key": "Life", "value": 1503, "formula": "life.total",
        "inputs": [{ "name": "base", "value": 1336 }, { "name": "inc", "value": 12.5 }, { "name": "more", "value": 1 }],
        "buckets": { "base": 1336, "inc": 12.5, "more": 1, "override": null }, "source": { "kind": "derived", "ref": "Life" },
        "children": [
            { "node_id": "player.Life/base", "label": "Base Life", "value": 1336, "key": "Life", "formula": "sum.base",
              "rows": [
                { "value": 1216, "mod": "BASE Life (level 97)", "source": { "kind": "base", "ref": "Witch" } },
                { "value": 80, "mod": "+80 to maximum Life", "type": "BASE", "source": { "kind": "item", "ref": "Helmet" } },
                { "value": 40, "mod": { "name": "Life", "type": "BASE" }, "source": { "kind": "tree_node", "ref": 12, "label": "Arcane Focus" } }
              ],
              "children": [
                { "node_id": "player.Life/base/item:Helmet", "label": "Doom Crown", "value": 80, "source": { "kind": "item", "ref": "Helmet" }, "children": [] }
              ] },
            { "node_id": "player.Life/inc", "label": "Increased Life", "value": 12.5, "key": "Life", "formula": "sum.inc",
              "buckets": { "inc": [{ "value": 8, "mod": "8% increased maximum Life", "source": { "kind": "tree_node", "ref": 10 } }] },
              "children": [
                { "node_id": "player.Life/inc/gem:1:1", "label": "Infernal Legion", "value": 4.5, "source": { "kind": "gem", "ref": { "group": 1, "index": 1 } }, "children": [] },
                { "node_id": "player.Life/inc/config:usePowerCharges", "label": "Power Charges (config)", "value": 0, "source": { "kind": "config", "ref": "usePowerCharges" }, "children": [] },
                { "node_id": "player.Life/inc/rune", "label": "Rune", "value": null, "source": { "kind": "rune", "ref": { "slot": "Body Armour", "index": 1 } } },
                { "node_id": "player.Life/inc/buff", "label": "Buff", "value": 0, "source": { "kind": "buff", "ref": null } }
              ] }
        ]
    });
    let tree: BreakdownTreeResult = round_trip(
        "BreakdownTreeResult",
        &json!({ "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1", "session": "x1", "revision": 1, "stat": "Life", "actor": "player", "value": 1503, "root": root, "diagnostics": [] }),
    );
    assert_eq!(tree.root.source.as_ref().unwrap().kind, BreakdownSourceKind::Derived);
    let kids = tree.root.children.as_ref().unwrap();
    assert_eq!(kids[0].rows.as_ref().unwrap()[2].source.as_ref().unwrap().ref_id, Some(json!(12)));
    assert_eq!(kids[0].rows.as_ref().unwrap()[1].mod_type.as_deref(), Some("BASE"));
    assert_eq!(tree.root.buckets.as_ref().unwrap().override_val, Some(None), "explicit null kept");
    let buff = &kids[1].children.as_ref().unwrap()[3];
    assert_eq!(buff.source.as_ref().unwrap().ref_id, Some(Value::Null), "explicit null ref kept");
    assert_eq!(kids[1].children.as_ref().unwrap()[0].source.as_ref().unwrap().ref_id, Some(json!({ "group": 1, "index": 1 })));
    // `breakdown`: the mock flattens the root minus children / node_id / label.
    let flat: BreakdownResult = round_trip(
        "BreakdownResult",
        &json!({ "schema": "pob2/1", "key": "Life", "value": 1503, "formula": "life.total",
            "inputs": [{ "name": "base", "value": 1336 }], "buckets": { "base": 1336, "inc": 12.5, "more": 1, "override": null },
            "source": { "kind": "derived", "ref": "Life" }, "build_id": "b1", "snapshot_id": "s1", "stat": "Life", "actor": "player",
            "rows": [{ "value": 1216, "mod": "BASE Life (level 97)", "source": { "kind": "base", "ref": "Witch" } }],
            "children": [], "diagnostics": [] }),
    );
    assert_eq!(flat.stat.as_deref(), Some("Life"));
    assert!(serde_json::from_value::<BreakdownSource>(json!({ "kind": "spaceship" })).is_err());
}

// @spec CAP-11#6.2, CAP-11#7.2
#[test]
fn export_round_trips() {
    for p in [json!({}), json!({ "format": "xml", "build": "b1" }), json!({ "format": "code", "session": "x1", "revision": 2 }), json!({ "format": "build", "build": "b1" })] {
        round_trip::<ExportParams>("ExportParams", &p);
    }
    assert!(serde_json::from_value::<ExportParams>(json!({ "format": "json" })).is_err());
    let x: ExportResult = round_trip(
        "ExportResult",
        &json!({ "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1", "format": "xml", "xml": "<PathOfBuilding2>\n</PathOfBuilding2>\n", "diagnostics": [] }),
    );
    assert_eq!(x.format, Some(ExportFormat::Xml));
    let c: ExportResult = round_trip(
        "ExportResult",
        &json!({ "schema": "pob2/1", "build_id": "b1", "snapshot_id": "x1r2", "session": "x1", "revision": 2, "format": "code", "code": "PFBhdGhPZkJ1aWxkMj4" }),
    );
    assert_eq!((c.format, c.identity.revision), (Some(ExportFormat::Code), Some(2)));
    let b: ExportResult = round_trip(
        "ExportResult",
        &json!({ "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1", "format": "build", "build": "{\"ascendancy\":\"Witch3\",\"passives\":[],\"skills\":[]}", "diagnostics": [] }),
    );
    assert_eq!(b.format, Some(ExportFormat::Build));
    assert!(b.build.as_deref().unwrap().contains("\"Witch3\""));
    assert_eq!(ExportFormat::default(), ExportFormat::Xml, "v0 default");
}

// @spec CAP-11#5.3, CAP-09#5, CAP-11#7.3
#[test]
fn session_methods_round_trip_with_the_mock_shapes() {
    round_trip::<SessionOpenParams>("SessionOpenParams", &json!({ "build": "b1" }));
    round_trip::<SessionOpenParams>("SessionOpenParams", &json!({}));
    let o: SessionOpenResult =
        round_trip("SessionOpenResult", &json!({ "schema": "pob2/1", "build_id": "b1", "session": "x1", "revision": 0, "snapshot_id": "s1" }));
    assert_eq!((o.session.as_str(), o.revision), ("x1", 0));
    let ap: SessionApplyParams = round_trip(
        "SessionApplyParams",
        &json!({ "session": "x1", "base_revision": 0, "edits": [
            { "kind": "add_nodes", "ids": [13, 14], "mode": 0 }, { "kind": "set_fulldps", "groups": [1, 4] }] }),
    );
    assert_eq!(ap.edits.len(), 2);
    assert!(serde_json::from_value::<SessionApplyParams>(json!({ "session": "x1", "edits": [] })).is_err(), "base_revision required");
    let a: SessionApplyResult = round_trip(
        "SessionApplyResult",
        &json!({ "schema": "pob2/1", "build_id": "b1", "session": "x1", "revision": 1, "snapshot_id": "x1r1",
            "summary_delta": { "delta": { "CombinedDPS": 0, "FullDPS": -812.05, "TotalEHP": null, "Life": 24 },
                               "pct": { "CombinedDPS": 0, "FullDPS": -6.1, "TotalEHP": null, "Life": 1.6 }, "stats": ["Life"] },
            "diagnostics": [] }),
    );
    let sd = a.summary_delta.unwrap();
    assert_eq!(sd.delta.unwrap()["Life"], Some(24.0));
    assert_eq!(sd.other["stats"], json!(["Life"]), "extra DeltaResult members kept");
    round_trip::<SessionStepParams>("SessionStepParams", &json!({ "session": "x1" }));
    let u: SessionRevisionResult =
        round_trip("SessionRevisionResult", &json!({ "schema": "pob2/1", "build_id": "b1", "session": "x1", "revision": 0, "snapshot_id": "s1" }));
    assert_eq!(u.revision, 0);
    round_trip::<SessionDiffParams>("SessionDiffParams", &json!({ "session": "x1", "from": 0, "to": 2 }));
    let d: SessionDiffResult = round_trip(
        "SessionDiffResult",
        &json!({ "schema": "pob2/1", "session": "x1", "from": 0, "to": 2,
            "edits": [{ "kind": "add_nodes", "ids": [13], "mode": 0 }, { "kind": "set_attribute_choice", "node": 10, "choice": "Str" }],
            "build_diff": ["passives.attributeChoices", "passives.hashes", { "path": "skills.fullDPS", "from": [1], "to": [1, 4] }],
            "output_deltas": { "Life": { "from": 1503, "to": 1515, "delta": 12, "pct": 0.8 },
                               "TotalEHP": { "from": null, "to": null, "delta": null, "pct": null } } }),
    );
    let life = &d.output_deltas["Life"];
    assert_eq!((life.before, life.after, life.delta), (Some(1503.0), Some(1515.0), Some(12.0)));
    assert_eq!(serde_json::to_value(life).unwrap(), json!({ "from": 1503.0, "to": 1515.0, "delta": 12.0, "pct": 0.8 }), "wire from/to");
    assert!(matches!(&d.build_diff[2], BuildDiffEntry::Detail { path, .. } if path == "skills.fullDPS"));
    let commit: SessionCommitParams = round_trip("SessionStepParams", &json!({ "session": "x1" }));
    assert_eq!(commit.session, "x1");
    let c: SessionCommitResult =
        round_trip("SessionCommitResult", &json!({ "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s4", "session": "x1", "revision": 2 }));
    assert_eq!((c.build_id.as_str(), c.snapshot_id.as_str()), ("b1", "s4"));
    assert!(serde_json::from_value::<SessionCommitResult>(json!({ "snapshot_id": "s4" })).is_err(), "build_id required");
}

// @spec CAP-11#5.1
#[test]
fn phase5_schemas_are_exported_by_name() {
    for t in [
        "SetFullDpsParams", "SetFullDpsResult", "FullDpsRow", "AllocateParams", "DeallocateParams", "BreakdownParams",
        "BreakdownSourceKind", "BreakdownSource", "BreakdownRow", "BreakdownBuckets", "BreakdownInput", "BreakdownTreeNode",
        "BreakdownTreeResult", "BreakdownResult", "ExportFormat", "ExportParams", "ExportResult", "Edit", "SessionOpenParams",
        "SessionOpenResult", "SessionApplyParams", "SessionApplyResult", "SessionStepParams", "SessionRevisionResult",
        "SessionDiffParams", "SessionDiffResult", "SessionCommitResult", "StatDelta",
    ] {
        assert!(schema_names().contains(&t), "{t} in schema_names");
        assert!(full_schema()["$defs"].get(t).is_some(), "$defs/{t}");
        assert_eq!(generate_schema(Some(t))["title"], t);
    }
    assert_eq!(generate_schema(None), generate_schema(None), "deterministic");
}
