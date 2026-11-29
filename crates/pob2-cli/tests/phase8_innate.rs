//! Phase 8 innate item skills over the session API (CAP-06 §8, CAP-11 §5.3): `session_apply`
//! `replace_item` on the slot of an item-granted skill keeps the socket group and its supports in
//! the BuildDoc, reports the re-bind / disable notices, exports the new item's `source`, and undo
//! restores the original revision.

use pob2_cli::{Engine, EngineOptions};
use pob2_data::Pack;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SCEPTRE: &str = "Rarity: NORMAL\nRattling Sceptre\nImplicits: 1\nGrants Skill: Level 19 Skeletal Warrior Minion";
const STAFF: &str = "Rarity: NORMAL\nAshen Staff\nImplicits: 1\nGrants Skill: Level 19 Firebolt";
const CLUB: &str = "Rarity: NORMAL\nWooden Club";

// @spec CAP-12#6.4
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

// @spec CAP-12#6.4
fn engine() -> Engine {
    let p = repo().join("packs/poe2-0_5.pack");
    let pack = Pack::open(&p).unwrap_or_else(|e| panic!("cannot open {}: {e:?}", p.display()));
    let opts = EngineOptions { pack_path: Some(p.display().to_string()), rules_dir: Some(repo().join("packs")), ..EngineOptions::default() };
    let e = Engine::new(Arc::new(pack), opts);
    e.load(&std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap(), None).unwrap();
    e
}

/// Group 1 of a session revision: (slot, enabled, gem names).
// @spec CAP-11#5.3
fn group1(e: &Engine, sid: &str, rev: u64) -> (String, bool, Vec<String>) {
    let g = e.call("groups", json!({ "session": sid, "revision": rev })).unwrap();
    let g1 = &g["groups"][0];
    let gems = g1["gems"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()).collect();
    (g1["slot"].as_str().unwrap().to_owned(), g1["enabled"].as_bool().unwrap(), gems)
}

// @spec CAP-11#5.3
fn codes(r: &Value) -> Vec<String> {
    r["diagnostics"].as_array().unwrap().iter().map(|d| d["code"].as_str().unwrap().to_owned()).filter(|c| c.starts_with("skill.")).collect()
}

// @spec CAP-06#8, CAP-11#5.3, CAP-09#4
#[test]
fn session_replace_item_keeps_innate_group_and_undoes() {
    let e = engine();
    let sid = e.call("session_open", json!({})).unwrap()["session"].as_str().unwrap().to_owned();
    let base = group1(&e, &sid, 0);
    assert_eq!((base.0.as_str(), base.1, base.2.len()), ("Weapon 1", true, 5), "{base:?}");

    // Same skill: no notices; supports intact; export points at the new item.
    let r = e.call("session_apply", json!({ "session": sid, "base_revision": 0, "edits": [{ "kind": "replace_item", "slot": "Weapon 1", "item": SCEPTRE }] })).unwrap();
    assert!(codes(&r).is_empty(), "{r}");
    assert_eq!(group1(&e, &sid, 1), base);
    let xml = e.call("export", json!({ "session": sid, "revision": 1, "format": "xml" })).unwrap();
    let xml = xml["xml"].as_str().unwrap();
    assert!(xml.contains("source=\"Item:") && xml.contains(":Rattling Sceptre\""), "innate source re-derived for the new sceptre");

    // Different skill: re-bound with supports kept in the doc.
    let r = e.call("session_apply", json!({ "session": sid, "base_revision": 1, "edits": [{ "kind": "replace_item", "slot": "Weapon 1", "item": STAFF }] })).unwrap();
    assert!(codes(&r).iter().any(|c| c == "skill.innate_rebound"), "{r}");
    assert!(codes(&r).iter().any(|c| c == "skill.support_ineligible"), "incompatible supports reported: {r}");
    assert_eq!(group1(&e, &sid, 2), base);

    // No innate skill: the group is disabled for evaluation only.
    let r = e.call("session_apply", json!({ "session": sid, "base_revision": 2, "edits": [{ "kind": "replace_item", "slot": "Weapon 1", "item": CLUB }] })).unwrap();
    assert_eq!(codes(&r), ["skill.innate_unbound"], "{r}");
    assert_eq!(group1(&e, &sid, 3), base, "doc group and supports untouched");

    // Undo back to the imported build.
    for want in [2, 1, 0] {
        assert_eq!(e.call("session_undo", json!({ "session": sid })).unwrap()["revision"], want);
    }
    assert_eq!(group1(&e, &sid, 0), base);
    assert_eq!(e.call("session_redo", json!({ "session": sid })).unwrap()["revision"], 1);
}
