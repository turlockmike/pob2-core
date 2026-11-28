//! Phase 2 wire contract: the Rust method table matches the TS mock server's M2 set, the offence
//! keys match `PlayerSummary` in `sdk/ts/src/index.d.ts`, and the M2 mock results
//! (`sdk/ts/test/mock-server.js` `M2_HANDLERS`) validate against the generated schema and
//! round-trip through the typed results; `set_main` group references resolve on moonlaif.

mod common;

use common::*;
use pob2_sdk::*;
use serde_json::{json, Value};

/// Quoted strings between `start` and the next `end` in `text`.
// @spec CAP-11#15.4
fn quoted_between(text: &str, start: &str, end: &str) -> Vec<String> {
    let from = text.find(start).unwrap_or_else(|| panic!("{start} not found")) + start.len();
    let body = &text[from..from + text[from..].find(end).unwrap()];
    body.split('\'').skip(1).step_by(2).map(str::to_owned).collect()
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

/// Deserialize, re-serialize and require every member of `v` to survive unchanged.
// @spec CAP-11#15.4
fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) -> Value {
    let typed: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("deserialize {v}: {e}"));
    let back = serde_json::to_value(&typed).unwrap();
    assert!(preserves(&back, v), "round trip changed {v}\n -> {back}");
    back
}

// @spec CAP-11#5.2, CAP-11#7.2, CAP-11#15.4
#[test]
fn phase2_tables_match_the_ts_mock() {
    let mock = read("sdk/ts/test/mock-server.js");
    assert_eq!(quoted_between(&mock, "export const M2_METHODS = [", "];"), PHASE2_METHODS);
    assert_eq!(quoted_between(&mock, "export const M2_PRESETS = [", "];"), CONTEXT_PRESETS);
    let full = full_schema();
    for m in PHASE2_METHODS {
        assert!(method_feature(m).is_none(), "{m} needs no feature");
        let doc = generate_schema(Some(m));
        assert_eq!(doc["x-pob2-method"], m);
        assert!(full["x-pob2-methods"][m].is_object(), "{m} registered");
    }
    assert_eq!(full["x-pob2-methods"]["set_main"]["mutation"], true);
    assert_eq!(full["x-pob2-methods"]["evaluate"]["mutation"], false);
    assert_eq!(full["x-pob2-methods"]["evaluate"]["result"]["$ref"], "#/$defs/SummaryResult");
    let caps = CapabilitiesResult::phase2(pack(), "in-process");
    for m in PHASE0_METHODS.iter().chain(&PHASE1_METHODS).chain(&PHASE2_METHODS) {
        assert!(caps.supports(m), "phase2 capabilities support {m}");
    }
    // Only spec feature names are advertised.
    assert!(caps.features.iter().all(|f| KNOWN_FEATURES.contains(&f.as_str())), "{:?}", caps.features);
    assert!(!caps.supports("breakdown") && !caps.supports("whatif"));
}

// @spec CAP-11#6.4, CAP-11#15.4
#[test]
fn offence_keys_match_the_ts_player_summary() {
    let dts = read("sdk/ts/src/index.d.ts");
    let from = dts.find("export interface PlayerSummary {").unwrap();
    let body = &dts[from..from + dts[from..].find("\n}").unwrap()];
    for k in SUMMARY_OFFENCE_KEYS.iter().filter(|k| !matches!(**k, "AverageDamage" | "IgniteChance" | "BleedChance" | "PoisonChance" | "ChillEffect" | "ShockEffect" | "FreezeChance")) {
        assert!(body.contains(&format!("{k}?: number | null")), "PlayerSummary lacks {k}");
    }
    // CAP-11 §6.4 offence keys are all in the v0 summary key list.
    for k in ["AverageHit", "Speed", "CritChance", "CritMultiplier", "HitChance", "TotalDPS", "TotalDotDPS", "CombinedDPS"] {
        assert!(SUMMARY_PLAYER_KEYS.contains(&k) && SUMMARY_OFFENCE_KEYS.contains(&k), "{k}");
    }
    assert_eq!(SUMMARY_OFFENCE_KEYS.iter().collect::<std::collections::BTreeSet<_>>().len(), SUMMARY_OFFENCE_KEYS.len());
}

/// The M2 mock results (with the `schema` member every result carries).
// @spec CAP-11#15.4
fn m2_mock_results() -> Vec<(&'static str, Value)> {
    vec![
        ("SetMainResult", json!({"schema": "pob2/1", "build_id": "b1", "snapshot_id": "s2", "mainSocketGroup": 4})),
        (
            "SummaryResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s2",
                "build": {"source": "xml", "load_ms": 12.5, "class": "Witch", "ascendancy": "Lich", "level": 97, "treeVersion": "0_5", "allocatedNodes": 128, "mainSocketGroup": 6, "mainSkill": "Rolling Slam"},
                "player": {"Life": 1503.0, "AverageHit": 912.3333333333334, "Speed": 1.6625, "CritChance": 8.5, "CritMultiplier": 2.5, "HitChance": 92.47,
                    "TotalDPS": 1402.5841234, "TotalDotDPS": 0, "CombinedDPS": 1715.0841234, "BleedDPS": 312.5},
                "unparsed_count": 3,
                "unsupported_hooks": [{"code": "skill.unsupported_hook", "severity": "warning", "cap": "CAP-06", "subject": "group:6", "message": "hook \"RollingSlamAftershock\" has no native implementation"}],
                "config": {"preset": "uber", "context_hash": "ctx-uber-6", "overrides": {"enemyLevel": 84}},
                "diagnostics": []
            }),
        ),
        (
            "ConfigSchemaResult",
            json!({
                "schema": "pob2/1",
                "options": [
                    {"var": "enemyIsBoss", "section": "Enemy Stats", "type": "list", "label": "Is the enemy a Boss?", "default": "Pinnacle",
                     "list": [{"val": "None", "label": "No"}, {"val": "Boss", "label": "Standard Boss"}, {"val": "Pinnacle", "label": "Pinnacle Boss"}, {"val": "Uber", "label": "Uber Pinnacle Boss"}]},
                    {"var": "enemyLevel", "section": "Enemy Stats", "type": "count", "label": "Enemy level", "default": null},
                    {"var": "conditionEnemyIgnited", "section": "When In Combat", "type": "check", "label": "Is the enemy Ignited?", "default": false, "gates": [{"kind": "ifEnemyCond", "operand": "Ignited"}]}
                ],
                "presets": ["mapping", "boss", "pinnacle", "uber"]
            }),
        ),
        (
            "ConfigGetResult",
            json!({
                "schema": "pob2/1", "build_id": "b1", "snapshot_id": "s1", "preset": null, "context_hash": "ctx-saved-8",
                "values": [
                    {"var": "enemyIsBoss", "value": "Pinnacle", "default": "Pinnacle", "status": "input", "gate": "active", "section": "Enemy Stats"},
                    {"var": "enemyLevel", "value": null, "default": null, "status": "default", "gate": "active", "section": "Enemy Stats"},
                    {"var": "legacyMysteryToggle", "value": true, "default": null, "status": "unknown", "gate": "active", "section": ""}
                ],
                "diagnostics": [{"code": "config.unknown_option", "severity": "warning", "cap": "CAP-10", "subject": "config:legacyMysteryToggle", "message": "legacyMysteryToggle is not a known config option; kept for export"}]
            }),
        ),
        ("SetMainParams", json!({"group": 4, "build": "b1"})),
        ("SetMainParams", json!({"group": "frost"})),
        ("EvaluateParams", json!({"preset": "uber", "build": "b1", "overrides": {"enemyLevel": 84}})),
        ("ConfigGetParams", json!({"build": "b1"})),
        ("ConfigSchemaParams", json!({})),
    ]
}

// @spec CAP-11#6.4, CAP-11#7.2, CAP-11#15.4
#[test]
fn m2_mock_results_validate_and_round_trip() {
    for (def, v) in m2_mock_results() {
        assert_valid(def, &v);
        let back = match def {
            "SetMainResult" => round_trip::<SetMainResult>(&v),
            "SummaryResult" => round_trip::<SummaryResult>(&v),
            "ConfigSchemaResult" => round_trip::<ConfigSchemaResult>(&v),
            "ConfigGetResult" => round_trip::<ConfigGetResult>(&v),
            "SetMainParams" => round_trip::<SetMainParams>(&v),
            "EvaluateParams" => round_trip::<EvaluateParams>(&v),
            "ConfigGetParams" => round_trip::<ConfigGetParams>(&v),
            "ConfigSchemaParams" => round_trip::<ConfigSchemaParams>(&v),
            other => panic!("no round trip for {other}"),
        };
        assert_valid(def, &back);
    }
    let s: SummaryResult = serde_json::from_value(m2_mock_results()[1].1.clone()).unwrap();
    let p = SummaryPlayer::from_map(&s.player);
    assert_eq!((p.bleed_dps, p.combined_dps, p.ignite_dps), (Some(312.5), Some(1715.0841234), None));
}

// @spec CAP-11#6.2, CAP-11#7.2, CAP-11#9
#[test]
fn group_refs_resolve_on_moonlaif() {
    let doc = moonlaif();
    let frost = doc.groups().iter().position(|g| g.gems.iter().any(|x| x.name_spec == "Frost Bomb")).map(|i| i as u32 + 1).expect("moonlaif has Frost Bomb");
    assert_eq!(frost, 5);
    assert_eq!(GroupRef::Index(5).resolve(doc).unwrap(), 5);
    assert_eq!(GroupRef::Text("5".into()).resolve(doc).unwrap(), 5);
    assert_eq!(GroupRef::Text("frost bomb".into()).resolve(doc).unwrap(), 5);
    assert_eq!(GroupRef::Index(0).resolve(doc).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(GroupRef::Index(11).resolve(doc).unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(GroupRef::Text("No Such Gem".into()).resolve(doc).unwrap_err().code, ErrorCode::NotFound);
}
