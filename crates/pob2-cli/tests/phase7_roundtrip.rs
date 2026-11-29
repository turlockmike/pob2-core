//! Phase 7 Archetype Breadth Corpus & Export Round-Trip Parity tests
//! (CAP-02 §5 / §6.2 / §7 / §11.2 / §11.4, CAP-12 §6.1 / §7.2 / §9, CAP-13 §5).
//!
//! Verifies:
//! 1. `pob2_cli::corpus::load("fixtures/archetypes")` discovers all 8 curated PoE2 0.5 archetypes.
//! 2. Every archetype evaluates with zero `import.*` errors and zero `parse.unparsed_line` /
//!    `parse.partial_line` diagnostics, exercising its intended PoE2 0.5 mechanics.
//! 3. Exporting every archetype + `moonlaif` as PoB2 XML (`export format=xml`) and as a PoB2
//!    share code (`export format=code`) and re-importing produces **bit-identical** (`to_bits()`)
//!    evaluation outputs (`Life`, `EnergyShield`, `Spirit`, `Ward`, `Armour`, `Evasion`,
//!    `EffectiveBlockChance`, `DeflectChance`, `CombinedDPS`, `TotalDotDPS`, `FullDPS`, `TotalEHP`,
//!    plus minion `Life` / `CombinedDPS` on minion builds).

use pob2_cli::corpus;
use pob2_cli::{Engine, EngineOptions};
use pob2_data::Pack;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const ROUNDTRIP_FIELDS: &[&str] = &[
    "Life",
    "EnergyShield",
    "Spirit",
    "Ward",
    "Armour",
    "Evasion",
    "ManaRegenRecovery",
    "EffectiveMovementSpeedMod",
    "EffectiveBlockChance",
    "DeflectChance",
    "CombinedDPS",
    "TotalDotDPS",
    "FullDPS",
    "TotalEHP",
];

// @spec CAP-12#6.1
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Shared pack + rules engine so all round-trip tests run in milliseconds.
// @spec CAP-11#4, CAP-12#6.1
fn make_engine() -> Engine {
    static PACK: OnceLock<Arc<Pack>> = OnceLock::new();
    let p = repo().join("packs/poe2-0_5.pack");
    let pack = PACK
        .get_or_init(|| Arc::new(Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()))))
        .clone();
    let opts = EngineOptions {
        pack_path: Some(p.display().to_string()),
        rules_dir: Some(repo().join("packs")),
        ..EngineOptions::default()
    };
    Engine::new(pack, opts)
}

/// Snapshot of the player (and optional minion) numeric outputs evaluated for one build handle.
#[derive(Debug, Clone)]
struct EvalSnapshot {
    player: Vec<(String, f64)>,
    minion: Option<(f64, f64)>,
    diagnostics: Vec<(String, String, String)>,
}

/// Evaluate `build_id` via the real `summary` RPC with `fulldps: "all"` and optional `weapon_set`.
// @spec CAP-02#7, CAP-12#7.2
fn eval_snapshot(e: &Engine, build_id: &str, weapon_set: Option<u8>, main_group: Option<u32>) -> EvalSnapshot {
    let mut params = json!({
        "build": build_id,
        "fulldps": "all",
        "fields": ROUNDTRIP_FIELDS,
    });
    if let Some(ws) = weapon_set {
        params["weapon_set"] = json!(ws);
    }
    if let Some(mg) = main_group {
        params["main"] = json!(mg);
    }
    let res = e.call("summary", params).unwrap_or_else(|err| panic!("summary failed for {build_id}: {err:?}"));
    let pl = res["player"].as_object().expect("summary.player object");
    let player: Vec<(String, f64)> = ROUNDTRIP_FIELDS
        .iter()
        .map(|k| {
            let v = pl.get(*k).and_then(Value::as_f64).unwrap_or_else(|| panic!("{build_id}: missing player.{k} in {res}"));
            ((*k).to_owned(), v)
        })
        .collect();
    let minion = res.get("minion").and_then(Value::as_object).and_then(|m| {
        Some((m.get("Life")?.as_f64()?, m.get("CombinedDPS")?.as_f64()?))
    });
    let diagnostics = res["diagnostics"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|d| {
                    (
                        d["severity"].as_str().unwrap_or("").to_owned(),
                        d["code"].as_str().unwrap_or("").to_owned(),
                        d["message"].as_str().unwrap_or("").to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    EvalSnapshot { player, minion, diagnostics }
}

/// Look up one player stat from an [`EvalSnapshot`].
// @spec CAP-12#7.2
fn stat(s: &EvalSnapshot, key: &str) -> f64 {
    s.player.iter().find(|(k, _)| k == key).map(|(_, v)| *v).unwrap_or_else(|| panic!("missing stat {key}"))
}

/// Assert two [`EvalSnapshot`]s are bit-for-bit identical (`to_bits()`) across every tracked metric.
// @spec CAP-02#7, CAP-02#11.2, CAP-02#11.4, CAP-12#7.2
fn assert_bit_identical(label: &str, a: &EvalSnapshot, b: &EvalSnapshot) {
    assert_eq!(a.player.len(), b.player.len(), "{label}: player field count");
    for ((ka, va), (kb, vb)) in a.player.iter().zip(b.player.iter()) {
        assert_eq!(ka, kb);
        assert_eq!(
            va.to_bits(),
            vb.to_bits(),
            "{label}: player.{ka} diverged across round-trip: before={va:?} after={vb:?}"
        );
    }
    match (a.minion, b.minion) {
        (Some((la, da)), Some((lb, db))) => {
            assert_eq!(la.to_bits(), lb.to_bits(), "{label}: minion.Life diverged: {la:?} vs {lb:?}");
            assert_eq!(da.to_bits(), db.to_bits(), "{label}: minion.CombinedDPS diverged: {da:?} vs {db:?}");
        }
        (None, None) => {}
        (ma, mb) => panic!("{label}: minion presence diverged: {ma:?} vs {mb:?}"),
    }
}

/// Assert a snapshot contains zero `import.*` errors and zero unparsed/partial mod lines.
// @spec CAP-02#6.2, CAP-12#9
fn assert_zero_parse_or_import_issues(label: &str, s: &EvalSnapshot) {
    let bad: Vec<_> = s
        .diagnostics
        .iter()
        .filter(|(sev, code, _)| {
            sev == "error"
                || code.starts_with("import.")
                || code == "parse.unparsed_line"
                || code == "parse.partial_line"
                || code == "parse.unresolved_range"
        })
        .collect();
    assert!(bad.is_empty(), "{label}: unexpected import/parse diagnostics: {bad:#?}");
}

/// Export `build_id` via the `export` RPC in `format` ("xml" | "code") and reload it as a new handle.
// @spec CAP-02#5, CAP-02#7
fn export_and_reload(e: &Engine, build_id: &str, format: &str) -> String {
    let exp = e
        .call("export", json!({ "build": build_id, "format": format }))
        .unwrap_or_else(|err| panic!("export({format}) failed for {build_id}: {err:?}"));
    let text = exp[format].as_str().unwrap_or_else(|| panic!("export.{format} string in {exp}"));
    let loaded = match format {
        "xml" => e.call("load", json!({ "xml": text })),
        "code" => e.call("load", json!({ "code": text })),
        other => panic!("unsupported format {other}"),
    }
    .unwrap_or_else(|err| panic!("reload({format}) failed for {build_id}: {err:?}"));
    loaded["build_id"].as_str().expect("reloaded build_id").to_owned()
}

#[test]
// @spec CAP-12#6.1, CAP-13#5
fn archetype_corpus_loads_through_cli_corpus_loader() {
    let dir = repo().join("fixtures/archetypes");
    let list = corpus::load(&dir).expect("load fixtures/archetypes");
    assert_eq!(list.len(), 8);
    let ids: Vec<&str> = list.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "01_warrior_melee_2h",
            "02_sorceress_spell_crit",
            "03_pathfinder_ailments",
            "04_titan_tri_defence_block_deflect",
            "05_stormweaver_weapon_sets",
            "06_lich_minion_spectre",
            "07_titan_runic_ward_impale",
            "08_deadeye_bow_crit_conversion",
        ]
    );
    assert!(list.iter().all(|f| f.format == "xml" && f.path.is_file()));
    assert_eq!(corpus::load(&dir.join("corpus.json")).unwrap(), list);
}

#[test]
// @spec CAP-02#5, CAP-02#6.2, CAP-02#7, CAP-02#11.2, CAP-02#11.4, CAP-12#6.1, CAP-12#7.2, CAP-12#9
fn all_archetypes_xml_and_share_code_round_trip_bit_identical() {
    let e = make_engine();
    let list = corpus::load(&repo().join("fixtures/archetypes")).unwrap();
    assert_eq!(list.len(), 8);

    for f in &list {
        let raw = std::fs::read_to_string(&f.path).unwrap();
        let b0 = e.call("load", json!({ "xml": raw })).unwrap()["build_id"].as_str().unwrap().to_owned();
        let s0 = eval_snapshot(&e, &b0, None, None);
        assert_zero_parse_or_import_issues(&f.id, &s0);

        // Basic sanity: every build has positive Life, Spirit, FullDPS, TotalEHP.
        assert!(stat(&s0, "Life") > 0.0, "{}: Life > 0", f.id);
        assert!(stat(&s0, "Spirit") > 0.0, "{}: Spirit > 0", f.id);
        assert!(stat(&s0, "FullDPS") > 0.0, "{}: FullDPS > 0", f.id);
        assert!(stat(&s0, "TotalEHP") > 0.0, "{}: TotalEHP > 0", f.id);

        // Archetype-specific PoE2 0.5 coverage assertions.
        match f.id.as_str() {
            "01_warrior_melee_2h" => {
                assert!(stat(&s0, "Armour") > 0.0 && stat(&s0, "CombinedDPS") > 0.0);
            }
            "02_sorceress_spell_crit" => {
                assert!(stat(&s0, "EnergyShield") > 0.0 && stat(&s0, "CombinedDPS") > 0.0);
            }
            "03_pathfinder_ailments" => {
                assert!(stat(&s0, "TotalDotDPS") > 0.0, "pathfinder ignite/dot > 0");
                assert!(stat(&s0, "FullDPS") > stat(&s0, "CombinedDPS"), "multi-ailment FullDPS > main");
            }
            "04_titan_tri_defence_block_deflect" => {
                assert!(stat(&s0, "Armour") > 0.0 && stat(&s0, "Evasion") > 0.0 && stat(&s0, "EnergyShield") > 0.0);
                assert!(stat(&s0, "DeflectChance") > 0.0, "DeflectChance > 0");
                assert_eq!(stat(&s0, "EffectiveBlockChance"), 50.0, "PoE2 50% Block cap");
            }
            "05_stormweaver_weapon_sets" => {
                let ws1 = eval_snapshot(&e, &b0, Some(1), Some(3));
                let ws2 = eval_snapshot(&e, &b0, Some(2), Some(4));
                assert!(stat(&ws1, "CombinedDPS") > 0.0 && stat(&ws2, "CombinedDPS") > 0.0);
                assert_ne!(stat(&ws1, "CombinedDPS"), stat(&ws2, "CombinedDPS"), "Set I vs Set II DPS differ");

                let b_xml = export_and_reload(&e, &b0, "xml");
                let b_code = export_and_reload(&e, &b0, "code");
                assert_bit_identical("05_ws1_xml", &ws1, &eval_snapshot(&e, &b_xml, Some(1), Some(3)));
                assert_bit_identical("05_ws2_xml", &ws2, &eval_snapshot(&e, &b_xml, Some(2), Some(4)));
                assert_bit_identical("05_ws1_code", &ws1, &eval_snapshot(&e, &b_code, Some(1), Some(3)));
                assert_bit_identical("05_ws2_code", &ws2, &eval_snapshot(&e, &b_code, Some(2), Some(4)));
            }
            "06_lich_minion_spectre" => {
                assert!(stat(&s0, "Spirit") > 300.0 && stat(&s0, "EnergyShield") > 0.0);
                let (m_life, m_dps) = s0.minion.expect("minion outputs present on spectre build");
                assert!(m_life > 0.0 && m_dps > 0.0);
            }
            "07_titan_runic_ward_impale" => {
                assert!(stat(&s0, "Ward") > 0.0, "PoE2 0.5 Runic Ward > 0");
                assert!(stat(&s0, "DeflectChance") > 0.0 && stat(&s0, "CombinedDPS") > 0.0);
            }
            "08_deadeye_bow_crit_conversion" => {
                assert!(stat(&s0, "Evasion") > 0.0 && stat(&s0, "DeflectChance") > 0.0 && stat(&s0, "CombinedDPS") > 0.0);
            }
            other => panic!("untested archetype {other}"),
        }

        // PoB2 XML export -> re-import -> bit-identical evaluation outputs.
        let b_xml = export_and_reload(&e, &b0, "xml");
        let s_xml = eval_snapshot(&e, &b_xml, None, None);
        assert_zero_parse_or_import_issues(&format!("{}:xml", f.id), &s_xml);
        assert_bit_identical(&format!("{}:xml", f.id), &s0, &s_xml);

        // PoB2 Share-Code export -> re-import -> bit-identical evaluation outputs.
        let b_code = export_and_reload(&e, &b0, "code");
        let s_code = eval_snapshot(&e, &b_code, None, None);
        assert_zero_parse_or_import_issues(&format!("{}:code", f.id), &s_code);
        assert_bit_identical(&format!("{}:code", f.id), &s0, &s_code);
    }
}

#[test]
// @spec CAP-02#5, CAP-02#7, CAP-02#11.2, CAP-02#11.4, CAP-12#6.4, CAP-12#7.2
fn moonlaif_xml_and_share_code_round_trip_bit_identical() {
    let e = make_engine();
    let json_text = std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap();
    let b_json = e.call("load", json!({ "json": json_text })).unwrap()["build_id"].as_str().unwrap().to_owned();

    // Export moonlaif to XML & Share-Code, reload both, and verify bit-identical evaluation on
    // Frost Bomb (group 5, player spell) and Plague Bringer (group 4, minion/spectre).
    let b_xml1 = export_and_reload(&e, &b_json, "xml");
    let b_xml2 = export_and_reload(&e, &b_xml1, "xml");
    let b_code = export_and_reload(&e, &b_json, "code");
    let b_code2 = export_and_reload(&e, &b_xml1, "code");

    for group in [4u32, 5u32] {
        let s_json = eval_snapshot(&e, &b_json, None, Some(group));
        let s_xml1 = eval_snapshot(&e, &b_xml1, None, Some(group));
        let s_xml2 = eval_snapshot(&e, &b_xml2, None, Some(group));
        let s_code = eval_snapshot(&e, &b_code, None, Some(group));
        let s_code2 = eval_snapshot(&e, &b_code2, None, Some(group));

        // Direct GGG JSON -> XML/Code must match on every output (or confirm if quest rewards are preserved).
        assert_bit_identical(&format!("moonlaif:g{group}:json->xml"), &s_json, &s_xml1);
        assert_bit_identical(&format!("moonlaif:g{group}:json->code"), &s_json, &s_code);
        // Fixed-point XML -> XML and XML -> Share-Code must also be bit-identical.
        assert_bit_identical(&format!("moonlaif:g{group}:xml->xml"), &s_xml1, &s_xml2);
        assert_bit_identical(&format!("moonlaif:g{group}:xml->code"), &s_xml1, &s_code2);
    }
}

#[test]
// @spec CAP-02#5, CAP-02#6.3, CAP-02#7, CAP-11#5.2, CAP-11#7.2
fn capabilities_advertise_formats_and_ggg_build_rpc_round_trip() {
    let e = make_engine();
    let caps = e.call("capabilities", json!({})).unwrap();
    assert_eq!(caps["export_formats"], json!(["xml", "code", "build"]));
    assert_eq!(caps["load_formats"], json!(["xml", "code", "json", "build"]));

    // Load a real GGG .build fixture via `load({ build })`, export it back to `format: "build"`,
    // reload via `load({ build })`, and assert bit-identical summary outputs on the fixed point.
    let build_text = std::fs::read_to_string(repo().join("fixtures/ggg-build/moon_blaster.poe-ninja.build")).unwrap();
    let loaded = e.call("load", json!({ "build": build_text, "name": "moon_blaster" })).unwrap();
    let b1 = loaded["build_id"].as_str().unwrap().to_owned();
    assert_eq!(loaded["source"], "build");
    assert_eq!(loaded["class"], "Mercenary");
    let s1 = e.call("summary", json!({ "build": b1, "fulldps": "all" })).unwrap();

    let exp = e.call("export", json!({ "build": b1, "format": "build" })).unwrap();
    assert_eq!(exp["format"], "build");
    let exp_build = exp["build"].as_str().expect("export.build string");
    assert!(exp_build.contains("\"passives\""), "exported .build must contain passives");

    let reloaded = e.call("load", json!({ "build": exp_build, "name": "moon_blaster_rt" })).unwrap();
    let b2 = reloaded["build_id"].as_str().unwrap().to_owned();
    assert_eq!(reloaded["source"], "build");
    assert_eq!(reloaded["class"], loaded["class"]);
    assert_eq!(reloaded["ascendancy"], loaded["ascendancy"]);
    assert_eq!(reloaded["allocatedNodes"], loaded["allocatedNodes"]);
    let s2 = e.call("summary", json!({ "build": b2, "fulldps": "all" })).unwrap();
    assert_eq!(s1["player"], s2["player"], "ggg_build:build->build player summary mismatch");
    assert_eq!(s1["fullDPS"], s2["fullDPS"], "ggg_build:build->build fullDPS mismatch");
}
