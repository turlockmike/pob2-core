//! CAP-02 §6.3, §7, §11.8: GGG in-game Build Planner `.build` import, export and round trip on
//! the poe.ninja `moon_blaster` Gemling Legionnaire fixture, plus malformed-input robustness.

mod common;

use common::*;
use pob2_model::*;
use serde_json::Value;
use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};

const FIXTURE: &str = "ggg-build/moon_blaster.poe-ninja.build";

// @spec CAP-02#11.8
fn moon() -> String {
    fixture(FIXTURE)
}

// @spec CAP-02#11.8
fn import_build(text: &str) -> BuildDoc {
    import(text, Some(pack()), &ImportOptions::default()).expect(".build imports")
}

/// `(stringId, weapon_set)` set of a `.build` JSON value.
// @spec CAP-02#11.8
fn passive_set(v: &Value) -> BTreeSet<(String, u64)> {
    v["passives"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].as_str().unwrap().to_owned(), p.get("weapon_set").and_then(Value::as_u64).unwrap_or(0)))
        .collect()
}

/// Per skill: `[skill id, support ids...]` exactly as written.
// @spec CAP-02#11.8
fn skill_lists(v: &Value) -> Vec<Vec<String>> {
    v["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let mut l = vec![s["id"].as_str().unwrap().to_owned()];
            l.extend(s["support_skills"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_owned()));
            l
        })
        .collect()
}

/// Gem identity per group: resolved pack gem key (raw id when unresolved).
// @spec CAP-02#11.8
fn group_gems(doc: &BuildDoc) -> Vec<Vec<String>> {
    doc.groups().iter().map(|g| g.gems.iter().map(|x| x.resolved_gem.clone().or_else(|| x.gem_id.clone()).unwrap_or_default()).collect()).collect()
}

#[test]
// @spec CAP-02#6.3, CAP-02#11.8
fn moon_blaster_imports() {
    let doc = import_build(&moon());
    assert_eq!(doc.source, SourceFormat::GggBuild);
    assert_eq!(sniff(&moon()).unwrap(), SourceFormat::GggBuild);
    assert_eq!(doc.character.class, "Mercenary");
    assert_eq!(doc.character.ascendancy.as_deref(), Some("Gemling Legionnaire"));
    assert_eq!(doc.character.name.as_deref(), Some("moon_blaster"));
    assert_eq!(doc.passives.ascendancy_internal_id.as_deref(), Some("Mercenary3"));
    assert_eq!((doc.passives.class_id, doc.passives.ascend_class_id), (Some(9), Some(3)));
    assert_eq!(doc.tree_version, "0_5");

    // 156 passives: 108 shared, 24 weapon set 1, 24 weapon set 2; every stringId resolves.
    assert_eq!(doc.passives.nodes.len(), 156);
    let ws = |n: u8| doc.passives.nodes.values().filter(|a| a.weapon_set == n).count();
    assert_eq!((ws(0), ws(1), ws(2)), (108, 24, 24));
    assert!(doc.passives.nodes.values().all(|a| a.res == Res::Resolved));
    assert_eq!(doc.passthrough.children_of(ggg_build::PASSTHROUGH_SECTION).count(), 0);
    let attr107 = ggg_build::node_hash_for_string_id(pack(), "0_5", "attributes107").expect("attributes107 in tree");
    assert!(doc.passives.nodes.contains_key(&attr107));
    // GGG lists the ascendancy start node; export must keep it.
    let asc_starts = doc.passives.nodes.keys().filter(|&&h| pack().node("0_5", h).is_some_and(|n| n.has(pob2_data::model::node_flags::ASCENDANCY_START))).count();
    assert_eq!(asc_starts, 1);
    assert_eq!(ggg_build::string_id_index(pack(), "0_5").get("attributes107"), Some(&attr107));
    assert!(ggg_build::string_id_index(pack(), "9_9").is_empty());

    // 12 skills, 41 supports, every gem resolved across the mixed Gem/Gems prefixes.
    let groups = doc.groups();
    assert_eq!(groups.len(), 12);
    assert_eq!(groups.iter().map(|g| g.gems.len() - 1).sum::<usize>(), 41);
    assert!(groups.iter().flat_map(|g| &g.gems).all(|g| g.res == Res::Resolved && g.enabled), "{:#?}", doc.diagnostics);
    assert_eq!(groups[0].gems[0].name_spec, "Crossbow Shot");
    assert_eq!(groups[1].gems[0].name_spec, "Oil Grenade");
    assert!(groups.iter().all(|g| !g.gems[0].support));
    // Tornado is listed under Cast on Dodge's support_skills but is an active gem.
    let tornado = groups[3].gems.iter().find(|g| g.gem_id.as_deref().is_some_and(|i| i.ends_with("SkillGemTornado"))).unwrap();
    assert!(!tornado.support);
    assert!(groups[0].gems[1..].iter().all(|g| g.support));
    assert_eq!(doc.selection.main_socket_group, 1);
    assert!(doc.selection.main_group_guessed);

    // No errors; the partial-format info states what a .build omits.
    assert_eq!(doc.error_count(), 0, "{:#?}", doc.diagnostics);
    let partial = doc.diagnostics.iter().find(|d| d.code == "import.ggg_build_partial").expect("partial info");
    assert!(partial.message.contains("gear") && partial.message.contains("level") && partial.message.contains("configuration"));
    let data = partial.data.as_ref().unwrap();
    assert_eq!((data["passives"].as_u64(), data["passives_unresolved"].as_u64(), data["gems"].as_u64()), (Some(156), Some(0), Some(53)));
    assert_eq!(doc.item_sets.len(), 1);
    assert_eq!(doc.config.sets.len(), 1);
}

#[test]
// @spec CAP-02#7, CAP-02#11.8
fn moon_blaster_round_trip() {
    let original: Value = serde_json::from_str(&moon()).unwrap();
    let d1 = import_build(&moon());
    let out = export_ggg_build(&d1, pack());
    let exported: Value = serde_json::from_str(&out).expect("export is JSON");
    let d2 = import_build(&out);

    // BuildDoc level: passives + weapon sets, ascendancy, skills.
    assert_eq!(d1.passives.nodes, d2.passives.nodes);
    assert_eq!(d1.character, d2.character);
    assert_eq!(d1.passives.ascendancy_internal_id, d2.passives.ascendancy_internal_id);
    assert_eq!(group_gems(&d1), group_gems(&d2));
    assert_eq!(d1.skill_sets, d2.skill_sets);

    // File level against the original: same name/author/ascendancy, same (stringId, weapon_set)
    // set, and the skill/support id lists byte-for-byte (gameId spelling incl. Gem/Gems kept).
    for k in ["name", "author", "ascendancy"] {
        assert_eq!(exported[k], original[k], "{k}");
    }
    assert_eq!(passive_set(&exported), passive_set(&original));
    assert_eq!(exported["passives"].as_array().unwrap().len(), 156);
    assert_eq!(skill_lists(&exported), skill_lists(&original));
    let keys: Vec<&str> = exported.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys.len(), 5);
    assert!(out.starts_with("{\n  \"name\": \"moon_blaster\",\n  \"author\": \"poe.ninja\",\n  \"ascendancy\": \"Mercenary3\",\n  \"passives\": [\n"), "{}", &out[..200]);
    assert!(!out.contains("\"weapon_set\": 0"));
}

#[test]
// @spec CAP-02#7, CAP-02#11.8
fn export_is_deterministic_fixpoint() {
    let e1 = export_ggg_build(&import_build(&moon()), pack());
    let e2 = export_ggg_build(&import_build(&e1), pack());
    assert_eq!(e1, e2);
    assert_eq!(e1, export_ggg_build(&import_build(&moon()), pack()));
}

#[test]
// @spec CAP-02#7, CAP-02#11.8
fn exports_xml_and_character_builds() {
    // GGG character JSON (Witch/Lich, 128 nodes) → .build → back; class roots are implied.
    let d1 = import(&moonlaif_json(), Some(pack()), &ImportOptions::default()).unwrap();
    let (out, diags) = ggg_build::export_with_diagnostics(&d1, pack());
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["ascendancy"], "Witch3");
    let d2 = import_build(&out);
    assert_eq!(d2.character.class, "Witch");
    assert_eq!(d2.character.ascendancy.as_deref(), Some("Lich"));
    let starts = |d: &BuildDoc| {
        d.passives
            .nodes
            .keys()
            .filter(|&&h| pack().node("0_5", h).is_some_and(|n| n.has(pob2_data::model::node_flags::CLASS_START)))
            .count()
    };
    assert_eq!(d2.passives.nodes.len() + starts(&d1), d1.passives.nodes.len());
    assert_eq!(starts(&d2), 0);
    // Item-granted groups have no .build form and are reported, every gem group survives.
    let item_groups = d1.groups().iter().filter(|g| g.origin != GroupOrigin::Gem).count();
    assert_eq!(diags.iter().filter(|d| d.code == "export.item_skill_skipped").count(), item_groups);
    assert_eq!(d2.groups().len(), d1.groups().len() - item_groups);
    assert_eq!(d2.error_count(), 0, "{:#?}", d2.diagnostics);

    // PoB2 XML with no internal id: ascendancy derived from the pack by name.
    let mut x = import(&export_xml(&d1), Some(pack()), &ImportOptions::default()).unwrap();
    x.passives.ascendancy_internal_id = None;
    let v: Value = serde_json::from_str(&export_ggg_build(&x, pack())).unwrap();
    assert_eq!(v["ascendancy"], "Witch3");
    assert_eq!(v["author"], "");
}

#[test]
// @spec CAP-02#6.3, CAP-02#9, CAP-02#11.8
fn unresolved_input_is_reported_and_kept() {
    let text = r#"{"name": 7, "ascendancy": "Mercenary9", "future": true,
        "passives": [{"id": "attributes107"}, {"id": "not_a_node", "weapon_set": 2}, {"id": "ailments38", "weapon_set": 3},
                     {"id": 5}, {"weapon_set": 1}, "str", {"id": "fire68", "weapon_set": "1", "x": 1}],
        "skills": [{"id": "Metadata/Items/Gems/SkillGemFrostBomb"},
                   {"id": "Metadata/Items/Gem/SkillGemNope", "support_skills": [{"id": "Metadata/Items/Gem/SupportGemPierce", "lvl": 3}, {"id": 1}, {}]},
                   {"id": "Metadata/Items/Gems/SkillGemTornado", "support_skills": {"id": "x"}}, 42]}"#;
    let doc = import_build(text);
    let codes = |c: &str| doc.diagnostics.iter().filter(|d| d.code == c).count();
    assert_eq!(doc.character.class, "Mercenary");
    assert_eq!(doc.character.ascendancy, None);
    assert_eq!(doc.character.ascendancy_res, Res::Unresolved);
    assert_eq!(codes("import.unknown_ascendancy"), 1);
    assert_eq!(doc.character.name, None);
    // Nodes: attributes107, ailments38 (bad weapon set → 0), fire68 (string weapon set → 0).
    assert_eq!(doc.passives.nodes.len(), 3);
    assert!(doc.passives.nodes.values().all(|a| a.weapon_set == 0));
    // not_a_node kept for export; {id:5}, {weapon_set:1} and "str" skipped with diagnostics.
    let kept: Vec<_> = doc.passthrough.children_of(ggg_build::PASSTHROUGH_SECTION).collect();
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].attr("id"), kept[0].attr("weapon_set")), (Some("not_a_node"), Some("2")));
    assert_eq!(codes("import.unknown_node"), 6);
    // Gems: FrostBomb ok; SkillGemNope, {id:1}, {} unresolved+disabled; Tornado's bad support list.
    assert_eq!(doc.groups().len(), 3);
    assert_eq!(codes("import.unknown_gem"), 3 + 1 + 1);
    let g1 = &doc.groups()[1].gems;
    assert_eq!(g1.len(), 4);
    assert!(!g1[0].enabled && g1[0].res == Res::Unresolved && !g1[0].support);
    assert!(g1[1].enabled && g1[1].res == Res::Resolved && g1[1].support);
    assert!(!g1[2].enabled && !g1[3].enabled && g1[2].support);
    assert!(codes("import.unknown_attribute") >= 4); // name, future, x, lvl

    // Export writes the unresolved passive and gem back verbatim.
    let v: Value = serde_json::from_str(&export_ggg_build(&doc, pack())).unwrap();
    assert!(passive_set(&v).contains(&("not_a_node".to_owned(), 2)));
    assert_eq!(v["ascendancy"], "Mercenary9");
    assert_eq!(v["skills"][1]["id"], "Metadata/Items/Gem/SkillGemNope");
    assert_eq!(v["skills"][1]["support_skills"].as_array().unwrap().len(), 1, "id-less gems are left out");
    assert_eq!(v["skills"][0]["support_skills"], Value::Array(Vec::new()));
}

#[test]
// @spec CAP-02#6.3, CAP-02#9, CAP-02#11.6, CAP-02#11.8
fn malformed_build_never_panics() {
    let cases = [
        "{\"passives\": []}",
        "{\"passives\": [], \"skills\": null}",
        "{\"passives\": [], \"skills\": \"x\"}",
        "{\"passives\": [null, 1, [], {}], \"skills\": [null, [], {\"support_skills\": [null]}]}",
        "{\"passives\": [{\"id\": \"\"}], \"ascendancy\": \"\"}",
        "{\"passives\": [{\"id\": \"attributes107\", \"weapon_set\": 1e40}], \"ascendancy\": 3}",
        "{\"passives\": [{\"id\": \"attributes107\", \"weapon_set\": -2.5}], \"ascendancy\": \"Witch3b\"}",
        "{\"passives\": [{\"id\": \"attributes107\"}, {\"id\": \"attributes107\", \"weapon_set\": 2}], \"ascendancy\": \"Nobody7\"}",
        "{\"passives\": [], \"ascendancy\": \"Monk\"}",
    ];
    for c in cases {
        let r = catch_unwind(AssertUnwindSafe(|| {
            let doc = import(c, Some(pack()), &ImportOptions::default()).expect("imports with diagnostics");
            let _ = export_ggg_build(&doc, pack());
            doc
        }));
        let doc = r.unwrap_or_else(|_| panic!("panicked on {c}"));
        assert_eq!(doc.source, SourceFormat::GggBuild);
        assert!(doc.diagnostics.iter().any(|d| d.code == "import.ggg_build_partial"));
    }
    let lich = import("{\"passives\": [], \"ascendancy\": \"Witch3b\"}", Some(pack()), &ImportOptions::default()).unwrap();
    assert_eq!(lich.character.ascendancy.as_deref(), Some("Abyssal Lich"));
    let monk = import("{\"passives\": [], \"ascendancy\": \"Monk\"}", Some(pack()), &ImportOptions::default()).unwrap();
    assert_eq!((monk.character.class.as_str(), monk.character.ascendancy.as_deref(), monk.error_count()), ("Monk", None, 0));
    let none = import("{\"passives\": []}", Some(pack()), &ImportOptions::default()).unwrap();
    assert_eq!(none.diagnostics.iter().filter(|d| d.code == "import.unknown_class").count(), 1);
    // Explicit format on non-.build JSON, bad JSON, and no pack are import errors.
    let forced = ImportOptions { format: Some(SourceFormat::GggBuild), ..Default::default() };
    assert_eq!(import("{\"class\": \"Witch3\"}", Some(pack()), &forced).unwrap_err().code, "import.unknown_format");
    assert_eq!(import("{\"passives\": [", Some(pack()), &forced).unwrap_err().code, "import.json_malformed");
    assert_eq!(import(&moon(), None, &ImportOptions::default()).unwrap_err().code, "import.pack_required");
    assert_eq!(ggg_build::import("[]", pack()).unwrap_err().code, "import.unknown_format");
}
